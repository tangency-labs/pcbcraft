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
    let authored: BTreeSet<_> = sheet.labels.values().map(String::as_str).collect();
    let mut named = BTreeMap::new();
    let mut unnamed = BTreeSet::new();
    for (name, pins) in &sheet.nets {
        let group: Vec<_> = pins.iter().map(|pin| (pin.designator.as_str(), pin.number.as_str())).collect();
        if authored.contains(name.as_str()) {
            named.insert(name.as_str(), group);
        } else {
            assert!(name.starts_with(' '), "unnamed group key should not collide with authored labels: {name}");
            assert!(unnamed.insert(group));
        }
    }
    assert_eq!(
        named,
        BTreeMap::from([("SIGNAL", vec![("R31", "1"), ("R32", "1"), ("R33", "1"), ("R34", "1"), ("R35", "1")]), ("ALONE", vec![("R36", "1")])])
    );
    assert_eq!(unnamed, BTreeSet::from([vec![("C21", "1"), ("C22", "1")], vec![("R37", "1")]]));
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
        (SHEET.replacen("LOCATIONCOUNT=2|X1=10|Y1=30|X2=30|Y2=30", "LOCATIONCOUNT=1|X1=10|Y1=30", 1), "outside the reader limits"),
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

fn staircase_wire(vertices: usize, step: i64) -> (String, (i64, i64)) {
    use std::fmt::Write as _;

    let (mut x, mut y) = (0i64, 0i64);
    let mut record = format!("|RECORD=27|LOCATIONCOUNT={vertices}|X1=0|Y1=0");
    for index in 2..=vertices {
        if index % 2 == 0 {
            x += step;
        } else {
            y += step;
        }
        let _ = write!(record, "|X{index}={x}|Y{index}={y}");
    }
    record.push('\n');
    (record, (x, y))
}

#[test]
fn raw_and_split_wire_segment_caps_return_cap_exceeded() {
    let base = "\
|HEADER=Segment cap test
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=-1|LOCATION.Y=0
|RECORD=34|OWNERINDEX=0|TEXT=R1
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=-1|LOCATION.Y=0|PINLENGTH=1|PINCONGLOMERATE=0|ELECTRICAL=4
";
    let (raw_over, _) = staircase_wire(4_002, 1);
    assert!(matches!(import(&format!("{base}{raw_over}"), "Raw wire cap"), Err(CommandError::CapExceeded(_))));

    let (raw_at_limit, (end_x, end_y)) = staircase_wire(4_001, 2);
    let multi_raw = format!("{base}{raw_at_limit}|RECORD=27|LOCATIONCOUNT=2|X1={end_x}|Y1={end_y}|X2={}|Y2={end_y}\n", end_x + 2);
    assert!(matches!(import(&multi_raw, "Multi raw wire cap"), Err(CommandError::CapExceeded(_))));

    // 4,000 raw segments with a pin splitting the first 2-unit leg into two -> 4,001 split segments.
    let mid_pin = "|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=1|LOCATION.Y=-1|PINLENGTH=1|PINCONGLOMERATE=1|ELECTRICAL=4\n";
    let split_over = format!("{base}{mid_pin}{raw_at_limit}");
    assert!(matches!(import(&split_over, "Split wire cap"), Err(CommandError::CapExceeded(_))));

    let malformed = format!("{base}|RECORD=27|LOCATIONCOUNT=1|X1=0|Y1=0\n");
    assert!(matches!(import(&malformed, "Malformed wire"), Err(CommandError::InvalidParams(_))));
}

#[test]
fn counts_case_variant_substitutions_against_final_spelling() -> Result<(), Box<dyn std::error::Error>> {
    let base = "\
|HEADER=Case substitution count test
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=0
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=10
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=20
|RECORD=34|OWNERINDEX=0|TEXT=R1
|RECORD=34|OWNERINDEX=1|TEXT=R2
|RECORD=34|OWNERINDEX=2|TEXT=R3
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=0|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=10|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=2|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=20|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=27|LOCATIONCOUNT=2|X1=5|Y1=0|X2=10|Y2=0
|RECORD=27|LOCATIONCOUNT=2|X1=5|Y1=10|X2=10|Y2=10
|RECORD=27|LOCATIONCOUNT=2|X1=5|Y1=20|X2=10|Y2=20
";
    for order in [["signal", "signal", "SIGNAL"], ["SIGNAL", "signal", "signal"], ["signal", "SIGNAL", "signal"]] {
        let [a, b, c] = order;
        let sheet = format!(
            "{base}|RECORD=25|LOCATION.X=10|LOCATION.Y=0|TEXT={a}\n\
             |RECORD=25|LOCATION.X=10|LOCATION.Y=10|TEXT={b}\n\
             |RECORD=25|LOCATION.X=10|LOCATION.Y=20|TEXT={c}\n"
        );
        let imported = import(&sheet, "Case counts")?;
        assert!(imported.report.notes().any(|(what, count)| what.contains("case variants") && count == 2), "{order:?}: {:?}", imported.report);
        let connectivity = imported.project.connectivity();
        assert_eq!(connectivity.nets.len(), 1);
        assert_eq!(connectivity.nets[0].len(), 3);
        assert!(connectivity.net_names(0).iter().any(|name| name == "SIGNAL"));
    }
    Ok(())
}

#[test]
fn keeps_unnamed_group_with_multiple_pins_on_one_component() -> Result<(), Box<dyn std::error::Error>> {
    let sheet = "\
|HEADER=Same-component unnamed group test
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=0
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=30|LOCATION.Y=0
|RECORD=34|OWNERINDEX=0|TEXT=U1
|RECORD=34|OWNERINDEX=1|TEXT=R1
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=0|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=0|LOCATION.Y=10|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=30|LOCATION.Y=0|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=27|LOCATIONCOUNT=2|X1=5|Y1=0|X2=5|Y2=10
|RECORD=27|LOCATIONCOUNT=2|X1=35|Y1=0|X2=40|Y2=0
|RECORD=25|LOCATION.X=40|LOCATION.Y=0|TEXT=NetU1_1
";
    let imported = import(sheet, "Same component unnamed net")?;
    let project = imported.project;
    let connectivity = project.connectivity();
    assert!(connectivity.unconnected.is_empty());
    let mut groups: Vec<Vec<(String, String)>> = connectivity
        .nets
        .iter()
        .map(|net| {
            let mut pins: Vec<_> = net
                .iter()
                .map(|pin| (project.reference(project.symbol(&symbol_id(pin.symbol)).unwrap()).to_owned(), pin.number().to_owned()))
                .collect();
            pins.sort_unstable();
            pins
        })
        .collect();
    groups.sort_unstable();
    assert_eq!(groups, vec![vec![("R1".into(), "1".into())], vec![("U1".into(), "1".into()), ("U1".into(), "2".into())]]);
    Ok(())
}

#[test]
fn accepts_net_marker_directly_on_pin_without_wire() -> Result<(), Box<dyn std::error::Error>> {
    let sheet = "\
|HEADER=Direct pin marker test
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=0
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=10
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=20
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=30
|RECORD=34|OWNERINDEX=0|TEXT=R1
|RECORD=34|OWNERINDEX=1|TEXT=R2
|RECORD=34|OWNERINDEX=2|TEXT=R3
|RECORD=34|OWNERINDEX=3|TEXT=R4
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=0|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=10|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=2|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=20|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=3|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=30|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=25|LOCATION.X=5|LOCATION.Y=0|TEXT=PIN_ONLY
|RECORD=25|LOCATION.X=5|LOCATION.Y=10|TEXT=link
|RECORD=25|LOCATION.X=5|LOCATION.Y=20|TEXT=LINK
|RECORD=17|LOCATION.X=5|LOCATION.Y=30|TEXT=LINK
";
    let imported = import(sheet, "Direct pin markers")?;
    let project = imported.project;
    let connectivity = project.connectivity();
    assert!(connectivity.unconnected.is_empty());
    let mut by_name = BTreeMap::new();
    for (index, net) in connectivity.nets.iter().enumerate() {
        let mut pins: Vec<_> =
            net.iter().map(|pin| (project.reference(project.symbol(&symbol_id(pin.symbol)).unwrap()).to_owned(), pin.number().to_owned())).collect();
        pins.sort_unstable();
        by_name.insert(connectivity.net_names(index)[0].to_owned(), pins);
    }
    assert_eq!(
        by_name,
        BTreeMap::from([
            ("LINK".into(), vec![("R2".into(), "1".into()), ("R3".into(), "1".into()), ("R4".into(), "1".into())]),
            ("PIN_ONLY".into(), vec![("R1".into(), "1".into())]),
        ])
    );
    assert!(imported.report.notes().any(|(what, count)| what.contains("case variants") && count == 1));
    assert!(imported.report.notes().any(|(what, count)| what.contains("power port graphics") && count == 1));

    let floating = format!("{sheet}|RECORD=25|LOCATION.X=50|LOCATION.Y=50|TEXT=NOWHERE\n");
    let err = import(&floating, "Floating marker").unwrap_err();
    assert!(err.to_string().contains("net marker is not on a wire"), "{err}");
    Ok(())
}

#[test]
fn preserves_source_reference_prefix_for_annotation_and_avoids_collisions() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::default();
    session.execute(IMPORT, &json!({"name": "Synthetic", "text": SHEET}))?;
    let project = snapshot(&session)?;
    for symbol in project.symbols() {
        let reference = project.reference(symbol);
        let expected_prefix = if reference.starts_with('R') { "R" } else { "C" };
        assert_eq!(symbol.definition.reference_prefix(), expected_prefix, "prefix for {reference}");
    }
    let preview = session.execute(crate::annotation::PREVIEW, &json!({"options": {"renumber_unlocked": true}}))?;
    assert_eq!(preview["annotation_preview"]["errors"], json!([]));
    let rows = preview["annotation_preview"]["rows"].as_array().ok_or("missing annotation preview rows")?;
    assert_eq!(rows.len(), 9);
    for row in rows {
        let current = row["current"].as_str().ok_or("missing current reference")?;
        let proposed = row["proposed"].as_str().ok_or("missing proposed reference")?;
        let expected_prefix = if current.starts_with('R') { "R" } else { "C" };
        assert!(proposed.starts_with(expected_prefix), "current={current}, proposed={proposed}");
        assert!(!proposed.starts_with("AA"), "temporary prefix leaked: current={current}, proposed={proposed}");
    }

    let ordered = "\
|HEADER=Out-of-order references test
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=0
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=10
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=20
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=30
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=40
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=50
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=60
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=70
|RECORD=34|OWNERINDEX=0|TEXT=R2
|RECORD=34|OWNERINDEX=1|TEXT=R1
|RECORD=34|OWNERINDEX=2|TEXT=R3
|RECORD=34|OWNERINDEX=3|TEXT=123
|RECORD=34|OWNERINDEX=4|TEXT=U1
|RECORD=34|OWNERINDEX=5|TEXT=tp9
|RECORD=34|OWNERINDEX=6|TEXT=RELAY5
|RECORD=34|OWNERINDEX=7|TEXT=R10A
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=0|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=10|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=2|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=20|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=3|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=30|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=4|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=40|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=5|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=50|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=6|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=60|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
|RECORD=2|OWNERINDEX=7|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=70|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
";
    let imported = import(ordered, "Out of order references")?;
    let prefixes: BTreeMap<_, _> =
        imported.project.symbols().iter().map(|symbol| (imported.project.reference(symbol), symbol.definition.reference_prefix())).collect();
    let actual: BTreeMap<_, _> = prefixes.iter().map(|(reference, prefix)| (reference.as_str(), *prefix)).collect();
    assert_eq!(
        actual,
        BTreeMap::from([("R2", "R"), ("R1", "R"), ("R3", "R"), ("123", "U"), ("U1", "U"), ("tp9", "TP"), ("RELAY5", "RELA"), ("R10A", "R")])
    );
    Ok(())
}

#[test]
fn refuses_variable_syntax_in_net_labels_and_keeps_other_names_literal() -> Result<(), Box<dyn std::error::Error>> {
    let base = "\
|HEADER=Literal net label test
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X=0|LOCATION.Y=0
|RECORD=34|OWNERINDEX=0|TEXT=R1
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=0|LOCATION.Y=0|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4
";
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "Keep this project"}))?;
    let saved = snapshot(&session)?;
    let revision = session.revision();

    for (record, label, project_name) in [
        (25, "${PROJECTNAME}", "Demo"),
        (25, "${PROJECTNAME}", "${PROJECTNAME}"),
        (25, "${CUSTOM}", "Demo"),
        (25, "NET_${PROJECTNAME}", "Demo"),
        (25, "A@@B${unclosed", "Demo"),
        (17, "${PROJECTNAME}", "Demo"),
    ] {
        let sheet = format!("{base}|RECORD={record}|LOCATION.X=5|LOCATION.Y=0|TEXT={label}\n");
        let error = import(&sheet, project_name).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "label={label}: {error}");
        assert!(error.to_string().contains("cannot be kept literal in the native format"), "label={label}: {error}");
        assert!(!error.to_string().contains("differs in the native project"), "expected pre-scratch refusal for {label}: {error}");

        let session_err = session.execute(IMPORT, &json!({"name": project_name, "text": sheet})).unwrap_err();
        assert!(session_err.to_string().contains("cannot be kept literal in the native format"), "{session_err}");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&saved, &snapshot(&session)?));
    }

    for label in ["SIG", "$SIG", "@project.Name", "~{RESET}"] {
        let sheet = format!("{base}|RECORD=25|LOCATION.X=5|LOCATION.Y=0|TEXT={label}\n");
        let imported = import(&sheet, "Demo")?;
        let connectivity = imported.project.connectivity();
        assert_eq!(connectivity.nets.len(), 1);
        assert!(connectivity.net_names(0).iter().any(|name| name == label), "label={label}");
        let renamed = imported.project.renamed("Renamed")?;
        assert!(renamed.connectivity().net_names(0).iter().any(|name| name == label), "renamed label={label}");
    }
    Ok(())
}
