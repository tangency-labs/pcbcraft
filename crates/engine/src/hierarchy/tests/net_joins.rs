//! Sheet pins that a sheet edit brings onto another net ask first, as part pins do (#1903).

use super::*;

const G: i64 = schematic::GRID_NM;

/// The free end of a wire labelled `FOO`, left of the sheet symbol.
const FOO: Point = Point { x_nm: -40 * G, y_nm: 20 * G };
/// The free end of a loose wire without a name or pins.
const LOOSE: Point = Point { x_nm: -40 * G, y_nm: -20 * G };
/// A point on the sheet symbol's left edge where a wire labelled `BAR` ends.
const BAR: Point = Point { x_nm: 0, y_nm: 7 * G };

/// A parent sheet with a default sheet symbol at the origin whose child has the input `IN`, and
/// three wires on the parent: one labelled `FOO`, one labelled `BAR` ending on the sheet symbol's
/// left edge, and a loose one.
struct Fixture {
    s: Session,
    parent: SheetTarget,
    block: String,
    pin: u64,
}

fn fixture() -> Fixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_CHILD, json!({"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, ADD_LABEL, json!({"sheet":child.id(),"name":"IN","direction":"input","x_nm":0,"y_nm":0}));
    let pin = s.project().unwrap().for_sheet(child).unwrap().labels[0].id;
    let block = format!("sheet-symbol-{}", s.project().unwrap().for_sheet(parent).unwrap().sheet_symbols()[0].id);
    for (end, name) in [(FOO, Some("FOO")), (BAR, Some("BAR")), (LOOSE, None)] {
        let from = json!({"x_nm":end.x_nm - 8 * G,"y_nm":end.y_nm});
        apply(&mut s, DRAW_WIRE, json!({"sheet":parent.id(),"from":from,"to":end,"bends":[],"auto_heal":false}));
        if let Some(name) = name {
            apply(&mut s, crate::net_labels::ADD, json!({"sheet":parent.id(),"name":name,"style":"local","x_nm":end.x_nm,"y_nm":end.y_nm}));
        }
    }
    Fixture { s, parent, block, pin }
}

impl Fixture {
    fn parent_projection(&self) -> Project {
        self.s.project().unwrap().for_sheet(self.parent).unwrap()
    }

    /// Where the sheet symbol's top-left corner goes so that its pin lands on `target`.
    fn corner_for(&self, target: Point) -> Point {
        let p = self.parent_projection();
        let block = p.sheet_symbols()[0].clone();
        let pin = p.sheet_pins(&block).find(|pin| pin.label.id == self.pin).unwrap().at;
        Point { x_nm: target.x_nm + block.at.x_nm - pin.x_nm, y_nm: target.y_nm + block.at.y_nm - pin.y_nm }
    }

    /// Move the sheet symbol so that its pin lands on `target`, at the current revision.
    fn move_sheet(&mut self, target: Point, extra: Value) -> Result<(), CommandError> {
        let corner = self.corner_for(target);
        let mut params =
            json!({"sheet":self.parent.id(),"id":self.block,"x_nm":corner.x_nm,"y_nm":corner.y_nm,"expected_revision":self.s.revision()});
        merge(&mut params, extra);
        self.s.apply(MOVE_SHEET, &params).map(|_| ())
    }

    /// Resize the sheet symbol to its own size with its corner moved so that its pin lands on `target`.
    fn resize_sheet(&mut self, target: Point, extra: Value) -> Result<(), CommandError> {
        let corner = self.corner_for(target);
        let p = self.parent_projection();
        let size = p.sheet_symbol_size(&p.sheet_symbols()[0]);
        let mut params = json!({
            "sheet":self.parent.id(),"id":self.block,"x_nm":corner.x_nm,"y_nm":corner.y_nm,
            "width_nm":size.x_nm,"height_nm":size.y_nm,"expected_revision":self.s.revision(),
        });
        merge(&mut params, extra);
        self.s.apply(RESIZE_SHEET, &params).map(|_| ())
    }

    /// Move the pin along the sheet symbol's outline to `target`.
    fn move_pin(&mut self, target: Point, extra: Value) -> Result<(), CommandError> {
        let mut params = json!({
            "sheet":self.parent.id(),"id":self.block,"pin":format!("label-{}", self.pin),
            "x_nm":target.x_nm,"y_nm":target.y_nm,"expected_revision":self.s.revision(),
        });
        merge(&mut params, extra);
        self.s.apply(MOVE_SHEET_PIN, &params).map(|_| ())
    }

    /// Whether the sheet pin and the net label at `at` are on one net.
    fn joined(&self, at: Point) -> bool {
        let p = self.parent_projection();
        let label = p.net_labels().iter().find(|label| label.at == at).unwrap().id;
        let graph = p.electrical_connectivity();
        let pin = graph.net_index_for_endpoint(WireEndpoint::SheetPin(self.pin));
        pin.is_some() && pin == graph.net_index_for_endpoint(WireEndpoint::NetLabel(label))
    }
}

/// Copy the fields of `extra` into `params`.
fn merge(params: &mut Value, extra: Value) {
    if let Value::Object(extra) = extra {
        for (key, value) in extra {
            params[key] = value;
        }
    }
}

/// Moving or resizing a sheet symbol so that its pin lands on the end of a labelled wire is
/// refused like a part's pin would be: the error names both nets and the sheet pin, and the
/// project, its revision and its history stay as they were.
#[test]
fn a_sheet_pin_landing_on_another_net_is_refused() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();
    for resize in [false, true] {
        let error = if resize { f.resize_sheet(FOO, json!({})) } else { f.move_sheet(FOO, json!({})) }.unwrap_err();
        assert!(matches!(error, CommandError::JoinsNets { .. }), "{error:?}");
        assert!(error.to_string().contains("FOO"), "{error}");
        assert!(error.to_string().contains("at sheet pin IN of Child"), "{error}");
        let details = error.details();
        assert_eq!(details["reason"], "joins_nets");
        let merges = details["merges"].as_array().unwrap();
        assert_eq!(merges.len(), 1, "{details}");
        assert_eq!(merges[0]["pin"], json!({"sheet_pin": format!("label-{}", f.pin)}));
        assert_eq!(merges[0]["pin_name"], "IN");
        assert_eq!(merges[0]["part"], "Child");
        assert_eq!(merges[0]["at"], json!(FOO));
        assert!(merges[0]["nets"].as_array().unwrap().iter().any(|net| net.as_str().is_some_and(|net| net.contains("FOO"))), "{details}");
        assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
        assert_eq!(f.s.revision(), revision);
    }
    let error = f.move_pin(BAR, json!({})).unwrap_err();
    assert_eq!(error.details()["reason"], "joins_nets", "{error}");
    assert!(error.to_string().contains("BAR"), "{error}");
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    assert_eq!(f.s.revision(), revision);
}

/// With `join_nets`, each of the three edits joins the nets in one undo step.
#[test]
fn a_sheet_pin_joins_another_net_when_asked_in_one_undo_step() {
    let mut f = fixture();
    let before = f.s.snapshot().unwrap();
    let accept = || json!({"join_nets": true});
    for (edit, target) in [(0, FOO), (1, FOO), (2, BAR)] {
        assert!(!f.joined(target));
        let revision = f.s.revision();
        let result = match edit {
            0 => f.move_sheet(target, accept()),
            1 => f.resize_sheet(target, accept()),
            _ => f.move_pin(target, accept()),
        };
        result.unwrap();
        assert!(f.s.revision() > revision, "edit {edit}");
        assert!(f.joined(target), "edit {edit}");
        f.s.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()), "edit {edit}");
    }
}

/// A pin that lands on the free end of a loose wire, which has no name and no pins, joins no
/// established net, so the move needs no confirmation.
#[test]
fn a_sheet_pin_landing_on_a_loose_wire_end_needs_no_confirmation() {
    let mut f = fixture();
    let revision = f.s.revision();
    f.move_sheet(LOOSE, json!({})).unwrap();
    assert!(f.s.revision() > revision);
    let p = f.parent_projection();
    let block = p.sheet_symbols()[0].clone();
    assert_eq!(p.sheet_pins(&block).find(|pin| pin.label.id == f.pin).unwrap().at, LOOSE);
}
