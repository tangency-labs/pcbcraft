//! Sheet symbols in the shared selection (#2113): group moves, deletes and copies.

use super::*;
use crate::{
    SheetTarget,
    clipboard::{COPY, CUT, Fragment},
    hierarchy::{ADD_LABEL, CREATE_CHILD},
};

const G: i64 = GRID_NM;

/// A root sheet with one default 16 x 10 grid sheet symbol at the origin and a resistor to its
/// right. The child's `OUT` label puts a pin on the symbol's right edge at (16, 4) grid, and a
/// wire runs from that pin to the resistor's first terminal.
struct Fixture {
    s: Session,
    parent: SheetTarget,
    child: SheetTarget,
    block: String,
    symbol: String,
    out: u64,
}

fn fixture() -> Fixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Sheet groups"})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    s.apply(CREATE_CHILD, &json!({"sheet":parent.id(),"name":"Child","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    s.apply(ADD_LABEL, &json!({"sheet":child.id(),"name":"OUT","direction":"output","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let out = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    s.apply(PLACE_SYMBOL, &json!({"sheet":parent.id(),"definition":"resistor","x_nm":30*G,"y_nm":4*G,"expected_revision":s.revision()})).unwrap();
    let p = s.project().unwrap().for_sheet(parent).unwrap();
    let (block, symbol) = (format!("sheet-symbol-{}", p.sheet_symbols()[0].id), p.symbols()[0].id());
    s.apply(
        DRAW_WIRE,
        &json!({"sheet":parent.id(),"from":WireEndpoint::SheetPin(out).inspect(),"to":{"symbol":symbol,"terminal":"1"},"bends":[],"auto_heal":false,"expected_revision":s.revision()}),
    )
    .unwrap();
    Fixture { s, parent, child, block, symbol, out }
}

impl Fixture {
    fn parent(&self) -> Project {
        self.s.project().unwrap().for_sheet(self.parent).unwrap()
    }

    /// A selection of the sheet symbol, with the parent's symbol when `symbol` is set.
    fn items(&self, symbol: bool) -> Selection {
        let mut items = Selection { sheets: [self.block.clone()].into(), ..Selection::default() };
        if symbol {
            items.symbols.insert(self.symbol.clone());
        }
        items
    }
}

/// A symbol and a sheet symbol move together as one undo step; the sheet's pin moves with it
/// and the wire between them keeps both endpoint identities.
#[test]
fn a_sheet_and_a_symbol_move_together_in_one_undo_step() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let old = f.parent();
    let revision = f.s.revision();
    let params = json!({"sheet":f.parent.id(),"items":f.items(true),"dx_nm":5*G,"dy_nm":3*G,"expected_revision":revision});
    f.s.apply(MOVE_ITEMS, &params).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    let p = f.parent();
    assert_eq!(p.sheet_symbols()[0].at, Point { x_nm: 5 * G, y_nm: 3 * G });
    let moved = |a: Point, b: Point| b == Point { x_nm: a.x_nm + 5 * G, y_nm: a.y_nm + 3 * G };
    assert!(moved(old.symbols()[0].position, p.symbols()[0].position));
    let pin = p.endpoint_position(WireEndpoint::SheetPin(f.out)).unwrap();
    assert!(moved(old.endpoint_position(WireEndpoint::SheetPin(f.out)).unwrap(), pin));
    assert_eq!(p.wires().len(), 1);
    assert!(p.wires()[0].endpoints().contains(&WireEndpoint::SheetPin(f.out)));
    assert_eq!(p.wire_path(&p.wires()[0]).first(), Some(&pin));
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// Grabbing a sheet alone stretches the unselected wire to its pin; a disconnecting move leaves
/// that wire where it was and cuts it free of the pin, as for symbol pins.
#[test]
fn wires_follow_a_grabbed_sheet_and_stay_behind_a_disconnecting_move() {
    let mut f = fixture();
    let old = f.parent();
    let old_pin = old.endpoint_position(WireEndpoint::SheetPin(f.out)).unwrap();
    let params = json!({"sheet":f.parent.id(),"items":f.items(false),"dx_nm":0,"dy_nm":2*G,"expected_revision":f.s.revision()});
    f.s.apply(MOVE_ITEMS, &params).unwrap();
    let p = f.parent();
    let pin = p.endpoint_position(WireEndpoint::SheetPin(f.out)).unwrap();
    assert_eq!(pin, Point { x_nm: old_pin.x_nm, y_nm: old_pin.y_nm + 2 * G });
    assert_eq!(p.wire_path(&p.wires()[0]).first(), Some(&pin));
    f.s.apply("edit.undo", &Value::Null).unwrap();

    let params = json!({"sheet":f.parent.id(),"items":f.items(false),"dx_nm":0,"dy_nm":2*G,"disconnect":true,"expected_revision":f.s.revision()});
    f.s.apply(MOVE_ITEMS, &params).unwrap();
    let p = f.parent();
    assert_eq!(p.sheet_symbols()[0].at, Point { x_nm: 0, y_nm: 2 * G });
    assert!(p.wires().iter().all(|wire| !wire.endpoints().contains(&WireEndpoint::SheetPin(f.out))));
    assert!(p.wires().iter().any(|wire| p.wire_path(wire).contains(&old_pin)));
}

/// Deleting a mixed selection removes the sheet symbol and the wires on its pins as Remove
/// Sheet Symbol does; the child stays as a root sheet, and Undo restores everything.
#[test]
fn deleting_a_mixed_selection_removes_the_sheet_symbol_and_keeps_its_child() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    f.s.apply(DELETE_ITEMS, &json!({"sheet":f.parent.id(),"items":f.items(true),"expected_revision":revision})).unwrap();
    assert_eq!(f.s.revision(), revision + 1);
    let p = f.parent();
    assert!(p.sheet_symbols().is_empty() && p.symbols().is_empty() && p.wires().is_empty());
    assert!(f.s.project().unwrap().for_sheet(f.child).is_some());
    f.s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}

/// Copy and Cut take a selected sheet symbol with its child sheet, as naming it in `objects`
/// does. Mirror and Split Sheet refuse a selection that holds a sheet symbol.
#[test]
fn copy_and_cut_take_selected_sheets_and_mirror_refuses_them() {
    let mut f = fixture();
    let copied = f.s.execute(COPY, &json!({"sheet":f.parent.id(),"items":f.items(false),"expected_revision":f.s.revision()})).unwrap();
    let fragment = Fragment::from_text(copied["clipboard"].as_str().unwrap()).unwrap();
    assert!(fragment.has_hierarchy());
    assert_eq!(fragment.hierarchy_counts().0, 1);
    let before = f.s.snapshot().unwrap();
    let mirror = json!({"sheet":f.parent.id(),"items":f.items(true),"axis":"horizontal","expected_revision":f.s.revision()});
    assert!(f.s.apply(crate::MIRROR_ITEMS, &mirror).is_err());
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    f.s.apply(CUT, &json!({"sheet":f.parent.id(),"items":f.items(false),"expected_revision":f.s.revision()})).unwrap();
    assert!(f.parent().sheet_symbols().is_empty());
    f.s.apply("edit.undo", &Value::Null).unwrap();
    // Undo restores the content; the child sheet comes back as a rebuilt projection.
    crate::assert_same_content(&before, &f.s.snapshot().unwrap());
}

/// The optional `sheets` list parses canonical sheet symbol IDs only, and an unknown sheet
/// symbol refuses the whole group edit.
#[test]
fn sheet_lists_parse_strictly_and_unknown_sheets_refuse() {
    let mut f = fixture();
    assert_eq!(Selection::parse(&json!({"symbols":[],"wires":[],"sheets":[f.block]})), Some(f.items(false)));
    for bad in [json!(["label-1"]), json!(["sheet-symbol-0"]), json!([f.block, f.block])] {
        assert!(Selection::parse(&json!({"symbols":[],"wires":[],"sheets":bad})).is_none(), "{bad}");
    }
    let before = f.s.snapshot().unwrap();
    let unknown = json!({"sheets":["sheet-symbol-999999"]});
    let params = json!({"sheet":f.parent.id(),"items":unknown,"dx_nm":G,"dy_nm":0,"expected_revision":f.s.revision()});
    assert!(f.s.apply(MOVE_ITEMS, &params).is_err());
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
}
