use super::*;
use crate::tests::hierarchy::{movable_sheet, screen, wired_sheet_pin};
use pcbcraft_engine::{hierarchy::MOVE_SHEET_PIN, persistence::encode_documents, schematic::Point};

/// `schematic.move_sheet_pin` through the live endpoint gives the same project, byte for byte,
/// as dragging the pin in the open editor.
#[test]
fn live_sheet_pin_move_matches_the_canvas_drag() {
    let grid = pcbcraft_engine::schematic::GRID_NM;
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let before = h.state().session.snapshot().unwrap();
    let to = screen(&h, Point { x_nm: 10 * grid, y_nm: 13 * grid });
    h.drag_at(screen(&h, Point { x_nm: 16 * grid, y_nm: 4 * grid }));
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    let gesture = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    payload(tool(&mut h, connection, "execute", json!({"command":"edit.undo","params":{}})));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    let params = json!({"sheet":before.sheet_target().id(),"id":format!("sheet-symbol-{}", before.sheet_symbols()[0].id),"pin":format!("label-{pin}"),
        "x_nm":10*grid,"y_nm":10*grid,"expected_revision":h.state().session.revision()});
    payload(tool(&mut h, connection, "execute", json!({"command":MOVE_SHEET_PIN,"params":params})));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), gesture);
    assert_ne!(encode_documents(before).unwrap(), gesture);
}
