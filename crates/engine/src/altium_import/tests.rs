use super::*;

const SHEET: &str = include_str!("../../tests/fixtures/altium-synthetic.SchDoc");
const READER_SHEET: &str = include_str!("../../../altium-ascii/tests/fixtures/reader-connectivity.SchDoc");

#[test]
fn converts_the_p1_reader_fixture_without_changing_membership() -> Result<(), Box<dyn std::error::Error>> {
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
        (SHEET.replacen("PINLENGTH=5", "PINLENGTH=5|CONNECTTO=GND", 1), "hidden-pin"),
        (format!("{SHEET}|RECORD=25|LOCATION.X=10|LOCATION.Y=30|TEXT=ALONE\n"), "connected labels disagree"),
        (SHEET.replacen("PARTCOUNT=2", "PARTCOUNT=3", 1), "single-unit"),
        (SHEET.replacen("PINCONGLOMERATE=0", "PINCONGLOMERATE=4", 1), "unsupported or hidden pin flags"),
        (format!("{SHEET}|RECORD=999|TEXT=unrecognized\n"), "could change schematic connectivity"),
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
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Previous"}))?;
    let reply = session.execute(IMPORT, &json!({"name":"Synthetic", "text":SHEET}))?;
    assert!(reply["report"].is_array());
    let revision = session.revision();
    session.apply("edit.undo", &json!({"expected_revision":revision}))?;
    assert!(snapshot(&session)?.symbols().is_empty());
    Ok(())
}
