use super::*;

const SHEET: &str = include_str!("../../tests/fixtures/altium-synthetic.SchDoc");
const READER_SHEET: &str = include_str!("../../../altium-ascii/tests/fixtures/reader-connectivity.SchDoc");

#[test]
fn converts_the_reader_sheet_with_distinct_contacts_without_changing_membership() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_altium_ascii::schematic_nets::{PinRef, read_schematic_nets};

    let expected: BTreeSet<_> = read_schematic_nets(READER_SHEET.as_bytes())?.into_values().collect();
    let imported = import(READER_SHEET, "Reader fixture")?;
    let project = imported.project;
    let connectivity = project.connectivity();
    let mut actual = BTreeSet::new();
    for net in &connectivity.nets {
        let mut pins = Vec::new();
        for pin in net {
            let symbol = project.symbol(&symbol_id(pin.symbol)).ok_or("native net references a missing symbol")?;
            pins.push(PinRef { designator: project.reference(symbol).to_owned(), number: pin.number().to_owned() });
        }
        pins.sort_unstable();
        assert!(actual.insert(pins), "duplicate native net");
    }
    assert_eq!(actual, expected);
    assert!(connectivity.unconnected.is_empty());
    assert!(imported.report.notes().any(|(what, count)| what.contains("simulation probes") && count == 1));
    Ok(())
}

#[test]
fn derives_complete_membership_from_richer_synthetic_sheet() -> Result<(), Box<dyn std::error::Error>> {
    let sheet = read_conversion_sheet(SHEET.as_bytes())?;
    let found: BTreeMap<_, Vec<_>> = sheet
        .nets
        .iter()
        .map(|(name, pins)| (name.as_str(), pins.iter().map(|pin| (pin.designator.as_str(), pin.number.as_str())).collect()))
        .collect();
    assert_eq!(
        found,
        BTreeMap::from([
            ("SIGNAL", vec![("R31", "1"), ("R32", "1"), ("R33", "1"), ("R34", "1"), ("R35", "1")]),
            ("NetC21_1", vec![("C21", "1"), ("C22", "1")]),
            ("ALONE", vec![("R36", "1")]),
            ("NetR37_1", vec![("R37", "1")]),
        ])
    );
    Ok(())
}

#[test]
fn creates_editable_project_and_reports_omissions() -> Result<(), Box<dyn std::error::Error>> {
    let imported = import(SHEET, "Synthetic")?;
    let project = imported.project;
    assert_eq!(project.symbols().len(), 9);
    assert_eq!(project.connectivity().unconnected.len(), 1);
    assert!(project.connectivity().nets.iter().any(|net| net.len() == 5));
    assert!(project.connectivity().nets.iter().any(|net| net.len() == 2));
    assert!(imported.report.notes().any(|(what, count)| what.contains("power port graphics") && count == 1));
    assert!(imported.report.notes().any(|(what, count)| what.contains("case variants") && count == 1));
    let power_sheet = SHEET.replacen("ELECTRICAL=4", "ELECTRICAL=7", 1);
    let power_imported = import(&power_sheet, "Power pin")?;
    assert!(power_imported.report.notes().any(|(what, count)| what.contains("power pins") && count == 1));
    let mut shared = crate::kicad_import::Report::default();
    shared.note("shared report path");
    let altium_report: Report = shared;
    assert_eq!(altium_report.to_json(), json!([{"what": "shared report path", "count": 1}]));
    Ok(())
}

#[test]
fn refuses_wrong_or_ambiguous_input_without_replacing_project() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Keep this project"}))?;
    let saved = snapshot(&session)?;
    let revision = session.revision();
    let inputs = [
        (format!("{SHEET}|RECORD=41|TEXT=binary\0invalid\n"), "binary data"),
        (SHEET.replacen("PINLENGTH=5", "PINLENGTH=oops", 1), "whole number"),
        (SHEET.replacen("PARTCOUNT=2", "PARTCOUNT=2|COMPONENTKIND=1", 1), "standard component"),
        (SHEET.replacen("PARTCOUNT=2", "PARTCOUNT=2|ISMIRRORED=T", 1), "mirrored components"),
        (SHEET.replacen("PINLENGTH=5", "PINLENGTH=5|CONNECTTO=GND", 1), "hidden-pin"),
        (format!("{SHEET}|RECORD=25|LOCATION.X=10|LOCATION.Y=30|TEXT=ALONE\n"), "connected labels disagree"),
        (SHEET.replacen("PARTCOUNT=2", "PARTCOUNT=3", 1), "single-unit"),
        (SHEET.replacen("PINCONGLOMERATE=0", "PINCONGLOMERATE=4", 1), "unsupported or hidden pin flags"),
        (format!("{SHEET}|RECORD=999|TEXT=unrecognized\n"), "could change schematic connectivity"),
        (format!("{SHEET}|RECORD=27|LOCATIONCOUNT=2|X1=12|Y1=30|X2=20|Y2=30\n"), "collinear wires overlap"),
        (format!("{SHEET}|RECORD=25|LOCATION.X=15|LOCATION.Y=30|TEXT=CROSS\n"), "ambiguous contact"),
        (format!("{SHEET}|RECORD=29|LOCATION.X=99|LOCATION.Y=99\n"), "junction is not on a wire"),
        (format!("{SHEET}|RECORD=25|LOCATION.X=99|LOCATION.Y=99|TEXT=FLOATING\n"), "net marker is not on a wire"),
        (format!("{SHEET}|RECORD=27|LOCATIONCOUNT=2|X1=80|Y1=80|X2=90|Y2=80\n"), "wire or label group has no terminal"),
        (SHEET.replacen("LOCATION.X=35|LOCATION.Y=30|PINLENGTH=5", "LOCATION.X=15|LOCATION.Y=30|PINLENGTH=5", 1), "coincident pin ends"),
        (SHEET.replacen("TEXT=ALONE", "TEXT=netc21_1", 1), "authored and automatic net names collide"),
    ];
    for (text, reason) in inputs {
        let result = session.execute(IMPORT, &json!({"text":text}));
        let error = result.err().ok_or("ambiguous import succeeded")?;
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(revision, session.revision());
        assert!(Arc::ptr_eq(&saved, &snapshot(&session)?));
    }
    Ok(())
}

#[test]
fn bounded_input_and_single_undoable_import() -> Result<(), Box<dyn std::error::Error>> {
    let oversized = " ".repeat(MAX_TEXT_BYTES + 1);
    assert!(matches!(import(&oversized, "Too big"), Err(CommandError::CapExceeded(_))));
    let mut too_many_parts = String::from("|HEADER=Cap test\n");
    for _ in 0..513 {
        too_many_parts.push_str("|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=0\n");
    }
    assert!(matches!(import(&too_many_parts, "Too many parts"), Err(CommandError::CapExceeded(_))));
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Previous"}))?;
    let reply = session.execute(IMPORT, &json!({"name":"Synthetic", "text":SHEET}))?;
    assert!(reply["report"].is_array());
    session.apply("edit.undo", &Value::Null)?;
    assert!(snapshot(&session)?.symbols().is_empty());
    Ok(())
}
