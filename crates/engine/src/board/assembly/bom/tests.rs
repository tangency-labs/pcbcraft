use super::{BOM, EXPORT_BOM};
use crate::{
    CommandError, PLACE_RESISTOR, Session,
    board::{
        assembly::{
            EXPORT_ASSEMBLY,
            tests::{BOM_HEADER, GROUPED_HEADER, R0402, apply, component_of, file, metadata, valued},
            variants::{CREATE_VARIANT, SET_VARIANT_POPULATION},
        },
        assignment::ASSIGN_FOOTPRINT,
        definition::basic_components,
    },
    persistence::{decode_documents, encode_documents},
};
use base64::Engine as _;
use serde_json::{Value, json};
use std::io::Read as _;
use uuid::Uuid;

pub(super) const LITE: Uuid = Uuid::from_u128(0x1111_0000_0000_4000_8000_0000_0000_0001);
const LCSC: &str = "8d1e3a2c-0000-4000-8000-0000000000c5";

/// A schematic-only project ("Sensor") with three resistors and no board: R1 and R2 are 10k on
/// 0402 from Yageo with an LCSC number, R3 is 4k7 with no package.
pub(super) struct Schematic {
    pub(super) s: Session,
    /// Component IDs of R1, R2, R3.
    pub(super) parts: [String; 3],
}

/// Build the project [`Schematic`] describes through commands, with its components' IDs in
/// placement order.
pub(super) fn schematic() -> Schematic {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Sensor"})).unwrap();
    assert!(s.project().unwrap().board_target().is_none());
    let resistor = basic_components("resistor-0402").unwrap();
    let mut parts = Vec::new();
    for (x, value) in [(0, "10k"), (10, "10k"), (20, "4k7")] {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":x * 1_000_000,"y_nm":0}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        apply(&mut s, crate::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"value":value}));
        if value == "10k" {
            let fields = json!({"manufacturer":{"name":"Manufacturer","value":"Yageo"},
                "manufacturer_part_number":{"name":"MPN","value":"RC0402FR-0710KL"}, LCSC:{"name":"LCSC","value":"C25744"}});
            metadata(&mut s, &symbol, fields, &[]);
            let component = component_of(&s, &symbol);
            apply(
                &mut s,
                ASSIGN_FOOTPRINT,
                json!({"component":component,"library":resistor.library,"definition":resistor.id,
                    "definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
            );
        }
        parts.push(component_of(&s, &symbol));
    }
    Schematic { s, parts: parts.try_into().unwrap() }
}

fn bom(s: &mut Session, params: Value) -> Result<Value, CommandError> {
    s.execute(BOM, &params)
}

fn export(s: &mut Session, params: Value) -> Result<Value, CommandError> {
    s.execute(EXPORT_BOM, &params).map(|reply| reply["file"].clone())
}

fn texts(rows: &Value) -> Vec<Vec<String>> {
    rows.as_array().unwrap().iter().map(|row| row.as_array().unwrap().iter().map(|cell| cell.as_str().unwrap().to_owned()).collect()).collect()
}

/// A project with no board lists its schematic parts: the fixed columns, a custom field column,
/// one row per part in natural order, and grouped rows of equal parts.
#[test]
fn schematic_bom_needs_no_board() {
    let Schematic { mut s, parts: [r1, r2, r3] } = schematic();
    let reply = bom(&mut s, json!({})).unwrap();
    assert_eq!(reply["grouped"], false);
    assert_eq!(reply["variant"], Value::Null);
    let header: Vec<_> = BOM_HEADER.split(',').collect();
    let mut expected: Vec<&str> = header[..7].to_vec();
    expected.push("LCSC");
    expected.extend(&header[7..]);
    assert_eq!(reply["columns"], json!(expected));
    assert_eq!(
        texts(&reply["rows"]),
        [
            vec!["R1", "10k", R0402, "Yageo", "RC0402FR-0710KL", "", "", "C25744", "", &r1, "1"],
            vec!["R2", "10k", R0402, "Yageo", "RC0402FR-0710KL", "", "", "C25744", "", &r2, "1"],
            vec!["R3", "4k7", "", "", "", "", "", "", "", &r3, "1"],
        ]
    );
    let grouped = bom(&mut s, json!({"grouped":true})).unwrap();
    assert_eq!(grouped["columns"][0], "References");
    assert_eq!(
        texts(&grouped["rows"]),
        [vec!["R1,R2", "10k", R0402, "Yageo", "RC0402FR-0710KL", "", "", "C25744", "2"], vec!["R3", "4k7", "", "", "", "", "", "", "1"]]
    );
}

/// A variant made with no board marks its not-fitted part DNP and leaves it out of the grouped
/// quantities; Base is unchanged. It saves under the project, not a board folder, and reopens.
#[test]
fn variants_work_without_a_board_and_save_under_the_project() {
    let Schematic { mut s, parts: [_, r2, _] } = schematic();
    apply(&mut s, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":LITE,"population":{r2.clone(): false}}));
    let reply = bom(&mut s, json!({"variant":LITE})).unwrap();
    assert_eq!(reply["variant"], json!({"id":LITE,"name":"Lite"}));
    assert_eq!(texts(&reply["rows"])[1][8], "DNP");
    let grouped = bom(&mut s, json!({"variant":LITE,"grouped":true})).unwrap();
    assert_eq!(texts(&grouped["rows"])[0][0], "R1");
    assert_eq!(texts(&grouped["rows"])[0][8], "1");
    assert_eq!(texts(&bom(&mut s, json!({"variant":null})).unwrap()["rows"])[1][8], "");

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = format!("variants/{LITE}.json");
    assert!(saved.contains_key(&path), "{:?}", saved.keys().collect::<Vec<_>>());
    let document = String::from_utf8_lossy(&saved[&path]).into_owned();
    assert!(!document.contains("\"board\""), "{document}");
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(bom(&mut reopened, json!({"variant":LITE})).unwrap()["rows"], reply["rows"]);
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
}

/// On a synchronized board, the schematic BOM's CSV is byte for byte the board export's BOM.
#[test]
fn csv_export_matches_the_board_bom_files() {
    let mut f = valued();
    let assembly = f.s.execute(EXPORT_ASSEMBLY, &json!({})).unwrap()["assembly"].clone();
    let stem = crate::board::fabrication::file_part(&f.s.project().unwrap().name);
    let parts = export(&mut f.s, json!({"format":"csv"})).unwrap();
    assert_eq!(parts["name"], format!("{stem}-BOM.csv"));
    assert_eq!(parts["encoding"], "utf-8");
    assert_eq!(parts["contents"], file(&assembly, "-BOM.csv"));
    let grouped = export(&mut f.s, json!({"format":"csv","grouped":true})).unwrap();
    assert_eq!(grouped["name"], format!("{stem}-BOM_Grouped.csv"));
    assert_eq!(grouped["contents"], file(&assembly, "-BOM_Grouped.csv"));
    assert!(grouped["contents"].as_str().unwrap().starts_with(&format!("{GROUPED_HEADER}\r\n")));
}

/// TSV has one tab-separated line per row (fields hold no control characters), a cell with a
/// double quote is quoted as in Excel's own TSV, and a formula-like cell is guarded as in CSV. HTML escapes markup. Names carry the variant.
#[test]
fn tsv_and_html_exports() {
    let Schematic { mut s, parts: [r1, ..] } = schematic();
    let symbol = s.project().unwrap().symbols().first().unwrap().id();
    metadata(
        &mut s,
        &symbol,
        json!({"description":{"name":"Description","value":"a, b <i>&"},
        "datasheet":{"name":"Datasheet","value":"\"precision\" 1%"},
        LCSC:{"name":"LCSC","value":"=cmd"}}),
        &[],
    );
    let tsv = export(&mut s, json!({"format":"tsv"})).unwrap();
    assert_eq!(tsv["name"], "Sensor-BOM.tsv");
    let text = tsv["contents"].as_str().unwrap();
    let lines: Vec<_> = text.strip_suffix("\r\n").unwrap().split("\r\n").collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[1], format!("R1\t10k\t{R0402}\t\t\t\"\"\"precision\"\" 1%\"\ta, b <i>&\t'=cmd\t\t{r1}\t1"));

    apply(&mut s, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    let html = export(&mut s, json!({"format":"html","variant":LITE,"grouped":true})).unwrap();
    assert_eq!(html["name"], "Sensor-Lite-BOM_Grouped.html");
    let page = html["contents"].as_str().unwrap();
    assert!(page.contains("<th>References</th>") && page.contains("a, b &lt;i&gt;&amp;"), "{page}");
    assert!(!page.contains("<i>"), "{page}");
}

/// XLSX comes back as base64: a real workbook with the header and every cell, quantities as
/// numbers, and the same bytes on every export of the same snapshot.
#[test]
fn xlsx_export_is_a_deterministic_workbook() {
    let Schematic { mut s, .. } = schematic();
    let first = export(&mut s, json!({"format":"xlsx","grouped":true})).unwrap();
    assert_eq!(first["name"], "Sensor-BOM_Grouped.xlsx");
    assert_eq!(first["encoding"], "base64");
    assert_eq!(export(&mut s, json!({"format":"xlsx","grouped":true})).unwrap(), first);
    let bytes = base64::engine::general_purpose::STANDARD.decode(first["contents"].as_str().unwrap()).unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut read = |name: &str| {
        let mut text = String::new();
        archive.by_name(name).unwrap().read_to_string(&mut text).unwrap();
        text
    };
    let strings = read("xl/sharedStrings.xml");
    for text in ["References", "R1,R2", "RC0402FR-0710KL", "C25744", "Quantity"] {
        assert!(strings.contains(text), "{text} not in {strings}");
    }
    assert!(read("docProps/core.xml").contains("1980-01-01T00:00:00Z"), "a fixed creation time keeps the bytes stable");
    let sheet = read("xl/worksheets/sheet1.xml");
    assert!(sheet.contains("<v>2</v>"), "the R1,R2 quantity is a number: {sheet}");
}

/// Unknown formats and variants are refused; neither command edits the project, and both are
/// reads in a read-only session.
#[test]
fn bad_requests_are_refused_and_nothing_is_edited() {
    let Schematic { mut s, .. } = schematic();
    let revision = s.revision();
    assert!(matches!(export(&mut s, json!({"format":"pdf"})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(export(&mut s, json!({})), Err(CommandError::InvalidParams(_))));
    let error = bom(&mut s, json!({"variant":LITE})).unwrap_err().to_string();
    assert!(error.contains("no assembly variant"), "{error}");
    export(&mut s, json!({"format":"xlsx"})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(crate::is_read_command(BOM) && crate::is_read_command(EXPORT_BOM));
    assert!(crate::command(BOM).is_some() && crate::command(EXPORT_BOM).is_some());
    assert!(Session::default().execute(BOM, &json!({})).is_err(), "no project, no BOM");
}

/// R1 with two ranked alternates: the table and every exported file list its three part numbers
/// in order, after the first choice. Reordering the alternates changes the BOM and nothing on the
/// board, and the board's assembly BOM still matches the schematic BOM.
#[test]
fn ranked_alternates_follow_the_first_choice_in_the_bom_and_its_files() {
    let mut f = valued();
    let r1 = component_of(&f.s, &f.symbols[2]);
    let first = json!({"manufacturer":{"name":"Manufacturer","value":"Yageo"},"manufacturer_part_number":{"name":"MPN","value":"RC0402FR-0710KL"}});
    let vishay = json!({"manufacturer":"Vishay","mpn":"CRCW040210K0FKED","note":"same size"});
    let panasonic = json!({"manufacturer":"Panasonic","mpn":"ERJ-2RKF1002X"});
    apply(&mut f.s, "part.set_fields", json!({"edits":[{"component":r1,"fields":first,"alternates":[vishay,panasonic]}]}));
    let board = |s: &Session| {
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        saved.into_iter().filter(|(path, _)| path.ends_with("board.json")).collect::<Vec<_>>()
    };
    let placed = board(&f.s);
    assert!(!placed.is_empty(), "the fixture has a board");

    let reply = bom(&mut f.s, json!({})).unwrap();
    let alternates =
        ["Alternate 1 Manufacturer", "Alternate 1 MPN", "Alternate 1 Note", "Alternate 2 Manufacturer", "Alternate 2 MPN", "Alternate 2 Note"];
    let header: Vec<_> = BOM_HEADER.split(',').collect();
    let expected: Vec<&str> = header[..5].iter().copied().chain(alternates).chain(header[5..].iter().copied()).collect();
    assert_eq!(reply["columns"], json!(expected));
    let row = |reply: &Value| texts(&reply["rows"]).into_iter().find(|row| row[row.len() - 2] == r1).unwrap();
    assert_eq!(row(&reply)[3..11], ["Yageo", "RC0402FR-0710KL", "Vishay", "CRCW040210K0FKED", "same size", "Panasonic", "ERJ-2RKF1002X", ""]);
    let in_order = |text: &str, numbers: [&str; 3]| {
        let at: Vec<_> = numbers.iter().map(|number| text.find(number).unwrap_or_else(|| panic!("{number} not in {text}"))).collect();
        assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{numbers:?} out of order in {text}");
    };
    let numbers = ["RC0402FR-0710KL", "CRCW040210K0FKED", "ERJ-2RKF1002X"];
    for format in ["csv", "tsv", "html"] {
        for grouped in [false, true] {
            in_order(export(&mut f.s, json!({"format":format,"grouped":grouped})).unwrap()["contents"].as_str().unwrap(), numbers);
        }
    }
    let workbook = export(&mut f.s, json!({"format":"xlsx"})).unwrap();
    let bytes = base64::engine::general_purpose::STANDARD.decode(workbook["contents"].as_str().unwrap()).unwrap();
    let mut strings = String::new();
    zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap().by_name("xl/sharedStrings.xml").unwrap().read_to_string(&mut strings).unwrap();
    in_order(&strings, numbers);
    let assembly = f.s.execute(EXPORT_ASSEMBLY, &json!({})).unwrap()["assembly"].clone();
    assert_eq!(export(&mut f.s, json!({"format":"csv"})).unwrap()["contents"], file(&assembly, "-BOM.csv"));

    apply(&mut f.s, "part.set_fields", json!({"edits":[{"component":r1,"alternates":[panasonic,vishay]}]}));
    let reordered = bom(&mut f.s, json!({})).unwrap();
    assert_eq!(reordered["columns"], reply["columns"]);
    assert_eq!(row(&reordered)[3..11], ["Yageo", "RC0402FR-0710KL", "Panasonic", "ERJ-2RKF1002X", "", "Vishay", "CRCW040210K0FKED", "same size"]);
    in_order(
        export(&mut f.s, json!({"format":"csv"})).unwrap()["contents"].as_str().unwrap(),
        ["RC0402FR-0710KL", "ERJ-2RKF1002X", "CRCW040210K0FKED"],
    );
    assert_eq!(board(&f.s), placed, "reordering alternates leaves the board as it was");
    f.s.execute(EXPORT_ASSEMBLY, &json!({})).unwrap();
}
