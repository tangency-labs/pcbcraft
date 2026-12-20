use crate::{
    APPLY_UPDATE, PLACE_RESISTOR, PLACE_SYMBOL, PLACE_UNIT, PREVIEW_UPDATE, SET_FOOTPRINT_TRANSFORM, SET_SYMBOL_FIELDS, Session,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
    },
};
use serde_json::{Value, json};

const SYMBOL: &str = include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json");
const SIX_PAD: &str = include_str!("../../../../../examples/native-parts/footprints/illustrative-six-pad.json");
const MM: i64 = 1_000_000;

/// Submit authored changes through the same revision-checked path as GUI and MCP.
pub(super) fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Review and accept the pending board update.
fn update(s: &mut Session) {
    let preview = s.execute(PREVIEW_UPDATE, &json!({"expected_revision":s.revision()})).unwrap()["board_update_preview"].clone();
    s.apply(APPLY_UPDATE, &json!({"plan_token":preview["plan_token"],"expected_revision":s.revision()})).unwrap();
}

pub(super) struct Fixture {
    pub(super) s: Session,
    /// Symbol IDs: U1 unit a, U1 unit b, R1, R2, R3.
    pub(super) symbols: [String; 5],
}

fn last_symbol(s: &Session) -> String {
    s.project().unwrap().symbols().last().unwrap().id()
}

pub(super) fn component_of(s: &Session, symbol: &str) -> String {
    s.project().unwrap().symbols().iter().find(|placed| placed.id() == symbol).unwrap().component_id()
}

/// A board with the two-unit amplifier U1 (both units drawn), and resistors R1-R3 on 0402.
/// U1 is placed on top at (10, -5) mm, R1 on the bottom at (40, 3) mm turned 30 degrees, R2 on
/// top at (20, 0) mm turned 90 degrees, and R3 is assigned but not placed.
fn fixture() -> Fixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"units", "documents":{
            "library.json":r#"{"format":"pcbcraft-library/1","id":"units","name":"Unit tests","license":"MIT OR Apache-2.0"}"#,
            "symbols/dual.json":SYMBOL,
            "footprints/six-pad.json":SIX_PAD.replace("parts-demo", "units"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("units", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"units","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    let unit_a = last_symbol(&s);
    let u1 = component_of(&s, &unit_a);
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, PLACE_UNIT, json!({"sheet":root.id(),"component":u1,"unit":"b","x_nm":30 * MM,"y_nm":0}));
    let unit_b = last_symbol(&s);
    let mut resistors = Vec::new();
    for x in [0, 10, 20] {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":x * MM,"y_nm":30 * MM}));
        resistors.push(last_symbol(&s));
    }
    let six: Value = (1..=6).map(|pad| (pad.to_string(), json!(pad.to_string()))).collect::<serde_json::Map<_, _>>().into();
    apply(
        &mut s,
        ASSIGN_FOOTPRINT,
        json!({"component":u1,"library":"units","definition":"illustrative-six-pad","definition_revision":1,"mapping":six}),
    );
    let resistor = basic_components("resistor-0402").unwrap();
    for symbol in &resistors {
        let component = component_of(&s, symbol);
        apply(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":resistor.library,"definition":resistor.id,
                "definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
        );
    }
    update(&mut s);
    apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":u1,"x_nm":10 * MM,"y_nm":5 * MM}));
    for (symbol, x, y, rotation, side) in [(&resistors[0], 40, -3, 30, "back"), (&resistors[1], 20, 0, 90, "front")] {
        let component = component_of(&s, symbol);
        apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
        let footprint = format!("footprint-{}", s.project().unwrap().board.footprints().last().unwrap().id);
        apply(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"footprint":footprint,"x_nm":x * MM,"y_nm":y * MM,"rotation":rotation,"side":side}));
    }
    let [r1, r2, r3] = resistors.try_into().unwrap();
    Fixture { s, symbols: [unit_a, unit_b, r1, r2, r3] }
}

/// Replace a symbol's component metadata: named fields by ID and the given attributes set.
pub(super) fn metadata(s: &mut Session, symbol: &str, fields: Value, attributes: &[&str]) {
    let mut flags = json!({"do_not_populate":false,"exclude_from_bom":false,"exclude_from_board":false,
        "exclude_from_simulation":false,"exclude_from_position_files":false});
    for attribute in attributes {
        flags[*attribute] = json!(true);
    }
    apply(s, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"metadata":{"fields":fields,"attributes":flags}}));
}

fn export(s: &mut Session) -> Result<Value, crate::CommandError> {
    s.execute(super::EXPORT_ASSEMBLY, &json!({})).map(|report| report["assembly"].clone())
}

/// The named file's text from an export report.
pub(super) fn file(report: &Value, suffix: &str) -> String {
    let files = report["files"].as_array().unwrap();
    let found = files.iter().find(|file| file["name"].as_str().unwrap().ends_with(suffix)).unwrap_or_else(|| panic!("no {suffix} in {files:?}"));
    found["contents"].as_str().unwrap().to_owned()
}

pub(super) fn lines(text: &str) -> Vec<&str> {
    assert!(text.ends_with("\r\n"), "CSV must end with CRLF: {text:?}");
    assert!(!text.replace("\r\n", "").contains('\n'), "bare LF in {text:?}");
    text.strip_suffix("\r\n").unwrap().split("\r\n").collect()
}

/// Set a symbol's component value.
fn value(s: &mut Session, symbol: &str, value: &str) {
    apply(s, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"value":value}));
}

/// The fixture with every resistor valued 10k.
pub(super) fn valued() -> Fixture {
    let mut f = fixture();
    for symbol in f.symbols.clone().into_iter().skip(2) {
        value(&mut f.s, &symbol, "10k");
    }
    f
}

pub(super) const BOM_HEADER: &str = "Reference,Value,Footprint,Manufacturer,MPN,Datasheet,Description,DNP,Component ID,Quantity";
pub(super) const GROUPED_HEADER: &str = "References,Value,Footprint,Manufacturer,MPN,Datasheet,Description,Quantity";
pub(super) const PLACEMENT_HEADER: &str = "Reference,Value,Footprint,X (mm),Y (mm),Rotation (deg),Side,Component ID";
pub(super) const SIX: &str = "Illustrative six-pad package";
pub(super) const R0402: &str = "Resistor 0402 (1005 metric)";

/// One BOM row per physical part: the two-unit U1 once and the unplaced R3 included, each with
/// explicit empty cells for metadata it does not have.
#[test]
fn bom_lists_each_physical_part_once_including_unplaced_assignments() {
    let mut f = valued();
    let [u1, _, r1, r2, r3] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    let report = export(&mut f.s).unwrap();
    let names: Vec<_> = report["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names.len(), 3);
    assert!(names[0].ends_with("-BOM.csv") && names[1].ends_with("-BOM_Grouped.csv") && names[2].ends_with("-Placement.csv"), "{names:?}");
    assert_eq!(report["manifest"]["files"].as_array().unwrap().len(), 3);
    assert_eq!(report["origin"]["source"]["kind"], "builtin", "{}", report["origin"]);
    assert_eq!(
        lines(&file(&report, "-BOM.csv")),
        [
            BOM_HEADER.to_owned(),
            format!("R1,10k,{R0402},,,,,,{r1},1"),
            format!("R2,10k,{R0402},,,,,,{r2},1"),
            format!("R3,10k,{R0402},,,,,,{r3},1"),
            format!("U1,Dual amplifier,{SIX},,,,,,{u1},1"),
        ]
    );
    assert_eq!(
        lines(&file(&report, "-BOM_Grouped.csv")),
        [GROUPED_HEADER.to_owned(), format!("\"R1,R2,R3\",10k,{R0402},,,,,3"), format!("U1,Dual amplifier,{SIX},,,,,1")]
    );
}

/// Parts group only when value, footprint, manufacturer, MPN and every other named field agree.
#[test]
fn grouped_bom_splits_on_manufacturer_part_and_fields() {
    let mut f = valued();
    let [_, _, r1, r2, r3] = f.symbols.clone();
    let part = json!({"manufacturer":{"name":"Manufacturer","value":"Yageo"},
        "manufacturer_part_number":{"name":"Manufacturer part number","value":"RC0402FR-0710KL"}});
    metadata(&mut f.s, &r1, part.clone(), &[]);
    metadata(&mut f.s, &r2, part, &[]);
    metadata(&mut f.s, &r3, json!({"manufacturer":{"name":"Manufacturer","value":"Yageo"}}), &[]);
    let report = export(&mut f.s).unwrap();
    let bom = file(&report, "-BOM.csv");
    assert!(lines(&bom)[1].starts_with(&format!("R1,10k,{R0402},Yageo,RC0402FR-0710KL,,,,")), "{bom}");
    assert!(lines(&bom)[3].starts_with(&format!("R3,10k,{R0402},Yageo,,,,,")), "{bom}");
    assert_eq!(
        lines(&file(&report, "-BOM_Grouped.csv"))[1..3],
        [format!("\"R1,R2\",10k,{R0402},Yageo,RC0402FR-0710KL,,,2"), format!("R3,10k,{R0402},Yageo,,,,1")]
    );
}

/// Datasheet and Description have fixed columns; custom fields follow, one column per name
/// compared without case and sorted the same way. Cells holding a comma or quote are quoted.
#[test]
fn named_fields_get_columns_and_cells_are_escaped() {
    let mut f = valued();
    let [_, _, r1, r2, _] = f.symbols.clone();
    metadata(
        &mut f.s,
        &r1,
        json!({"datasheet":{"name":"Datasheet","value":"https://example.com/r.pdf"},
            "description":{"name":"Description","value":"Thick film, 1% \"precision\""},
            "8d1e3a2c-0000-4000-8000-000000000001":{"name":"supplier","value":"LCSC"},
            "8d1e3a2c-0000-4000-8000-000000000002":{"name":"Assembly note","value":"=1+1"}}),
        &[],
    );
    metadata(&mut f.s, &r2, json!({"8d1e3a2c-0000-4000-8000-000000000003":{"name":"Supplier","value":"Digikey"}}), &[]);
    let report = export(&mut f.s).unwrap();
    let bom = file(&report, "-BOM.csv");
    let rows = lines(&bom);
    assert_eq!(rows[0], "Reference,Value,Footprint,Manufacturer,MPN,Datasheet,Description,Assembly note,supplier,DNP,Component ID,Quantity");
    assert!(rows[1].starts_with(&format!("R1,10k,{R0402},,,https://example.com/r.pdf,\"Thick film, 1% \"\"precision\"\"\",'=1+1,LCSC,,")), "{bom}");
    assert!(rows[2].starts_with(&format!("R2,10k,{R0402},,,,,,Digikey,,")), "{bom}");
    let grouped = file(&report, "-BOM_Grouped.csv");
    assert_eq!(lines(&grouped)[0], "References,Value,Footprint,Manufacturer,MPN,Datasheet,Description,Assembly note,supplier,Quantity");
    assert_eq!(lines(&grouped).len(), 5, "R1, R2 and R3 differ in their fields: {grouped}");
}

/// A cell a spreadsheet would read as a formula (CWE-1236) starts with a single quote; plain
/// numbers, such as negative placement coordinates, are left as numbers. Text that already has
/// the quote gets another one, unless a number follows it.
#[test]
fn formula_like_cells_are_neutralized() {
    for (text, written) in [
        ("=1+1", "'=1+1"),
        ("+SUM(A1)", "'+SUM(A1)"),
        ("-1+2", "'-1+2"),
        ("@cmd", "'@cmd"),
        ("\tx", "'\tx"),
        ("\rx", "\"'\rx\""),
        ("=A1,B1", "\"'=A1,B1\""),
        ("-5.0000", "-5.0000"),
        ("-.5", "-.5"),
        ("+5.", "+5."),
        ("-.", "'-."),
        ("-1.2.3", "'-1.2.3"),
        ("+3", "+3"),
        ("'=1+1", "''=1+1"),
        ("''@cmd", "'''@cmd"),
        ("'-5", "'-5"),
        ("'quoted'", "'quoted'"),
        ("10k", "10k"),
        ("", ""),
    ] {
        assert_eq!(super::cell(text), written, "{text:?}");
    }
}

/// A custom field named like a fixed column gets its own header, as in the component table.
#[test]
fn custom_fields_named_like_fixed_columns_keep_distinct_headers() {
    let mut f = valued();
    let r1 = f.symbols[2].clone();
    metadata(
        &mut f.s,
        &r1,
        json!({"8d1e3a2c-0000-4000-8000-000000000004":{"name":"mpn","value":"custom"},
            "8d1e3a2c-0000-4000-8000-000000000005":{"name":"Quantity","value":"2"},
            "8d1e3a2c-0000-4000-8000-000000000006":{"name":"Quantity (custom field)","value":"3"},
            "8d1e3a2c-0000-4000-8000-000000000007":{"name":"=1+1","value":"4"},
            "8d1e3a2c-0000-4000-8000-000000000008":{"name":"'=1+1","value":"5"}}),
        &[],
    );
    let report = export(&mut f.s).unwrap();
    assert_eq!(
        lines(&file(&report, "-BOM.csv"))[0],
        "Reference,Value,Footprint,Manufacturer,MPN,Datasheet,Description,''=1+1,'=1+1,mpn (custom field),Quantity (custom field),\
         Quantity (custom field) (custom field),DNP,Component ID,Quantity"
    );
}

/// DNP keeps a part in the BOM, marked, but out of the grouped count and the placement file.
/// The BOM and position-file exclusions each affect only their own file, and a part kept off
/// the board appears in neither.
#[test]
fn population_and_exclusions_are_independent() {
    let mut f = valued();
    let [unit_a, _, r1, r2, r3] = f.symbols.clone();
    let [u1, _, c1, c2, _] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    metadata(&mut f.s, &r1, json!({}), &["do_not_populate"]);
    metadata(&mut f.s, &r2, json!({}), &["exclude_from_bom"]);
    metadata(&mut f.s, &unit_a, json!({}), &["exclude_from_position_files"]);
    metadata(&mut f.s, &r3, json!({}), &["exclude_from_board"]);
    // R3 was accepted unplaced: Update PCB drops it from the board before the export agrees.
    update(&mut f.s);
    let report = export(&mut f.s).unwrap();
    assert_eq!(
        lines(&file(&report, "-BOM.csv")),
        [BOM_HEADER.to_owned(), format!("R1,10k,{R0402},,,,,DNP,{c1},1"), format!("U1,Dual amplifier,{SIX},,,,,,{u1},1")]
    );
    assert_eq!(lines(&file(&report, "-BOM_Grouped.csv")), [GROUPED_HEADER.to_owned(), format!("U1,Dual amplifier,{SIX},,,,,1")]);
    assert_eq!(lines(&file(&report, "-Placement.csv")), [PLACEMENT_HEADER.to_owned(), format!("R2,10k,{R0402},20.0000,0.0000,90,top,{c2}")]);
}

/// Rows measure the footprint origin from the placement origin, X right and Y up, and bottom
/// rows are read from the top: X is not mirrored and the board rotation is kept.
#[test]
fn placement_rows_use_the_documented_frame_on_both_sides() {
    let mut f = valued();
    let [u1, _, r1, r2, _] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    let placement = file(&export(&mut f.s).unwrap(), "-Placement.csv");
    assert_eq!(
        lines(&placement),
        [
            PLACEMENT_HEADER.to_owned(),
            format!("R1,10k,{R0402},40.0000,3.0000,30,bottom,{r1}"),
            format!("R2,10k,{R0402},20.0000,0.0000,90,top,{r2}"),
            format!("U1,Dual amplifier,{SIX},10.0000,-5.0000,0,top,{u1}"),
        ]
    );
    let board = f.s.project().unwrap().board_target().unwrap().board;
    apply(&mut f.s, crate::board::origin::SET_PLACEMENT_ORIGIN, json!({"board":board,"origin":{"kind":"point","x_nm":10 * MM,"y_nm":5 * MM}}));
    let report = export(&mut f.s).unwrap();
    assert_eq!(report["origin"]["source"]["kind"], "board", "{}", report["origin"]);
    let rows = lines(&file(&report, "-Placement.csv")).into_iter().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(rows[1], format!("R1,10k,{R0402},30.0000,8.0000,30,bottom,{r1}"));
    assert_eq!(rows[3], format!("U1,Dual amplifier,{SIX},0.0000,0.0000,0,top,{u1}"));
}

/// References sort by prefix, then by number, so R10 follows R2.
#[test]
fn references_sort_naturally() {
    let mut f = valued();
    let r3 = f.symbols[4].clone();
    let references = |s: &mut Session| -> Vec<String> {
        let bom = file(&export(s).unwrap(), "-BOM.csv");
        lines(&bom)[1..].iter().map(|row| row.split(',').next().unwrap().to_owned()).collect()
    };
    apply(&mut f.s, SET_SYMBOL_FIELDS, json!({"symbol":r3,"reference":"R10"}));
    assert_eq!(references(&mut f.s), ["R1", "R2", "R10", "U1"]);
    assert!(lines(&file(&export(&mut f.s).unwrap(), "-BOM_Grouped.csv"))[1].starts_with("\"R1,R2,R10\","));
    // A suffix after the number sorts after the bare number and before the next one.
    apply(&mut f.s, SET_SYMBOL_FIELDS, json!({"symbol":r3,"reference":"R1A"}));
    assert_eq!(references(&mut f.s), ["R1", "R1A", "R2", "U1"]);
}

/// A placed part whose source was removed, or kept off the board, must be removed by Update PCB
/// before the BOM and the board can agree.
#[test]
fn pending_removal_refuses_the_export() {
    let mut f = valued();
    let r2 = f.symbols[3].clone();
    metadata(&mut f.s, &r2, json!({}), &["exclude_from_board"]);
    let error = export(&mut f.s).unwrap_err().to_string();
    assert!(error.contains("R2") && error.contains("removed") && error.contains("Update PCB"), "{error}");
    let r1 = f.symbols[2].clone();
    apply(&mut f.s, crate::DELETE_SYMBOL, json!({"symbol":r1}));
    let error = export(&mut f.s).unwrap_err().to_string();
    assert!(error.contains("R1, R2"), "{error}");

    // R3 was accepted by Update PCB but never placed: its removal is pending all the same.
    let mut f = valued();
    let r3 = f.symbols[4].clone();
    metadata(&mut f.s, &r3, json!({}), &["exclude_from_board"]);
    let error = export(&mut f.s).unwrap_err().to_string();
    assert!(error.contains("R3 removed") && error.contains("Update PCB"), "{error}");
    let mut f = valued();
    let r3 = f.symbols[4].clone();
    apply(&mut f.s, crate::DELETE_SYMBOL, json!({"symbol":r3}));
    let error = export(&mut f.s).unwrap_err().to_string();
    assert!(error.contains("R3 removed"), "{error}");
    update(&mut f.s);
    assert!(export(&mut f.s).is_ok());
}

/// Every digit run compares as a number, so R1A2 precedes R1A10.
#[test]
fn reference_order_compares_every_number() {
    let mut references = vec!["R1A10", "R10", "U1", "R1A2", "R2", "R1A", "R1"];
    references.sort_by(|a, b| super::reference_order(a, b));
    assert_eq!(references, ["R1", "R1A", "R1A2", "R1A10", "R2", "R10", "U1"]);
}

/// A BOM whose custom columns would need millions of cells is refused before any is allocated.
#[test]
fn custom_cell_budget_bounds_the_bom() {
    assert!(super::custom_cell_budget(2048, 2048).is_ok());
    let error = super::custom_cell_budget(2048, 2049).unwrap_err().to_string();
    assert!(error.contains("custom field"), "{error}");
}

/// A package or pad-map choice that differs from the placed footprint is not on the board yet.
#[test]
fn pending_package_or_mapping_change_refuses_the_export() {
    let mut f = valued();
    let [_, _, r1, r2, _] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    let wider = basic_components("resistor-0603").unwrap();
    apply(
        &mut f.s,
        ASSIGN_FOOTPRINT,
        json!({"component":r1,"library":wider.library,"definition":wider.id,"definition_revision":wider.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let error = export(&mut f.s).unwrap_err().to_string();
    assert!(error.contains("R1") && error.contains("package") && error.contains("Update PCB"), "{error}");

    let mut f = valued();
    let narrow = basic_components("resistor-0402").unwrap();
    apply(
        &mut f.s,
        ASSIGN_FOOTPRINT,
        json!({"component":r2,"library":narrow.library,"definition":narrow.id,"definition_revision":narrow.revision,"mapping":{"1":"2","2":"1"}}),
    );
    let error = export(&mut f.s).unwrap_err().to_string();
    assert!(error.contains("R2") && error.contains("pad map") && error.contains("Update PCB"), "{error}");

    // R3 is assigned but not placed: a new package for it is pending until Update PCB too.
    let mut f = valued();
    let r3 = component_of(&f.s, &f.symbols[4]);
    apply(
        &mut f.s,
        ASSIGN_FOOTPRINT,
        json!({"component":r3,"library":wider.library,"definition":wider.id,"definition_revision":wider.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let error = export(&mut f.s).unwrap_err().to_string();
    assert!(error.contains("R3 assigned a different package") && error.contains("Update PCB"), "{error}");
    update(&mut f.s);
    assert!(file(&export(&mut f.s).unwrap(), "-BOM.csv").contains("Resistor 0603"));

    // Clearing the unplaced R3's accepted package is pending until Update PCB as well.
    let mut f = valued();
    let r3: u64 = component_of(&f.s, &f.symbols[4]).trim_start_matches("component-").parse().unwrap();
    let mut project = f.s.project().unwrap().clone();
    std::sync::Arc::make_mut(&mut project.board).assignments.remove(&r3);
    f.s.open_snapshot(std::sync::Arc::new(project));
    let error = export(&mut f.s).unwrap_err().to_string();
    assert!(error.contains("R3 assigned a different package"), "{error}");
}

/// Export through execute or apply leaves the saved bytes, the revision and undo untouched.
#[test]
fn export_edits_nothing() {
    let mut f = valued();
    let before = crate::persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    let (revision, undo) = (f.s.revision(), f.s.undo.len());
    export(&mut f.s).unwrap();
    f.s.apply(super::EXPORT_ASSEMBLY, &json!({})).unwrap();
    assert_eq!((f.s.revision(), f.s.undo.len()), (revision, undo));
    assert_eq!(crate::persistence::encode_documents(f.s.snapshot().unwrap()).unwrap(), before);
}

/// A project reopened from its folder documents or its packed archive exports the same files.
#[test]
fn reopened_projects_export_the_same_files() {
    let mut f = valued();
    let expected = export(&mut f.s).unwrap();
    let documents = crate::persistence::encode_documents(f.s.snapshot().unwrap()).unwrap();
    let packed = crate::persistence::encode_packed(f.s.snapshot().unwrap()).unwrap();
    for project in [crate::persistence::decode_documents(&documents).unwrap(), crate::persistence::decode_packed(&packed).unwrap().project] {
        let mut reopened = Session::default();
        reopened.open_snapshot(project);
        assert_eq!(export(&mut reopened).unwrap()["files"], expected["files"]);
    }
}

/// The ZIP a client saves holds the same files and their manifest.
#[test]
fn archive_holds_the_reported_files() {
    let mut f = valued();
    let report = export(&mut f.s).unwrap();
    let archive = f.s.export_assembly_archive(&json!({})).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive.bytes().to_vec())).unwrap();
    for file in report["files"].as_array().unwrap() {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut zip.by_name(file["name"].as_str().unwrap()).unwrap(), &mut text).unwrap();
        assert_eq!(text, file["contents"].as_str().unwrap());
    }
    assert!(zip.by_name("manifest.json").is_ok());
    let project = f.s.project().unwrap();
    assert_eq!(super::archive_name(project, None), format!("{}-assembly.zip", crate::board::fabrication::file_part(&project.name)));
}

/// Pin a profile that turns every 0402 resistor 90 degrees and moves its centroid +1 mm in X,
/// then preview and adopt it on the board through the shared commands. Returns the preview.
fn adopt_resistor_profile(s: &mut Session, profile: &str) -> Value {
    let resistor = basic_components("resistor-0402").unwrap();
    let content = json!({"revision":1,"name":"Assembler","bottom_side":"viewed_from_bottom","provenance":{"kind":"authored"},
        "corrections":[{"library":resistor.library,"definition":resistor.id,"rotation":90,"centroid":{"x_nm":MM,"y_nm":0}}]});
    apply(s, crate::SET_ASSEMBLY_PROFILE, json!({"profile":profile,"content":content}));
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut params = json!({"board":board,"expected_revision":s.revision(),"profile":profile,"revision":1});
    let preview = s.execute(crate::PREVIEW_ASSEMBLY_PROFILE, &params).unwrap();
    params["acceptance"] = preview["acceptance"].clone();
    s.apply(crate::ADOPT_ASSEMBLY_PROFILE, &params).unwrap();
    preview
}

/// Issue #1109: naming an adopted profile writes its corrected centroid and rotation, the exact
/// values its preview reported, on both sides; without it the placement file is unchanged, and
/// a profile the board has not adopted is refused.
#[test]
fn placement_file_applies_a_named_adopted_profile() {
    let mut f = valued();
    let [_, _, r1, r2, _] = f.symbols.clone().map(|symbol| component_of(&f.s, &symbol));
    let footprints = f.s.project().unwrap().board.footprints().to_vec();
    let r2_footprint = footprints.iter().find(|footprint| footprint.definition == "resistor-0402" && !footprint.bottom).unwrap().id;
    let r1_footprint = footprints.iter().find(|footprint| footprint.bottom).unwrap().id;
    apply(
        &mut f.s,
        SET_FOOTPRINT_TRANSFORM,
        json!({"footprint":format!("footprint-{r2_footprint}"),"x_nm":15 * MM,"y_nm":5 * MM,"rotation":0,"side":"front"}),
    );
    let generic = export(&mut f.s).unwrap();
    let profile = "00000000-0000-0000-0000-000000001109";
    let preview = adopt_resistor_profile(&mut f.s, profile);

    let after = export(&mut f.s).unwrap();
    assert_eq!(after["files"], generic["files"], "without assembly_profile the files stay generic after adoption");
    let report = f.s.execute(super::EXPORT_ASSEMBLY, &json!({"assembly_profile":profile})).unwrap()["assembly"].clone();
    assert_eq!(report["manifest"]["origin_record"]["bottom_side"], "viewed_from_bottom");
    let check =
        f.s.execute(
            crate::CHECK_OUTPUT_ORIGINS,
            &json!({"outputs":[
                {"name":"generic.csv","origin":generic["manifest"]["origin_record"]},
                {"name":"profile.csv","origin":report["manifest"]["origin_record"]}
            ]}),
        )
        .unwrap();
    assert_eq!(check["origin_check"]["status"], "aligned");
    for suffix in ["-BOM.csv", "-BOM_Grouped.csv"] {
        assert_eq!(file(&report, suffix), file(&generic, suffix), "the profile changes only the placement file");
    }
    let rows = lines(&file(&report, "-Placement.csv")).into_iter().map(str::to_owned).collect::<Vec<_>>();
    let raw = lines(&file(&generic, "-Placement.csv")).into_iter().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(raw[2], format!("R2,10k,{R0402},15.0000,-5.0000,0,top,{r2}"));
    assert_eq!(rows[2], format!("R2,10k,{R0402},16.0000,-5.0000,90,top,{r2}"));
    assert_eq!(rows[3], raw[3], "U1 has no correction");
    let previewed = |footprint: u64| {
        let row = preview["affected_rows"].as_array().unwrap().iter().find(|row| row["footprint"] == format!("footprint-{footprint}")).unwrap();
        let after = &row["after"];
        let mm = |axis: &str| crate::board::fabrication::mm(after["at"][axis].as_i64().unwrap(), 4);
        (mm("x_nm"), mm("y_nm"), after["rotation"].as_u64().unwrap().to_string())
    };
    for (row, footprint, reference, side, component) in [(&rows[1], r1_footprint, "R1", "bottom", &r1), (&rows[2], r2_footprint, "R2", "top", &r2)] {
        let (x, y, rotation) = previewed(footprint);
        assert_eq!(*row, format!("{reference},10k,{R0402},{x},{y},{rotation},{side},{component}"), "the preview's corrected row");
    }

    let unadopted = "00000000-0000-0000-0000-000000001110";
    let refused = f.s.execute(super::EXPORT_ASSEMBLY, &json!({"assembly_profile":unadopted})).unwrap_err();
    assert!(matches!(&refused, crate::CommandError::InvalidParams(message) if message.contains(unadopted)), "{refused:?}");
}

/// Build a board with `placed_count` placed 0402 resistors (R1..R{placed_count}) across top and
/// bottom sides, each with distinct coordinates and rotations.
fn placed_resistors_fixture(placed_count: usize) -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"JLC Board","create_board":true})).unwrap();
    let resistor = basic_components("resistor-0402").unwrap();
    let mut symbols = Vec::new();
    for i in 0..placed_count {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":(i as i64) * 10 * MM,"y_nm":0}));
        let symbol = last_symbol(&s);
        value(&mut s, &symbol, &format!("{}k", i + 1));
        let component = component_of(&s, &symbol);
        apply(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":resistor.library,"definition":resistor.id,
                "definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
        );
        symbols.push(symbol);
    }
    update(&mut s);
    for (i, symbol) in symbols.iter().enumerate() {
        let component = component_of(&s, symbol);
        apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
        let footprint = format!("footprint-{}", s.project().unwrap().board.footprints().last().unwrap().id);
        let side = if i % 2 == 1 { "back" } else { "front" };
        let rotation = ((i * 45) % 360) as u16;
        apply(
            &mut s,
            SET_FOOTPRINT_TRANSFORM,
            json!({"footprint":footprint,"x_nm":((i as i64) + 1) * 5 * MM,"y_nm":-(((i as i64) + 1) * 2 * MM),"rotation":rotation,"side":side}),
        );
    }
    s
}

/// Save an output recipe with the JLC placement columns: Designator, Mid X, Mid Y, Layer, Rotation.
fn save_jlc_recipe(s: &mut Session, recipe_id: &str) -> Value {
    let board = s.project().unwrap().board_target().unwrap().board;
    let columns = json!([
        {"field":"reference","title":"Designator"},
        {"field":"x_mm","title":"Mid X"},
        {"field":"y_mm","title":"Mid Y"},
        {"field":"side","title":"Layer"},
        {"field":"rotation_deg","title":"Rotation"},
    ]);
    let content = json!({
        "name":"JLC Assembly",
        "board":board,
        "units":"mm",
        "file_stem":"jlc-board",
        "gerber_layers":[],
        "drill":true,
        "placement_columns":columns,
    });
    apply(s, crate::board::output_recipe::SET_OUTPUT_RECIPE, json!({"recipe":recipe_id,"content":content}));
    columns
}

/// Issue #1272 acceptance: a saved recipe with columns Designator, Mid X, Mid Y, Layer, Rotation
/// titled for JLC produces a dry-run preview whose first 5 rows (and header + first 5 placed part
/// rows) equal the written placement CSV file byte for byte, without editing the project.
#[test]
fn jlc_recipe_placement_preview_equals_written_file_byte_for_byte() {
    let mut s = placed_resistors_fixture(7);
    let recipe_id = "00000000-0000-0000-0000-000000001272";
    save_jlc_recipe(&mut s, recipe_id);
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let (revision, undo) = (s.revision(), s.undo.len());

    let dry = s.execute(super::EXPORT_ASSEMBLY, &json!({"recipe":recipe_id,"dry_run":true})).unwrap()["assembly"].clone();
    assert_eq!(dry["dry_run"], json!(true));
    assert_eq!(dry["findings"], json!([]));
    let dry_files = dry["files"].as_array().unwrap();
    assert_eq!(dry_files.len(), 3);
    assert!(dry_files.iter().all(|file| file.get("contents").is_none()), "dry run omits full file bodies: {dry_files:?}");
    assert_eq!(dry_files[2]["name"], json!("jlc-board-Placement.csv"));

    let preview = &dry["placement_preview"];
    assert_eq!(preview["name"], json!("jlc-board-Placement.csv"));
    assert_eq!(preview["shown_rows"], json!(5));
    assert_eq!(preview["total_rows"], json!(7));
    assert_eq!(preview["truncated"], json!(true));
    let preview_text = preview["contents"].as_str().unwrap();

    let full = s.execute(super::EXPORT_ASSEMBLY, &json!({"recipe":recipe_id})).unwrap()["assembly"].clone();
    assert_eq!(full["placement_preview"], *preview);
    let written = file(&full, "-Placement.csv");

    // Exact byte-for-byte prefix match for header + first 5 part rows AND first 5 CSV lines.
    assert!(written.as_bytes().starts_with(preview_text.as_bytes()), "preview:\n{preview_text:?}\nwritten:\n{written:?}");
    let preview_lines: Vec<&str> = preview_text.split_inclusive("\r\n").collect();
    let written_lines: Vec<&str> = written.split_inclusive("\r\n").collect();
    assert_eq!(preview_lines.len(), 6, "header + 5 part rows");
    assert_eq!(written_lines.len(), 8, "header + 7 part rows");
    assert_eq!(preview_lines[..5], written_lines[..5], "first 5 CSV rows match byte for byte");
    assert_eq!(preview_lines[..6], written_lines[..6], "header + first 5 placed parts match byte for byte");
    assert_eq!(preview_lines[0], "Designator,Mid X,Mid Y,Layer,Rotation\r\n");
    assert_eq!(preview_lines[1], "R1,5.0000,2.0000,top,0\r\n");
    assert_eq!(preview_lines[2], "R2,10.0000,4.0000,bottom,45\r\n");

    // The archive ZIP holds the exact same placement file bytes.
    let archive = s.export_assembly_archive(&json!({"recipe":recipe_id})).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive.bytes().to_vec())).unwrap();
    let mut zipped = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("jlc-board-Placement.csv").unwrap(), &mut zipped).unwrap();
    assert_eq!(zipped.as_bytes(), written.as_bytes());
    assert!(zipped.as_bytes().starts_with(preview_text.as_bytes()));

    // Dry run and export edit nothing.
    assert_eq!((s.revision(), s.undo.len()), (revision, undo));
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Edge counts (0, 3, 5 and 7 placed parts), inline placement_columns overrides, recipe origin
/// and adopted assembly_profile, and CSV escaping / CWE-1236 formula guarding on custom headers.
#[test]
fn placement_columns_preview_edge_counts_overrides_and_escaping() {
    for (count, expected_shown, expected_truncated) in [(0, 0, false), (3, 3, false), (5, 5, false), (7, 5, true)] {
        let mut s = placed_resistors_fixture(count);
        let dry = s.execute(super::EXPORT_ASSEMBLY, &json!({"dry_run":true})).unwrap()["assembly"].clone();
        let full = s.execute(super::EXPORT_ASSEMBLY, &json!({})).unwrap()["assembly"].clone();
        let preview = &dry["placement_preview"];
        assert_eq!(preview["shown_rows"], json!(expected_shown), "count={count}");
        assert_eq!(preview["total_rows"], json!(count), "count={count}");
        assert_eq!(preview["truncated"], json!(expected_truncated), "count={count}");
        let written = file(&full, "-Placement.csv");
        assert!(written.as_bytes().starts_with(preview["contents"].as_str().unwrap().as_bytes()), "count={count}");
        if !expected_truncated {
            assert_eq!(preview["contents"].as_str().unwrap().as_bytes(), written.as_bytes(), "count={count}");
        }
    }

    let mut s = placed_resistors_fixture(6);
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&before["project.json"]).unwrap();
    assert_eq!(entry["format"], "pcbcraft-project/68");
    for dry_run in [true, false] {
        let params = json!({"placement_columns":[{"field":"reference","title":"Ref"}],"dry_run":dry_run});
        s.execute(super::EXPORT_ASSEMBLY, &params).unwrap();
        assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }

    // Custom titles needing RFC 4180 quoting and CWE-1236 formula guard match byte for byte in preview and written file.
    let recipe_id = "00000000-0000-0000-0000-000000001273";
    save_jlc_recipe(&mut s, recipe_id);
    let tricky = json!([
        {"field":"reference","title":"Part, \"Ref\""},
        {"field":"x_mm","title":"=MidX"},
        {"field":"rotation_deg"},
    ]);
    let dry = s.execute(super::EXPORT_ASSEMBLY, &json!({"recipe":recipe_id,"placement_columns":tricky,"dry_run":true})).unwrap()["assembly"].clone();
    let full = s.execute(super::EXPORT_ASSEMBLY, &json!({"recipe":recipe_id,"placement_columns":tricky})).unwrap()["assembly"].clone();
    let preview_text = dry["placement_preview"]["contents"].as_str().unwrap();
    let written = file(&full, "-Placement.csv");
    assert!(preview_text.starts_with("\"Part, \"\"Ref\"\"\",'=MidX,Rotation (deg)\r\n"), "{preview_text:?}");
    assert!(written.as_bytes().starts_with(preview_text.as_bytes()));

    // A title that already looks guarded gains another quote, keeping the two headers distinct.
    let guarded = json!({"placement_columns":[{"field":"reference","title":"=A"},{"field":"value","title":"'=A"}]});
    let guarded = s.execute(super::EXPORT_ASSEMBLY, &guarded).unwrap();
    assert!(file(&guarded["assembly"], "-Placement.csv").starts_with("'=A,''=A\r\n"));

    // Recipe origin and adopted assembly profile apply; unadopted recipe profile is refused.
    let profile_id = "00000000-0000-0000-0000-000000001274";
    adopt_resistor_profile(&mut s, profile_id);
    let board = s.project().unwrap().board_target().unwrap().board;
    let recipe_with_origin_and_profile = json!({
        "name":"Configured",
        "board":board,
        "units":"mm",
        "file_stem":"configured",
        "gerber_layers":[],
        "drill":true,
        "origin":{"kind":"point","x_nm":5 * MM,"y_nm":-2 * MM},
        "assembly_profile":{"profile":profile_id,"revision":1},
        "placement_columns":[{"field":"reference","title":"Designator"},{"field":"x_mm","title":"Mid X"},{"field":"y_mm","title":"Mid Y"},{"field":"rotation_deg","title":"Rotation"}],
    });
    apply(&mut s, crate::board::output_recipe::SET_OUTPUT_RECIPE, json!({"recipe":recipe_id,"content":recipe_with_origin_and_profile}));
    let dry = s.execute(super::EXPORT_ASSEMBLY, &json!({"recipe":recipe_id,"dry_run":true})).unwrap()["assembly"].clone();
    let full = s.execute(super::EXPORT_ASSEMBLY, &json!({"recipe":recipe_id})).unwrap()["assembly"].clone();
    assert_eq!(dry["origin"]["source"], json!({"kind":"recipe","recipe":recipe_id}));
    let checked = s.execute(crate::CHECK_OUTPUT_ORIGINS, &json!({"recipe":recipe_id})).unwrap();
    assert_eq!(checked["origin_check"]["outputs"][0]["origin"], full["manifest"]["origin_record"]);
    let written_configured = file(&full, "-Placement.csv");
    let rows = lines(&written_configured);
    // R1 is at (5, -2) mm with origin (5, -2) mm -> (0, 0), plus adopted resistor profile (+1 mm X, +90 deg).
    assert_eq!(rows[0], "Designator,Mid X,Mid Y,Rotation");
    assert_eq!(rows[1], "R1,1.0000,0.0000,90");
    assert!(written_configured.as_bytes().starts_with(dry["placement_preview"]["contents"].as_str().unwrap().as_bytes()));

    // Recipe referencing an unadopted profile revision is refused cleanly.
    let mut bad_recipe = recipe_with_origin_and_profile;
    bad_recipe["assembly_profile"] = json!({"profile":"00000000-0000-0000-0000-000000009999","revision":1});
    apply(&mut s, crate::board::output_recipe::SET_OUTPUT_RECIPE, json!({"recipe":recipe_id,"content":bad_recipe}));
    assert!(matches!(s.execute(super::EXPORT_ASSEMBLY, &json!({"recipe":recipe_id})), Err(crate::CommandError::InvalidParams(_))));
}

/// Invalid placement column layouts and unknown recipes are refused without mutating state.
#[test]
fn invalid_placement_columns_and_recipes_are_refused() {
    let mut s = placed_resistors_fixture(2);
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let long_title = "A".repeat(super::MAX_PLACEMENT_TITLE + 1);
    for invalid in [
        json!([]),
        json!(null),
        json!([["reference", "Designator"]]),
        json!([{"field":"unknown"}]),
        json!([{"field":"reference","extra":1}]),
        json!([{"field":"reference","title":null}]),
        json!([{"field":"reference","title":""}]),
        json!([{"field":"reference","title":"   "}]),
        json!([{"field":"reference","title":" Designator"}]),
        json!([{"field":"reference","title":"Designator "}]),
        json!([{"field":"reference","title":"\u{feff}Designator"}]),
        json!([{"field":"reference","title":"Bad\nTitle"}]),
        json!([{"field":"reference","title":"Bad\tTitle"}]),
        json!([{"field":"reference","title":long_title}]),
        json!([{"field":"reference"},{"field":"reference","title":"Ref2"}]),
        json!([{"field":"reference","title":"Mid X"},{"field":"x_mm","title":"mid x"}]),
        json!([{"field":"reference","title":"Value"},{"field":"value"}]),
        json!([{"field":"reference","title":"=A"},{"field":"value","title":"=a"}]),
    ] {
        let error = s.execute(super::EXPORT_ASSEMBLY, &json!({"placement_columns":invalid})).unwrap_err();
        assert!(matches!(error, crate::CommandError::InvalidParams(_)), "expected InvalidParams for {invalid}, got {error:?}");
        let direct = s.export_assembly(&json!({"placement_columns":invalid})).unwrap_err();
        assert!(matches!(direct, crate::CommandError::InvalidParams(_)), "direct expected InvalidParams for {invalid}, got {direct:?}");
    }
    for bad_recipe in [json!("00000000-0000-0000-0000-000000000000"), json!("00000000-0000-0000-0000-00000000cafe"), json!(null)] {
        let error = s.execute(super::EXPORT_ASSEMBLY, &json!({"recipe":bad_recipe})).unwrap_err();
        assert!(matches!(error, crate::CommandError::InvalidParams(_)), "expected InvalidParams for recipe {bad_recipe}, got {error:?}");
    }
    assert_eq!(s.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// The published layout schema limits each field to one column, whatever the titles, alongside
/// `uniqueItems`: one `minContains: 2` clause per field under `not`.
#[test]
fn published_placement_columns_schema_limits_each_field_to_one_column() {
    let schema = super::placement_columns_schema();
    assert_eq!(schema["uniqueItems"], true);
    let repeated = schema["not"]["anyOf"].as_array().unwrap();
    let expected: Vec<Value> = super::PlacementField::ALL
        .into_iter()
        .map(|field| json!({"contains":{"required":["field"],"properties":{"field":{"const":field.key()}}},"minContains":2}))
        .collect();
    assert_eq!(repeated, &expected);
    let published = crate::board::output_recipe::schema();
    assert_eq!(published["oneOf"][1]["properties"]["placement_columns"], schema);
}

/// Rewrite selected component references in native project documents and reopen them through the
/// file reader, simulating an external merge that introduced duplicate references.
pub(super) fn reopen_with_rewritten_references(s: &Session, rewrites: &[(usize, &str)]) -> Session {
    let mut docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[crate::persistence::ENTRY_POINT]).unwrap();
    for &(index, reference) in rewrites {
        entry["components"][index]["reference"] = json!(reference);
    }
    docs.insert(crate::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    let loaded = crate::persistence::decode_documents(&docs).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(loaded);
    reopened
}

/// A project with a closed board outline and two placed 10k 0402 resistors at distinct board
/// positions, initially named R5 and R6 (indices 0 and 1).
fn two_placed_resistors() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    crate::board::drc::tests::outline(&mut s);
    let resistor = basic_components("resistor-0402").unwrap();
    for (index, (reference, board_x)) in [("R5", 2 * MM), ("R6", 8 * MM)].into_iter().enumerate() {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":index as i64 * 10 * MM,"y_nm":0}));
        let symbol = last_symbol(&s);
        apply(&mut s, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":"10k"}));
        let component = component_of(&s, &symbol);
        apply(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":resistor.library,"definition":resistor.id,
                "definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
        );
        update(&mut s);
        apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":board_x,"y_nm":0}));
    }
    s
}

/// Deleting a symbol leaves its accepted label on the board until Update PCB. A collision
/// names the duplicate; a lone pending removal is refused as removed, since the drawing could
/// call that part neither fitted nor left out, and draws once Update PCB removes it.
#[test]
fn drawing_rechecks_duplicate_labels_until_pending_removal_is_applied() {
    let draw = super::drawing::EXPORT_ASSEMBLY_DRAWING;
    let base = two_placed_resistors();
    let mut s = reopen_with_rewritten_references(&base, &[(1, "R5")]);
    let symbol = last_symbol(&s);
    let error = s.execute(draw, &json!({})).unwrap_err().to_string();
    assert!(error.contains("R5") && error.contains("Annotate") && !error.contains("Update PCB"), "{error}");
    apply(&mut s, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    assert!(s.project().unwrap().duplicate_references().is_empty());
    let error = s.execute(draw, &json!({})).unwrap_err().to_string();
    assert!(error.contains("R5") && error.contains("Update PCB") && !error.contains("Annotate"), "{error}");
    update(&mut s);
    s.execute(draw, &json!({})).unwrap();

    let mut unique = base;
    let symbol = last_symbol(&unique);
    apply(&mut unique, crate::DELETE_SYMBOL, json!({"symbol":symbol}));
    let error = unique.execute(draw, &json!({})).unwrap_err().to_string();
    assert!(error.contains("R6 removed") && error.contains("Update PCB") && !error.contains("Duplicate"), "{error}");
    update(&mut unique);
    unique.execute(draw, &json!({})).unwrap();
}

/// One placed claimant is enough for a live duplicate to make its drawing label ambiguous.
#[test]
fn drawing_refuses_a_live_duplicate_with_an_unplaced_claimant() {
    let mut base = two_placed_resistors();
    apply(&mut base, PLACE_RESISTOR, json!({"x_nm":20 * MM,"y_nm":0}));
    let mut s = reopen_with_rewritten_references(&base, &[(2, "R5")]);
    let error = s.execute(super::drawing::EXPORT_ASSEMBLY_DRAWING, &json!({})).unwrap_err().to_string();
    assert!(error.contains("R5") && error.contains("Annotate") && !error.contains("Update PCB"), "{error}");
}

/// A project opened with two placed R5s keeps native save and duplicate repair available, while
/// BOM, assembly and assembly-drawing exports refuse naming R5 before repair and succeed after.
#[test]
fn duplicate_references_refuse_assembly_exports_until_repaired() {
    let base = two_placed_resistors();
    let mut s = reopen_with_rewritten_references(&base, &[(1, "R5")]);

    // Native save still works before repair and preserves the duplicate group.
    let saved = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = crate::persistence::decode_documents(&saved).unwrap();
    assert_eq!(reopened.duplicate_references().len(), 1);
    assert_eq!(reopened.duplicate_references()[0].reference, "R5");

    // Every assembly and BOM export path refuses and names R5.
    let check_refused = |err: crate::CommandError, expected: &str| {
        assert!(matches!(&err, crate::CommandError::Unavailable(message) if message.contains(expected)), "{err:?}");
    };
    check_refused(export(&mut s).unwrap_err(), "R5");
    check_refused(s.execute(super::EXPORT_ASSEMBLY, &json!({"dry_run":true})).unwrap_err(), "R5");
    check_refused(s.export_assembly(&json!({})).unwrap_err(), "R5");
    check_refused(s.export_assembly_archive(&json!({})).unwrap_err(), "R5");
    check_refused(s.execute(crate::BOM, &json!({})).unwrap_err(), "R5");
    check_refused(s.execute(crate::BOM, &json!({"grouped":true})).unwrap_err(), "R5");
    check_refused(s.execute(crate::EXPORT_BOM, &json!({"format":"csv"})).unwrap_err(), "R5");
    check_refused(s.execute(crate::EXPORT_BOM, &json!({"format":"csv","grouped":true})).unwrap_err(), "R5");
    check_refused(s.execute(super::drawing::EXPORT_ASSEMBLY_DRAWING, &json!({})).unwrap_err(), "R5");

    // Repair via Reset duplicates only unblocks every export with distinct references.
    let preview = s.execute(crate::annotation::PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    let token = preview["token"].as_str().unwrap().to_owned();
    s.apply(crate::annotation::APPLY, &json!({"token":token})).unwrap();
    assert!(s.project().unwrap().duplicate_references().is_empty());

    let report = export(&mut s).unwrap();
    let placement = lines(&file(&report, "-Placement.csv")).into_iter().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(placement.len(), 3, "{placement:?}");
    assert!(placement[1].starts_with("R1,10k,") && placement[1].contains(",8.0000,0.0000,0,top,"), "{placement:?}");
    assert!(placement[2].starts_with("R5,10k,") && placement[2].contains(",2.0000,0.0000,0,top,"), "{placement:?}");
    let grouped = lines(&file(&report, "-BOM_Grouped.csv")).into_iter().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(grouped.len(), 2, "{grouped:?}");
    assert!(grouped[1].starts_with("\"R1,R5\",10k,"), "{grouped:?}");
    assert!(s.export_assembly_archive(&json!({})).is_ok());
    assert!(s.execute(crate::BOM, &json!({"grouped":true})).is_ok());
    assert!(s.execute(crate::EXPORT_BOM, &json!({"format":"csv","grouped":true})).is_ok());
    assert!(s.execute(super::drawing::EXPORT_ASSEMBLY_DRAWING, &json!({})).is_ok());

    // Multiple duplicate groups are named in natural reference order.
    let multi = valued();
    let mut multi = reopen_with_rewritten_references(&multi.s, &[(0, "R10"), (1, "R10"), (2, "R2"), (3, "R2")]);
    check_refused(export(&mut multi).unwrap_err(), "R2, R10");
}

/// Duplicate-reference refusal applies to references that appear in the selected output:
/// excluded-from-board duplicates do not block export, BOM-excluded duplicates only block
/// exports that emit placement rows, and variant/DNP selection follows the selected output.
#[test]
fn duplicate_reference_refusal_follows_selected_output() {
    let mut base = two_placed_resistors();
    // Add a unique R1 on the board so exports remain non-empty when the R5 pair is excluded.
    let resistor = basic_components("resistor-0402").unwrap();
    apply(&mut base, PLACE_RESISTOR, json!({"x_nm":20 * MM,"y_nm":0}));
    let r1_sym = last_symbol(&base);
    apply(&mut base, SET_SYMBOL_FIELDS, json!({"symbol":r1_sym,"reference":"R1","value":"10k"}));
    let r1_comp = component_of(&base, &r1_sym);
    apply(
        &mut base,
        ASSIGN_FOOTPRINT,
        json!({"component":r1_comp,"library":resistor.library,"definition":resistor.id,
            "definition_revision":resistor.revision,"mapping":{"1":"1","2":"2"}}),
    );
    update(&mut base);
    apply(&mut base, PLACE_ASSIGNED_FOOTPRINT, json!({"component":r1_comp,"x_nm":14 * MM,"y_nm":0}));

    let base_snapshot = base.snapshot().unwrap();
    let fork = || {
        let mut s = Session::default();
        s.open_snapshot(base_snapshot.clone());
        s
    };

    // Both R5s excluded from BOM, still placed: BOM exports succeed while assembly export refuses.
    let mut bom_excluded = fork();
    let syms: Vec<_> = bom_excluded.project().unwrap().symbols().iter().take(2).map(|s| s.id()).collect();
    for sym in &syms {
        metadata(&mut bom_excluded, sym, json!({}), &["exclude_from_bom"]);
    }
    let lite = "00000000-0000-0000-0000-000000000091";
    let dup_ids: Vec<_> = syms.iter().map(|sym| component_of(&bom_excluded, sym)).collect();
    apply(&mut bom_excluded, super::variants::CREATE_VARIANT, json!({"variant":lite,"name":"Lite"}));
    apply(
        &mut bom_excluded,
        super::variants::SET_VARIANT_POPULATION,
        json!({"variant":lite,"population":{dup_ids[0].as_str():false, dup_ids[1].as_str():false}}),
    );
    let mut bom_excluded = reopen_with_rewritten_references(&bom_excluded, &[(1, "R5")]);
    assert!(bom_excluded.execute(crate::BOM, &json!({})).is_ok());
    assert!(bom_excluded.execute(crate::EXPORT_BOM, &json!({"format":"csv","grouped":true})).is_ok());
    let err = export(&mut bom_excluded).unwrap_err().to_string();
    assert!(err.contains("R5"), "{err}");
    // In Lite both R5s are unfitted as well as excluded from BOM, so neither appears in any file.
    assert!(bom_excluded.execute(super::EXPORT_ASSEMBLY, &json!({"variant":lite})).is_ok());

    // One R5 fitted and one DNP: grouped BOM still emits ambiguous R5, so all exports refuse.
    let mut one_dnp = fork();
    let second_sym = one_dnp.project().unwrap().symbols()[1].id();
    metadata(&mut one_dnp, &second_sym, json!({}), &["do_not_populate"]);
    let mut one_dnp = reopen_with_rewritten_references(&one_dnp, &[(1, "R5")]);
    assert!(one_dnp.execute(crate::BOM, &json!({"grouped":true})).unwrap_err().to_string().contains("R5"));
    assert!(one_dnp.execute(crate::EXPORT_BOM, &json!({"format":"csv","grouped":true})).unwrap_err().to_string().contains("R5"));
    assert!(export(&mut one_dnp).unwrap_err().to_string().contains("R5"));

    // Both R5s DNP: grouped BOM omits both R5s and succeeds, while per-part BOM and assembly refuse.
    let mut both_dnp = fork();
    let syms: Vec<_> = both_dnp.project().unwrap().symbols().iter().take(2).map(|s| s.id()).collect();
    for sym in &syms {
        metadata(&mut both_dnp, sym, json!({}), &["do_not_populate"]);
    }
    let mut both_dnp = reopen_with_rewritten_references(&both_dnp, &[(1, "R5")]);
    assert!(both_dnp.execute(crate::BOM, &json!({"grouped":true})).is_ok());
    assert!(both_dnp.execute(crate::EXPORT_BOM, &json!({"format":"csv","grouped":true})).is_ok());
    assert!(both_dnp.execute(crate::BOM, &json!({})).unwrap_err().to_string().contains("R5"));
    assert!(export(&mut both_dnp).unwrap_err().to_string().contains("R5"));

    // Both R5s excluded from the board (and removed by Update PCB): all exports succeed.
    let mut off_board = fork();
    let syms: Vec<_> = off_board.project().unwrap().symbols().iter().take(2).map(|s| s.id()).collect();
    for sym in &syms {
        metadata(&mut off_board, sym, json!({}), &["exclude_from_board"]);
    }
    update(&mut off_board);
    let mut off_board = reopen_with_rewritten_references(&off_board, &[(1, "R5")]);
    assert!(export(&mut off_board).is_ok());
    assert!(off_board.execute(crate::BOM, &json!({})).is_ok());
    assert!(off_board.execute(crate::EXPORT_BOM, &json!({"format":"csv"})).is_ok());
    assert!(off_board.execute(super::drawing::EXPORT_ASSEMBLY_DRAWING, &json!({})).is_ok());
}

/// Only references that more than one part of the project carries are refused: a text the
/// output repeats without a duplicated part behind it, such as two board-only `REF**` labels,
/// passes as it did before.
#[test]
fn duplicate_reference_refusal_names_only_duplicated_part_references() {
    let duplicated: std::collections::BTreeSet<&str> = ["R5", "R10"].into_iter().collect();
    assert!(super::refuse_duplicate_references_with(&duplicated, ["REF**", "REF**", "R1"]).is_ok());
    let refused = super::refuse_duplicate_references_with(&duplicated, ["R10", "R1", "R5", "R10"]).unwrap_err();
    assert!(
        matches!(&refused, crate::CommandError::Unavailable(message) if message.starts_with("Duplicate references in the selected output: R5, R10.")),
        "{refused:?}"
    );
}
