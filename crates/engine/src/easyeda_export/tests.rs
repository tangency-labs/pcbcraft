#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{Session, schematic::GRID_NM};
use serde_json::{Value, json};

/// Apply a command with the current revision, as the command contract requires.
fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// A one-sheet A4 project with two resistors, one wire between them and one label of each style.
fn fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let id = session.project().unwrap().sheet_target().id();
    apply(&mut session, crate::sheets::page::SET_PAGE, json!({"sheet":id,"paper":"a4","orientation":"landscape","at":{"x_nm":0,"y_nm":0}}));
    for x in [20, 40] {
        apply(&mut session, crate::PLACE_SYMBOL, json!({"sheet":id,"definition":"resistor","x_nm":x*GRID_NM,"y_nm":20*GRID_NM}));
    }
    let view = session.project().unwrap();
    let (a, b) = (view.symbols()[0].id(), view.symbols()[1].id());
    apply(&mut session, crate::DRAW_WIRE, json!({"sheet":id,"from":{"symbol":a,"terminal":"2"},"to":{"symbol":b,"terminal":"1"},"bends":[]}));
    for (name, style) in [("CLOCK_IN", "local"), ("POWER_OUT", "global")] {
        apply(&mut session, crate::net_labels::ADD, json!({"sheet":id,"name":name,"style":style,"x_nm":10*GRID_NM,"y_nm":20*GRID_NM}));
    }
    session
}

/// Read the exported text back with the independent reader.
fn read(exported: &Exported) -> pcbcraft_easyeda::Project {
    pcbcraft_easyeda::read_epru(&exported.epru).unwrap()
}

fn count(doc: &pcbcraft_easyeda::Document, kind: &str) -> usize {
    doc.rows.iter().filter(|row| row.kind == kind).count()
}

/// The reader accepts every row, and the documents, components, wires and labels match the sheet.
#[test]
fn exports_documents_components_wires_and_labels() {
    let session = fixture();
    let project = session.project().unwrap();
    let exported = export_schematic(project, "Demo").unwrap();
    let doc = read(&exported);
    let of = |kind: &str| doc.documents.iter().filter(|d| d.doc_type == kind).collect::<Vec<_>>();
    assert_eq!(of("SCH").len(), 1);
    let [page] = of("SCH_PAGE")[..] else { panic!("one page") };
    assert_eq!(count(page, "WIRE"), 1);
    assert_eq!(count(page, "LINE"), 1);
    // Two resistors and two labels.
    assert_eq!(count(page, "COMPONENT"), 4);
    // Both resistors share one symbol document; the labels share the net-port symbol.
    assert_eq!(of("SYMBOL").len(), 2);
    assert_eq!(of("DEVICE").len(), 2);
    let names: Vec<_> =
        page.rows.iter().filter(|r| r.kind == "ATTR" && r.body["key"] == "Global Net Name").map(|r| r.body["value"].as_str().unwrap()).collect();
    assert_eq!(names, ["CLOCK_IN", "POWER_OUT"]);
    // Page coordinates run from the bottom-left corner: nothing lies below it or right of the page.
    for row in page.rows.iter().filter(|r| r.kind == "COMPONENT") {
        assert!(row.body["y"].as_f64().unwrap() <= 0.0 && row.body["x"].as_f64().unwrap() >= 0.0);
    }
    assert!(exported.report.notes().any(|(note, _)| note.contains("frame")));
}

/// Placing the same pose twice must not duplicate its symbol document, and a pin keeps its
/// connection point: the wire ends sit on the exported pin positions.
#[test]
fn wire_ends_coincide_with_component_pins() {
    let session = fixture();
    let project = session.project().unwrap();
    let doc = read(&export_schematic(project, "Demo").unwrap());
    let page = doc.documents.iter().find(|d| d.doc_type == "SCH_PAGE").unwrap();
    let line = page.rows.iter().find(|r| r.kind == "LINE").unwrap();
    let ends = [
        (line.body["startX"].as_f64().unwrap(), line.body["startY"].as_f64().unwrap()),
        (line.body["endX"].as_f64().unwrap(), line.body["endY"].as_f64().unwrap()),
    ];
    let symbol = doc
        .documents
        .iter()
        .find(|d| d.doc_type == "SYMBOL" && d.rows.iter().any(|r| r.kind == "PIN" && r.body["length"].as_f64().unwrap() >= 0.0))
        .unwrap();
    let pins: Vec<(f64, f64)> =
        symbol.rows.iter().filter(|r| r.kind == "PIN").map(|r| (r.body["x"].as_f64().unwrap(), r.body["y"].as_f64().unwrap())).collect();
    let components: Vec<(f64, f64)> = page
        .rows
        .iter()
        .filter(|r| r.kind == "COMPONENT" && r.body["partId"].as_str().unwrap().starts_with(|c: char| c != 'N'))
        .map(|r| (r.body["x"].as_f64().unwrap(), r.body["y"].as_f64().unwrap()))
        .collect();
    let absolute: Vec<(f64, f64)> = components.iter().flat_map(|c| pins.iter().map(move |p| (c.0 + p.0, c.1 + p.1))).collect();
    for end in ends {
        assert!(
            absolute.iter().any(|p| (p.0 - end.0).abs() < 0.01 && (p.1 - end.1).abs() < 0.01),
            "wire end {end:?} is not on a pin in {absolute:?}"
        );
    }
}

/// The export is deterministic and the archive reads back through the importer's reader.
#[test]
fn export_is_deterministic_and_archives_round_trip() {
    let session = fixture();
    let project = session.project().unwrap();
    let first = export_schematic(project, "Demo").unwrap();
    assert_eq!(first, export_schematic(project, "Demo").unwrap());
    let bytes = archive("Demo", &first.epru).unwrap();
    let back = pcbcraft_easyeda::read_epro2(&bytes).unwrap();
    assert_eq!(back.info.title, "Demo");
    assert_eq!(back.documents.len(), read(&first).documents.len());
}

/// A sheet that holds a child sheet symbol is refused with its name and nothing is produced.
#[test]
fn hierarchy_is_refused() {
    let mut session = fixture();
    let main = session.project().unwrap().sheet_target();
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Child"}));
    let child = session.project().unwrap().sheets().last().unwrap().target;
    apply(&mut session, crate::hierarchy::PLACE_SHEET, json!({"sheet":main.id(),"child":child.id(),"x_nm":60*GRID_NM,"y_nm":20*GRID_NM}));
    let project = session.project().unwrap();
    let error = export_schematic(project, "Demo").unwrap_err();
    assert!(matches!(&error, ExportError::Refused(reasons) if reasons.iter().any(|r| r.contains("hierarchical"))), "{error}");
}

/// Pin rotation follows the observed convention: a pin whose body lies below its end turns 270.
#[test]
fn pin_rotation_matches_the_observed_convention() {
    assert_eq!(pin_rotation(PinOrientation::Right, 0, false), 0);
    assert_eq!(pin_rotation(PinOrientation::Left, 0, false), 180);
    assert_eq!(pin_rotation(PinOrientation::Down, 0, false), 270);
    assert_eq!(pin_rotation(PinOrientation::Up, 0, false), 90);
    // A quarter turn counterclockwise takes "toward the body is right" to "up".
    assert_eq!(pin_rotation(PinOrientation::Right, 1, false), 90);
    assert_eq!(pin_rotation(PinOrientation::Right, 0, true), 180);
}

/// Names of every `Global Net Name` attribute on the first page.
fn net_port_names(exported: &Exported) -> Vec<String> {
    let doc = read(exported);
    let page = doc.documents.iter().find(|d| d.doc_type == "SCH_PAGE").unwrap();
    page.rows
        .iter()
        .filter(|r| r.kind == "ATTR" && r.body["key"] == "Global Net Name")
        .map(|r| r.body["value"].as_str().unwrap().to_owned())
        .collect()
}

/// A power symbol joins its net by name, so it gets a net port with the power net's name.
#[test]
fn power_symbols_export_a_named_net_port_at_their_terminal() {
    let mut session = fixture();
    let library = session.libraries().latest_symbol("power", "gnd").unwrap();
    let params = json!({"library":"power","definition":"gnd","definition_revision":library.revision(),"definition_digest":crate::library::sources::symbol_digest(&library).unwrap(),
        "value":"GND","x_nm":60*GRID_NM,"y_nm":20*GRID_NM});
    apply(&mut session, crate::PLACE_SYMBOL, params);
    let project = session.project().unwrap();
    let exported = export_schematic(project, "Demo").unwrap();
    assert!(net_port_names(&exported).iter().any(|name| name == "GND"));
    assert!(exported.report.notes().any(|(note, _)| note.contains("power symbols")));
}

/// A local label name reused on another sheet is refused, because net ports join across sheets.
#[test]
fn local_label_names_shared_between_sheets_are_refused() {
    let mut session = fixture();
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second = session.project().unwrap().sheets().last().unwrap().target;
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":second.id(),"name":"CLOCK_IN","style":"local","x_nm":0,"y_nm":0}));
    let project = session.project().unwrap();
    let error = export_schematic(project, "Demo").unwrap_err();
    assert!(matches!(&error, ExportError::Refused(reasons) if reasons.iter().any(|r| r.contains("local label `CLOCK_IN`"))), "{error}");
    // The same name as a global label on both sheets is one project-wide net and exports.
    let mut ok = fixture();
    apply(&mut ok, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second = ok.project().unwrap().sheets().last().unwrap().target;
    apply(&mut ok, crate::net_labels::ADD, json!({"sheet":second.id(),"name":"POWER_OUT","style":"global","x_nm":0,"y_nm":0}));
    assert!(export_schematic(ok.project().unwrap(), "Demo").is_ok());
}

/// Rows stop growing once the size cap is reached instead of building the whole export first.
#[test]
fn rows_stop_at_the_size_cap() {
    let mut rows = Rows { text: "x".repeat(MAX_EXPORT_BYTES), ticket: 0, full: false };
    rows.row("ATTR", "a", json!({}));
    assert!(rows.full);
    let length = rows.text.len();
    rows.row("ATTR", "b", json!({}));
    rows.head("SYMBOL", "c");
    assert_eq!(rows.text.len(), length);
}

/// A bus-style label has no electrical contact in the native schematic, so exporting it as an
/// ordinary net port would add one: the export refuses it.
#[test]
fn refuses_bus_style_net_labels() {
    let mut session = fixture();
    let id = session.project().unwrap().sheet_target().id();
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":id,"name":"D[0..3]","style":"bus","x_nm":30*GRID_NM,"y_nm":30*GRID_NM}));
    let project = session.project().unwrap();
    let ExportError::Refused(reasons) = export_schematic(project, "Demo").unwrap_err() else { panic!("refused") };
    assert!(reasons.iter().any(|reason| reason.contains("bus labels")), "{reasons:?}");
}

/// Draw a wire between two anchors on a fresh project and return the session and the first wire's
/// `to` endpoint, so a test can reuse it.
fn two_free_wires(reuse_end: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let id = session.project().unwrap().sheet_target().id();
    apply(&mut session, crate::sheets::page::SET_PAGE, json!({"sheet":id,"paper":"a4","orientation":"landscape","at":{"x_nm":0,"y_nm":0}}));
    let point = |x: i64, y: i64| json!({"x_nm":x * GRID_NM,"y_nm":y * GRID_NM});
    let first = session
        .execute(crate::DRAW_WIRE, &json!({"sheet":id,"from":point(10, 10),"to":point(20, 10),"bends":[],"expected_revision":session.revision()}))
        .unwrap();
    let start = if reuse_end { first["project"]["schematic"]["wires"][0]["to"].clone() } else { point(20, 10) };
    session
        .execute(crate::DRAW_WIRE, &json!({"sheet":id,"from":start,"to":point(20, 20),"bends":[],"expected_revision":session.revision()}))
        .unwrap();
    session
}

/// Two free endpoints that merely coincide are refused, since the file cannot tell them from a join.
#[test]
fn coincident_unjoined_wire_endpoints_are_refused() {
    let session = two_free_wires(false);
    let error = export_schematic(session.project().unwrap(), "Demo").unwrap_err();
    assert!(matches!(&error, ExportError::Refused(reasons) if reasons.iter().any(|r| r.contains("coincide"))), "{error}");
}

/// Branches that explicitly share an endpoint still export.
#[test]
fn explicitly_joined_wire_endpoints_export() {
    let session = two_free_wires(true);
    export_schematic(session.project().unwrap(), "Demo").unwrap();
}

/// Two free endpoints 200 nm apart, which round to one exported position only after the page
/// origin is subtracted, are refused although their absolute rounding differs.
#[test]
fn endpoints_that_coincide_after_the_page_origin_are_refused() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let id = session.project().unwrap().sheet_target().id();
    apply(&mut session, crate::sheets::page::SET_PAGE, json!({"sheet":id,"paper":"a4","orientation":"landscape","at":{"x_nm":0,"y_nm":0}}));
    let oy = session.project().unwrap().page().unwrap().corners()[1].y_nm;
    let y0 = (0..2540).find(|y| unit_steps(*y) != unit_steps(*y + 200) && unit_steps(*y - oy) == unit_steps(*y + 200 - oy)).unwrap();
    let point = |x: i64, y: i64| json!({"x_nm":x * GRID_NM,"y_nm":y});
    for (from, to) in [(point(10, y0), point(20, y0)), (point(20, y0 + 200), point(20, y0 + 20 * GRID_NM))] {
        session.execute(crate::DRAW_WIRE, &json!({"sheet":id,"from":from,"to":to,"bends":[],"expected_revision":session.revision()})).unwrap();
    }
    let error = export_schematic(session.project().unwrap(), "Demo").unwrap_err();
    assert!(matches!(&error, ExportError::Refused(reasons) if reasons.iter().any(|r| r.contains("coincide"))), "{error}");
}

/// Place two resistors so that pin 2 of the first lies on pin 1 of the second.
fn touching_resistors(wire_them: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let id = session.project().unwrap().sheet_target().id();
    apply(&mut session, crate::sheets::page::SET_PAGE, json!({"sheet":id,"paper":"a4","orientation":"landscape","at":{"x_nm":0,"y_nm":0}}));
    apply(&mut session, crate::PLACE_SYMBOL, json!({"sheet":id,"definition":"resistor","x_nm":20*GRID_NM,"y_nm":20*GRID_NM}));
    let shift = {
        let view = session.project().unwrap();
        let a = &view.symbols()[0];
        let (p, q) = (a.pins()[0], a.pins()[1]);
        (q.x_nm - p.x_nm, q.y_nm - p.y_nm)
    };
    apply(&mut session, crate::PLACE_SYMBOL, json!({"sheet":id,"definition":"resistor","x_nm":20*GRID_NM+shift.0,"y_nm":20*GRID_NM+shift.1}));
    if wire_them {
        let at = session.project().unwrap().symbols()[0].pins()[1];
        apply(&mut session, crate::net_labels::ADD, json!({"sheet":id,"name":"JOIN","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    session
}

/// Touching pins join when a symbol is placed, so the fixture is joined whether or not a label was added.
#[test]
fn coincident_pins_joined_by_placement_export() {
    let session = touching_resistors(false);
    export_schematic(session.project().unwrap(), "Demo").expect("pins that touch are joined natively");
}

/// Coincident pins that one net label already joins stay exportable.
#[test]
fn coincident_pins_on_one_net_export() {
    let session = touching_resistors(true);
    export_schematic(session.project().unwrap(), "Demo").unwrap();
}

/// Passive pins are written as `Undefined`, which the export reports.
#[test]
fn lossy_pin_types_are_reported() {
    let note = |exported: &Exported| exported.report.notes().any(|(note, _)| note.contains("pin electrical types"));
    let session = fixture();
    assert!(note(&export_schematic(session.project().unwrap(), "Demo").unwrap()), "passive pins write as Undefined");
}

/// The refusal reasons of exporting `session`.
fn reasons(session: &Session) -> Vec<String> {
    let ExportError::Refused(reasons) = export_schematic(session.project().unwrap(), "Demo").unwrap_err() else { panic!("refused") };
    reasons
}

/// A net label in the middle of a wire would be lost on import, so the export produces nothing.
#[test]
fn a_label_inside_a_wire_segment_is_refused() {
    let mut session = two_free_wires(true);
    let id = session.project().unwrap().sheet_target().id();
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":id,"name":"MID","style":"global","x_nm":15*GRID_NM,"y_nm":10*GRID_NM}));
    assert!(reasons(&session).iter().any(|reason| reason.contains("inside a wire segment")), "{:?}", reasons(&session));
}

/// A label just off a wire's end that rounds onto it would gain a connection, so it is refused.
#[test]
fn a_label_that_rounds_onto_a_wire_is_refused() {
    let mut session = two_free_wires(true);
    let project = session.project().unwrap();
    let (id, left) = (project.sheet_target().id(), project.page().unwrap().corners()[0].x_nm);
    let end = 10 * GRID_NM;
    let near = (1..2540).map(|step| end - step).find(|x| unit_steps(*x - left) == unit_steps(end - left)).unwrap();
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":id,"name":"NEAR","style":"global","x_nm":near,"y_nm":end}));
    assert!(reasons(&session).iter().any(|reason| reason.contains("touch a wire it is not on")), "{:?}", reasons(&session));
}

/// A wire ending in the middle of another is a separate net natively, but the import would join
/// them, so it is refused.
#[test]
fn a_wire_ending_inside_another_net_is_refused() {
    let mut session = two_free_wires(true);
    let id = session.project().unwrap().sheet_target().id();
    let point = |x: i64, y: i64| json!({"x_nm":x * GRID_NM,"y_nm":y * GRID_NM});
    apply(&mut session, crate::DRAW_WIRE, json!({"sheet":id,"from":point(15, 10),"to":point(15, 30),"bends":[]}));
    assert!(reasons(&session).iter().any(|reason| reason.contains("import would join them")), "{:?}", reasons(&session));
}

/// A label exactly on a wire end stays exportable when another point of that wire rounds to the
/// same position.
#[test]
fn a_label_on_a_wire_end_with_a_close_bend_is_exported() {
    let mut session = two_free_wires(true);
    let id = session.project().unwrap().sheet_target().id();
    let (x, y) = (10 * GRID_NM, 30 * GRID_NM);
    apply(
        &mut session,
        crate::DRAW_WIRE,
        json!({"sheet":id,"from":{"x_nm":x,"y_nm":y},"to":{"x_nm":x + 1000,"y_nm":y + GRID_NM},"bends":[{"x_nm":x + 1000,"y_nm":y}]}),
    );
    apply(&mut session, crate::net_labels::ADD, json!({"sheet":id,"name":"N","style":"local","x_nm":x,"y_nm":y}));
    export_schematic(session.project().unwrap(), "Demo").unwrap();
}

/// A same-net wire ending inside another connects a shared terminal, so it is not reported split.
#[test]
fn a_shared_terminal_joined_by_a_tee_is_exported() {
    let mut session = amplifier_with_supply_labels(0);
    let id = session.project().unwrap().sheet_target().id();
    let symbols = session.project().unwrap().symbols();
    let terminals: Vec<_> = symbols
        .iter()
        .map(|symbol| (symbol.pins()[symbol.unit_definition().pin_index("3").unwrap()], format!("symbol-{}", symbol.ordinal)))
        .collect();
    let [(a, a_symbol), (b, b_symbol)] = [terminals[0].clone(), terminals[1].clone()];
    let up = a.y_nm.min(b.y_nm) - 8 * GRID_NM;
    let right = a.x_nm.max(b.x_nm) + 8 * GRID_NM;
    let pin = |symbol: &str| json!({"symbol":symbol,"terminal":"3"});
    let point = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    apply(&mut session, crate::DRAW_WIRE, json!({"sheet":id,"from":pin(&a_symbol),"to":point(right, up),"bends":[point(a.x_nm, up)]}));
    apply(
        &mut session,
        crate::DRAW_WIRE,
        json!({"sheet":id,"from":pin(&b_symbol),"to":point(a.x_nm + 4 * GRID_NM, up),"bends":[point(a.x_nm + 4 * GRID_NM, b.y_nm)]}),
    );
    assert_pin_three_on_one_net(&session);
}

/// The two-unit amplifier, whose supply pins 3 and 4 are on both units, with a global label of the
/// same name on pin 3 of the first `labeled` units.
fn amplifier_with_supply_labels(labeled: usize) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session
        .execute(
            crate::library::sources::LOAD,
            &json!({"source":"native-units","documents":{
                "library.json":include_str!("../../../../examples/native-parts/library.json"),
                "symbols/dual-amplifier.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
                "parts/dual-amplifier.json":include_str!("../../../../examples/native-parts/parts/dual-amplifier.json"),
                "footprints/illustrative-six-pad.json":include_str!("../../../../examples/native-parts/footprints/illustrative-six-pad.json")
            }}),
        )
        .unwrap();
    let reference = crate::library::parts::Reference { library: "parts-demo".into(), id: "dual-amplifier".into(), revision: 1 };
    let digest = crate::library::sources::part_digest(session.libraries().resolve_part(&reference).unwrap());
    let id = session.project().unwrap().sheet_target().id();
    apply(
        &mut session,
        crate::part_instances::PLACE_PART,
        json!({"sheet":id,"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"units":"all","x_nm":0,"y_nm":0}),
    );
    let supply: Vec<Point> =
        session.project().unwrap().symbols().iter().map(|symbol| symbol.pins()[symbol.unit_definition().pin_index("3").unwrap()]).collect();
    for at in supply.into_iter().take(labeled) {
        apply(&mut session, crate::net_labels::ADD, json!({"sheet":id,"name":"VPLUS","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    session
}

/// Export and reimport `session`, asserting that both units' pin 3 stay on one net.
fn assert_pin_three_on_one_net(session: &Session) {
    let exported = export_schematic(session.project().unwrap(), "Demo").unwrap();
    let imported = crate::easyeda_import::import_standalone("Demo", &exported.epru).unwrap().project;
    let connectivity = imported.connectivity();
    let nets: Vec<_> = imported
        .symbols()
        .iter()
        .filter_map(|symbol| crate::schematic::Terminal::from_number(symbol.ordinal, symbol.unit_definition(), "3"))
        .map(|terminal| connectivity.net_index_for(terminal))
        .collect();
    assert_eq!(nets.len(), 2);
    assert!(nets[0].is_some() && nets[0] == nets[1], "{nets:?}");
}

/// A supply net on one unit only would not reach the other unit's pin after import, so it is
/// refused; labeled on both units, or on neither, it exports.
#[test]
fn a_shared_terminal_that_would_split_is_refused() {
    let split = reasons(&amplifier_with_supply_labels(1));
    assert!(split.iter().any(|reason| reason.contains("pin 3 is shared")), "{split:?}");
    for labeled in [0, 2] {
        export_schematic(amplifier_with_supply_labels(labeled).project().unwrap(), "Demo").unwrap();
    }
    // Reimported, both units' supply pins are still on the one named net.
    assert_pin_three_on_one_net(&amplifier_with_supply_labels(2));
}

/// The command returns the exported database without editing the project, and its file imports
/// again through `project.import_easyeda_board`, both as `text` and as a base64 `.epro2`.
#[test]
fn the_export_command_round_trips_through_both_import_inputs() {
    let mut session = crate::Session::default();
    session.apply("project.new", &serde_json::json!({"name": "Round"})).unwrap();
    let revision = session.revision();
    let reply = session.execute(EXPORT_SCHEMATIC, &serde_json::json!({})).unwrap();
    assert_eq!(session.revision(), revision);
    let file = &reply["easyeda_pro_schematic"]["files"][0];
    assert_eq!(file["name"], "Round-Schematic.epru");
    let text = file["contents"].as_str().unwrap();

    let packed = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, archive("Round", text).unwrap());
    for params in [serde_json::json!({"text": text}), serde_json::json!({"archive": packed})] {
        let mut imported = crate::Session::default();
        imported.apply(crate::easyeda_import::IMPORT, &params).unwrap();
    }
    for params in [serde_json::json!({}), serde_json::json!({"text": text, "archive": packed}), serde_json::json!({"archive": "!"})] {
        assert!(crate::Session::default().apply(crate::easyeda_import::IMPORT, &params).is_err(), "{params}");
    }
}

/// A part kept off the BOM or the board says so in the file, and a do-not-populate mark is reported.
#[test]
fn part_attributes_are_written_or_reported() {
    let mut session = fixture();
    let id = session.project().unwrap().symbols()[0].id();
    let written = |session: &Session, key: &str, value: &str| {
        let exported = export_schematic(session.project().unwrap(), "Demo").unwrap();
        let rows = read(&exported).documents.into_iter().flat_map(|doc| doc.rows);
        rows.filter(|row| row.kind == "ATTR" && row.body["key"] == key && row.body["value"] == value).count()
    };
    assert_eq!((written(&session, "Add into BOM", "no"), written(&session, "Convert to PCB", "no")), (0, 0));
    use crate::schematic::fields::{Attributes, Metadata};
    let attributes = Attributes { do_not_populate: true, exclude_from_bom: true, exclude_from_board: true, ..Attributes::default() };
    let metadata = Metadata { attributes, ..Metadata::default() };
    apply(&mut session, crate::SET_SYMBOL_FIELDS, json!({"symbol": id, "reference": "R1", "value": "R", "metadata": metadata}));
    assert_eq!((written(&session, "Add into BOM", "no"), written(&session, "Convert to PCB", "no")), (1, 1));
    let exported = export_schematic(session.project().unwrap(), "Demo").unwrap();
    assert!(exported.report.notes().any(|(note, count)| note == "do-not-populate marks" && count == 1));
}
