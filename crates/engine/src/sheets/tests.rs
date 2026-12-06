use super::*;
use crate::persistence::{DocumentsEncoder, decode_documents, decode_packed, encode, encode_documents, encode_packed};

/// Issue commands at the current revision, retaining their ordinary strict validation.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply_fixture(command, &params).unwrap();
}

/// Geometry, references and history remain independent of whichever projection a reader holds.
#[test]
fn sheets_are_explicit_isolated_and_share_one_undo_history() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let first = s.snapshot().unwrap();
    apply(&mut s, CREATE_SHEET, json!({"name":"Power"}));
    let power = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, PLACE_RESISTOR, json!({"sheet":power.id(),"x_nm":0,"y_nm":0}));
    let project = s.project().unwrap();
    let power_view = project.for_sheet(power).unwrap();
    assert_eq!(project.symbols().len(), 1);
    assert_eq!(power_view.symbols().len(), 1);
    assert_eq!(project.reference(&project.symbols()[0]), "R1");
    assert_eq!(power_view.reference(&power_view.symbols()[0]), "R2");
    assert_eq!(project.connectivity().unconnected.len(), 2);
    assert_eq!(power_view.connectivity().unconnected.len(), 2);
    let before = s.snapshot().unwrap();
    for params in [json!({"x_nm":0,"y_nm":0}), json!({"sheet":uuid::Uuid::nil(),"x_nm":0,"y_nm":0})] {
        let mut params = params;
        params["expected_revision"] = json!(s.revision());
        assert!(s.apply(PLACE_RESISTOR, &params).is_err());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    // Even a globally valid object address cannot escape the explicitly chosen sheet.
    let symbol = first.symbols()[0].id();
    let revision = s.revision();
    assert!(s.apply(MOVE_SYMBOL, &json!({"sheet":power.id(),"symbol":symbol,"x_nm":100,"y_nm":0,"expected_revision":revision})).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(s.project().unwrap().for_sheet(power).unwrap().symbols().is_empty());
    s.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&first, &s.snapshot().unwrap());
    assert!(s.project().unwrap().for_sheet(main).is_some());
    s.apply("edit.redo", &Value::Null).unwrap();
    s.apply("edit.redo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Names, whole-sheet deletion and board associations are one revision-checked transaction.
#[test]
fn sheet_lifecycle_is_atomic_and_undo_restores_placements_and_footprints() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    let main = s.project().unwrap().sheet_target();
    let revision = s.revision();
    assert!(s.apply(DELETE_SHEET, &json!({"sheet":main.id(),"expected_revision":revision})).is_err());
    apply(&mut s, CREATE_SHEET, json!({"name":"Power"}));
    let target = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, PLACE_RESISTOR, json!({"sheet":target.id(),"x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().for_sheet(target).unwrap().symbols()[0].id();
    apply(
        &mut s,
        PLACE_FOOTPRINT,
        json!({"sheet":target.id(),"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":0,"y_nm":0}),
    );
    apply(&mut s, RENAME_SHEET, json!({"sheet":target.id(),"name":"Supply"}));
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    apply(&mut s, RENAME_SHEET, json!({"sheet":target.id(),"name":"Supply"}));
    assert_eq!(s.revision(), revision);
    for (command, params) in [
        (CREATE_SHEET, json!({"name":"sUPPLY"})),
        (RENAME_SHEET, json!({"sheet":target.id(),"name":"Main"})),
        (RENAME_SHEET, json!({"sheet":target.id(),"name":"\n"})),
    ] {
        let mut params = params;
        params["expected_revision"] = json!(s.revision());
        assert!(s.apply(command, &params).is_err());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    apply(&mut s, DELETE_SHEET, json!({"sheet":target.id()}));
    assert!(s.project().unwrap().for_sheet(target).is_none());
    assert_eq!(s.project().unwrap().components().count(), 0);
    assert_eq!(s.project().unwrap().boards().next().unwrap().footprints().count(), 0);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let revision = s.revision();
    assert!(s.apply(DELETE_SHEET, &json!({"sheet":target.id(),"expected_revision":revision-1})).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Split and packed codecs preserve document identities, order and isolated wire ownership;
/// incremental encoding agrees at every batch size and moving a part changes only its sheet.
#[test]
fn multi_sheet_storage_is_lossless_local_and_rejects_cross_sheet_links() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true,})).unwrap();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut s, CREATE_SHEET, json!({"name":"Power"}));
    let power = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, PLACE_RESISTOR, json!({"sheet":power.id(),"x_nm":0,"y_nm":0}));
    let power_symbol = s.project().unwrap().for_sheet(power).unwrap().symbols()[0].id();
    apply(&mut s, DRAW_WIRE, json!({"sheet":power.id(),"from":{"symbol":power_symbol,"terminal":"1"},"to":{"x_nm":-20_000_000,"y_nm":0},"bends":[]}));
    let snapshot = s.snapshot().unwrap();
    let documents = encode_documents(snapshot.clone()).unwrap();
    assert!(encode(snapshot.clone()).is_err());
    let restored = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(restored.clone()).unwrap(), documents);
    assert_eq!(restored.for_sheet(power).unwrap().wires().len(), 1);
    assert!(restored.for_sheet(main).unwrap().wires().is_empty());
    let packed = encode_packed(snapshot.clone()).unwrap();
    assert_eq!(encode_documents(decode_packed(&packed).unwrap().project).unwrap(), documents);
    for batch in [1, 2, 17, 256] {
        let mut encoder = DocumentsEncoder::new(snapshot.clone());
        loop {
            if let Some(encoded) = encoder.step(batch).unwrap() {
                assert_eq!(encoded, documents);
                break;
            }
        }
    }
    // A projection cannot accidentally produce a partial save.
    assert_eq!(encode_documents(Arc::new(snapshot.for_sheet(power).unwrap())).unwrap(), documents);
    apply(&mut s, MOVE_SYMBOL, json!({"sheet":power.id(),"symbol":power_symbol,"x_nm":0,"y_nm":1_000_000}));
    let moved = encode_documents(s.snapshot().unwrap()).unwrap();
    let changed: Vec<_> = documents.keys().filter(|path| documents.get(*path) != moved.get(*path)).collect();
    assert_eq!(changed, vec![&format!("sheets/{}.json", power.id())]);
    let path = format!("sheets/{}.json", power.id());
    let mut forged = documents.clone();
    let mut doc: Value = serde_json::from_slice(&forged[&path]).unwrap();
    doc["wires"][0]["from"] = json!({"symbol":snapshot.symbols()[0].ordinal,"pin":"1"});
    forged.insert(path, serde_json::to_vec(&doc).unwrap());
    assert!(decode_documents(&forged).is_err());
    let mut adopted = Session::default();
    adopted.open_snapshot(restored);
    assert!(adopted.revision() > snapshot.highest_id());
}

/// A last-sheet match must visit only a logarithmic number of units per sheet, even at
/// both project limits. Decoys share the same symbol definition but never the same placement ID.
#[test]
fn late_sheet_reveal_search_is_bounded_by_selected_units() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    apply(&mut session, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let mut project = session.project().unwrap().clone();
    let template = project.symbols()[0].clone();
    // Populate only the sorted immutable geometry consulted by this lookup. Do not build
    // thousands of edit-history entries just to test the number of ID comparisons.
    let per_sheet = MAX_SYMBOLS / MAX_SHEETS;
    let sheets = Arc::make_mut(&mut project.sheets);
    for index in 1..MAX_SHEETS {
        sheets.push(SchematicSheet::empty(uuid::Uuid::from_u128(index as u128), format!("Sheet {index}")));
    }
    for (index, sheet) in sheets.iter_mut().enumerate() {
        sheet.symbols =
            Arc::new((1..=per_sheet).map(|offset| SymbolPlacement { ordinal: (index * per_sheet + offset) as u64, ..template.clone() }).collect());
    }
    let last = project.sheets().last().unwrap().target;
    let selection = Selection::one_symbol(format!("symbol-{MAX_SYMBOLS}"));
    let mut comparisons = 0;
    let found = project.first_sheet_for_symbols_by(&selection, |unit| {
        comparisons += 1;
        unit.ordinal
    });
    assert_eq!(found, Some(last));
    assert_eq!(project.first_sheet_for_symbols(&selection), Some(last));
    assert!(comparisons > 0 && comparisons <= MAX_SHEETS * (per_sheet.ilog2() as usize + 2), "{comparisons} unit comparisons");
}

/// Ambiguous targets are documented in the MCP schema; UUID/null and unknown inputs stay strict.
#[test]
fn every_schematic_command_discovers_its_sheet_parameter() {
    for command in CATALOG.iter().filter(|c| scoped_command(c.id)) {
        assert_eq!(command.to_json()["params"]["properties"]["sheet"]["format"], "uuid");
    }
}

/// Without `sheet`, connecting pins in a multi-sheet project targets the sheet holding both
/// symbols; terminals on different sheets are refused without a change, an explicit sheet still
/// works, and other sheet-scoped commands still require `sheet`.
#[test]
fn connect_pins_infers_the_sheet_holding_both_symbols() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut s, CREATE_SHEET, json!({"name":"Power"}));
    let power = s.project().unwrap().sheets().nth(1).unwrap().target;
    for (x, y) in [(0, 0), (20_000_000, 0), (0, 40_000_000), (20_000_000, 40_000_000)] {
        apply(&mut s, PLACE_RESISTOR, json!({"sheet":power.id(),"x_nm":x,"y_nm":y}));
    }
    let on_main = s.project().unwrap().for_sheet(main).unwrap().symbols()[0].id();
    let on_power: Vec<_> = s.project().unwrap().for_sheet(power).unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let pins = |from: &str, to: &str| json!({"from":{"symbol":from,"terminal":"2"},"to":{"symbol":to,"terminal":"1"}});

    apply(&mut s, CONNECT_PINS, pins(&on_power[0], &on_power[1]));
    let project = s.project().unwrap();
    assert_eq!(project.for_sheet(power).unwrap().wires().len(), 1);
    assert!(project.for_sheet(main).unwrap().wires().is_empty());

    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let mut refused = |params: Value| {
        let mut params = params;
        params["expected_revision"] = json!(revision);
        let error = s.apply(CONNECT_PINS, &params).unwrap_err();
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        match error {
            CommandError::InvalidParams(message) => message,
            other => panic!("expected invalid_params, got {other:?}"),
        }
    };
    let message = refused(pins(&on_main, &on_power[2]));
    assert!(message.contains(&on_main) && message.contains(&on_power[2]) && message.contains("Main") && message.contains("Power"), "{message}");
    let message = refused(pins(&on_power[2], "symbol-999999"));
    assert!(message.contains("symbol-999999") && message.contains("not on any sheet"), "{message}");
    // An explicit sheet is still authoritative, so it cannot reach the other sheet's symbol.
    let mut mismatched = pins(&on_main, &on_power[2]);
    mismatched["sheet"] = json!(power.id());
    refused(mismatched);

    let mut explicit = pins(&on_power[2], &on_power[3]);
    explicit["sheet"] = json!(power.id());
    apply(&mut s, CONNECT_PINS, explicit);
    assert_eq!(s.project().unwrap().for_sheet(power).unwrap().wires().len(), 2);

    // The inference is specific to this command.
    let revision = s.revision();
    let moved = s.apply(MOVE_SYMBOL, &json!({"symbol":on_power[0],"x_nm":0,"y_nm":1_000_000,"expected_revision":revision}));
    assert!(matches!(moved, Err(CommandError::InvalidParams(message)) if message == "sheet is required when a project has multiple sheets"));
}

/// A symbol found on more than one sheet leaves an omitted sheet ambiguous; the existing
/// refusal is kept rather than picking one of them.
#[test]
fn inferred_connection_sheet_refuses_a_symbol_on_several_sheets() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    let mut project = s.project().unwrap().clone();
    let symbols = Arc::clone(&project.sheets[0].symbols);
    let ends = json!({"from":{"symbol":symbols[0].id(),"terminal":"2"},"to":{"symbol":symbols[1].id(),"terminal":"1"}});
    let mut copy = SchematicSheet::empty(uuid::Uuid::from_u128(7), "Copy".into());
    copy.symbols = symbols;
    Arc::make_mut(&mut project.sheets).push(copy);
    let error = project.sheet_for_terminals(&ends, ["from", "to"]).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(message) if message == "sheet is required when a project has multiple sheets"));
}
