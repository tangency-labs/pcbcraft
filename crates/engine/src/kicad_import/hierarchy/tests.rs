use super::*;
use crate::hierarchy::PinEdge;

const ROOT: &str = "30000000-0000-4000-8000-000000000000";
const A: &str = "30000000-0000-4000-8000-000000000001";
const B: &str = "30000000-0000-4000-8000-000000000002";

fn block(id: &str, file: &str) -> String {
    format!(r#"(sheet (uuid "{id}") (at 10 20) (size 25 25) (property "Sheetname" "Child") (property "Sheetfile" "{file}"))"#)
}

fn project(items: &str) -> String {
    format!(r#"(kicad_sch (uuid "{ROOT}") {items})"#)
}

#[test]
fn sheet_and_hierarchy_read_limits_are_independent() {
    let root = project(&block(A, "child.kicad_sch"));
    let sheets = load("root.kicad_sch", |file, allowance| {
        assert_eq!(allowance, MAX_TEXT_BYTES);
        if file == "root.kicad_sch" { Ok(root.clone() + &" ".repeat(allowance - root.len())) } else { Ok("(kicad_sch)".into()) }
    })
    .unwrap();
    assert_eq!(sheets.len(), 2);

    let error = load("root.kicad_sch", |_, allowance| Ok(" ".repeat(allowance + 1))).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(message) if message.contains("sheet exceeds")));

    let mut loader = Loader {
        read: |_: &str, allowance| {
            assert_eq!(allowance, 10);
            Ok("(kicad_sch)".into())
        },
        files: BTreeMap::new(),
        active: BTreeSet::new(),
        paths: BTreeSet::new(),
        occurrences: Vec::new(),
        remaining: 10,
    };
    assert!(matches!(loader.source("last.kicad_sch"), Err(CommandError::CapExceeded(message)) if message.contains("hierarchy exceeds")));
}

#[test]
fn repeated_source_is_read_once_and_each_occurrence_uses_its_own_record() {
    let root = project(&format!("{} {}", block(A, "child.kicad_sch"), block(B, "./child.kicad_sch")));
    let child = format!(
        r#"(kicad_sch (symbol (lib_id "Example:TwoUnit") (at 40 40 0) (unit 2)
           (instances (project "Root" (path "/{ROOT}/{B}" (reference "U3") (unit 1))
                                      (path "/{ROOT}/{A}" (reference "U2"))))))"#
    );
    let mut reads = Vec::new();
    let sheets = load("project/root.kicad_sch", |file, _| {
        reads.push(file.to_owned());
        match file {
            "project/root.kicad_sch" => Ok(root.clone()),
            "project/child.kicad_sch" => Ok(child.clone()),
            _ => Err("missing sheet".into()),
        }
    })
    .unwrap();
    assert_eq!(reads, ["project/root.kicad_sch", "project/child.kicad_sch"]);
    assert_eq!(sheets[1].parent, Some((0, 0)));
    assert_eq!(sheets[2].parent, Some((0, 1)));
    assert_eq!(sheets[1].instance_path, format!("/{ROOT}/{A}"));
    assert_eq!(sheets[2].instance_path, format!("/{ROOT}/{B}"));
    assert_eq!(sheets[1].placements, [("U2".to_owned(), 2)]);
    assert_eq!(sheets[2].placements, [("U3".to_owned(), 1)]);
    assert!(Arc::ptr_eq(&sheets[1].source, &sheets[2].source));
}

#[test]
fn missing_paths_cycles_and_escapes_report_the_source_file() {
    let root = project(&block(A, "detail/child.kicad_sch"));
    let read_root = |file: &str| (file == "root.kicad_sch").then(|| root.clone());
    let missing = load("root.kicad_sch", |file, _| read_root(file).ok_or_else(|| "missing sheet".into())).unwrap_err();
    assert!(missing.to_string().contains("detail/child.kicad_sch: missing sheet"));

    let cycle = project(&block(B, "../root.kicad_sch"));
    let looped = load("root.kicad_sch", |file, _| Ok(read_root(file).unwrap_or_else(|| cycle.clone()))).unwrap_err();
    assert!(looped.to_string().contains("root.kicad_sch: a sheet cycle"));
    assert!(looped.to_string().contains(&format!("/{ROOT}/{A}/{B}")));

    let escape = project(&block(B, "../../private.kicad_sch"));
    let invalid = load("root.kicad_sch", |file, _| Ok(read_root(file).unwrap_or_else(|| escape.clone()))).unwrap_err();
    assert!(invalid.to_string().contains("detail/child.kicad_sch: invalid child path"));
}

#[test]
fn invalid_or_duplicate_occurrences_are_rejected() {
    let duplicate = project(&format!("{} {}", block(A, "first.kicad_sch"), block(A, "second.kicad_sch")));
    let error = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { duplicate.clone() } else { "(kicad_sch)".into() })).unwrap_err();
    assert!(error.to_string().contains("second.kicad_sch: duplicate sheet occurrence"));

    let one = project(&block(A, "child.kicad_sch"));
    let other_project = format!(
        r#"(kicad_sch (symbol (lib_id "Example:R") (at 0 0 0)
           (instances (project "Elsewhere" (path "/{ROOT}/{B}" (reference "R8") (unit 1))))))"#
    );
    let error = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { one.clone() } else { other_project.clone() })).unwrap_err();
    assert!(error.to_string().contains(&format!("child.kicad_sch (/{ROOT}/{A}): no matching instance record")));
}

#[test]
fn native_sheet_interface_keeps_pins_at_source_coordinates_after_reopen() {
    let root = project(&format!(
        r#"(sheet (uuid "{A}") (at 10 20) (size 25 25)
          (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
          (pin "OUT" output (at 35 23.23 0))
          (pin "TOP" input (at 14.2 20 90)))"#
    ));
    let child = r#"(kicad_sch
        (hierarchical_label "OUT" (shape output) (at 40 45 180))
        (hierarchical_label "OUT" (shape output) (at 50 55 180))
        (hierarchical_label "TOP" (shape input) (at 50 45 0)))"#;
    let occurrences = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.to_owned() })).unwrap();
    let project = Arc::new(build_sheet_structure(&occurrences, "Interfaces").unwrap());
    let docs = crate::persistence::encode_documents(project.clone()).unwrap_or_else(|error| panic!("encode sheets: {error}"));
    let mut encoder = crate::persistence::DocumentsEncoder::new(project);
    let incremental = (0..10_000).find_map(|_| encoder.step(1).unwrap_or_else(|error| panic!("encode sheet: {error}")));
    assert_eq!(incremental.as_ref(), Some(&docs));
    let reopened = crate::persistence::decode_documents(&docs).unwrap();
    let block = &reopened.sheet_symbols()[0];
    let mut pins = reopened.sheet_pins(block);
    let right = pins.next().unwrap();
    assert_eq!(right.edge, PinEdge::Right);
    assert_eq!(right.at, Point { x_nm: 35_000_000, y_nm: 23_230_000 });
    let top = pins.next().unwrap();
    assert_eq!(top.edge, PinEdge::Top);
    assert_eq!(top.at, Point { x_nm: 14_200_000, y_nm: 20_000_000 });
    let target = reopened.child_sheet(block.id).unwrap();
    let child = reopened.for_sheet(target).unwrap();
    assert_eq!(child.hierarchical_labels().len(), 2);
    assert_eq!(child.net_labels()[0].name, "OUT");
    assert_eq!(child.net_labels()[0].at, Point { x_nm: 50_000_000, y_nm: 55_000_000 });

    let resized = reopened
        .resized_sheet_symbol(
            &format!("sheet-symbol-{}", block.id),
            Point { x_nm: 15_000_000, y_nm: 25_000_000 },
            Point { x_nm: 30_000_000, y_nm: 30_000_000 },
        )
        .unwrap();
    let points: Vec<_> = resized.sheet_pins(&resized.sheet_symbols()[0]).map(|pin| pin.at).collect();
    assert_eq!(points, [Point { x_nm: 45_000_000, y_nm: 28_230_000 }, Point { x_nm: 19_200_000, y_nm: 25_000_000 }]);

    let path = format!("sheets/{}.json", target.id());
    let other_headers: Vec<_> = docs
        .iter()
        .filter(|(name, _)| name.starts_with("sheets/") && *name != &path)
        .map(|(_, bytes)| serde_json::from_slice::<serde_json::Value>(bytes).map(|doc| doc["format"].clone()))
        .collect::<Result<_, _>>()
        .unwrap_or_else(|error| panic!("decode sheet header: {error}"));
    assert_eq!(other_headers, [serde_json::json!("pcbcraft-sheet/10")]);

    let mut invalid = docs;
    let document: serde_json::Value = serde_json::from_slice(&invalid[&path]).unwrap();
    assert_eq!(document["format"], "pcbcraft-sheet/11");
    let mut downgraded = document;
    downgraded["format"] = serde_json::json!("pcbcraft-sheet/10");
    invalid.insert(path, serde_json::to_vec(&downgraded).unwrap());
    assert!(crate::persistence::decode_documents(&invalid).unwrap_err().contains("explicit parent pin positions"));
}

#[test]
fn repeated_sheets_import_wires_ports_and_scoped_nets_as_one_project() {
    const LIBRARY: &str = r##"(lib_symbols
        (symbol "Fixture:Tap" (property "Reference" "X")
            (symbol "Tap_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1"))))
        (symbol "Fixture:Bias" (power local) (property "Reference" "#PWR")
            (symbol "Bias_1_1" (pin power_in line (at 0 0 0) (length 0) (name "BIAS") (number "1")))))"##;
    let branch = |id, y| {
        format!(
            r#"(sheet (uuid "{id}") (at 10 {y}) (size 25 15)
            (property "Sheetname" "Branch") (property "Sheetfile" "branch.kicad_sch")
            (pin "SIGNAL" input (at 10 {} 180)))"#,
            y + 3
        )
    };
    let root = project(&format!(
        r#"{LIBRARY} {} {}
        (symbol (lib_id "Fixture:Tap") (at 5 23 0) (property "Reference" "X1"))
        (symbol (lib_id "Fixture:Tap") (at 5 43 0) (property "Reference" "X2"))
        (wire (pts (xy 5 23) (xy 10 23)))
        (wire (pts (xy 5 43) (xy 10 43)))"#,
        branch(A, 20),
        branch(B, 40)
    ));
    let instance = |x, y, a, b| {
        format!(
            r#"(symbol (lib_id "Fixture:Tap") (at {x} {y} 0) (unit 1)
             (instances (project "Fixture" (path "/{ROOT}/{A}" (reference "X{a}") (unit 1))
             (path "/{ROOT}/{B}" (reference "X{b}") (unit 1)))))"#
        )
    };
    let power = |x, a, b| {
        format!(
            r##"(symbol (lib_id "Fixture:Bias") (at {x} 60 0) (unit 1) (property "Value" "BIAS")
             (instances (project "Fixture" (path "/{ROOT}/{A}" (reference "#PWR0{a}") (unit 1))
             (path "/{ROOT}/{B}" (reference "#PWR0{b}") (unit 1)))))"##
        )
    };
    let child = format!(
        r#"(kicad_sch (generator_version "10.0") {LIBRARY} {} {} {} {} {} {} {} {}
          (hierarchical_label "SIGNAL" (shape input) (at 35 40 270) (effects (justify left)))
          (wire (pts (xy 35 40) (xy 40 40)))
          (global_label "GLOBAL" (shape input) (at 40 45 0))
          (label "GLOBAL" (at 45 45 0))
          (label "BIAS" (at 55 61 0))
          (label "LOCAL" (at 40 50 0))
          (label "LOCAL" (at 50 50 0)))"#,
        instance(40, 40, 3, 4),
        instance(40, 45, 5, 6),
        instance(40, 50, 7, 8),
        instance(50, 50, 9, 10),
        instance(45, 45, 11, 12),
        instance(55, 61, 13, 14),
        power(60, 1, 2),
        power(70, 3, 4)
    );
    let sources = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
    let result = import(&sources, "Repeated sheets").unwrap();
    let docs = crate::persistence::encode_documents(result.project).unwrap();
    let project = crate::persistence::decode_documents(&docs).unwrap();
    let expected = BTreeSet::from([
        BTreeSet::from(["X1".to_owned(), "X3".to_owned()]),
        BTreeSet::from(["X2".to_owned(), "X4".to_owned()]),
        BTreeSet::from(["X5".to_owned(), "X6".to_owned(), "X11".to_owned(), "X12".to_owned()]),
        BTreeSet::from(["X7".to_owned(), "X9".to_owned()]),
        BTreeSet::from(["X8".to_owned(), "X10".to_owned()]),
        BTreeSet::from(["#PWR01".to_owned(), "#PWR03".to_owned(), "X13".to_owned()]),
        BTreeSet::from(["#PWR02".to_owned(), "#PWR04".to_owned(), "X14".to_owned()]),
    ]);
    let groups = project
        .electrical_connectivity()
        .nets
        .iter()
        .filter(|net| !net.is_empty())
        .map(|net| {
            net.iter()
                .map(|pin| project.reference(project.all_symbols().find(|symbol| symbol.ordinal == pin.symbol).unwrap()))
                .collect::<BTreeSet<_>>()
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(groups, expected);
    assert_eq!(project.sheets().count(), 3);
    for child in project.sheets.iter().skip(1) {
        assert_eq!(child.labels[0].orientation(), PinOrientation::Up);
        assert_eq!(child.labels[0].parent_pin.unwrap().edge, PinEdge::Left);
    }
}

#[test]
fn root_legacy_annotations_resolve_each_child_occurrence() {
    let symbol_id = "30000000-0000-4000-8000-000000000003";
    let root = project(&format!(
        r#"{} {}
        (symbol_instances (path "/{A}/{symbol_id}" (reference "U2") (unit 2))
                          (path "/{B}/{symbol_id}" (reference "U3") (unit 1)))"#,
        block(A, "child.kicad_sch"),
        block(B, "child.kicad_sch")
    ));
    let child = format!(
        r#"(kicad_sch (symbol (lib_id "Example:TwoUnit") (at 40 40 0) (unit 1)
        (uuid "{symbol_id}") (property "Reference" "U?")))"#
    );
    let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
    assert_eq!(sheets[1].placements, [("U2".into(), 2)]);
    assert_eq!(sheets[2].placements, [("U3".into(), 1)]);
}

#[test]
fn annotated_units_on_different_sheets_share_a_component_and_reserve_future_references() {
    let lib = r#"(lib_symbols (symbol "Fixture:Pair" (property "Reference" "U")
        (symbol "Pair_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1")))
        (symbol "Pair_2_1" (pin passive line (at 0 0 0) (length 2.54) (number "2")))))"#;
    let root = project(&format!(
        r#"{lib} {}
        (symbol (lib_id "Fixture:Pair") (at 30 60 0) (unit 1) (property "Reference" "U1"))
        (symbol (lib_id "Fixture:Pair") (at 45 60 0) (unit 1) (property "Reference" "U?"))"#,
        block(A, "child.kicad_sch")
    ));
    let child = format!(
        r#"(kicad_sch {lib}
        (symbol (lib_id "Fixture:Pair") (at 30 60 0) (unit 2) (property "Reference" "U1"))
        (symbol (lib_id "Fixture:Pair") (at 45 60 0) (unit 1) (property "Reference" "U2")))"#
    );
    let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
    let imported = import(&sheets, "Shared units").unwrap();
    let project = crate::persistence::decode_documents(&crate::persistence::encode_documents(imported.project).unwrap()).unwrap();
    let child = project.for_sheet(project.child_sheet(project.sheet_symbols()[0].id).unwrap()).unwrap();
    assert_eq!(project.components.len(), 3);
    let parent_unit = project.symbols().iter().find(|symbol| project.reference(symbol) == "U1").unwrap();
    let child_unit = child.symbols().iter().find(|symbol| child.reference(symbol) == "U1").unwrap();
    assert_eq!(parent_unit.component, child_unit.component);
    assert_ne!(parent_unit.unit, child_unit.unit);
    assert!(child.symbols().iter().any(|symbol| child.reference(symbol) == "U2"));
    assert!(project.symbols().iter().any(|symbol| project.reference(symbol) == "U3"));
}

/// Units of one part on two sheets each set their own pins' functions (#1921). Where the sheets hold
/// different copies of the symbol, the part keeps the first copy, and a function only the second
/// declares is left out and reported rather than refusing the file, also for pins without a name.
#[test]
fn units_on_different_sheets_choose_alternate_pin_functions() {
    let lib = |names: [&str; 2], alternate: &str| {
        let [first, second] = names;
        format!(
            r#"(lib_symbols (symbol "Fixture:Pair" (property "Reference" "U")
            (symbol "Pair_1_1" (pin input line (at 0 0 0) (length 2.54) (name "{first}") (number "1") {alternate}))
            (symbol "Pair_2_1" (pin input line (at 0 0 0) (length 2.54) (name "{second}") (number "2") {alternate}))))"#
        )
    };
    let alternate = r#"(alternate "ALT" output line)"#;
    let placed = |unit: u32| {
        format!(
            r#"(symbol (lib_id "Fixture:Pair") (at 30 60 0) (unit {unit}) (property "Reference" "U1")
            (pin "1" (alternate "ALT")) (pin "2" (alternate "ALT")))"#
        )
    };
    for (names, first, expected, left_out) in [
        (["I", "J"], alternate, ["ALT", "ALT"], 0),
        (["I", "J"], "", ["I", "J"], 1),
        (["", ""], alternate, ["ALT", "ALT"], 0),
        (["", ""], "", ["", ""], 1),
    ] {
        let root = project(&format!("{} {} {}", lib(names, first), placed(1), block(A, "child.kicad_sch")));
        let child = format!("(kicad_sch {} {})", lib(names, alternate), placed(2));
        let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
        let imported = import(&sheets, "Shared units").unwrap();
        let reopened = crate::persistence::decode_documents(&crate::persistence::encode_documents(imported.project).unwrap()).unwrap();
        assert_eq!(reopened.components.len(), 1);
        let part = reopened.components.values().next().unwrap();
        let names: Vec<_> = part.definition.pins().iter().map(|pin| reopened.effective_pin(part, pin).0.unwrap_or_default()).collect();
        assert_eq!(names, expected);
        let notes = imported.report.notes().filter(|(note, _)| note.contains("chosen for U1 pin 2 left out")).count();
        assert_eq!(notes, left_out, "{:?}", imported.report);
    }
}

#[test]
fn imported_port_rename_updates_only_its_repeated_anchors_and_allocates_distinct_pins() {
    let root = project(&format!(
        r#"(sheet (uuid "{A}") (at 10 20) (size 25 25)
        (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
        (pin "OUT" output (at 35 25.08 0)))"#
    ));
    let child = r#"(kicad_sch
        (hierarchical_label "OUT" (shape output) (at 40 45 0))
        (hierarchical_label "OUT" (shape output) (at 50 55 0))
        (label "OUT" (at 55 55 0)))"#;
    let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.to_owned() })).unwrap();
    let imported = import(&sheets, "Repeat port").unwrap();
    let project = crate::persistence::decode_documents(&crate::persistence::encode_documents(imported.project).unwrap()).unwrap();
    let target = project.child_sheet(project.sheet_symbols()[0].id).unwrap();
    let port = project.for_sheet(target).unwrap().hierarchical_labels()[0].clone();
    let [alias] = port.imported_aliases.as_slice() else {
        panic!("one imported alias expected");
    };
    let mut session = Session::default();
    session.open_snapshot(project);
    session
        .apply(
            crate::hierarchy::EDIT_LABEL,
            &json!({"sheet":target.id(), "id":format!("label-{}", port.id), "name":"DATA",
        "direction":"output", "x_nm":port.at.x_nm, "y_nm":port.at.y_nm, "expected_revision":session.revision()}),
        )
        .unwrap();
    let project = session.snapshot().unwrap();
    let child = project.for_sheet(target).unwrap();
    assert_eq!(child.net_labels().iter().find(|label| label.id == *alias).unwrap().name, "DATA");
    assert_eq!(child.net_labels().iter().find(|label| label.id != *alias).unwrap().name, "OUT");
    let graph = project.electrical_connectivity();
    let port_net = graph.net_index_for_endpoint(WireEndpoint::Label(port.id)).unwrap();
    assert_eq!(graph.net_index_for_endpoint(WireEndpoint::NetLabel(*alias)), Some(port_net));
    let root = project.sheet_target();
    let block = project.sheet_symbols()[0].id;
    let clipboard = session
        .execute(
            crate::clipboard::COPY,
            &json!({
                "items":crate::selection::Selection::default(), "objects":[format!("sheet-symbol-{block}")], "sheet":root.id(),
                "expected_revision":session.revision()
            }),
        )
        .unwrap()["clipboard"]
        .as_str()
        .unwrap()
        .to_owned();
    session
        .apply(
            crate::clipboard::PASTE,
            &json!({"text":clipboard,"sheet":root.id(),"x_nm":60_000_000,"y_nm":60_000_000,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    let copied = session.snapshot().unwrap();
    let new_block = copied.sheet_symbols().iter().find(|sheet| sheet.id != block).unwrap();
    let copied_child = copied.for_sheet(copied.child_sheet(new_block.id).unwrap()).unwrap();
    let copy_aliases = &copied_child.hierarchical_labels()[0].imported_aliases;
    assert_eq!(copy_aliases.len(), 1);
    assert_ne!(copy_aliases[0], *alias);
    assert_eq!(copied_child.net_labels().iter().find(|label| label.id == copy_aliases[0]).unwrap().name, "DATA");

    // Give the explicit pin a different slot in a candidate. Slot 0 is free by ordinal but its
    // automatic position is already occupied by the explicit 5.08 mm offset.
    let mut candidate = (*session.snapshot().unwrap()).clone();
    let labels = Arc::make_mut(&mut Arc::make_mut(&mut candidate.sheets)[1].labels);
    labels[0].slot = 7;
    session.open_snapshot(Arc::new(candidate));
    session
        .apply(crate::hierarchy::ADD_LABEL, &json!({"sheet":target.id(),"name":"Second","direction":"output","x_nm":60_000_000,"y_nm":55_000_000,"expected_revision":session.revision()}))
        .unwrap();
    let project = session.snapshot().unwrap();
    let pins: Vec<_> = project.sheet_pins(&project.sheet_symbols()[0]).map(|pin| pin.at).collect();
    assert_eq!(pins[0].y_nm, 25_080_000);
    assert_ne!(pins[0], pins[1]);
}

#[test]
fn invalid_interface_reports_the_child_file_and_occurrence() {
    let name = "x".repeat(201);
    let root = project(&format!(
        r#"(sheet (uuid "{A}") (at 10 20) (size 25 25)
        (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
        (pin "{name}" input (at 10 25 0)))"#
    ));
    let child = format!(r#"(kicad_sch (hierarchical_label "{name}" (shape input) (at 40 45 0)))"#);
    let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
    let error = build_sheet_structure(&sheets, "Invalid name").unwrap_err().to_string();
    assert!(error.contains(&format!("child.kicad_sch (/{ROOT}/{A})")));
    assert!(error.contains("1–200 characters"));
}

#[test]
fn repeated_annotation_fallback_keeps_one_multi_unit_part_per_occurrence() {
    let child = r#"(kicad_sch
        (lib_symbols (symbol "Fixture:Pair" (property "Reference" "U")
            (symbol "Pair_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1")))
            (symbol "Pair_2_1" (pin passive line (at 0 0 0) (length 2.54) (number "2")))))
        (symbol (lib_id "Fixture:Pair") (at 30 60 0) (unit 2) (property "Reference" "U1"))
        (symbol (lib_id "Fixture:Pair") (at 45 60 0) (unit 1) (property "Reference" "U1")))"#;
    let second = block(B, "child.kicad_sch").replace("(at 10 20)", "(at 10 60)");
    let root = project(&format!("{} {second}", block(A, "child.kicad_sch")));
    let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.to_owned() })).unwrap();
    let imported = import(&sheets, "Repeated units").unwrap();
    let project = crate::persistence::decode_documents(&crate::persistence::encode_documents(imported.project).unwrap()).unwrap();
    assert_eq!(project.components.len(), 2);
    let mut components = BTreeSet::new();
    let mut references = BTreeSet::new();
    for child in project.sheets().skip(1) {
        let sheet = project.for_sheet(child.target).unwrap();
        let [left, right] = sheet.symbols() else { panic!("each child should have two unit placements") };
        assert_eq!(left.component, right.component);
        assert_ne!(left.unit, right.unit);
        assert!(components.insert(left.component));
        assert!(references.insert(sheet.reference(left).to_owned()));
    }
}

/// U1's units sit on the root and the child sheet, sharing pin 5 at (40, 60) on each. `parent` and
/// `child` are what each copy touches. KiCad 10.0.9 netlists of such files agree.
#[test]
fn shared_pins_compare_net_names_across_sheets() {
    const LIBRARY: &str = r##"(lib_symbols
        (symbol "Fixture:Dual" (property "Reference" "U")
            (symbol "Dual_0_1" (pin passive line (at 0 0 0) (length 2.54) (number "5")))
            (symbol "Dual_1_1" (pin passive line (at 5.08 0 0) (length 2.54) (number "1")))
            (symbol "Dual_2_1" (pin passive line (at 5.08 0 0) (length 2.54) (number "2"))))
        (symbol "power:VCC" (power) (property "Reference" "#PWR")
            (symbol "VCC_1_1" (pin power_in line (at 0 0 0) (length 0) (name "VCC") (number "1")))))"##;
    let unit = |unit| format!(r#"(symbol (lib_id "Fixture:Dual") (at 40 60 0) (unit {unit}) (property "Reference" "U1"))"#);
    let attempt = |parent: &str, child: &str| {
        let root = project(&format!(
            r#"(generator_version "10.0") {LIBRARY} (sheet (uuid "{A}") (at 10 20) (size 25 25)
              (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch") (pin "SIG" input (at 10 25 180)))
            {} {parent}"#,
            unit(1)
        ));
        let child =
            format!(r#"(kicad_sch (generator_version "10.0") {LIBRARY} (hierarchical_label "SIG" (shape input) (at 30 40 0)) {} {child})"#, unit(2));
        let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
        import(&sheets, "Shared pin").map(|_| ()).map_err(|error| error.to_string())
    };
    let vcc = |number: u32| {
        format!(r##"(symbol (lib_id "power:VCC") (at 40 60 0) (unit 1) (property "Reference" "#PWR0{number}") (property "Value" "VCC"))"##)
    };
    let to_port = r#"(wire (pts (xy 40 60) (xy 5 60) (xy 5 25) (xy 10 25)))"#;
    let from_port = r#"(wire (pts (xy 30 40) (xy 30 60) (xy 40 60)))"#;
    let label = |kind: &str, name: &str| format!(r#"({kind} "{name}" (at 40 60 0))"#);

    for (parent, child, names) in [
        (label("global_label", "V1"), label("global_label", "V2"), "`V1` to the net `V2`"),
        (vcc(1), label("label", "V2"), "`VCC` to the net `V2` on sheet Child"),
        // The port names the root's net, which has no label of its own.
        (to_port.into(), label("label", "V2"), "`SIG` on sheet Child to the net `V2` on sheet Child"),
        // A local label names a net of its own on each sheet.
        (label("label", "V1"), label("label", "V1"), "`V1` on sheet Main to the net `V1` on sheet Child"),
    ] {
        let error = attempt(&parent, &child).unwrap_err();
        assert!(error.contains("U1 pin 5 joins the net ") && error.contains(names), "{names}: {error}");
    }
    for (parent, child) in [
        (label("global_label", "VCC"), label("global_label", "VCC")),
        (vcc(1), vcc(2)),
        (label("global_label", "VCC"), vcc(2)),
        // The port joins `V1` on the root to `SIG` in the child.
        (format!("{to_port} {}", label("label", "V1")), from_port.into()),
        (label("label", "V1"), String::new()),
        // `V1` and `V2` meet through `VCC`, a global label on the root and a power symbol in the child.
        (label("global_label", "V1") + &label("global_label", "VCC"), label("global_label", "V2") + &vcc(2)),
        // Both of U2's units are in the child, one wired to port `SIG` and one on a `SIG` power symbol.
        (
            String::new(),
            [(60, 1), (80, 2)]
                .map(|(x, unit)| format!(r#"(symbol (lib_id "Fixture:Dual") (at {x} 60 0) (unit {unit}) (property "Reference" "U2"))"#))
                .concat()
                + "(wire (pts (xy 30 40) (xy 60 40) (xy 60 60)))"
                + &vcc(2).replace("(at 40 60 0)", "(at 80 60 0)").replace(r#""Value" "VCC""#, r#""Value" "SIG""#),
        ),
    ] {
        assert_eq!(attempt(&parent, &child), Ok(()), "{parent} / {child}");
    }
}

/// On the first sheet a marker named `SIG` joins the port `SIG` without a wire. The second sheet's port
/// and the root's local label of that name stay apart, as in KiCad 10.0.9's netlists.
#[test]
fn markers_join_the_port_of_their_name_on_their_own_sheet_only() {
    const LIBRARY: &str = r##"(generator_version "10.0") (lib_symbols
        (symbol "Fixture:Tap" (property "Reference" "X")
            (symbol "Tap_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1"))))
        (symbol "power:SIG" (power) (property "Reference" "#PWR")
            (symbol "SIG_1_1" (pin power_in line (at 0 0 0) (length 0) (name "SIG") (number "1")))))"##;
    let tap = |number: u32, x: u32, y: u32| format!(r#"(symbol (lib_id "Fixture:Tap") (at {x} {y} 0) (unit 1) (property "Reference" "X{number}"))"#);
    let sheet = |id: &str, name: &str, y: u32| {
        format!(
            r#"(sheet (uuid "{id}") (at 10 {y}) (size 25 25) (property "Sheetname" "{name}") (property "Sheetfile" "{name}.kicad_sch")
              (pin "SIG" input (at 10 {0} 180))) (wire (pts (xy 5 {0}) (xy 10 {0})))"#,
            y + 5
        )
    };
    let root = [sheet(A, "first", 20), sheet(B, "second", 60), tap(1, 5, 25), tap(2, 5, 65), tap(3, 60, 100)].concat();
    let root = project(&format!(r#"{LIBRARY} {root} (label "SIG" (at 60 100 0))"#));
    let port = r#"(hierarchical_label "SIG" (shape input) (at 30 40 0)) (wire (pts (xy 30 40) (xy 40 40)))"#;
    let second = format!("(kicad_sch {LIBRARY} {port} {})", tap(4, 40, 40));
    for marker in [
        r##"(symbol (lib_id "power:SIG") (at 60 60 0) (unit 1) (property "Reference" "#PWR01") (property "Value" "SIG"))"##,
        r#"(global_label "SIG" (at 60 60 0))"#,
        r#"(label "SIG" (at 60 60 0))"#,
    ] {
        let first = format!("(kicad_sch {LIBRARY} {port} {} {} {marker})", tap(5, 40, 40), tap(6, 60, 60));
        let sheets = load("root.kicad_sch", |file, _| {
            Ok(match file {
                "root.kicad_sch" => root.clone(),
                "first.kicad_sch" => first.clone(),
                _ => second.clone(),
            })
        })
        .unwrap();
        let project = import(&sheets, "Port names").unwrap_or_else(|error| panic!("{marker}: {error}")).project;
        let reference = |symbol| project.reference(project.all_symbols().find(|placed| placed.ordinal == symbol).unwrap());
        let nets = &project.electrical_connectivity().nets;
        let found: BTreeSet<BTreeSet<String>> =
            nets.iter().map(|net| net.iter().map(|pin| reference(pin.symbol)).filter(|name| name.starts_with('X')).collect()).collect();
        for expected in [&["X1", "X5", "X6"][..], &["X2", "X4"], &["X3"]] {
            assert!(found.contains(&expected.iter().map(|name| (*name).to_owned()).collect()), "{marker}: {found:?}");
        }
    }
}

/// X1 and X2 are separate parts on two sheets, one on a global label `VCC` and one on a power symbol of
/// that name. X3's marker, on a third sheet, names a net of its own there. KiCad 10.0.9's netlists agree.
#[test]
fn a_global_label_joins_the_power_symbol_of_its_name_on_another_sheet() {
    const LIBRARY: &str = r##"(generator_version "10.0") (lib_symbols
        (symbol "Fixture:Tap" (property "Reference" "X")
            (symbol "Tap_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1"))))
        (symbol "power:VCC" (power) (property "Reference" "#PWR")
            (symbol "VCC_1_1" (pin power_in line (at 0 0 0) (length 0) (name "VCC") (number "1"))))
        (symbol "Fixture:Local" (power local) (property "Reference" "#PWR")
            (symbol "Local_1_1" (pin power_in line (at 0 0 0) (length 0) (name "VCC") (number "1")))))"##;
    let symbol = |lib: &str, reference: &str| {
        format!(r#"(symbol (lib_id "{lib}") (at 60 60 0) (unit 1) (property "Reference" "{reference}") (property "Value" "VCC"))"#)
    };
    let attempt = |markers: [&str; 3]| {
        let [root, second, third] = [0, 1, 2].map(|i| format!("{LIBRARY} {} {}", symbol("Fixture:Tap", &format!("X{}", i + 1)), markers[i]));
        let blocks = [block(A, "second.kicad_sch"), block(B, "third.kicad_sch").replace("(at 10 20)", "(at 10 70)")].concat();
        let root = project(&format!("{root} {blocks}"));
        let sheets = load("root.kicad_sch", |file, _| {
            Ok(match file {
                "root.kicad_sch" => root.clone(),
                "second.kicad_sch" => format!("(kicad_sch {second})"),
                _ => format!("(kicad_sch {third})"),
            })
        })
        .unwrap();
        import(&sheets, "Global names")
    };
    let global = r#"(global_label "VCC" (at 60 60 0))"#;
    let power = symbol("power:VCC", "#PWR01");
    let local_power = symbol("Fixture:Local", "#PWR02");
    for [root, second] in [[global, &power], [&power, global]] {
        for third in [r#"(label "VCC" (at 60 60 0))"#, &local_power] {
            let project = attempt([root, second, third]).unwrap_or_else(|error| panic!("{root} / {second} / {third}: {error}")).project;
            let graph = project.electrical_connectivity();
            let net = |part: &str| {
                let placed = project.all_symbols().find(|symbol| project.reference(symbol) == part).unwrap();
                graph.net_index_for(placed.terminals()[0]).unwrap()
            };
            assert_eq!(net("X1"), net("X2"), "{root} / {second} / {third}");
            assert_ne!(net("X1"), net("X3"), "{root} / {second} / {third}");
        }
    }
    // Both kinds on one sheet are still refused.
    let error = attempt([global, &[global, &power].concat(), ""]).unwrap_err().to_string();
    assert!(error.contains("the name `VCC` is used by a global label and a power symbol"), "{error}");
}

/// X1 has the local label `VCC`, which only the flagged global label of that name joins to X2's
/// net on another sheet, so that label stays when its flag and stub go (#2129).
#[test]
fn a_flagged_global_label_that_joins_a_local_name_stays() {
    const LIBRARY: &str = r##"(generator_version "10.0") (lib_symbols
        (symbol "Fixture:Tap" (property "Reference" "X")
            (symbol "Tap_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1"))))
        (symbol "power:PWR_FLAG" (power) (property "Reference" "#FLG")
            (symbol "PWR_FLAG_1_1" (pin power_out line (at 0 0 0) (length 0) (name "pwr") (number "1")))))"##;
    let tap = |reference: &str, marker: &str| {
        format!(
            r#"{LIBRARY} (symbol (lib_id "Fixture:Tap") (at 60 60 0) (unit 1) (property "Reference" "{reference}") (property "Value" "V"))
            ({marker} "VCC" (at 60 60 0))"#
        )
    };
    let flagged = r##"(global_label "VCC" (at 80 60 0)) (wire (pts (xy 80 60) (xy 85 60)))
        (symbol (lib_id "power:PWR_FLAG") (at 85 60 0) (unit 1) (property "Reference" "#FLG01") (property "Value" "PWR_FLAG"))"##;
    for (marker, kept) in [("label", 1), ("global_label", 0)] {
        let root = project(&format!("{} {flagged} {}", tap("X1", marker), block(A, "second.kicad_sch")));
        let second = format!("(kicad_sch {})", tap("X2", "global_label"));
        let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { second.clone() })).unwrap();
        let imported = import(&sheets, "Flagged names").unwrap_or_else(|error| panic!("{marker}: {error}"));
        let project = imported.project;
        assert!(imported.report.notes().any(|(what, count)| what.starts_with("wire stubs") && count == 1), "{marker}");
        let first = project.for_sheet(project.sheets().next().unwrap().target).unwrap();
        assert_eq!((first.wires().len(), first.net_labels().len()), (0, 1 + kept), "{marker}");
        let graph = project.electrical_connectivity();
        let net = |part: &str| {
            let placed = project.all_symbols().find(|symbol| project.reference(symbol) == part).unwrap();
            graph.net_index_for(placed.terminals()[0]).unwrap()
        };
        assert_eq!(net("X1"), net("X2"), "{marker}");
    }
}

#[test]
fn joining_power_flags_are_refused_with_only_hierarchical_contacts() {
    const FLAG: &str = r##"(lib_symbols
        (symbol "power:PWR_FLAG" (power) (property "Reference" "#FLG")
            (symbol "PWR_FLAG_1_1" (pin power_out line (at 0 0 0) (length 0) (name "pwr") (number "1")))))
        (symbol (lib_id "power:PWR_FLAG") (at 25 15 0) (unit 1) (property "Reference" "#FLG01"))"##;
    const WIRES: &str = "(wire (pts (xy 10 15) (xy 35 15))) (wire (pts (xy 25 5) (xy 25 30)))";
    let parent_ports = format!(
        r#"(sheet (uuid "{A}") (at 0 10) (size 10.16 10.16)
             (property "Sheetname" "Left") (property "Sheetfile" "left.kicad_sch")
             (pin "A" output (at 10.16 15 0)))
           (sheet (uuid "{B}") (at 20 -5.16) (size 10.16 10.16)
             (property "Sheetname" "Top") (property "Sheetfile" "top.kicad_sch")
             (pin "B" output (at 25 5 90)))"#
    );
    for dot in ["", "(junction (at 25 15))"] {
        let root = project(&format!("{FLAG} {parent_ports} {} {dot}", WIRES.replace("xy 10 15", "xy 10.16 15")));
        let sheets = load("root.kicad_sch", |file, _| {
            Ok(match file {
                "root.kicad_sch" => root.clone(),
                "left.kicad_sch" => r#"(kicad_sch (hierarchical_label "A" (shape output) (at 20 20 0)))"#.into(),
                "top.kicad_sch" => r#"(kicad_sch (hierarchical_label "B" (shape output) (at 20 20 0)))"#.into(),
                _ => return Err(format!("Unexpected fixture path: {file}")),
            })
        })
        .unwrap();
        let imported = import(&sheets, "Parent contacts");
        if dot.is_empty() {
            assert!(matches!(imported, Err(CommandError::InvalidParams(message)) if message.contains("power flag #FLG01 sits")));
        } else {
            imported.unwrap();
        }
    }

    let root = project(&format!(
        r#"(sheet (uuid "{A}") (at 10 20) (size 25 25)
          (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
          (pin "A" input (at 10 25 180)) (pin "B" input (at 10 30 180)))"#
    ));
    let child = format!(
        r#"(kicad_sch {FLAG} {WIRES}
            (hierarchical_label "A" (shape input) (at 10 15 0))
            (hierarchical_label "B" (shape input) (at 25 5 90)))"#
    );
    let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
    let imported = import(&sheets, "Child contacts");
    assert!(
        matches!(imported, Err(CommandError::InvalidParams(message)) if message.contains("child.kicad_sch") && message.contains("power flag #FLG01 sits"))
    );
}

#[test]
fn coincident_symbol_pins_and_hierarchy_ports_are_refused_on_either_side() {
    const LIBRARY: &str = r#"(lib_symbols (symbol "Fixture:Tap" (property "Reference" "X")
        (symbol "Tap_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1")))))"#;
    const PORT: &str = r#"(hierarchical_label "IN" (shape input) (at 10 25 0))"#;
    const PART: &str = r#"(symbol (lib_id "Fixture:Tap") (at 10 25 0) (unit 1) (property "Reference" "X1"))"#;
    let block = format!(
        r#"(sheet (uuid "{A}") (at 10 20) (size 25 25)
        (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
        (pin "IN" input (at 10 25 180)))"#
    );
    for parent in [true, false] {
        let (parent_part, child_part) = if parent { (PART, "") } else { ("", PART) };
        let root = project(&format!("{LIBRARY} {block} {parent_part}"));
        let child = format!("(kicad_sch {LIBRARY} {PORT} {child_part})");
        let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
        let error = import(&sheets, "Touching port").unwrap_err().to_string();
        let source = if parent { format!("root.kicad_sch (/{ROOT})") } else { format!("child.kicad_sch (/{ROOT}/{A})") };
        assert!(error.contains(&source), "{error}");
        assert!(error.contains("symbol pin directly touches a hierarchy port at (10.000, 25.000) mm"), "{error}");
    }

    // With the pin and port apart the import is valid. A verifier input claiming
    // a join must still fail even with just one terminal on the port's net.
    let root = project(&block);
    let child = format!("(kicad_sch {LIBRARY} {PORT} {})", PART.replace("(at 10 25 0)", "(at 5 25 0)"));
    let sheets = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() })).unwrap();
    let imported = import(&sheets, "Separate endpoints").unwrap();
    let part = imported.project.all_symbols().next().unwrap();
    let port = imported.project.sheets[1].labels[0].id;
    let claims_join = BTreeSet::from([BTreeSet::from([Contact::Terminal(part.component, "1".into()), Contact::Interface(port)])]);
    let error = verify_nets(claims_join, &imported.project).unwrap_err().to_string();
    assert!(error.contains("terminal or port connections") && error.contains("port Child / IN"), "{error}");
}

/// A sheet with explicit parent pin positions keeps them when it gains a note: both records
/// share sheet format 12, reopen unchanged, and deleting the note returns the sheet to format 11.
#[test]
fn sheet_text_and_explicit_parent_pins_share_one_sheet() {
    let root = project(&format!(
        r#"(sheet (uuid "{A}") (at 10 20) (size 25 25)
          (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
          (pin "OUT" output (at 35 23.23 0)))"#
    ));
    let child = r#"(kicad_sch (hierarchical_label "OUT" (shape output) (at 40 45 180)))"#;
    let occurrences = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.to_owned() })).unwrap();
    let mut session = crate::Session::default();
    session.open_snapshot(Arc::new(build_sheet_structure(&occurrences, "Interfaces").unwrap()));
    let project = session.project().unwrap();
    let target = project.child_sheet(project.sheet_symbols()[0].id).unwrap();
    let path = format!("sheets/{}.json", target.id());
    let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8(before[&path].clone()).unwrap().contains("pcbcraft-sheet/11"));
    let revision = session.revision();
    session
        .apply("schematic.place_text", &serde_json::json!({"sheet":target.id(),"text":"Interface","x_nm":0,"y_nm":0,"expected_revision":revision}))
        .unwrap();
    let docs = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let saved = String::from_utf8(docs[&path].clone()).unwrap();
    assert!(saved.contains("pcbcraft-sheet/11") && saved.contains("parent_pin") && saved.contains("\"Interface\""), "{saved}");
    assert_eq!(crate::persistence::encode_documents(crate::persistence::decode_documents(&docs).unwrap()).unwrap(), docs);
    session.apply("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap()[&path], before[&path]);
}

/// The issue #1022 case: thin strips that KiCad accepts, below the native 10.16 × 7.62 mm minimum.
#[test]
fn thin_sheet_symbols_are_enlarged_in_place_and_reported() {
    let ids = [
        "30000000-0000-4000-8000-000000000011",
        "30000000-0000-4000-8000-000000000012",
        "30000000-0000-4000-8000-000000000013",
        "30000000-0000-4000-8000-000000000014",
    ];
    let strips: [(&str, f64, f64); 4] = [("Outputs", 22.86, 20.0), ("Inputs", 24.13, 30.0), ("Power", 21.59, 40.0), ("Comms", 21.59, 50.0)];
    let blocks: String = strips
        .iter()
        .zip(ids)
        .map(|((name, width, y), id)| {
            format!(
                r#"(sheet (uuid "{id}") (at 10 {y}) (size {width} 3.81) (property "Sheetname" "{name}") (property "Sheetfile" "{name}.kicad_sch"))"#
            )
        })
        .collect();
    let root = project(&blocks);
    let read = |file: &str, _| Ok(if file == "root.kicad_sch" { root.clone() } else { "(kicad_sch)".to_owned() });
    let imported = import(&load("root.kicad_sch", read).unwrap(), "Strips").unwrap();
    let notes: Vec<_> = imported.report.notes().collect();
    for (name, width, _) in strips {
        let note = format!("sheet symbol {name:?} enlarged from {width} × 3.81 mm to {width} × 7.62 mm, the smallest native sheet symbol");
        assert!(notes.contains(&(note.as_str(), 1)), "{notes:?}");
    }
    assert!(!notes.iter().any(|(what, _)| what.contains("overlaps")), "{notes:?}");
    let blocks = imported.project.sheet_symbols();
    for (block, (_, width, y)) in blocks.iter().zip(strips) {
        assert_eq!(block.at, Point { x_nm: 10_000_000, y_nm: (y * 1e6).round() as i64 });
        assert_eq!(block.size, Some(Point { x_nm: (width * 1e6).round() as i64, y_nm: 7_620_000 }));
    }
    let docs = crate::persistence::encode_documents(imported.project).unwrap();
    let again = import(&load("root.kicad_sch", read).unwrap(), "Strips").unwrap();
    assert_eq!(crate::persistence::encode_documents(again.project).unwrap(), docs);
    assert_eq!(crate::persistence::encode_documents(crate::persistence::decode_documents(&docs).unwrap()).unwrap(), docs);
}

/// Pins keep their edge and offset along it; a bottom pin follows the grown edge and stays wired.
#[test]
fn thin_sheet_symbol_keeps_pins_on_their_edges_and_connected() {
    const LIBRARY: &str = r#"(lib_symbols (symbol "Fixture:Tap" (property "Reference" "X")
        (symbol "Tap_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1")))))"#;
    let root = project(&format!(
        r#"{LIBRARY} (sheet (uuid "{A}") (at 10 20) (size 22.86 3.81)
          (property "Sheetname" "Strip") (property "Sheetfile" "strip.kicad_sch")
          (pin "IN" input (at 10 21.27 180))
          (pin "OUT" output (at 32.86 22.54 0))
          (pin "DOWN" output (at 15.08 23.81 270)))
        (symbol (lib_id "Fixture:Tap") (at 15.08 35 0) (property "Reference" "X1"))
        (symbol (lib_id "Fixture:Tap") (at 5 21.27 0) (property "Reference" "X2"))
        (wire (pts (xy 15.08 23.81) (xy 15.08 35)))
        (wire (pts (xy 5 21.27) (xy 10 21.27)))"#
    ));
    let tap = |x, n| {
        format!(
            r#"(symbol (lib_id "Fixture:Tap") (at {x} 40 0) (unit 1)
             (instances (project "Fixture" (path "/{ROOT}/{A}" (reference "X{n}") (unit 1)))))"#
        )
    };
    let child = format!(
        r#"(kicad_sch {LIBRARY} {} {}
          (hierarchical_label "IN" (shape input) (at 35 40 180))
          (hierarchical_label "OUT" (shape output) (at 55 50 0))
          (hierarchical_label "DOWN" (shape output) (at 75 40 180))
          (wire (pts (xy 35 40) (xy 40 40)))
          (wire (pts (xy 75 40) (xy 80 40))))"#,
        tap(40, 3),
        tap(80, 4)
    );
    let read = |file: &str, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.clone() });
    let imported = import(&load("root.kicad_sch", read).unwrap(), "Pinned strip").unwrap();
    let note = "sheet symbol \"Strip\" enlarged from 22.86 × 3.81 mm to 22.86 × 7.62 mm, the smallest native sheet symbol; \
                1 pin(s) moved with the grown edge, joined to their wires by a short wire";
    assert!(imported.report.notes().any(|entry| entry == (note, 1)), "{:?}", imported.report.notes().collect::<Vec<_>>());
    let project = crate::persistence::decode_documents(&crate::persistence::encode_documents(imported.project).unwrap()).unwrap();
    let block = &project.sheet_symbols()[0];
    let pins: Vec<_> = project.sheet_pins(block).map(|pin| (pin.label.name.clone(), pin.edge, pin.at)).collect();
    assert_eq!(
        pins,
        [
            ("IN".to_owned(), PinEdge::Left, Point { x_nm: 10_000_000, y_nm: 21_270_000 }),
            ("OUT".to_owned(), PinEdge::Right, Point { x_nm: 32_860_000, y_nm: 22_540_000 }),
            ("DOWN".to_owned(), PinEdge::Bottom, Point { x_nm: 15_080_000, y_nm: 27_620_000 }),
        ]
    );
    let groups = project
        .electrical_connectivity()
        .nets
        .iter()
        .filter(|net| net.len() > 1)
        .map(|net| {
            net.iter()
                .map(|pin| project.reference(project.all_symbols().find(|symbol| symbol.ordinal == pin.symbol).unwrap()))
                .collect::<BTreeSet<_>>()
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(groups, BTreeSet::from([BTreeSet::from(["X1".to_owned(), "X4".to_owned()]), BTreeSet::from(["X2".to_owned(), "X3".to_owned()])]));
}

/// The overlap note compares final extents: two small symbols that meet only once both grow, and
/// a wire whose ends lie outside but which crosses the grown area, are both flagged.
#[test]
fn enlarged_sheet_symbol_overlaps_compare_final_extents_and_wire_pieces() {
    let block = |id: &str, name: &str, at: &str, size: &str| {
        format!(r#"(sheet (uuid "{id}") (at {at}) (size {size}) (property "Sheetname" "{name}") (property "Sheetfile" "{name}.kicad_sch"))"#)
    };
    let overlap = |name: &str| format!("enlarged sheet symbol {name:?} now overlaps other items on its sheet; check its placement");
    let notes_for = |items: String| {
        let root = project(&items);
        let read = |file: &str, _| Ok(if file == "root.kicad_sch" { root.clone() } else { "(kicad_sch)".to_owned() });
        let imported = import(&load("root.kicad_sch", read).unwrap(), "Overlaps").unwrap();
        imported.report.notes().map(|(what, count)| (what.to_owned(), count)).collect::<Vec<_>>()
    };

    let notes = notes_for(format!("{} {}", block(A, "Left", "10 20", "2 2"), block(B, "Right", "15 15", "2 2")));
    for name in ["Left", "Right"] {
        assert!(notes.contains(&(overlap(name), 1)), "{notes:?}");
    }

    let notes = notes_for(format!("{} (wire (pts (xy 5 25.08) (xy 40 25.08)))", block(A, "Strip", "10 20", "22.86 3.81")));
    assert!(notes.contains(&(overlap("Strip"), 1)), "{notes:?}");

    let notes = notes_for(format!("{} (wire (pts (xy 5 30) (xy 40 30)))", block(A, "Strip", "10 20", "22.86 3.81")));
    assert!(!notes.iter().any(|(what, _)| what.contains("overlaps")), "{notes:?}");
}

/// A stub that would reach an unrelated terminal refuses the import, naming the sheet symbol and
/// pin, rather than joining nets the KiCad source keeps apart. A terminal on the pin's own source
/// wire is already on that net, so the same stub imports.
#[test]
fn thin_sheet_symbol_stub_refuses_to_join_an_unrelated_terminal() {
    const LIBRARY: &str = r#"(lib_symbols (symbol "Fixture:Tap" (property "Reference" "X")
        (symbol "Tap_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1")))))"#;
    let root = |wiring: &str| {
        project(&format!(
            r#"{LIBRARY} (sheet (uuid "{A}") (at 10 20) (size 22.86 3.81)
              (property "Sheetname" "Strip") (property "Sheetfile" "strip.kicad_sch")
              (pin "DOWN" output (at 15.08 23.81 270)))
            (symbol (lib_id "Fixture:Tap") (at 15.08 25.08 0) (property "Reference" "X1"))
            {wiring}"#
        ))
    };
    let child = r#"(kicad_sch (hierarchical_label "DOWN" (shape output) (at 75 40 180)))"#;
    let import_root = |root: String| {
        let read = |file: &str, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.to_owned() });
        import(&load("root.kicad_sch", read).unwrap(), "Stubs")
    };

    let Err(error) = import_root(root("")) else { panic!("the stub would join X1 to the sheet pin") };
    let error = error.to_string();
    assert!(error.contains("sheet symbol \"Strip\""), "{error}");
    assert!(error.contains("pin \"DOWN\""), "{error}");
    assert!(error.contains("would touch a symbol pin at (15.08 mm, 25.08 mm)"), "{error}");

    // A whole wire running past X1 leaves X1 unconnected in KiCad, which is refused by itself.
    let past = root(r#"(symbol (lib_id "Fixture:Tap") (at 15.08 35 0) (property "Reference" "X2")) (wire (pts (xy 15.08 23.81) (xy 15.08 35)))"#);
    let Err(error) = import_root(past) else { panic!("X1 sits on the wire's middle") };
    assert!(error.to_string().contains("X1 pin 1 sits on a wire's middle at (15.08 mm, 25.08 mm) without a junction dot"), "{error}");

    // The pin's own wire, split at X1, is the source net: the stub may run along it.
    let wires = ["(wire (pts (xy 15.08 23.81) (xy 15.08 25.08))) (wire (pts (xy 15.08 25.08) (xy 15.08 35)))"];
    for wires in wires {
        let wired = root(&format!(r#"(symbol (lib_id "Fixture:Tap") (at 15.08 35 0) (property "Reference" "X2")) {wires}"#));
        let imported = import_root(wired).unwrap_or_else(|error| panic!("{wires}: {error}"));
        let project = imported.project;
        let groups = project
            .electrical_connectivity()
            .nets
            .iter()
            .filter(|net| net.len() > 1)
            .map(|net| {
                net.iter()
                    .map(|pin| project.reference(project.all_symbols().find(|symbol| symbol.ordinal == pin.symbol).unwrap()))
                    .collect::<BTreeSet<_>>()
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(groups, BTreeSet::from([BTreeSet::from(["X1".to_owned(), "X2".to_owned()])]), "{wires}");
    }
}

/// A staircase of `steps` treads and risers, each its own wire, so one source net is a chain of
/// `2 × steps` pieces joined end to end; then a short downward stub from the middle of each of
/// the first `pins` treads, as [`enlarge_sheet_symbols`] appends them, with their moved pins.
fn staircase_with_stubs(steps: i64, pins: i64) -> (Schematic, Vec<MovedPin>) {
    const STEP: i64 = 2_540_000;
    let p = |x_nm, y_nm| pcbcraft_kicad::Point { x_nm, y_nm };
    let wire = |a, b| pcbcraft_kicad::schematic::Line { uuid: None, points: vec![a, b] };
    let mut schematic = Schematic::default();
    for i in 0..steps {
        schematic.wires.push(wire(p(i * STEP, i * STEP), p((i + 1) * STEP, i * STEP)));
        schematic.wires.push(wire(p((i + 1) * STEP, i * STEP), p((i + 1) * STEP, (i + 1) * STEP)));
    }
    let moved: Vec<MovedPin> = (0..pins)
        .map(|i| {
            let from = p(i * STEP + STEP / 2, i * STEP);
            MovedPin { sheet: "Strip".into(), pin: format!("P{i}"), from, to: p(from.x_nm, from.y_nm + STEP / 2) }
        })
        .collect();
    schematic.wires.extend(moved.iter().map(|pin| wire(pin.from, pin.to)));
    (schematic, moved)
}

/// Many moved pins on one long source net: the net's connectivity is built once and shared, so
/// the work each stub check does is the same whatever the net's length and however many other
/// moved pins share it, and stays a few candidates per pin.
#[test]
fn stub_checks_share_one_long_source_net_with_bounded_work() {
    let work = |steps, pins| {
        let (schematic, moved) = staircase_with_stubs(steps, pins);
        let sheet_pins: Vec<_> = moved.iter().map(|pin| pin.to).collect();
        check_stubs_within(&schematic, &moved, &[], &sheet_pins, &[], usize::MAX).unwrap()
    };
    let one = work(1_500, 1);
    assert!((1..=4).contains(&one), "{one}");
    assert_eq!(work(10, 1), one);
    assert_eq!(work(1_500, 16), 16 * one);
    assert_eq!(work(1_500, 1_000), 1_000 * one);

    // The shared connectivity still tells an unrelated wire from the source net: a separate
    // piece crossing the first stub mid-segment is in the way.
    let (mut schematic, moved) = staircase_with_stubs(1_500, 16);
    let p = |x_nm, y_nm| pcbcraft_kicad::Point { x_nm, y_nm };
    let stubs = schematic.wires.split_off(schematic.wires.len() - moved.len());
    schematic.wires.push(pcbcraft_kicad::schematic::Line { uuid: None, points: vec![p(635_000, 635_000), p(1_905_000, 635_000)] });
    schematic.wires.extend(stubs);
    let error = check_stubs_within(&schematic, &moved, &[], &[], &[], usize::MAX).unwrap_err().to_string();
    assert!(error.contains("pin \"P0\""), "{error}");
    assert!(error.contains("would touch a wire at (1.27 mm, 0.635 mm)"), "{error}");
}

/// Past its candidate limit, the stub check refuses the sheet as too large rather than running on.
#[test]
fn stub_checks_refuse_past_their_work_limit() {
    let (schematic, moved) = staircase_with_stubs(100, 16);
    let error = check_stubs_within(&schematic, &moved, &[], &[], &[], 10).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "{error}");
}

/// Sheet text and text boxes that the import keeps are covered by the grown area like any other
/// item; text outside it, or text the import leaves out, isn't.
#[test]
fn enlarged_sheet_symbol_overlap_includes_imported_text() {
    let strip =
        format!(r#"(sheet (uuid "{A}") (at 10 20) (size 22.86 3.81) (property "Sheetname" "Strip") (property "Sheetfile" "strip.kicad_sch"))"#);
    let overlaps = |items: &str| {
        let root = project(&format!("{strip} {items}"));
        let read = |file: &str, _| Ok(if file == "root.kicad_sch" { root.clone() } else { "(kicad_sch)".to_owned() });
        let imported = import(&load("root.kicad_sch", read).unwrap(), "Text overlaps").unwrap();
        imported.report.notes().any(|(what, _)| what == "enlarged sheet symbol \"Strip\" now overlaps other items on its sheet; check its placement")
    };
    let text = |at: &str, hide: &str| format!(r#"(text "Note" (at {at} 0) (effects (font (size 1.27 1.27)){hide}))"#);
    assert!(overlaps(&text("15.08 25.08", "")));
    assert!(!overlaps(&text("15.08 30", "")));
    assert!(!overlaps(&text("15.08 25.08", " hide")));
    let text_box = |at: &str| format!(r#"(text_box "Box" (at {at} 0) (size 5 2) (effects (font (size 1.27 1.27))))"#);
    assert!(overlaps(&text_box("12 24")));
    assert!(!overlaps(&text_box("12 30")));
}

/// An imported KiCad pin position and `schematic.move_sheet_pin` share one record: moving an
/// imported pin to its own point is a no-op, and moving it to a point on the top edge stores
/// the same edge and offset that importing a KiCad pin at that point does.
#[test]
fn imported_sheet_pins_and_the_move_command_agree() {
    let child = r#"(kicad_sch (hierarchical_label "OUT" (shape output) (at 40 45 180)))"#;
    let import = |pin_at: &str| {
        let root = project(&format!(
            r#"(sheet (uuid "{A}") (at 10.16 20.32) (size 25.4 25.4)
              (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
              (pin "OUT" output (at {pin_at} 0)))"#
        ));
        let occurrences = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.to_owned() })).unwrap();
        let mut session = crate::Session::default();
        session.open_snapshot(Arc::new(build_sheet_structure(&occurrences, "Interfaces").unwrap()));
        session
    };
    let mut session = import("35.56 27.94");
    let project = session.project().unwrap();
    let block = format!("sheet-symbol-{}", project.sheet_symbols()[0].id);
    let pin = project.sheet_pins(&project.sheet_symbols()[0]).next().unwrap();
    let (label, at, sheet) = (format!("label-{}", pin.label.id), pin.at, project.sheet_target().id());
    assert_eq!(pin.edge, PinEdge::Right);
    let revision = session.revision();
    let params =
        |x: i64, y: i64, revision: u64| serde_json::json!({"sheet":sheet,"id":block,"pin":label,"x_nm":x,"y_nm":y,"expected_revision":revision});
    session.apply(crate::hierarchy::MOVE_SHEET_PIN, &params(at.x_nm, at.y_nm, revision)).unwrap();
    assert_eq!(session.revision(), revision);
    session.apply(crate::hierarchy::MOVE_SHEET_PIN, &params(20_320_000, 20_320_000, revision)).unwrap();
    let moved = session.project().unwrap();
    let target = moved.child_sheet(moved.sheet_symbols()[0].id).unwrap();
    let imported = import("20.32 20.32");
    let reference = imported.project().unwrap();
    let reference_target = reference.child_sheet(reference.sheet_symbols()[0].id).unwrap();
    let parent_pin = |p: &Project, t| p.for_sheet(t).unwrap().hierarchical_labels()[0].parent_pin;
    assert_eq!(parent_pin(moved, target), Some(ParentPin { edge: PinEdge::Top, offset_nm: 10_160_000 }));
    assert_eq!(parent_pin(moved, target), parent_pin(reference, reference_target));
}

/// On an imported sheet off the grid, a request at a pin's own off-grid point is a no-op and a
/// request at a corner is refused, although each lies within half a grid step of an outline
/// grid point. The corner refusal wins for a pin imported at a corner, even at its own point.
#[test]
fn off_grid_imported_pins_keep_their_point_and_refuse_corners() {
    let child = r#"(kicad_sch (hierarchical_label "OUT" (shape output) (at 40 45 180))
        (hierarchical_label "EDGE" (shape input) (at 40 50 180)))"#;
    let root = project(&format!(
        r#"(sheet (uuid "{A}") (at 10 20) (size 25 25)
          (property "Sheetname" "Child") (property "Sheetfile" "child.kicad_sch")
          (pin "OUT" output (at 35 27 0)) (pin "EDGE" input (at 35 45 0)))"#
    ));
    let occurrences = load("root.kicad_sch", |file, _| Ok(if file == "root.kicad_sch" { root.clone() } else { child.to_owned() })).unwrap();
    let mut session = crate::Session::default();
    session.open_snapshot(Arc::new(build_sheet_structure(&occurrences, "Interfaces").unwrap()));
    let project = session.project().unwrap();
    let block = format!("sheet-symbol-{}", project.sheet_symbols()[0].id);
    let pins = project.sheet_pins(&project.sheet_symbols()[0]).map(|p| (p.label.name.clone(), p.label.id, p.at)).collect::<Vec<_>>();
    let pin = project.sheet_pins(&project.sheet_symbols()[0]).find(|p| p.label.name == "OUT").unwrap();
    let corner = pins.iter().find(|p| p.0 == "EDGE").map(|p| (format!("label-{}", p.1), p.2)).unwrap();
    assert_eq!(corner.1, Point { x_nm: 35_000_000, y_nm: 45_000_000 }, "{pins:?}");
    let (label, at, sheet) = (format!("label-{}", pin.label.id), pin.at, project.sheet_target().id());
    assert_eq!(at, Point { x_nm: 35_000_000, y_nm: 27_000_000 });
    let revision = session.revision();
    let params = |x: i64, y: i64| serde_json::json!({"sheet":sheet,"id":block,"pin":label,"x_nm":x,"y_nm":y,"expected_revision":revision});
    session.apply(crate::hierarchy::MOVE_SHEET_PIN, &params(at.x_nm, at.y_nm)).unwrap();
    assert_eq!(session.revision(), revision, "own point moved the pin");
    let before = session.snapshot().unwrap();
    for (x, y) in [(10_000_000, 20_000_000), (35_000_000, 45_000_000)] {
        let error = session.apply(crate::hierarchy::MOVE_SHEET_PIN, &params(x, y)).unwrap_err();
        assert!(error.to_string().contains("corners"), "({x}, {y}): {error}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    let own_corner =
        serde_json::json!({"sheet":sheet,"id":block,"pin":corner.0,"x_nm":corner.1.x_nm,"y_nm":corner.1.y_nm,"expected_revision":revision});
    let error = session.apply(crate::hierarchy::MOVE_SHEET_PIN, &own_corner).unwrap_err();
    assert!(error.to_string().contains("corners"), "{error}");
}
