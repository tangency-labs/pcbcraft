//! Schematic capacity: a project filled to the symbol and wire limits across four sheets, and a
//! sheet filled to the net-label limit, all built through the ordinary schematic commands.
use super::{GRID_NM, MAX_SYMBOLS, Point, Wire, WireEndpoint, wiring::MAX_WIRES};
use crate::{
    DRAW_WIRE, PLACE_SYMBOL, Session, SheetTarget, clipboard,
    net_labels::{self, MAX_LABELS},
    persistence::{MAX_DOCUMENT_BYTES, MAX_DOCUMENTS_BYTES, decode_documents, decode_packed, encode_documents, encode_packed},
    selection::Selection,
    sheets::CREATE_SHEET,
};
use serde_json::{Value, json};
use std::sync::Arc;

mod connectivity_timing;
mod drag_timing;

/// Resistors in one row; each row carries the same number of wires.
const ROW: usize = 32;
/// Rows on each sheet; four sheets reach both aggregate limits.
const ROWS: usize = 32;
const SHEETS: usize = 4;
/// Horizontal pitch of the row and vertical pitch between rows.
const PITCH_X: i64 = 20 * GRID_NM;
const PITCH_Y: i64 = 10 * GRID_NM;

/// Left-to-right position of a resistor in its row, centered on the origin.
fn row_x(index: usize) -> i64 {
    (index as i64 - ROW as i64 / 2) * PITCH_X
}

/// Top-to-bottom position of a row on its sheet, centered on the origin.
fn row_y(row: usize) -> i64 {
    (row as i64 - ROWS as i64 / 2) * PITCH_Y
}

/// Place the starter row on the first sheet, without wires.
fn place_first_row(session: &mut Session) -> Result<(), crate::CommandError> {
    for index in 0..ROW {
        let params = json!({"definition":"resistor","x_nm":row_x(index),"y_nm":row_y(0),"expected_revision":session.revision()});
        session.apply(PLACE_SYMBOL, &params)?;
    }
    Ok(())
}

/// One row of resistors chained pin 2 to the next pin 1, with a stub at the first pin:
/// `ROW` symbols and `ROW` wires.
fn first_row(session: &mut Session) {
    assert!(place_first_row(session).is_ok());
    let project = session.project().unwrap().clone();
    let symbols = project.symbols();
    for pair in symbols.windows(2) {
        let (from, to) = (pair[0].terminals()[1].inspect(), pair[1].terminals()[0].inspect());
        session.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":session.revision()})).unwrap();
    }
    let terminal = symbols[0].terminals()[0];
    let at = project.terminal_position(terminal).unwrap();
    let below = json!({"x_nm":at.x_nm,"y_nm":at.y_nm + 4 * GRID_NM});
    session.apply(DRAW_WIRE, &json!({"from":terminal.inspect(),"to":below,"bends":[],"expected_revision":session.revision()})).unwrap();
}

/// Copy everything on the first sheet, which holds exactly one row at this point.
fn copy_row(session: &mut Session) -> String {
    let project = session.project().unwrap();
    let items = Selection {
        symbols: project.symbols().iter().map(|symbol| symbol.id()).collect(),
        wires: project.wires().iter().map(|wire| wire.id()).collect(),
        ..Selection::default()
    };
    let copied = session.execute(clipboard::COPY, &json!({"items":items,"expected_revision":session.revision()})).unwrap();
    copied["clipboard"].as_str().unwrap().to_owned()
}

/// Paste the copied row onto `sheet` with its first resistor at the start of `row`.
fn paste(session: &mut Session, text: &str, sheet: SheetTarget, row: usize) -> Result<u64, crate::CommandError> {
    let params = json!({"text":text,"sheet":sheet.sheet.to_string(),"x_nm":row_x(0),"y_nm":row_y(row),"expected_revision":session.revision()});
    session.apply(clipboard::PASTE, &params)
}

/// Wires on all sheets together, the count the project-wide wire limit applies to.
fn wire_total(session: &Session) -> usize {
    let project = session.project().unwrap();
    project.sheets().map(|sheet| project.for_sheet(sheet.target).unwrap().wires().len()).sum()
}

/// A project with exactly the symbol and wire limits, spread over four sheets, saves as native
/// documents and as a packed file and reopens unchanged. One more symbol, wire or pasted row is
/// refused and leaves the project as it was.
#[test]
fn schematic_at_the_symbol_and_wire_limits_saves_and_reloads() {
    assert_eq!((MAX_SYMBOLS, MAX_WIRES), (4096, 4096));
    assert_eq!(SHEETS * ROWS * ROW, MAX_SYMBOLS);
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Schematic capacity"})).unwrap();
    first_row(&mut session);
    let text = copy_row(&mut session);
    for number in 2..=SHEETS {
        session.apply(CREATE_SHEET, &json!({"name":format!("Sheet {number}"),"expected_revision":session.revision()})).unwrap();
    }
    let sheets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    for (index, &sheet) in sheets.iter().enumerate() {
        let first = if index == 0 { 1 } else { 0 };
        for row in first..ROWS {
            paste(&mut session, &text, sheet, row).unwrap();
        }
    }

    let project = session.snapshot().unwrap();
    assert_eq!(project.all_symbols().count(), MAX_SYMBOLS);
    assert_eq!(project.components().count(), MAX_SYMBOLS);
    assert_eq!(wire_total(&session), MAX_WIRES);
    for &sheet in &sheets {
        let projection = project.for_sheet(sheet).unwrap();
        assert_eq!((projection.symbols().len(), projection.wires().len()), (ROWS * ROW, ROWS * ROW));
    }

    let documents = encode_documents(project.clone()).unwrap();
    let largest = documents.values().map(Vec::len).max().unwrap();
    let total: usize = documents.values().map(Vec::len).sum();
    println!("Schematic capacity: largest document {largest} bytes; all documents {total} bytes");
    assert!(largest <= MAX_DOCUMENT_BYTES && total <= MAX_DOCUMENTS_BYTES, "largest {largest}, total {total}");
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), documents);
    assert_eq!(reopened.all_symbols().count(), MAX_SYMBOLS);
    let packed = decode_packed(&encode_packed(project.clone()).unwrap()).unwrap();
    assert_eq!(encode_documents(packed.project).unwrap(), documents);
    let mut reloaded = Session::default();
    reloaded.open_snapshot(reopened);
    assert_eq!(encode_documents(reloaded.snapshot().unwrap()).unwrap(), documents);

    // Add one otherwise valid free wire to the command-built project. Every sheet remains
    // below the wire limit, so opening must count all sheets rather than just the largest.
    let mut oversized = (*project).clone();
    let first_id = oversized.allocation_high_water() + 1;
    let sheet = oversized.sheet_mut();
    Arc::make_mut(&mut sheet.junctions).insert(first_id, Point { x_nm: 0, y_nm: row_y(ROWS) });
    Arc::make_mut(&mut sheet.junctions).insert(first_id + 1, Point { x_nm: GRID_NM, y_nm: row_y(ROWS) });
    Arc::make_mut(&mut sheet.wires).push(Wire {
        ordinal: first_id + 2,
        endpoints: [WireEndpoint::Junction(first_id), WireEndpoint::Junction(first_id + 1)],
        bends: Some(Vec::new()),
        locked: false,
    });
    oversized.numeric_id_high_water = Some(first_id + 2);
    let oversized_documents = encode_documents(Arc::new(oversized)).unwrap();
    let error = decode_documents(&oversized_documents).unwrap_err();
    assert_eq!(error, format!("project.json, sheets, board.json: limit wires ({MAX_WIRES}) exceeded: count {}", MAX_WIRES + 1));

    let before = session.snapshot().unwrap();
    let revision_before = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let sheet = sheets[0].sheet.to_string();
    let symbol =
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","sheet":sheet,"x_nm":0,"y_nm":row_y(ROWS),"expected_revision":revision_before}));
    assert!(
        matches!(symbol, Err(crate::CommandError::CapExceeded(ref reason)) if reason == &format!("limit symbols ({MAX_SYMBOLS}) exceeded: count {}", MAX_SYMBOLS + 1)),
        "{symbol:?}"
    );
    let wire = session.apply(
        DRAW_WIRE,
        &json!({"sheet":sheet,"from":{"x_nm":0,"y_nm":row_y(ROWS)},"to":{"x_nm":GRID_NM,"y_nm":row_y(ROWS)},"bends":[],"expected_revision":revision_before}),
    );
    assert!(
        matches!(wire, Err(crate::CommandError::CapExceeded(ref reason)) if reason == &format!("limit wires ({MAX_WIRES}) exceeded: count {}", MAX_WIRES + 1)),
        "{wire:?}"
    );
    let pasted = paste(&mut session, &text, sheets[0], ROWS);
    assert!(
        matches!(pasted, Err(crate::CommandError::CapExceeded(ref reason)) if reason.starts_with(&format!("limit symbols ({MAX_SYMBOLS}) exceeded: count {};", MAX_SYMBOLS + ROW))),
        "{pasted:?}"
    );
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision_before);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), documents);
}

/// A sheet holds exactly the net-label limit, built from pasted columns, and saves and reloads.
/// The next label on that sheet is refused by the command and by the document validator.
/// The ordinary label command can still add a label on another sheet.
#[test]
fn sheet_at_the_net_label_limit_saves_and_reloads() {
    assert_eq!(MAX_LABELS, 256);
    const COLUMN: usize = 64;
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Label capacity"})).unwrap();
    for index in 0..COLUMN {
        let params =
            json!({"name":format!("N{index}"),"style":"local","x_nm":0,"y_nm":index as i64 * 2 * GRID_NM,"expected_revision":session.revision()});
        session.apply(net_labels::ADD, &params).unwrap();
    }
    let project = session.project().unwrap();
    let items = Selection { net_labels: project.net_labels().iter().map(|label| label.object_id()).collect(), ..Selection::default() };
    let copied = session.execute(clipboard::COPY, &json!({"items":items,"expected_revision":session.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap().to_owned();
    let paste_column = |session: &mut Session, column: usize, suffix: &str| {
        let params = json!({"text":text,"x_nm":column as i64 * 5 * GRID_NM,"y_nm":0,"net_name_suffix":suffix,"expected_revision":session.revision()});
        session.apply(clipboard::PASTE, &params)
    };
    for column in 1..MAX_LABELS / COLUMN {
        paste_column(&mut session, column, &format!("_{column}")).unwrap();
    }
    assert_eq!(session.project().unwrap().net_labels().len(), MAX_LABELS);

    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), documents);
    assert_eq!(reopened.net_labels().len(), MAX_LABELS);
    assert_eq!(decode_packed(&encode_packed(project.clone()).unwrap()).unwrap().documents, documents);
    let reason = |count| format!("limit net_labels ({MAX_LABELS}) exceeded: count {count}");
    let mut over = (*project).clone();
    let mut label = over.net_labels()[0].clone();
    label.id = over.allocation_high_water() + 1;
    label.at = Point { x_nm: -20 * GRID_NM, y_nm: 0 };
    Arc::make_mut(&mut over.sheet_mut().net_labels).push(label);
    over.numeric_id_high_water = Some(over.allocation_high_water());
    let oversized = encode_documents(Arc::new(over)).unwrap();
    assert_eq!(decode_documents(&oversized).unwrap_err(), reason(MAX_LABELS + 1));

    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let extra = json!({"name":"EXTRA","style":"local","x_nm":-20 * GRID_NM,"y_nm":0,"expected_revision":revision});
    let refused = session.apply(net_labels::ADD, &extra).unwrap_err();
    assert!(matches!(refused, crate::CommandError::CapExceeded(ref message) if message == &reason(MAX_LABELS + 1)), "{refused}");
    let pasted = paste_column(&mut session, MAX_LABELS / COLUMN, "_extra").unwrap_err();
    assert!(matches!(pasted, crate::CommandError::CapExceeded(ref message) if message.starts_with(&reason(MAX_LABELS + COLUMN))), "{pasted}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), documents);

    session.apply(CREATE_SHEET, &json!({"name":"Second","expected_revision":session.revision()})).unwrap();
    let second = session.project().unwrap().sheets().nth(1).unwrap().target;
    let mut extra = extra;
    extra["sheet"] = Value::String(second.sheet.to_string());
    extra["expected_revision"] = json!(session.revision());
    session.apply(net_labels::ADD, &extra).unwrap();
    let project = session.snapshot().unwrap();
    assert_eq!(project.net_labels().len(), MAX_LABELS);
    assert_eq!(project.for_sheet(second).unwrap().net_labels().len(), 1);
    let documents = encode_documents(project).unwrap();
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
}

/// Pasting onto a second sheet enforces the per-sheet net-label limit even when another sheet is full.
#[test]
fn net_label_paste_enforces_per_sheet_limit_across_sheets() {
    const COLUMN: usize = 64;
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Multi-sheet label paste"})).unwrap();
    for index in 0..COLUMN {
        let params =
            json!({"name":format!("N{index}"),"style":"local","x_nm":0,"y_nm":index as i64 * 2 * GRID_NM,"expected_revision":session.revision()});
        session.apply(net_labels::ADD, &params).unwrap();
    }
    let label_items =
        Selection { net_labels: session.project().unwrap().net_labels().iter().map(|label| label.object_id()).collect(), ..Selection::default() };
    let label_clip = session.execute(clipboard::COPY, &json!({"items":label_items,"expected_revision":session.revision()})).unwrap()["clipboard"]
        .as_str()
        .unwrap()
        .to_owned();
    for column in 1..MAX_LABELS / COLUMN {
        let params = json!({"text":label_clip,"x_nm":column as i64 * 5 * GRID_NM,"y_nm":0,"net_name_suffix":format!("_{column}"),"expected_revision":session.revision()});
        session.apply(clipboard::PASTE, &params).unwrap();
    }
    assert_eq!(session.project().unwrap().net_labels().len(), MAX_LABELS);

    session.apply(CREATE_SHEET, &json!({"name":"Second","expected_revision":session.revision()})).unwrap();
    let second = session.project().unwrap().sheets().nth(1).unwrap().target;
    session
        .apply(
            net_labels::ADD,
            &json!({"sheet":second.sheet.to_string(),"name":"S2_0","style":"local","x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"sheet":second.sheet.to_string(),"definition":"resistor","x_nm":-10 * GRID_NM,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let symbol_id = session.project().unwrap().for_sheet(second).unwrap().symbols()[0].id();
    let symbol_clip = session
        .execute(
            clipboard::COPY,
            &json!({"sheet":second.sheet.to_string(),"items":Selection::one_symbol(symbol_id),"expected_revision":session.revision()}),
        )
        .unwrap()["clipboard"]
        .as_str()
        .unwrap()
        .to_owned();
    // Pasting a 0-label symbol fragment onto Sheet 2 succeeds while Sheet 1 holds MAX_LABELS.
    session
        .apply(
            clipboard::PASTE,
            &json!({"sheet":second.sheet.to_string(),"text":symbol_clip,"x_nm":-20 * GRID_NM,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    assert_eq!(session.project().unwrap().for_sheet(second).unwrap().symbols().len(), 2);

    // Pasting 3 * 64 labels onto Sheet 2 (total 193 <= 256) succeeds while Sheet 1 is full.
    for column in 1..MAX_LABELS / COLUMN {
        session
            .apply(
                clipboard::PASTE,
                &json!({"sheet":second.sheet.to_string(),"text":label_clip,"x_nm":column as i64 * 5 * GRID_NM,"y_nm":0,"net_name_suffix":format!("_s2_{column}"),"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let project = session.snapshot().unwrap();
    assert_eq!(project.net_labels().len(), MAX_LABELS);
    assert_eq!(project.for_sheet(second).unwrap().net_labels().len(), 1 + 3 * COLUMN);

    // A 4th 64-label column on Sheet 2 attempts 257 > 256 and fails atomically.
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let documents = encode_documents(before.clone()).unwrap();
    let refused = session
        .apply(
            clipboard::PASTE,
            &json!({"sheet":second.sheet.to_string(),"text":label_clip,"x_nm":4 * 5 * GRID_NM,"y_nm":0,"net_name_suffix":"_s2_over","expected_revision":revision}),
        )
        .unwrap_err();
    let expected = format!("limit net_labels ({MAX_LABELS}) exceeded: count {}", 1 + 4 * COLUMN);
    assert!(matches!(refused, crate::CommandError::CapExceeded(ref message) if message.starts_with(&expected)), "{refused}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), documents);
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(reopened.net_labels().len(), MAX_LABELS);
    assert_eq!(reopened.for_sheet(second).unwrap().net_labels().len(), 1 + 3 * COLUMN);
}

/// Pasting net labels onto another sheet checks the per-sheet label cap on the addressed sheet,
/// not the sum across sheets. Pasting zero-label items onto a full sheet also succeeds, preview
/// matches apply on both sides of the boundary, and an over-limit paste leaves state unchanged.
#[test]
fn multi_sheet_paste_enforces_net_label_limit_per_sheet() {
    assert_eq!(MAX_LABELS, 256);
    const COLUMN: usize = 64;
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Multi-sheet label paste"})).unwrap();
    let main = session.project().unwrap().sheet_target();
    for index in 0..COLUMN {
        let params = json!({
            "sheet": main.id(),
            "name": format!("N{index}"),
            "style": "local",
            "x_nm": 0,
            "y_nm": index as i64 * 2 * GRID_NM,
            "expected_revision": session.revision(),
        });
        session.apply(net_labels::ADD, &params).unwrap();
    }
    let project = session.project().unwrap();
    let all_column = Selection { net_labels: project.net_labels().iter().map(|label| label.object_id()).collect(), ..Selection::default() };
    let one_label = Selection { net_labels: [project.net_labels()[0].object_id()].into(), ..Selection::default() };
    let text_column =
        session.execute(clipboard::COPY, &json!({"sheet":main.id(),"items":all_column,"expected_revision":session.revision()})).unwrap()["clipboard"]
            .as_str()
            .unwrap()
            .to_owned();
    let text_one =
        session.execute(clipboard::COPY, &json!({"sheet":main.id(),"items":one_label,"expected_revision":session.revision()})).unwrap()["clipboard"]
            .as_str()
            .unwrap()
            .to_owned();
    for column in 1..MAX_LABELS / COLUMN {
        let params = json!({
            "sheet": main.id(),
            "text": text_column,
            "x_nm": column as i64 * 5 * GRID_NM,
            "y_nm": 0,
            "net_name_suffix": format!("_{column}"),
            "expected_revision": session.revision(),
        });
        session.apply(clipboard::PASTE, &params).unwrap();
    }
    assert_eq!(session.project().unwrap().for_sheet(main).unwrap().net_labels().len(), MAX_LABELS);

    session.apply(CREATE_SHEET, &json!({"name":"Second","expected_revision":session.revision()})).unwrap();
    let second = session.project().unwrap().sheets().nth(1).unwrap().target;
    for column in 0..(MAX_LABELS / COLUMN - 1) {
        let params = json!({
            "sheet": second.id(),
            "text": text_column,
            "x_nm": column as i64 * 5 * GRID_NM,
            "y_nm": 0,
            "net_name_suffix": format!("_s2_{column}"),
            "expected_revision": session.revision(),
        });
        session.apply(clipboard::PASTE, &params).unwrap();
    }
    assert_eq!(session.project().unwrap().for_sheet(second).unwrap().net_labels().len(), MAX_LABELS - COLUMN);

    // Preview and apply agree when the final column fills Second to MAX_LABELS (project total 512).
    let before_fill = session.snapshot().unwrap();
    let frag_column = clipboard::Fragment::from_text(&text_column).unwrap();
    let options = clipboard::PasteOptions { net_name_suffix: "_s2_last".to_owned(), ..clipboard::PasteOptions::default() };
    let preview = frag_column.preview(&before_fill.for_sheet(second).unwrap(), session.next_object_id().unwrap(), &options).unwrap();
    let previewed = preview.at(Point { x_nm: 15 * GRID_NM, y_nm: 0 }, 0).unwrap();
    assert_eq!(previewed.for_sheet(second).unwrap().net_labels().len(), MAX_LABELS);

    let params = json!({
        "sheet": second.id(),
        "text": text_column,
        "x_nm": 15 * GRID_NM,
        "y_nm": 0,
        "net_name_suffix": "_s2_last",
        "expected_revision": session.revision(),
    });
    session.apply(clipboard::PASTE, &params).unwrap();
    let full = session.snapshot().unwrap();
    assert_eq!(full.for_sheet(main).unwrap().net_labels().len(), MAX_LABELS);
    assert_eq!(full.for_sheet(second).unwrap().net_labels().len(), MAX_LABELS);
    let documents = encode_documents(full.clone()).unwrap();
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);

    // Undo and redo round-trip the multi-sheet paste cleanly.
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().for_sheet(second).unwrap().net_labels().len(), MAX_LABELS - COLUMN);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.project().unwrap().for_sheet(second).unwrap().net_labels().len(), MAX_LABELS);

    // Pasting a zero-label symbol onto a full 256-label sheet still succeeds when total labels > 256.
    let mut part_source = Session::default();
    part_source.apply("project.new", &json!({"name":"Single resistor"})).unwrap();
    part_source.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":part_source.revision()})).unwrap();
    let resistor_sel = Selection::one_symbol(part_source.project().unwrap().symbols()[0].id());
    let text_resistor =
        part_source.execute(clipboard::COPY, &json!({"items":resistor_sel,"expected_revision":part_source.revision()})).unwrap()["clipboard"]
            .as_str()
            .unwrap()
            .to_owned();
    let frag_resistor = clipboard::Fragment::from_text(&text_resistor).unwrap();
    frag_resistor
        .preview(&session.snapshot().unwrap().for_sheet(second).unwrap(), session.next_object_id().unwrap(), &clipboard::PasteOptions::default())
        .unwrap();
    session
        .apply(
            clipboard::PASTE,
            &json!({"sheet":second.id(),"text":text_resistor,"x_nm":-20 * GRID_NM,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    assert_eq!(session.project().unwrap().for_sheet(second).unwrap().symbols().len(), 1);
    assert_eq!(session.project().unwrap().for_sheet(second).unwrap().net_labels().len(), MAX_LABELS);

    // Adding one more label onto either full sheet is refused by both preview and paste without mutating state.
    let before = session.snapshot().unwrap();
    let revision_before = session.revision();
    let history_before = (session.undo.len(), session.redo.len());
    let frag_one = clipboard::Fragment::from_text(&text_one).unwrap();
    for target in [main, second] {
        let preview_err = frag_one
            .preview(&before.for_sheet(target).unwrap(), session.next_object_id().unwrap(), &clipboard::PasteOptions::default())
            .expect_err("preview over per-sheet limit should fail");
        assert!(
            matches!(preview_err, crate::CommandError::CapExceeded(ref reason) if reason == &format!("limit net_labels ({MAX_LABELS}) exceeded: count 257; paste exceeds the limit of {MAX_LABELS} named labels per sheet: the sheet has {MAX_LABELS} and the paste adds 1")),
            "{preview_err}"
        );
        let paste_err = session
            .apply(
                clipboard::PASTE,
                &json!({"sheet":target.id(),"text":text_one,"x_nm":-20 * GRID_NM,"y_nm":20 * GRID_NM,"expected_revision":revision_before}),
            )
            .unwrap_err();
        assert!(
            matches!(paste_err, crate::CommandError::CapExceeded(ref reason) if reason == &format!("limit net_labels ({MAX_LABELS}) exceeded: count 257; paste exceeds the limit of {MAX_LABELS} named labels per sheet: the sheet has {MAX_LABELS} and the paste adds 1")),
            "{paste_err}"
        );
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision_before);
    assert_eq!((session.undo.len(), session.redo.len()), history_before);

    // A fresh third sheet can still receive pasted labels.
    session.apply(CREATE_SHEET, &json!({"name":"Third","expected_revision":session.revision()})).unwrap();
    let third = session.project().unwrap().sheets().nth(2).unwrap().target;
    session.apply(clipboard::PASTE, &json!({"sheet":third.id(),"text":text_one,"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    assert_eq!(session.project().unwrap().for_sheet(third).unwrap().net_labels().len(), 1);
}

/// `count` well-formed identities with `prefix`, numbered from 1.
fn ids(prefix: &str, count: usize) -> Value {
    json!((1..=count).map(|id| format!("{prefix}{id}")).collect::<Vec<_>>())
}

/// The selection, part and footprint identity lists accept a list at the symbol, wire or label
/// limit and refuse one more entry, and their published schemas state the same bounds.
#[test]
fn identity_lists_accept_the_limits_and_refuse_one_more() {
    let selection =
        |symbols, wires, labels| json!({"symbols":ids("symbol-", symbols),"wires":ids("wire-", wires),"net_labels":ids("net-label-", labels)});
    assert!(Selection::parse(&selection(MAX_SYMBOLS, MAX_WIRES, MAX_LABELS)).is_some());
    assert!(Selection::parse(&selection(MAX_SYMBOLS + 1, 0, 0)).is_none());
    assert!(Selection::parse(&selection(0, MAX_WIRES + 1, 0)).is_none());
    assert!(Selection::parse(&selection(0, 0, MAX_LABELS + 1)).is_none());
    let schema = crate::ParamKind::Selection.schema();
    let bounds = ["symbols", "wires", "net_labels"].map(|key| schema["properties"][key]["maxItems"].as_u64().unwrap() as usize);
    assert_eq!(bounds, [MAX_SYMBOLS, MAX_WIRES, MAX_LABELS]);
    for (kind, prefix, reason) in [
        (crate::ParamKind::PartIds, "component-", "must contain unique component IDs within the symbol limit"),
        (crate::ParamKind::FootprintIds, "footprint-", "must contain unique placed footprint IDs within the symbol limit"),
    ] {
        assert_eq!(kind.validate(&ids(prefix, MAX_SYMBOLS)), Ok(()));
        assert_eq!(kind.validate(&ids(prefix, MAX_SYMBOLS + 1)), Err(reason));
        assert_eq!(kind.schema()["maxItems"].as_u64(), Some(MAX_SYMBOLS as u64));
    }
}
