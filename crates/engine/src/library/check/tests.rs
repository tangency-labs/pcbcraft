use super::*;
use crate::{
    Session,
    authoring::{Action, publishing},
    board::definition::{CURRENT_FORMAT, CircularNpth, CopperBinding, GraphicPurpose, GraphicRect, PadShape, SilkPath},
    library::{
        parts::{CURRENT_PART_FORMAT, LEGACY_PART_FORMAT, MAX_DESCRIPTION_CHARS, METADATA_PART_FORMAT, PART_FORMAT, RATED_PART_FORMAT},
        sources::{LOAD, NativeSource, PREPARE_PUBLICATION},
    },
    library_graphics::{Fill, Geometry, Graphic},
    part_authoring::{self, ReferenceField},
    schematic::Point,
};
use serde_json::json;

const LIBRARY: &str = "check-workshop";

/// Shared-command products: a published symbol with terminals 1-4, a published footprint with
/// pads 1-3, the editors that drew them and a part draft mapping terminals 1-3 to pads 1-3.
struct Fixture {
    session: Session,
    documents: Documents,
    footprint_path: String,
    footprint: Reference,
    footprint_editor: crate::authoring::Session,
    part_editor: part_authoring::Session,
}

/// Publish a captured draft through the shared preparation command and return its one document.
/// `base` is the published revision the draft was edited from, or `None` for a new item.
fn publish(session: &mut Session, item: &Item, manifest: &str, base: Option<u32>) -> (Reference, String, String) {
    let mut params = json!({"item":item,"documents":{"library.json":manifest}});
    if let Some(base) = base {
        params["base_revision"] = json!(base);
    }
    let prepared = session.execute(PREPARE_PUBLICATION, &params).unwrap();
    let reference: Reference = serde_json::from_value(prepared["address"].clone()).unwrap();
    let (path, text) = prepared["documents"].as_object().unwrap().iter().next().unwrap();
    (reference, path.clone(), text.as_str().unwrap().to_owned())
}

/// Draw a clean footprint with pads 1, 2 and 3, an enclosing courtyard and a pin-1 silkscreen
/// mark through ordinary editor transactions. Pad 3 is inserted first so its primitive ID stays 4.
fn footprint_editor() -> crate::authoring::Session {
    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let Primitive::Pad { mut pad } = editor.snapshot().objects[&1].clone() else { panic!("pad expected") };
    pad.number = "3".into();
    pad.center.x_nm = 1_500_000;
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
    let courtyard = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 8_000_000, y_nm: 0 },
        width_nm: 20_000_000,
        height_nm: 4_000_000,
        rotation: 0,
    };
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Outline { graphic: courtyard } }).unwrap();
    let pin1_mark = SilkPath { points: vec![Point { x_nm: -1_200_000, y_nm: -300_000 }, Point { x_nm: -1_200_000, y_nm: 300_000 }], closed: false };
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Silkscreen { path: pin1_mark } }).unwrap();
    editor
}

/// Build the fixture through shared commands and editor transactions. Terminal 4 stays
/// unmapped, which a bounded part draft allows and publication refuses.
fn fixture() -> Fixture {
    let mut session = Session::default();
    let mut symbol_editor = crate::authoring::Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let drawn = symbol_editor.snapshot();
    for (object, number) in [(1, "3"), (3, "4")] {
        let Primitive::Pin { electrical_type, at, appearance, alternates, .. } = drawn.objects[&object].clone() else { panic!("pin expected") };
        let primitive = Primitive::Pin {
            number: number.into(),
            name: Some(format!("P{number}")),
            electrical_type,
            at: Point { y_nm: 2_540_000, ..at },
            appearance,
            alternates,
            internal_pull: None,
            pull_resistance_range: None,
        };
        symbol_editor.execute(symbol_editor.revision(), Action::Insert { primitive }).unwrap();
    }
    let manifest = publishing::new_library(LIBRARY, "Check workshop", &drawn.license).unwrap();
    let (symbol, symbol_path, symbol_text) = publish(&mut session, &symbol_editor.snapshot(), &manifest, None);
    let footprint_editor = footprint_editor();
    let (footprint, footprint_path, footprint_text) = publish(&mut session, &footprint_editor.snapshot(), &manifest, None);
    let documents = Documents::from([("library.json".into(), manifest), (symbol_path, symbol_text), (footprint_path.clone(), footprint_text)]);
    session.execute(LOAD, &json!({"source":"check-fixture","documents":documents})).unwrap();

    let mut part_editor = part_authoring::Session::new(Record::new_part(symbol).unwrap(), false).unwrap();
    let package = ReferenceField::NewPackage { package: "main".into() };
    let associated = part_editor.record().select_reference(&package, Some(footprint.clone()), session.libraries()).unwrap();
    part_editor.replace(part_editor.revision(), associated).unwrap();
    let mapped = with_package(part_editor.record(), |package| {
        package.mapping = (1..=3).map(|n| (n.to_string(), vec![n.to_string()])).collect();
    });
    part_editor.replace(part_editor.revision(), mapped).unwrap();
    Fixture { session, documents, footprint_path, footprint, footprint_editor, part_editor }
}

/// Edit the only package of a generic part draft.
fn with_package(record: &Record, edit: impl FnOnce(&mut Package)) -> Record {
    let mut record = record.clone();
    let Record::Part(part) = &mut record else { panic!("part expected") };
    edit(part.packages.values_mut().next().unwrap());
    record
}

/// A part on the bundled two-terminal connector symbol whose one package uses `footprint`.
fn connector_part(footprint: &Reference, mapping: &[(&str, &[&str])], unconnected: &[&str]) -> Record {
    let symbol = Reference { library: "basic-components".into(), id: "connector".into(), revision: 4 };
    let mut record = Record::new_part(symbol).unwrap();
    let Record::Part(part) = &mut record else { panic!("part expected") };
    part.packages.insert(
        "main".into(),
        Package {
            model: None,
            name: "Main".into(),
            footprint: footprint.clone(),
            mapping: mapping.iter().map(|(terminal, pads)| ((*terminal).into(), pads.iter().map(|pad| (*pad).into()).collect())).collect(),
            unconnected_pads: unconnected.iter().map(|pad| (*pad).into()).collect(),
        },
    );
    record
}

/// Copy the authored pad at `index` to the end of the footprint document, `dx_nm` to the right.
/// No shared command can author this, so it stands for a hand-edited or foreign library file.
fn repeat_pad(text: &str, index: usize, dx_nm: i64) -> String {
    let mut value: Value = serde_json::from_str(text).unwrap();
    let pads = value["pads"].as_array_mut().unwrap();
    let mut pad = pads[index].clone();
    pad["center"]["x_nm"] = json!(pad["center"]["x_nm"].as_i64().unwrap() + dx_nm);
    pads.push(pad);
    serde_json::to_string_pretty(&value).unwrap() + "\n"
}

/// The fixture documents with the footprint document replaced by an edited copy.
fn edited(fixture: &Fixture, edit: impl FnOnce(&str) -> String) -> Documents {
    let mut documents = fixture.documents.clone();
    let text = documents.get_mut(&fixture.footprint_path).unwrap();
    *text = edit(text.as_str());
    documents
}

/// Use the same part as a transported document and as an authoring draft on the command surface.
fn part_inputs(documents: &Documents, part: &PartDefinition) -> Result<[Value; 2], serde_json::Error> {
    let mut saved = part.clone();
    saved.library = LIBRARY.into();
    let mut transported = documents.clone();
    transported.insert("parts/check-input.json".into(), serde_json::to_string(&saved)?);
    Ok([json!({"documents":transported}), json!({"documents":documents,"record":part})])
}

/// Rules of a report, in report order.
fn rules(report: &Report) -> Vec<RuleId> {
    report.findings().iter().map(|finding| finding.rule).collect()
}

/// A transported footprint repeats pad 3 and the part draft leaves terminal 4 unmapped. The one
/// synthetic step is the repeated pad (see [`repeat_pad`]); everything else is built by shared
/// commands and editor transactions. The check reports exactly the two defects and leaves every
/// session, history and document as it was.
#[test]
fn repeated_pad_three_and_unmapped_terminal_give_two_findings() {
    let mut fixture = fixture();
    let documents = edited(&fixture, |text| repeat_pad(text, 2, 2_000_000));
    let item = fixture.footprint_editor.snapshot();
    let record = fixture.part_editor.record().clone();
    let params = json!({"documents":documents,"item":item.as_ref(),"record":record});
    let editors = |fixture: &Fixture| {
        let footprint = &fixture.footprint_editor;
        (footprint.revision(), footprint.can_undo(), footprint.can_redo(), footprint.dirty(), footprint.inspect(), fixture.part_editor.inspect())
    };
    let revision = fixture.session.revision();
    let before = (editors(&fixture), fixture.session.inspect(), revision, params.clone());

    let report = fixture.session.execute(CHECK, &params).unwrap();
    let again = fixture.session.execute(CHECK, &params).unwrap();
    let capture = Capture::new(&documents, Some(item.as_ref()), Some(&record), fixture.session.libraries()).unwrap();
    let direct = check(&capture);

    assert_eq!(report, again, "same capture, same digest and findings");
    assert_eq!(report, serde_json::to_value(&direct).unwrap(), "the command is the engine checker");
    assert_eq!(direct.capture_digest(), capture.digest());
    assert!(!direct.is_clean());
    let [repeated, unmapped] = direct.findings() else { panic!("exactly two findings: {report}") };
    assert_eq!(
        *repeated,
        Finding {
            rule: RuleId::PadNumberRepeated,
            severity: Severity::Error,
            subject: Subject::Pad {
                footprint: fixture.footprint.clone(),
                number: "3".into(),
                source: CaptureSource::Document { path: fixture.footprint_path.clone() },
            },
            occurrences: vec![PadOccurrenceRef { index: 2, ordinal: 1 }, PadOccurrenceRef { index: 3, ordinal: 2 }],
            fabrication: Vec::new(),
            measured: Quantity { value: 2, unit: Unit::Count },
            limit: Limit { value: 1, unit: Unit::Count, comparator: Comparator::Max },
            basis: Basis::ProjectRule { doc: "docs/libraries/footprint-schema.md", section: "Semantic validation" },
        }
    );
    assert_eq!(
        *unmapped,
        Finding {
            rule: RuleId::PackageTerminalUnmapped,
            severity: Severity::Error,
            subject: Subject::Terminal { part: record.reference(), package: "main".into(), terminal: "4".into(), source: CaptureSource::Draft },
            occurrences: Vec::new(),
            fabrication: Vec::new(),
            measured: Quantity { value: 0, unit: Unit::Count },
            limit: Limit { value: 1, unit: Unit::Count, comparator: Comparator::Min },
            basis: Basis::ProjectRule { doc: "docs/libraries/part-schema.md", section: "Package maps" },
        }
    );
    assert_eq!(report["findings"][0]["rule"], "pad.number.repeated");
    assert_eq!(report["findings"][1]["rule"], "package.terminal.unmapped");
    assert_eq!(report["findings"][0]["severity"], "error");
    assert_eq!(report["findings"][1]["severity"], "error");
    assert_eq!(
        report["findings"][0]["basis"],
        json!({"kind":"project_rule","doc":"docs/libraries/footprint-schema.md","section":"Semantic validation"})
    );
    assert_eq!(report["findings"][1]["basis"], json!({"kind":"project_rule","doc":"docs/libraries/part-schema.md","section":"Package maps"}));
    // The default run is the edit stage; its errors come from rules that also run at publish.
    assert_eq!(direct.stage(), Stage::Edit);
    assert!(direct.blocks_publish());
    assert_eq!(report["stage"], "edit");
    assert_eq!(report["blocks_publish"], true);
    assert_eq!(fixture.session.apply(CHECK, &params).unwrap(), revision);
    assert_eq!((editors(&fixture), fixture.session.inspect(), fixture.session.revision(), params), before);
}

/// A package resolves the transported pad set before the catalog copy at the same reference.
#[test]
fn package_uses_transported_pad_set_before_catalog() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let record = connector_part(&fixture.footprint, &[("1", &["1"]), ("2", &["2", "3"])], &[]);
    let mut changed: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    assert_eq!(changed["pads"][2]["number"], "3");
    changed["pads"][2]["number"] = json!("9");
    let documents = edited(&fixture, |_| changed.to_string());
    let mut catalog_only = documents.clone();
    catalog_only.remove(&fixture.footprint_path);

    let baseline = fixture.session.execute(CHECK, &json!({"documents":catalog_only,"record":record}))?;
    assert_eq!(baseline["findings"], json!([]));
    let report = fixture.session.execute(CHECK, &json!({"documents":documents,"record":record}))?;
    let [unaccounted, missing] = report["findings"].as_array().ok_or("expected findings")?.as_slice() else {
        return Err(format!("expected exactly two findings: {report}").into());
    };
    assert_eq!(unaccounted["rule"], "package.pad.unaccounted");
    assert_eq!(unaccounted["subject"]["number"], "9");
    assert_eq!(missing["rule"], "package.pad.not_in_footprint");
    assert_eq!(missing["subject"]["number"], "3");
    Ok(())
}

/// Last good value: one pad numbered 1. First bad value: a second one, which is one finding
/// listing both occurrences in authored order.
#[test]
fn single_pad_number_is_clean_second_occurrence_is_one_finding() {
    let fixture = fixture();
    let catalog = Catalog::default();
    assert!(check(&Capture::from_documents(&fixture.documents, &catalog).unwrap()).is_clean());
    let report = check(&Capture::from_documents(&edited(&fixture, |text| repeat_pad(text, 0, 2_000_000)), &catalog).unwrap());
    assert_eq!(rules(&report), [RuleId::PadNumberRepeated]);
    let finding = &report.findings()[0];
    assert_eq!(finding.measured.value, 2);
    assert_eq!(finding.occurrences, [PadOccurrenceRef { index: 0, ordinal: 1 }, PadOccurrenceRef { index: 3, ordinal: 2 }]);
}

/// Three pads with one number are one finding measured three, never one row per occurrence.
#[test]
fn three_occurrences_are_one_finding_measured_three() {
    let fixture = fixture();
    let documents = edited(&fixture, |text| repeat_pad(&repeat_pad(text, 2, 2_000_000), 2, 4_000_000));
    let capture = Capture::from_documents(&documents, &Catalog::default()).unwrap();
    let report = check(&capture);
    assert_eq!(rules(&report), [RuleId::PadNumberRepeated]);
    let finding = &report.findings()[0];
    assert_eq!(finding.measured, Quantity { value: 3, unit: Unit::Count });
    let ordinals: Vec<_> = finding.occurrences.iter().map(|occurrence| (occurrence.index, occurrence.ordinal)).collect();
    assert_eq!(ordinals, [(2, 1), (3, 2), (4, 3)]);
    let pads = &capture.footprints()[0].pads;
    assert_eq!(pads.len(), 5, "every authored occurrence is kept");
    assert_eq!(pads[4].pad.center.x_nm, 5_500_000);
}

/// A complete package map on the bundled connector is clean; leaving terminal 2 without a pad
/// is one finding with a measured count of zero.
#[test]
fn fully_mapped_part_is_clean_and_dropping_one_terminal_is_one_finding() {
    let fixture = fixture();
    let catalog = Catalog::bundled();
    let complete = connector_part(&fixture.footprint, &[("1", &["1"]), ("2", &["2"])], &["3"]);
    assert!(check(&Capture::from_part_record(&complete, &fixture.documents, &catalog).unwrap()).is_clean());
    let dropped = with_package(&complete, |package| {
        package.mapping.remove("2");
        package.unconnected_pads.push("2".into());
    });
    let report = check(&Capture::from_part_record(&dropped, &fixture.documents, &catalog).unwrap());
    assert_eq!(rules(&report), [RuleId::PackageTerminalUnmapped]);
    let finding = &report.findings()[0];
    assert_eq!(finding.measured.value, 0);
    assert_eq!(finding.limit, Limit { value: 1, unit: Unit::Count, comparator: Comparator::Min });
    assert!(matches!(&finding.subject, Subject::Terminal { terminal, .. } if terminal == "2"));
}

/// A map naming pad 9 of a footprint with pads 1-3 reports that number with no occurrences.
#[test]
fn mapped_pad_absent_from_footprint_is_a_finding() {
    let fixture = fixture();
    let record = connector_part(&fixture.footprint, &[("1", &["1"]), ("2", &["2", "9"])], &["3"]);
    let report = check(&Capture::from_part_record(&record, &fixture.documents, &Catalog::bundled()).unwrap());
    assert_eq!(rules(&report), [RuleId::PackagePadNotInFootprint]);
    let finding = &report.findings()[0];
    assert!(matches!(&finding.subject, Subject::PackagePad { number, .. } if number == "9"));
    assert!(finding.occurrences.is_empty());
}

/// Pad 3 neither mapped nor unconnected is one finding naming its authored occurrence; listing
/// it as unconnected is clean.
#[test]
fn unaccounted_pad_is_a_finding() {
    let fixture = fixture();
    let catalog = Catalog::bundled();
    let record = connector_part(&fixture.footprint, &[("1", &["1"]), ("2", &["2"])], &[]);
    let report = check(&Capture::from_part_record(&record, &fixture.documents, &catalog).unwrap());
    assert_eq!(rules(&report), [RuleId::PackagePadUnaccounted]);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 2, ordinal: 1 }]);
    let accounted = with_package(&record, |package| package.unconnected_pads.push("3".into()));
    assert!(check(&Capture::from_part_record(&accounted, &fixture.documents, &catalog).unwrap()).is_clean());
}

/// A symbol-less package carries no terminal map and is clean for `package.pad.unaccounted`,
/// while a symbol-backed package with an empty map still reports every footprint pad.
#[test]
fn symbol_less_package_skips_unaccounted_pad_check_but_empty_symbol_map_reports_all_pads() {
    let fixture = fixture();
    let catalog = Catalog::bundled();
    let mut symbol_less = Record::new_part(None).unwrap();
    let Record::Part(part) = &mut symbol_less else { panic!("part expected") };
    part.packages.insert(
        "main".into(),
        Package { model: None, name: "Main".into(), footprint: fixture.footprint.clone(), mapping: BTreeMap::new(), unconnected_pads: Vec::new() },
    );
    assert!(check(&Capture::from_part_record(&symbol_less, &fixture.documents, &catalog).unwrap()).is_clean());

    let empty_map = connector_part(&fixture.footprint, &[], &[]);
    let report = check(&Capture::from_part_record(&empty_map, &fixture.documents, &catalog).unwrap());
    assert_eq!(
        rules(&report),
        [
            RuleId::PackageTerminalUnmapped,
            RuleId::PackageTerminalUnmapped,
            RuleId::PackagePadUnaccounted,
            RuleId::PackagePadUnaccounted,
            RuleId::PackagePadUnaccounted,
        ]
    );
    let unaccounted: Vec<_> = report
        .findings()
        .iter()
        .filter(|finding| finding.rule == RuleId::PackagePadUnaccounted)
        .map(|finding| match &finding.subject {
            Subject::PackagePad { number, .. } => number.as_str(),
            other => panic!("unexpected subject {other:?}"),
        })
        .collect();
    assert_eq!(unaccounted, ["1", "2", "3"]);
}

/// An extra terminal must not hide an unaccounted pad; a real unconnected pad remains valid.
#[test]
fn unknown_terminal_assignment_is_refused_before_counting_pad_coverage() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let record = connector_part(&fixture.footprint, &[("1", &["1"]), ("2", &["2"])], &["3"]);
    let Record::Part(known) = record else { return Err("expected a generic part".into()) };
    let mut unknown = known.clone();
    let package = unknown.packages.get_mut("main").ok_or("missing fixture package")?;
    package.unconnected_pads.clear();
    package.mapping.insert("99".into(), vec!["3".into()]);
    for params in part_inputs(&fixture.documents, &known)? {
        let report = fixture.session.execute(CHECK, &params)?;
        assert_eq!(report["findings"], json!([]));
    }
    for params in part_inputs(&fixture.documents, &unknown)? {
        let result = fixture.session.execute(CHECK, &params);
        assert!(matches!(result, Err(crate::CommandError::InvalidParams(reason)) if reason.contains("unknown symbol terminal \"99\"")));
    }
    Ok(())
}

/// A package without a symbol can have a footprint but neither kind of pad assignment.
#[test]
fn symbol_less_package_assignments_are_refused() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let Record::Part(mut part) = Record::new_part(None)? else { return Err("expected a generic part".into()) };
    let bare =
        Package { model: None, name: "Main".into(), footprint: fixture.footprint.clone(), mapping: BTreeMap::new(), unconnected_pads: Vec::new() };
    part.packages.insert("main".into(), bare.clone());
    for params in part_inputs(&fixture.documents, &part)? {
        let report = fixture.session.execute(CHECK, &params)?;
        assert_eq!(report["findings"], json!([]));
    }
    for bad in [
        Package { mapping: BTreeMap::from([("1".into(), vec!["1".into()])]), ..bare.clone() },
        Package { unconnected_pads: vec!["1".into()], ..bare },
    ] {
        part.packages.insert("main".into(), bad);
        for params in part_inputs(&fixture.documents, &part)? {
            let result = fixture.session.execute(CHECK, &params);
            assert!(matches!(result, Err(crate::CommandError::InvalidParams(reason)) if reason.contains("part has no symbol")));
        }
    }
    Ok(())
}

/// Pad 3 assigned to two terminals is one finding measured two with a maximum of one.
#[test]
fn pad_mapped_twice_is_a_finding() {
    let fixture = fixture();
    let record = connector_part(&fixture.footprint, &[("1", &["1", "3"]), ("2", &["2", "3"])], &[]);
    let report = check(&Capture::from_part_record(&record, &fixture.documents, &Catalog::bundled()).unwrap());
    assert_eq!(rules(&report), [RuleId::PackagePadRepeated]);
    let finding = &report.findings()[0];
    assert_eq!(finding.measured.value, 2);
    assert_eq!(finding.limit.comparator, Comparator::Max);
    assert_eq!(finding.occurrences, [PadOccurrenceRef { index: 2, ordinal: 1 }]);
}

/// Repeating a pad within a single terminal's list yields one finding, measured at two.
#[test]
fn pad_repeated_in_one_terminal_list_is_a_finding() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let base = connector_part(&fixture.footprint, &[("1", &["1"]), ("2", &["2"])], &["3"]);
    let record = with_package(&base, |package| {
        package.mapping.insert("1".into(), vec!["1".into(), "1".into()]);
    });
    let Record::Part(part) = record else { return Err("expected a generic part".into()) };
    for params in part_inputs(&fixture.documents, &part)? {
        let report = fixture.session.execute(CHECK, &params)?;
        let [finding] = report["findings"].as_array().ok_or("expected findings")?.as_slice() else {
            return Err(format!("expected exactly one finding: {report}").into());
        };
        assert_eq!(finding["rule"], "package.pad.repeated");
        assert_eq!(finding["subject"]["number"], "1");
        assert_eq!(finding["measured"], json!({"value":2,"unit":"count"}));
    }
    Ok(())
}

/// Invalid JSON, an unknown field and a repeated JSON key are errors, never a clean report;
/// the command reports them as invalid parameters.
#[test]
fn malformed_document_is_an_error_not_a_clean_report() {
    let mut fixture = fixture();
    let invalid = |_: &str| String::from("{");
    let unknown = |text: &str| {
        let mut value: Value = serde_json::from_str(text).unwrap();
        value["unexpected"] = json!(true);
        value.to_string()
    };
    let repeated = |text: &str| text.replacen("\"name\":", "\"name\": \"Shadow\",\n  \"name\":", 1);
    let edits: [&dyn Fn(&str) -> String; 3] = [&invalid, &unknown, &repeated];
    for edit in edits {
        let documents = edited(&fixture, edit);
        let error = Capture::from_documents(&documents, &Catalog::default()).unwrap_err();
        assert!(matches!(&error, CheckError::Malformed { file, .. } if *file == fixture.footprint_path), "{error}");
        let refused = fixture.session.execute(CHECK, &json!({"documents":documents})).unwrap_err();
        assert!(matches!(refused, crate::CommandError::InvalidParams(_)), "{refused}");
    }
}

/// Category, manufacturer-part and 3D model contents do not affect the report; malformed files the
/// check actually reads are refused with the file name.
#[test]
fn library_check_only_decodes_inspected_document_kinds() -> Result<(), crate::CommandError> {
    let mut fixture = fixture();
    let baseline = fixture.session.execute(CHECK, &json!({"documents":fixture.documents}))?;
    assert_eq!(baseline["findings"], json!([]));
    let truncated = "{";
    for path in ["categories/truncated.json", "manufacturer-parts/truncated.json", "models/truncated.json", "lifecycle-assertions/truncated.json"] {
        let mut documents = fixture.documents.clone();
        documents.insert(path.into(), truncated.into());
        assert_eq!(fixture.session.execute(CHECK, &json!({"documents":documents}))?, baseline, "{path}");
    }
    for path in ["library.json", "footprints/truncated.json", "symbols/truncated.json", "parts/truncated.json"] {
        let mut documents = fixture.documents.clone();
        documents.insert(path.into(), truncated.into());
        let result = fixture.session.execute(CHECK, &json!({"documents":documents}));
        assert!(matches!(&result, Err(crate::CommandError::InvalidParams(reason)) if reason.starts_with(path)), "{path}: {result:?}");
    }
    Ok(())
}

/// An unknown format, and a known one that does not match the authored holes, are errors.
#[test]
fn unsupported_or_mismatched_format_is_an_error() {
    let fixture = fixture();
    for format in ["pcbcraft-footprint/99", NPTH_FORMAT] {
        let documents = edited(&fixture, |text| text.replacen(CURRENT_FORMAT, format, 1));
        let error = Capture::from_documents(&documents, &Catalog::default()).unwrap_err();
        assert_eq!(error, CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: format.into() });
    }
}

/// The current footprint format accepts an orientation statement; historical format 6
/// remains readable without one but cannot carry it.
#[test]
fn transported_footprint_orientation_follows_native_format() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::definition::MIXED_HOLES_FORMAT;

    let mut fixture = fixture();
    let mut definition: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    definition["format"] = json!(CURRENT_FORMAT);
    definition["orientation"] = json!({"polarized":true,"pin_1":"1","zero":"ipc-7351"});
    let current = edited(&fixture, |_| definition.to_string());
    let report = fixture.session.execute(CHECK, &json!({"documents":current}))?;
    assert_eq!(report["findings"], json!([]));

    definition["format"] = json!(MIXED_HOLES_FORMAT);
    let invalid = edited(&fixture, |_| definition.to_string());
    let catalog = Catalog::default();
    assert_eq!(
        Capture::from_documents(&invalid, &catalog),
        Err(CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: MIXED_HOLES_FORMAT.into() })
    );
    let _ = definition.as_object_mut().ok_or("expected a footprint definition object")?.remove("orientation");
    let historical = edited(&fixture, |_| definition.to_string());
    let capture = Capture::from_documents(&historical, &catalog).map_err(|error| error.to_string())?;
    assert!(check(&capture).is_clean());
    Ok(())
}

/// Footprint formats 8 (`opposite_copper`) and 9 (`pad_stack`) are accepted when their
/// authored pad-stack fields match the declared format, and refused when mismatched.
#[test]
fn padstack_footprint_formats_eight_and_nine_are_checked() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::definition::{LAYER_PADSTACK_FORMAT, PADSTACK_FORMAT};

    let mut fixture = fixture();
    let catalog = Catalog::default();

    let mut v8: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    v8["format"] = json!(PADSTACK_FORMAT);
    let pad = v8["pads"][0].as_object_mut().ok_or("expected pad 0 object")?;
    pad.remove("corner_radius_nm");
    pad.insert("shape".into(), json!("circle"));
    pad.insert("width_nm".into(), json!(1_600_000));
    pad.insert("height_nm".into(), json!(1_600_000));
    pad.insert("copper".into(), json!("all_copper"));
    pad.insert("drill_nm".into(), json!(800_000));
    pad.insert("opposite_copper".into(), json!({"shape":"circle","width_nm":1_800_000,"height_nm":1_800_000,"rotation":0,"corner_radius_nm":0}));
    v8["silkscreen"] = json!([{"points": [{"x_nm": -1_600_000, "y_nm": -300_000}, {"x_nm": -1_600_000, "y_nm": 300_000}], "closed": false}]);
    let v8_docs = edited(&fixture, |_| v8.to_string());
    assert_eq!(fixture.session.execute(CHECK, &json!({"documents":v8_docs}))?["findings"], json!([]));

    let mut v8_wrong = v8.clone();
    v8_wrong["format"] = json!(CURRENT_FORMAT);
    assert_eq!(
        Capture::from_documents(&edited(&fixture, |_| v8_wrong.to_string()), &catalog),
        Err(CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: CURRENT_FORMAT.into() })
    );
    let mut v8_missing = v8.clone();
    v8_missing["pads"][0].as_object_mut().ok_or("expected pad 0 object")?.remove("opposite_copper");
    assert_eq!(
        Capture::from_documents(&edited(&fixture, |_| v8_missing.to_string()), &catalog),
        Err(CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: PADSTACK_FORMAT.into() })
    );

    let mut v9: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    v9["format"] = json!(LAYER_PADSTACK_FORMAT);
    v9["pads"][0]["pad_stack"] = json!({"mounting_mask":{"kind":"omitted"}});
    let v9_docs = edited(&fixture, |_| v9.to_string());
    assert_eq!(fixture.session.execute(CHECK, &json!({"documents":v9_docs}))?["findings"], json!([]));

    let mut v9_wrong = v9.clone();
    v9_wrong["format"] = json!(PADSTACK_FORMAT);
    assert_eq!(
        Capture::from_documents(&edited(&fixture, |_| v9_wrong.to_string()), &catalog),
        Err(CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: PADSTACK_FORMAT.into() })
    );
    let mut v9_missing = v9;
    v9_missing["pads"][0].as_object_mut().ok_or("expected pad 0 object")?.remove("pad_stack");
    assert_eq!(
        Capture::from_documents(&edited(&fixture, |_| v9_missing.to_string()), &catalog),
        Err(CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: LAYER_PADSTACK_FORMAT.into() })
    );
    Ok(())
}

/// Format 22 carries optional courtyard height bands, requirement flags, assembly labels and
/// pad stacks; format 21 and earlier formats refuse courtyard metadata.
#[test]
fn courtyard_height_format_twenty_two_is_checked() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::definition::{ASSEMBLY_LABEL_FORMAT, Artwork, GraphicPurpose};
    use crate::library_graphics::{Fill, Geometry, Graphic};

    let mut fixture = fixture();
    let catalog = Catalog::default();

    let mut v22: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    v22["format"] = json!(CURRENT_FORMAT);
    v22["courtyard_required"] = json!(true);
    let geometry = Geometry::Rectangle { min: Point { x_nm: -1_000_000, y_nm: -1_000_000 }, max: Point { x_nm: 1_000_000, y_nm: 1_000_000 } };
    let artwork = Artwork {
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic { geometry, stroke_nm: 50_000, fill: Fill::None },
        height_min_nm: Some(0),
        height_max_nm: Some(2_000_000),
    };
    v22["artwork"] = serde_json::to_value(vec![artwork])?;
    let v22_docs = edited(&fixture, |_| v22.to_string());
    assert_eq!(fixture.session.execute(CHECK, &json!({"documents":v22_docs}))?["findings"], json!([]));

    let mut v22_stack = v22.clone();
    v22_stack["pads"][0]["pad_stack"] = json!({"mounting_mask":{"kind":"omitted"}});
    let v22_stack_docs = edited(&fixture, |_| v22_stack.to_string());
    assert_eq!(fixture.session.execute(CHECK, &json!({"documents":v22_stack_docs}))?["findings"], json!([]));

    let mut v22_plain: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    v22_plain["format"] = json!(CURRENT_FORMAT);
    let v22_plain_docs = edited(&fixture, |_| v22_plain.to_string());
    assert_eq!(fixture.session.execute(CHECK, &json!({"documents":v22_plain_docs}))?["findings"], json!([]));

    let mut older = v22;
    older["format"] = json!(ASSEMBLY_LABEL_FORMAT);
    assert_eq!(
        Capture::from_documents(&edited(&fixture, |_| older.to_string()), &catalog),
        Err(CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: ASSEMBLY_LABEL_FORMAT.into() })
    );
    Ok(())
}

/// Footprint formats 21 and 22 accept optional assembly label settings and per-layer pad stacks;
/// earlier footprint formats refuse `assembly_label`.
#[test]
fn transported_footprint_assembly_label_follows_native_format() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::definition::{ASSEMBLY_LABEL_FORMAT, LAYER_PADSTACK_FORMAT, ORIENTATION_FORMAT};

    let mut fixture = fixture();
    let catalog = Catalog::default();

    for format in [ASSEMBLY_LABEL_FORMAT, CURRENT_FORMAT] {
        let mut current: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
        current["format"] = json!(format);
        current["assembly_label"] = json!({"rotation": 90});
        current["pads"][0]["pad_stack"] = json!({"mounting_mask":{"kind":"omitted"}});
        let current_docs = edited(&fixture, |_| current.to_string());
        assert_eq!(fixture.session.execute(CHECK, &json!({"documents":current_docs}))?["findings"], json!([]));
    }

    let mut current: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    current["format"] = json!(CURRENT_FORMAT);
    current["assembly_label"] = json!({"rotation": 90});
    current["pads"][0]["pad_stack"] = json!({"mounting_mask":{"kind":"omitted"}});

    let mut v9 = current.clone();
    v9["format"] = json!(LAYER_PADSTACK_FORMAT);
    assert_eq!(
        Capture::from_documents(&edited(&fixture, |_| v9.to_string()), &catalog),
        Err(CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: LAYER_PADSTACK_FORMAT.into() })
    );

    let mut v7 = current;
    v7["format"] = json!(ORIENTATION_FORMAT);
    v7["pads"][0].as_object_mut().ok_or("expected pad 0 object")?.remove("pad_stack");
    assert_eq!(
        Capture::from_documents(&edited(&fixture, |_| v7.to_string()), &catalog),
        Err(CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: ORIENTATION_FORMAT.into() })
    );
    Ok(())
}

/// The checker rejects invalid exact identities even when every pad is valid and distinct.
#[test]
fn rejects_invalid_transported_footprint_identity() -> Result<(), serde_json::Error> {
    let fixture = fixture();
    let original: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    let catalog = Catalog::default();
    for (field, invalid) in [("library", json!("Bad library")), ("id", json!("-bad-id")), ("revision", json!(0))] {
        let mut definition = original.clone();
        definition[field] = invalid;
        let documents = edited(&fixture, |_| definition.to_string());
        assert_eq!(
            Capture::from_documents(&documents, &catalog),
            Err(CheckError::Malformed { file: fixture.footprint_path.clone(), reason: "invalid footprint identity".into() }),
            "{field}"
        );
    }
    Ok(())
}

/// A malformed pad number is an input error; valid repeated numbers still yield a report.
#[test]
fn transported_pad_number_spelling_is_checked_without_requiring_uniqueness() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let mut definition: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    definition["format"] = json!(CURRENT_FORMAT);
    definition["pads"][0]["number"] = json!("bad pad");
    let invalid = edited(&fixture, |_| definition.to_string());
    let reason = "invalid footprint pad number at pads[0].number";
    assert_eq!(
        Capture::from_documents(&invalid, &Catalog::default()),
        Err(CheckError::Malformed { file: fixture.footprint_path.clone(), reason: reason.into() })
    );
    assert_eq!(
        fixture.session.execute(CHECK, &json!({"documents":invalid})),
        Err(crate::CommandError::InvalidParams(format!("{}: {reason}", fixture.footprint_path)))
    );

    let duplicate = edited(&fixture, |text| repeat_pad(text, 0, 2_000_000));
    let report = fixture.session.execute(CHECK, &json!({"documents":duplicate}))?;
    let [finding] = report["findings"].as_array().ok_or("expected findings")?.as_slice() else {
        return Err(format!("expected exactly one finding: {report}").into());
    };
    assert_eq!(finding["rule"], "pad.number.repeated");
    assert_eq!(finding["subject"]["number"], "1");
    assert_eq!(finding["measured"], json!({"value":2,"unit":"count"}));
    assert_eq!(finding["occurrences"], json!([{"index":0,"ordinal":1},{"index":3,"ordinal":2}]));
    Ok(())
}

/// A valid exact identity is sufficient to capture a footprint still missing all pads and holes.
#[test]
fn transported_footprint_identity_does_not_require_pads() -> Result<(), serde_json::Error> {
    let fixture = fixture();
    let mut definition: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    definition["pads"] = json!([]);
    definition["silkscreen"] = json!([]);
    let documents = edited(&fixture, |_| definition.to_string());
    let error = crate::board::definition::read_saved(documents[&fixture.footprint_path].as_bytes()).unwrap_err();
    assert!(error.contains("pad identities"), "{error}");
    let captured_pads = Capture::from_documents(&documents, &Catalog::default())
        .map(|capture| capture.footprints().iter().map(|footprint| footprint.pads.len()).collect::<Vec<_>>());
    assert_eq!(captured_pads, Ok(vec![0]));
    Ok(())
}

/// Format-1 parts require a symbol; format-2 metadata-only parts without a symbol stay accepted.
#[test]
fn format_one_part_without_symbol_is_an_error_while_format_two_is_accepted() {
    let fixture = fixture();
    let path = "parts/spacer-r1.json".to_owned();
    let part = |format: &str| {
        json!({
            "format": format,
            "library": LIBRARY,
            "id": "spacer",
            "revision": 1,
            "name": "Spacer",
            "license": "MIT",
            "source": {"kind": "authored", "reference": "local", "locator": path},
            "packages": {}
        })
        .to_string()
    };
    let manifest = fixture.documents["library.json"].clone();
    let legacy = Documents::from([("library.json".into(), manifest.clone()), (path.clone(), part(LEGACY_PART_FORMAT))]);
    let error = Capture::from_documents(&legacy, &Catalog::default()).unwrap_err();
    let reason = "Format 1 parts require a symbol; use pcbcraft-part/2 for optional drawings.";
    assert_eq!(error, CheckError::Malformed { file: path.clone(), reason: reason.into() });
    let draft = Record::Part(serde_json::from_str(&legacy[&path]).unwrap());
    let draft_error = Capture::from_part_record(&draft, &Documents::new(), &Catalog::default()).unwrap_err();
    assert_eq!(draft_error, CheckError::Malformed { file: "record".into(), reason: reason.into() });

    let metadata_part = part(PART_FORMAT);
    let metadata_only = Documents::from([("library.json".into(), manifest), (path, metadata_part)]);
    let capture = Capture::from_documents(&metadata_only, &Catalog::default()).unwrap();
    assert!(check(&capture).is_clean());
}

/// A malformed native identity is an input error for transported parts, not for drafts.
#[test]
fn transported_part_requires_native_identity_but_draft_does_not() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let Record::Part(mut part) = Record::new_part(None)? else { return Err("expected a generic part".into()) };
    part.format = PART_FORMAT.into();
    for (id, revision, reason) in [
        ("spacer", 0, "Definition references require a positive revision."),
        ("bad id", 1, "ID \"bad id\" must be 1 to 64 lowercase letters, digits and inner hyphens"),
    ] {
        part.id = id.into();
        part.revision = revision;
        let [transported, draft] = part_inputs(&fixture.documents, &part)?;
        assert_eq!(
            fixture.session.execute(CHECK, &transported),
            Err(crate::CommandError::InvalidParams(format!("parts/check-input.json: {reason}")))
        );
        assert_eq!(fixture.session.execute(CHECK, &draft)?["findings"], json!([]));
    }
    Ok(())
}

/// A valid transported header leaves an empty package map for the checker to explain.
#[test]
fn transported_part_with_empty_package_map_reports_findings() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let draft = with_package(fixture.part_editor.record(), |package| package.mapping.clear());
    let Record::Part(part) = draft else { return Err("expected a generic part".into()) };
    let [transported, _] = part_inputs(&fixture.documents, &part)?;
    let report = fixture.session.execute(CHECK, &transported)?;
    assert_eq!(report["counts"], json!({"error": 7, "warning": 0, "info": 0}));
    assert_eq!(report["findings"][0]["rule"], "package.terminal.unmapped");
    assert_eq!(report["findings"][4]["rule"], "package.pad.unaccounted");
    Ok(())
}

/// Current-format parts are checked as both transported documents and drafts,
/// including a package map that is not ready for publication.
#[test]
fn checks_current_part_format_in_documents_and_drafts() {
    let fixture = fixture();
    let mut draft = fixture.part_editor.record().clone();
    let Record::Part(part) = &mut draft else { panic!("part expected") };
    assert_eq!(part.format, CURRENT_PART_FORMAT);
    part.library = LIBRARY.into();
    let mut documents = fixture.documents.clone();
    documents.insert("parts/current.json".into(), serde_json::to_string(part).unwrap());

    let transported = Capture::from_documents(&documents, &Catalog::default()).unwrap();
    let draft = Capture::from_part_record(&draft, &fixture.documents, &Catalog::default()).unwrap();
    assert_eq!(rules(&check(&transported)), [RuleId::PackageTerminalUnmapped]);
    assert_eq!(rules(&check(&draft)), [RuleId::PackageTerminalUnmapped]);
}

/// Native format/content rules apply to both command inputs without swallowing incomplete-map findings.
#[test]
fn part_format_content_requirements_apply_to_documents_and_drafts() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let Record::Part(part) = fixture.part_editor.record().clone() else { return Err("expected a generic part".into()) };
    let with_format = |mut part: PartDefinition, format: &str| {
        part.format = format.into();
        part
    };
    let mut rated = part.clone();
    rated.set_supply_range("1", "4.5 V", "5.5 V")?;
    let mut described = part.clone();
    described.description = Some("Four-pin connector".into());

    for accepted in [
        with_format(rated.clone(), RATED_PART_FORMAT),
        with_format(described.clone(), METADATA_PART_FORMAT),
        with_format(part.clone(), LEGACY_PART_FORMAT),
        with_format(part.clone(), PART_FORMAT),
    ] {
        for params in part_inputs(&fixture.documents, &accepted)? {
            let report = fixture.session.execute(CHECK, &params)?;
            assert_eq!(report["findings"][0]["rule"], "package.terminal.unmapped", "{}", accepted.format);
        }
    }
    for refused in [
        with_format(part.clone(), RATED_PART_FORMAT),
        with_format(part, METADATA_PART_FORMAT),
        with_format(rated.clone(), LEGACY_PART_FORMAT),
        with_format(rated, PART_FORMAT),
        with_format(described.clone(), LEGACY_PART_FORMAT),
        with_format(described.clone(), PART_FORMAT),
        with_format(described, RATED_PART_FORMAT),
    ] {
        let Err(PartFormatError::Incompatible(reason)) = refused.validate_format() else {
            return Err(format!("expected native format/content incompatibility for {}", refused.format).into());
        };
        if refused.format == METADATA_PART_FORMAT {
            assert_eq!(reason, "pcbcraft-part/5 requires a description, keyword or link.");
        }
        for (file, params) in ["parts/check-input.json", "record"].into_iter().zip(part_inputs(&fixture.documents, &refused)?) {
            let result = fixture.session.execute(CHECK, &params);
            assert_eq!(result, Err(crate::CommandError::InvalidParams(format!("{file}: {reason}"))));
        }
    }
    Ok(())
}

/// Compatible part formats preserve the native error for malformed metadata or rating values.
#[test]
fn part_content_errors_keep_native_reasons_in_documents_and_drafts() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let Record::Part(mut valid) = fixture.part_editor.record().clone() else { return Err("expected a generic part".into()) };
    valid.description = Some("x".repeat(MAX_DESCRIPTION_CHARS));
    valid.set_supply_range("1", "4.5 V", "5.5 V")?;
    for params in part_inputs(&fixture.documents, &valid)? {
        let report = fixture.session.execute(CHECK, &params)?;
        assert_eq!(report["findings"][0]["rule"], "package.terminal.unmapped");
    }

    let mut long_description = valid.clone();
    long_description.description = Some("x".repeat(MAX_DESCRIPTION_CHARS + 1));
    let mut reversed_rating = valid;
    let range = reversed_rating.terminal_ratings.get_mut("1").ok_or("missing fixture rating")?;
    std::mem::swap(&mut range.supply_min, &mut range.supply_max);
    let description_reason = format!("`description` must be 1 to {MAX_DESCRIPTION_CHARS} characters on one line");
    for (bad, reason) in
        [(long_description, description_reason.as_str()), (reversed_rating, "Terminal 1: supply_min 5.5 V exceeds supply_max 4.5 V.")]
    {
        for (file, params) in ["parts/check-input.json", "record"].into_iter().zip(part_inputs(&fixture.documents, &bad)?) {
            let result = fixture.session.execute(CHECK, &params);
            assert_eq!(result, Err(crate::CommandError::InvalidParams(format!("{file}: {reason}"))));
        }
    }
    Ok(())
}

/// An unknown version keeps the unsupported-format error on both input routes.
#[test]
fn unsupported_part_format_is_an_error_in_documents_and_drafts() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = fixture();
    let Record::Part(mut part) = Record::new_part(None)? else { return Err("expected a generic part".into()) };
    let format = "pcbcraft-part/99";
    part.format = format.into();
    let [transported, draft] = part_inputs(&fixture.documents, &part)?;
    let saved: Documents = serde_json::from_value(transported["documents"].clone())?;
    let catalog = Catalog::default();
    assert_eq!(
        Capture::from_documents(&saved, &catalog),
        Err(CheckError::UnsupportedFormat { file: "parts/check-input.json".into(), format: format.into() })
    );
    assert_eq!(
        Capture::from_part_record(&Record::Part(part), &fixture.documents, &catalog),
        Err(CheckError::UnsupportedFormat { file: "record".into(), format: format.into() })
    );
    for (file, params) in [("parts/check-input.json", transported), ("record", draft)] {
        let result = fixture.session.execute(CHECK, &params);
        assert_eq!(result, Err(crate::CommandError::InvalidParams(format!("{file}: unsupported or mismatched format {format:?}"))));
    }
    Ok(())
}

/// An exact footprint or symbol found neither in the documents nor in the catalog is an error.
#[test]
fn unresolved_reference_is_an_error() {
    let fixture = fixture();
    let missing = Reference { library: LIBRARY.into(), id: "missing".into(), revision: 1 };
    let record = connector_part(&missing, &[("1", &["1"]), ("2", &["2"])], &[]);
    let error = Capture::from_part_record(&record, &fixture.documents, &Catalog::bundled()).unwrap_err();
    assert_eq!(error, CheckError::Unresolved { kind: "footprint", reference: missing });
    let error = Capture::from_part_record(&record, &fixture.documents, &Catalog::default()).unwrap_err();
    assert!(matches!(error, CheckError::Unresolved { kind: "symbol", .. }), "{error}");
}

/// More pads than the native format allows, or a document over the file limit, is an error.
#[test]
fn oversized_capture_is_an_error() {
    let fixture = fixture();
    // Fill the footprint with copies of its first pad up to the limit, then one more; each input
    // is parsed and serialized once.
    let padded = |total: usize| {
        edited(&fixture, |text| {
            let mut value: Value = serde_json::from_str(text).unwrap();
            let pads = value["pads"].as_array_mut().unwrap();
            let copy = pads[0].clone();
            pads.resize(total, copy);
            serde_json::to_string_pretty(&value).unwrap() + "\n"
        })
    };
    let documents = padded(MAX_PADS);
    assert!(Capture::from_documents(&documents, &Catalog::default()).is_ok(), "the last good value is the limit");
    let documents = padded(MAX_PADS + 1);
    let error = Capture::from_documents(&documents, &Catalog::default()).unwrap_err();
    assert!(matches!(error, CheckError::TooLarge { limit: MAX_PADS, .. }), "{error}");
    let documents = edited(&fixture, |text| format!("{text}{}", " ".repeat(MAX_FILE_BYTES)));
    let error = Capture::from_documents(&documents, &Catalog::default()).unwrap_err();
    assert_eq!(error, CheckError::TooLarge { what: fixture.footprint_path.clone(), limit: MAX_FILE_BYTES });
}

/// The command handles 64 clean symbol-free packages on one 1,024-pad footprint. Replaying
/// evaluation with exactly one grouping's charge fails if it groups the footprint again.
#[test]
fn packages_share_one_exact_footprint_index() {
    let mut fixture = fixture();
    let documents = edited(&fixture, |text| {
        let mut value: Value = serde_json::from_str(text).unwrap();
        let pad = value["pads"][0].clone();
        value["pads"] = Value::Array(
            (1..=MAX_PADS)
                .map(|n| {
                    let mut pad = pad.clone();
                    pad["number"] = json!(n.to_string());
                    if n > 1 {
                        pad["center"]["x_nm"] = json!(500_000);
                    }
                    pad
                })
                .collect(),
        );
        value.to_string()
    });
    let mut record = Record::new_part(None).unwrap();
    let Record::Part(part) = &mut record else { panic!("part expected") };
    part.packages = (0..MAX_PACKAGES)
        .map(|i| {
            (
                format!("pkg-{i}"),
                Package {
                    model: None,
                    name: format!("Package {i}"),
                    footprint: fixture.footprint.clone(),
                    mapping: BTreeMap::new(),
                    unconnected_pads: Vec::new(),
                },
            )
        })
        .collect();
    let result = fixture.session.execute(CHECK, &json!({"documents":documents,"record":record})).unwrap();
    assert_eq!(result["findings"], json!([]));
    let capture = Capture::from_part_record(&record, &documents, fixture.session.libraries()).unwrap();
    assert_eq!(capture.packages().len(), 64);
    let pads = &capture.footprints()[0].pads;
    assert_eq!(pads.len(), 1024);
    let grouping_units: usize = pads.iter().map(|pad| 32 + 6 * pad.number.len()).sum();
    let mut baseline = Budget::work(MAX_WORK);
    let clean_footprint = evaluate(capture.footprints(), &[], &mut baseline, &mut Budget::report(MAX_REPORT_BYTES)).unwrap();
    assert!(clean_footprint.is_empty());
    let work_units = MAX_WORK - baseline.remaining;
    assert!(work_units >= grouping_units);
    let mut work = Budget::work(work_units);
    let clean = evaluate(capture.footprints(), capture.packages(), &mut work, &mut Budget::report(MAX_REPORT_BYTES)).unwrap();
    assert!(clean.is_empty());
    assert_eq!(work.remaining, 0);
}

/// Flat names visible in discovery agree with the checker. Runtime-only UTF-8 and aggregate
/// bounds still refuse at the command and leave project snapshot and Undo/Redo unchanged.
#[test]
fn command_rejects_bad_paths_and_runtime_byte_bounds_without_edits() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let revision = session.revision();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
    let before = session.inspect();
    let snapshot = session.snapshot().unwrap();
    let schema = crate::command(CHECK).unwrap().to_json();
    let contract = &schema["params"]["properties"]["documents"];
    assert_eq!(contract["propertyNames"]["anyOf"][0]["const"], "library.json");
    assert!(contract["description"].as_str().unwrap().contains("32 MiB total"));
    let manifest = publishing::new_library(LIBRARY, "Check workshop", "MIT OR Apache-2.0").unwrap();
    let mut documents = Documents::from([("library.json".into(), manifest)]);
    for bad in ["bad.json", "categories/.json", "categories/sub/a.json", "categories/one\\two.json", "categories/one\u{0085}.json"] {
        documents.insert(bad.into(), "{}".into());
        assert!(matches!(session.execute(CHECK, &json!({"documents":documents})), Err(CommandError::InvalidParams(_))), "{bad:?}");
        documents.remove(bad);
    }
    let last_name = format!("categories/{}.json", "é".repeat(61) + "x");
    documents.insert(last_name.clone(), "é".repeat(MAX_FILE_BYTES / 2));
    assert_eq!(session.execute(CHECK, &json!({"documents":documents})).unwrap()["findings"], json!([]));
    let text = documents.remove(&last_name).unwrap();
    documents.insert(last_name.clone(), text + "é");
    assert!(matches!(session.execute(CHECK, &json!({"documents":documents})), Err(CommandError::InvalidParams(_))));
    documents.remove(&last_name);
    documents.insert(format!("categories/{}.json", "é".repeat(62)), "{}".into());
    assert!(matches!(session.execute(CHECK, &json!({"documents":documents})), Err(CommandError::InvalidParams(_))));
    documents.retain(|path, _| path == "library.json");
    for i in 0..32 {
        documents.insert(format!("categories/{i}.json"), " ".repeat(MAX_FILE_BYTES));
    }
    assert!(matches!(session.execute(CHECK, &json!({"documents":documents})), Err(CommandError::InvalidParams(_))));
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), before);
}

/// Discovery and both command paths require a manifest for native documents, not for drafts.
#[test]
fn command_document_schema_requires_manifest_only_for_nonempty_maps() {
    let mut session = Session::default();
    let item = footprint_editor().snapshot();
    let manifest = publishing::new_library(LIBRARY, "Check workshop", &item.license).unwrap();
    let (_, path, text) = publish(&mut session, &item, &manifest, None);

    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 10_000_000] {
        let revision = session.revision();
        session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":revision})).unwrap();
    }
    session.apply("edit.undo", &Value::Null).unwrap();
    let before = session.inspect();
    assert_eq!(before["can_undo"], true);
    assert_eq!(before["can_redo"], true);
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let history_lengths = (session.undo.len(), session.redo.len());

    let discovery = crate::command(CHECK).unwrap().to_json();
    let contract = crate::command_api::contract_of(&discovery);
    let published: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/command-contracts.json")).unwrap();
    let schema = &contract["params"]["properties"]["documents"];
    assert_eq!(schema, &published["commands"][CHECK]["params"]["properties"]["documents"]);
    assert_eq!(schema["if"], json!({"minProperties":1}));
    assert_eq!(schema["then"], json!({"required":["library.json"]}));
    assert!(schema.get("required").is_none());
    assert!(schema.get("minProperties").is_none());

    for (case, params, accepted) in [
        ("draft only", json!({"documents":{},"item":item.as_ref()}), true),
        ("manifest only", json!({"documents":{"library.json":manifest}}), true),
        ("footprint without manifest", json!({"documents":{(path.as_str()):text}}), false),
        ("same footprint with manifest", json!({"documents":{"library.json":manifest,(path.as_str()):text}}), true),
        ("category without manifest", json!({"documents":{"categories/a.json":"{}"}}), false),
        ("same category with manifest", json!({"documents":{"library.json":manifest,"categories/a.json":"{}"}}), true),
        ("model without manifest", json!({"documents":{"models/a.json":"{}"}}), false),
        ("same model with manifest", json!({"documents":{"library.json":manifest,"models/a.json":"{}"}}), true),
    ] {
        if accepted {
            assert_eq!(session.execute(CHECK, &params).unwrap()["findings"], json!([]), "execute: {case}");
            assert_eq!(session.apply(CHECK, &params).unwrap(), revision, "apply: {case}");
        } else {
            let missing_manifest = |message: &str| message.contains("library.json is required to bind document identity");
            assert!(
                matches!(session.execute(CHECK, &params), Err(CommandError::InvalidParams(message)) if missing_manifest(&message)),
                "execute: {case}"
            );
            assert!(
                matches!(session.apply(CHECK, &params), Err(CommandError::InvalidParams(message)) if missing_manifest(&message)),
                "apply: {case}"
            );
        }
        assert_eq!(session.revision(), revision, "{case}");
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()), "{case}");
        assert_eq!((session.undo.len(), session.redo.len()), history_lengths, "{case}");
        assert_eq!(session.inspect(), before, "{case}");
    }
}

/// The editor job shares the command result and refuses cancellation without reporting clean.
#[test]
fn snapshot_job_matches_command_and_refuses_cancellation() {
    let mut fixture = fixture();
    let params = json!({"documents":edited(&fixture, |text| repeat_pad(text, 2, 2_000_000))});
    let expected = fixture.session.execute(CHECK, &params).unwrap();
    assert_eq!(fixture.session.library_check_job().run(&params, Arc::new(AtomicBool::new(false))).unwrap(), expected);
    let error = fixture.session.library_check_job().run(&params, Arc::new(AtomicBool::new(true))).unwrap_err();
    assert_eq!(error, CommandError::Unavailable("Library check canceled".into()));
}

/// Two copies of the same assigned pad cost two entries, not one distinct number.
#[test]
fn aggregate_work_counts_repeated_assignments() -> Result<(), CheckError> {
    let reference = Reference { library: LIBRARY.into(), id: "example".into(), revision: 1 };
    let mut package =
        Package { model: None, name: "Main".into(), footprint: reference.clone(), mapping: BTreeMap::new(), unconnected_pads: vec!["1".into()] };
    let mut measured = Budget::work(100);
    bounded_package(&reference, "main", &package, &mut measured)?;
    let limit = 100 - measured.remaining;
    bounded_package(&reference, "main", &package, &mut Budget::work(limit))?;
    package.unconnected_pads.push("1".into());
    assert_eq!(
        bounded_package(&reference, "main", &package, &mut Budget::work(limit)),
        Err(CheckError::TooLarge { what: "Library check work units".into(), limit })
    );
    Ok(())
}

/// A report lists the longest prefix of its findings, in report order, that fits the report
/// budget and counts the rest; it never refuses for them. A budget that fits one finding lists
/// it; one byte less lists none but still counts it, so the report is not clean and still blocks
/// publication; a second package's same-sized finding is counted and the capture is unchanged.
#[test]
fn aggregate_report_lists_a_prefix_and_counts_the_rest() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture();
    let catalog = Catalog::bundled();
    let mut record = connector_part(&fixture.footprint, &[("1", &["1"]), ("2", &["2"])], &[]);
    let from_record = |record: &Record, limit| {
        Capture::new_bounded(&fixture.documents, None, Some(record), &catalog, &mut Budget::work(MAX_WORK), &mut Budget::report(limit))
            .map_err(|error| error.to_string())
    };
    let limit = {
        let mut budget = Budget::report(4096);
        budget.envelope().map_err(|error| error.to_string())?;
        4096 - budget.remaining + Budget::finding_bytes(&record.reference(), &CaptureSource::Draft, Some("main"), "3", 1)
    };
    let capture = from_record(&record, limit)?;
    let report = check(&capture);
    assert_eq!(rules(&report), [RuleId::PackagePadUnaccounted]);
    assert_eq!(report.findings()[0].occurrences.len(), 1);
    assert!(!report.truncated() && report.omitted() == 0);
    assert!(serde_json::to_vec(&report)?.len() <= limit);

    let none = check(&from_record(&record, limit - 1)?);
    assert!(none.findings().is_empty() && none.truncated() && !none.is_clean() && none.blocks_publish());
    assert_eq!((none.omitted(), none.counts().error, none.totals()[&RuleId::PackagePadUnaccounted]), (1, 1, 1));
    assert_eq!(none.capture_digest(), report.capture_digest(), "the listing never changes the capture");
    let canonical = serde_json::to_vec(&(capture.footprints(), capture.packages(), capture.contacts()))?;
    assert_eq!(capture.digest(), format!("{:x}", Sha256::digest(canonical)));

    let Record::Part(part) = &mut record else { return Err("expected a generic part".into()) };
    let other = part.packages.get("main").ok_or("missing fixture package")?.clone();
    part.packages.insert("next".into(), other);
    let two = check(&from_record(&record, limit)?);
    assert_eq!(rules(&two), [RuleId::PackagePadUnaccounted]);
    assert!(matches!(&two.findings()[0].subject, Subject::PackagePad { package, .. } if package == "main"));
    let value = serde_json::to_value(&two)?;
    assert_eq!((&value["truncated"], &value["omitted"], &value["counts"]["error"]), (&json!(true), &json!(1), &json!(2)));
    assert_eq!(
        value["totals"],
        json!({
            "pad.number.repeated": 0,
            "package.terminal.unmapped": 0,
            "package.pad.unaccounted": 2,
            "package.pad.not_in_footprint": 0,
            "package.pad.repeated": 0,
            "pad.annular_ring.plated": 0,
            "hole.annular_ring.non_plated": 0,
            "pad.paste.area_ratio": 0,
            "symbol.contact.mixed": 0,
            "footprint.courtyard.missing": 0,
            "footprint.courtyard.enclosure": 0,
            "pad.silkscreen.overlap": 0,
            "footprint.pin1.missing": 0,
            "paste.pad.coverage": 0
        })
    );
    assert!(serde_json::to_vec(&two)?.len() <= limit);
    Ok(())
}

/// Truncation follows report order, not evaluation order. Package `main` (evaluated first)
/// leaves pad 3 unaccounted; package `next` (evaluated second) leaves terminal 2 unmapped, a
/// rule that comes first in report order. With room for one finding the report lists `next`'s
/// unmapped terminal and counts `main`'s pad, exactly the first finding of the full report.
#[test]
fn truncated_report_lists_findings_in_report_order_not_evaluation_order() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture();
    let catalog = Catalog::bundled();
    let mut record = connector_part(&fixture.footprint, &[("1", &["1"]), ("2", &["2"])], &[]);
    let Record::Part(part) = &mut record else { return Err("expected a generic part".into()) };
    let next = Package {
        model: None,
        name: "Next".into(),
        footprint: fixture.footprint.clone(),
        mapping: BTreeMap::from([("1".into(), vec!["1".into()])]),
        unconnected_pads: vec!["2".into(), "3".into()],
    };
    part.packages.insert("next".into(), next);
    let full = check(&Capture::from_part_record(&record, &fixture.documents, &catalog).map_err(|error| error.to_string())?);
    assert_eq!(rules(&full), [RuleId::PackageTerminalUnmapped, RuleId::PackagePadUnaccounted]);
    let limit = {
        let mut budget = Budget::report(4096);
        budget.envelope().map_err(|error| error.to_string())?;
        4096 - budget.remaining + Budget::finding_bytes(&record.reference(), &CaptureSource::Draft, Some("main"), "3", 1)
    };
    let mut work = Budget::work(MAX_WORK);
    let capture = Capture::new_bounded(&fixture.documents, None, Some(&record), &catalog, &mut work, &mut Budget::report(limit))
        .map_err(|error| error.to_string())?;
    let report = check(&capture);
    assert_eq!(report.findings(), &full.findings()[..1]);
    assert_eq!((report.omitted(), report.totals()[&RuleId::PackagePadUnaccounted]), (1, 1));
    Ok(())
}

/// A package's combined distinct pad count across all mapped terminals and `unconnected_pads` is
/// bounded by `MAX_PADS`, while repeated pad numbers still reach `package.pad.repeated`.
#[test]
fn package_distinct_pad_limit_is_enforced_without_blocking_repeated_pads() {
    let fixture = fixture();
    let catalog = Catalog::bundled();
    let base = connector_part(&fixture.footprint, &[], &[]);
    let pads = |range: std::ops::RangeInclusive<usize>| range.map(|n| n.to_string()).collect::<Vec<_>>();
    let half = MAX_PADS / 2;

    let at_limit = with_package(&base, |package| {
        package.mapping.insert("1".into(), pads(1..=half));
        package.mapping.insert("2".into(), pads((half + 1)..=(MAX_PADS - 1)));
        package.unconnected_pads = vec![MAX_PADS.to_string()];
    });
    assert!(Capture::from_part_record(&at_limit, &fixture.documents, &catalog).is_ok());

    let over_across_terminals = with_package(&base, |package| {
        package.mapping.insert("1".into(), pads(1..=half));
        package.mapping.insert("2".into(), pads((half + 1)..=(MAX_PADS + 1)));
    });
    let error = Capture::from_part_record(&over_across_terminals, &fixture.documents, &catalog).unwrap_err();
    assert!(matches!(error, CheckError::TooLarge { limit: MAX_PADS, .. }), "{error}");

    let over_with_unconnected = with_package(&base, |package| {
        package.mapping.insert("1".into(), pads(1..=half));
        package.mapping.insert("2".into(), pads((half + 1)..=MAX_PADS));
        package.unconnected_pads = vec![(MAX_PADS + 1).to_string()];
    });
    let error = Capture::from_part_record(&over_with_unconnected, &fixture.documents, &catalog).unwrap_err();
    assert!(matches!(error, CheckError::TooLarge { limit: MAX_PADS, .. }), "{error}");

    let repeated_count = half + 1;
    let repeated = with_package(&base, |package| {
        package.mapping.insert("1".into(), pads(1..=repeated_count));
        package.mapping.insert("2".into(), pads(1..=repeated_count));
        package.unconnected_pads = vec!["1".into()];
    });
    let report = check(&Capture::from_part_record(&repeated, &fixture.documents, &catalog).unwrap());
    let repeated_findings: Vec<_> = report.findings().iter().filter(|finding| finding.rule == RuleId::PackagePadRepeated).collect();
    assert_eq!(repeated_findings.len(), repeated_count);
    let pad_one = repeated_findings
        .iter()
        .find(|finding| matches!(&finding.subject, Subject::PackagePad { number, .. } if number == "1"))
        .expect("pad 1 should be reported as repeated");
    assert_eq!(pad_one.measured.value, 3);
}

/// Non-plated holes are not pad occurrences, in a published document or in an editor draft.
#[test]
fn non_plated_holes_are_not_pad_occurrences() {
    let mut fixture = fixture();
    let editor = &mut fixture.footprint_editor;
    let hole = CircularNpth { center: Point { x_nm: 0, y_nm: 3_000_000 }, diameter_nm: 1_000_000, machining: Vec::new(), finished_hole: None };
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::NonPlatedHole { hole } }).unwrap();
    let item = editor.snapshot();
    let manifest = fixture.documents["library.json"].clone();
    // The fixture already published this footprint, so the edit names the revision it started from.
    let older = json!({"item":item.as_ref(),"documents":{"library.json":manifest}});
    let error = fixture.session.execute(PREPARE_PUBLICATION, &older).unwrap_err();
    assert!(error.to_string().contains("confirm before publishing"), "{error}");
    let (_, path, text) = publish(&mut fixture.session, &item, &manifest, Some(fixture.footprint.revision));
    assert!(text.contains(CURRENT_FORMAT));
    let documents = Documents::from([("library.json".into(), manifest), (path, text)]);
    for capture in [Capture::from_documents(&documents, &Catalog::default()).unwrap(), Capture::from_item(&item).unwrap()] {
        let numbers: Vec<_> = capture.footprints()[0].pads.iter().map(|pad| pad.number.as_str()).collect();
        assert_eq!(numbers, ["1", "2", "3"]);
        assert!(check(&capture).is_clean());
    }
}

/// Reports sort by rule and exact identity, not by document path, insertion or authored order.
#[test]
fn findings_order_is_independent_of_document_order() {
    let fixture = fixture();
    // Pad 2 is repeated before pad 1 is.
    let text = repeat_pad(&repeat_pad(&fixture.documents[&fixture.footprint_path], 1, 2_000_000), 0, 2_000_000);
    let mut copy: Value = serde_json::from_str(&text).unwrap();
    copy["id"] = json!("aa-copy");
    let entries = [
        ("library.json".to_owned(), fixture.documents["library.json"].clone()),
        (fixture.footprint_path.clone(), text),
        ("footprints/zz-copy.json".to_owned(), copy.to_string()),
    ];
    let forward: Documents = entries.iter().cloned().collect();
    let backward: Documents = entries.iter().rev().cloned().collect();
    let report = check(&Capture::from_documents(&forward, &Catalog::default()).unwrap());
    assert_eq!(report, check(&Capture::from_documents(&backward, &Catalog::default()).unwrap()));
    let order: Vec<(String, String)> = report
        .findings()
        .iter()
        .map(|finding| match &finding.subject {
            Subject::Pad { footprint, number, .. } => (footprint.id.clone(), number.clone()),
            other => panic!("unexpected subject {other:?}"),
        })
        .collect();
    let id = fixture.footprint.id.clone();
    assert_eq!(order, [("aa-copy".into(), "1".into()), ("aa-copy".into(), "2".into()), (id.clone(), "1".into()), (id, "2".into())]);
}

/// The check explains the defect without relaxing anything: the editor still refuses a second
/// pad 3 and strict loading still reports the transported document as a problem.
#[test]
fn editor_still_refuses_repeated_pad_numbers() {
    let fixture = fixture();
    let mut editor = footprint_editor();
    let before = editor.snapshot();
    let Primitive::Pad { pad } = before.objects[&4].clone() else { panic!("pad expected") };
    let error = editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap_err();
    assert!(error.contains("pad identities"), "{error}");
    assert_eq!(editor.snapshot(), before);
    let documents = edited(&fixture, |text| repeat_pad(text, 2, 2_000_000));
    let source = NativeSource::load(&documents).unwrap();
    assert!(source.problems().iter().any(|problem| problem.starts_with(&fixture.footprint_path)), "{:?}", source.problems());
}

/// Repeated JSON keys in `library.json` or symbol documents (at top level or nested inside pins)
/// are rejected before `serde_json::Value` decoding and surface as `InvalidParams`.
#[test]
fn repeated_keys_in_manifest_and_symbol_are_rejected_as_invalid_params() {
    let mut fixture = fixture();
    let symbol_path = fixture.documents.keys().find(|path| path.starts_with("symbols/")).unwrap().clone();
    let cases = [
        ("library.json".to_owned(), "\"name\":", "\"name\": \"Shadow\", \"name\":"),
        (symbol_path.clone(), "\"name\":", "\"name\": \"Shadow\", \"name\":"),
        (symbol_path.clone(), "\"terminal\":", "\"terminal\": \"99\", \"terminal\":"),
    ];
    for (target_path, needle, replacement) in cases {
        let mut documents = fixture.documents.clone();
        let original = documents[&target_path].clone();
        let mutated = original.replacen(needle, replacement, 1);
        assert_ne!(mutated, original, "expected {needle} in {target_path}");
        documents.insert(target_path.clone(), mutated);

        let error = Capture::from_documents(&documents, &Catalog::default()).unwrap_err();
        assert!(
            matches!(&error, CheckError::Malformed { file, reason } if *file == target_path && reason.contains("duplicate field")),
            "expected duplicate-key Malformed error for {target_path}, got {error}"
        );
        let refused = fixture.session.execute(CHECK, &json!({"documents":documents})).unwrap_err();
        assert!(matches!(refused, crate::CommandError::InvalidParams(_)), "{refused}");
    }
}

/// Two transported part documents with the same library, ID and revision are a malformed
/// capture; distinct revisions of the same part remain accepted.
#[test]
fn repeated_part_revision_is_malformed_but_distinct_revisions_are_accepted() {
    let fixture = fixture();
    let Record::Part(mut part) = fixture.part_editor.record().clone() else { panic!("part expected") };
    part.library = LIBRARY.into();
    let rev1 = serde_json::to_string(&part).unwrap();

    let mut duplicate = fixture.documents.clone();
    duplicate.insert("parts/a.json".into(), rev1.clone());
    duplicate.insert("parts/b.json".into(), rev1.clone());
    let error = Capture::from_documents(&duplicate, &Catalog::default()).unwrap_err();
    assert_eq!(error, CheckError::Malformed { file: "parts/b.json".into(), reason: "Another document defines the same part revision".into() });

    part.revision += 1;
    let rev2 = serde_json::to_string(&part).unwrap();
    let mut distinct = fixture.documents.clone();
    distinct.insert("parts/a.json".into(), rev1);
    distinct.insert("parts/b.json".into(), rev2);
    let capture = Capture::from_documents(&distinct, &Catalog::default()).unwrap();
    assert_eq!(capture.packages().len(), 2);
}

/// The done capture at the publish stage: two errors, no warnings or notes, and a report that
/// blocks publication. The command and the engine checker agree.
#[test]
fn check_report_counts_by_severity() {
    let mut fixture = fixture();
    let documents = edited(&fixture, |text| repeat_pad(text, 2, 2_000_000));
    let item = fixture.footprint_editor.snapshot();
    let record = fixture.part_editor.record().clone();
    let capture = Capture::new(&documents, Some(item.as_ref()), Some(&record), fixture.session.libraries()).unwrap();
    let options = Options { stage: Stage::Publish, ..Options::default() };
    let report = check_with(&capture, &options, RULES).unwrap();
    assert_eq!(rules(&report), [RuleId::PadNumberRepeated, RuleId::PackageTerminalUnmapped]);
    assert!(report.findings().iter().all(|finding| finding.severity == Severity::Error));
    assert_eq!(report.counts(), Counts { error: 2, warning: 0, info: 0 });
    assert!(report.blocks_publish());
    assert_eq!(report.stage(), Stage::Publish);
    let params = json!({"documents":documents,"item":item.as_ref(),"record":record,"stage":"publish"});
    let value = fixture.session.execute(CHECK, &params).unwrap();
    assert_eq!(value, serde_json::to_value(&report).unwrap());
    assert_eq!(value["counts"], json!({"error":2,"warning":0,"info":0}));
    assert_eq!(value["blocks_publish"], true);
    assert_eq!(value["stage"], "publish");
    // A clean capture counts nothing and blocks nothing.
    let clean = check_with(&Capture::from_documents(&fixture.documents, &Catalog::default()).unwrap(), &options, RULES).unwrap();
    assert_eq!((clean.counts(), clean.blocks_publish()), (Counts::default(), false));
}

/// A rule registered only for publication reports nothing at the edit stage and its finding at
/// the publish stage. The default stage is edit.
#[test]
fn check_stage_filter() {
    let fixture = fixture();
    let capture = Capture::from_documents(&edited(&fixture, |text| repeat_pad(text, 2, 2_000_000)), &Catalog::default()).unwrap();
    let publish_only = [Rule { stages: &[Stage::Publish], ..RULES[0] }];
    assert_eq!(publish_only[0].id, RuleId::PadNumberRepeated);
    let edit = check_with(&capture, &Options::default(), &publish_only).unwrap();
    assert_eq!(edit.stage(), Stage::Edit);
    assert!(edit.is_clean(), "a publish-only rule does not run while editing");
    assert_eq!((edit.counts(), edit.blocks_publish()), (Counts::default(), false));
    let publish = check_with(&capture, &Options { stage: Stage::Publish, ..Options::default() }, &publish_only).unwrap();
    assert_eq!(rules(&publish), [RuleId::PadNumberRepeated]);
    assert!(publish.blocks_publish());
    // The built-in rule runs at every stage, and its error at the edit stage blocks publication.
    let built_in = check_with(&capture, &Options::default(), RULES).unwrap();
    assert_eq!(rules(&built_in), [RuleId::PadNumberRepeated]);
    assert!(built_in.blocks_publish());
}

/// Lowering `package.pad.repeated` to a warning keeps its finding but no longer blocks
/// publication when no other error is reported.
#[test]
fn check_override_lowers_to_warning() {
    let mut fixture = fixture();
    let record = connector_part(&fixture.footprint, &[("1", &["1", "3"]), ("2", &["2", "3"])], &[]);
    let capture = Capture::from_part_record(&record, &fixture.documents, &Catalog::bundled()).unwrap();
    let options = |severity: Severity| Options { stage: Stage::Publish, severity: BTreeMap::from([("package.pad.repeated".to_owned(), severity)]) };
    let default = check_with(&capture, &Options { stage: Stage::Publish, ..Options::default() }, RULES).unwrap();
    assert_eq!(rules(&default), [RuleId::PackagePadRepeated]);
    assert!(default.blocks_publish());
    let lowered = check_with(&capture, &options(Severity::Warning), RULES).unwrap();
    assert_eq!(rules(&lowered), [RuleId::PackagePadRepeated]);
    assert_eq!(lowered.findings()[0].severity, Severity::Warning);
    assert_eq!(lowered.counts(), Counts { error: 0, warning: 1, info: 0 });
    assert!(!lowered.blocks_publish());
    assert_eq!(lowered.capture_digest(), default.capture_digest(), "an override changes the run, not the capture");
    let params = json!({"documents":fixture.documents,"record":record,"stage":"publish","severity":{"package.pad.repeated":"warning"}});
    let value = fixture.session.execute(CHECK, &params).unwrap();
    assert_eq!(value, serde_json::to_value(&lowered).unwrap());
    assert_eq!(value["findings"][0]["severity"], "warning");
    assert_eq!(value["blocks_publish"], false);
}

/// An override naming no registered rule is refused, never ignored.
#[test]
fn check_override_unknown_rule_refused() {
    let mut fixture = fixture();
    let capture = Capture::from_documents(&fixture.documents, &Catalog::default()).unwrap();
    let options = Options { severity: BTreeMap::from([("pad.number.missing".to_owned(), Severity::Warning)]), ..Options::default() };
    assert_eq!(check_with(&capture, &options, RULES).unwrap_err(), CheckError::UnknownRule { rule: "pad.number.missing".into() });
    let params = json!({"documents":fixture.documents,"severity":{"pad.number.missing":"warning"}});
    let refused = fixture.session.execute(CHECK, &params).unwrap_err();
    assert!(matches!(&refused, crate::CommandError::InvalidParams(message) if message.contains("pad.number.missing")), "{refused}");
    let refused = fixture.session.execute(CHECK, &json!({"documents":fixture.documents,"severity":{"pad.number.repeated":"fatal"}})).unwrap_err();
    assert!(matches!(refused, crate::CommandError::InvalidParams(_)), "{refused}");
    let refused = fixture.session.execute(CHECK, &json!({"documents":fixture.documents,"stage":"review"})).unwrap_err();
    assert!(matches!(refused, crate::CommandError::InvalidParams(_)), "{refused}");
}

/// Stage and severity values are JSON strings as the schema publishes; serde's externally tagged
/// unit-variant form is refused, not run.
#[test]
fn check_stage_and_severity_require_strings() {
    let mut fixture = fixture();
    for params in [
        json!({"documents":fixture.documents,"stage":{"place":null}}),
        json!({"documents":fixture.documents,"severity":{"pad.number.repeated":{"warning":null}}}),
    ] {
        let refused = fixture.session.execute(CHECK, &params).unwrap_err();
        assert!(matches!(refused, crate::CommandError::InvalidParams(_)), "{refused}");
    }
    let params = json!({"documents":fixture.documents,"stage":"place","severity":{"pad.number.repeated":"warning"}});
    assert!(fixture.session.execute(CHECK, &params).is_ok());
}

/// A required rule can be lowered to a warning (last good value) but not to info (first bad
/// value); optional geometry rules accept info, warning and error, and raising one to error
/// makes its findings block publication.
#[test]
fn check_override_required_floor() {
    let mut fixture = fixture();
    let capture = Capture::from_documents(&fixture.documents, &Catalog::default()).unwrap();
    let options = |severity: Severity| Options { severity: BTreeMap::from([("pad.number.repeated".to_owned(), severity)]), ..Options::default() };
    assert!(RULES.iter().all(|rule| rule.required == (rule.severity == Severity::Error)));
    let mixed = Options { severity: BTreeMap::from([("symbol.contact.mixed".to_owned(), Severity::Info)]), ..Options::default() };
    assert!(check_with(&capture, &mixed, RULES).is_ok());
    assert!(RULES.iter().any(|rule| rule.id == RuleId::FootprintCourtyardMissing && !rule.required));
    assert!(check_with(&capture, &options(Severity::Warning), RULES).is_ok());
    assert_eq!(
        check_with(&capture, &options(Severity::Info), RULES).unwrap_err(),
        CheckError::BelowFloor { rule: "pad.number.repeated".into(), floor: Severity::Warning }
    );
    for rule in ["pad.annular_ring.plated", "hole.annular_ring.non_plated", "pad.paste.area_ratio"] {
        for severity in [Severity::Info, Severity::Warning, Severity::Error] {
            let opt = Options { severity: BTreeMap::from([(rule.to_owned(), severity)]), ..Options::default() };
            assert!(check_with(&capture, &opt, RULES).is_ok(), "{rule} -> {severity:?}");
        }
    }
    let small = drawn(&[land("4", 5_000_000, (250_000, 250_000), PadShape::Rectangle, None)], &[]).snapshot();
    let small_capture = Capture::from_item(&small).unwrap();
    let raised = check_with(
        &small_capture,
        &Options { stage: Stage::Publish, severity: BTreeMap::from([("pad.paste.area_ratio".to_owned(), Severity::Error)]) },
        RULES,
    )
    .unwrap();
    assert!(raised.blocks_publish());
    assert_eq!(raised.counts(), Counts { error: 1, warning: 0, info: 0 });
    let courtyard_info = Options { severity: BTreeMap::from([("footprint.courtyard.missing".to_owned(), Severity::Info)]), ..Options::default() };
    assert!(check_with(&capture, &courtyard_info, RULES).is_ok());
    let optional = [Rule { required: false, ..RULES[0] }];
    assert!(check_with(&capture, &options(Severity::Info), &optional).is_ok());
    let params = json!({"documents":fixture.documents,"severity":{"pad.number.repeated":"info"}});
    let refused = fixture.session.execute(CHECK, &params).unwrap_err();
    assert!(matches!(&refused, crate::CommandError::InvalidParams(message) if message.contains("pad.number.repeated")), "{refused}");
}

/// Discovery, its committed contract, and both read-only command paths agree on severity
/// overrides without changing the project revision, snapshot or history.
#[test]
fn command_severity_schema_matches_runtime_without_edits() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 10_000_000] {
        let revision = session.revision();
        session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":revision})).unwrap();
    }
    session.apply("edit.undo", &Value::Null).unwrap();
    let before = session.inspect();
    assert_eq!(before["can_undo"], true);
    assert_eq!(before["can_redo"], true);
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let history_lengths = (session.undo.len(), session.redo.len());

    let discovery = crate::command(CHECK).unwrap().to_json();
    let published: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/command-contracts.json")).unwrap();
    let schema = &discovery["params"]["properties"]["severity"];
    let contract = crate::command_api::contract_of(&discovery);
    assert_eq!(contract["params"]["properties"]["severity"], published["commands"][CHECK]["params"]["properties"]["severity"]);
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert!(schema.get("required").is_none());
    let properties = schema["properties"].as_object().unwrap();
    assert_eq!(properties.len(), RULES.len());

    let manifest = publishing::new_library(LIBRARY, "Check workshop", "MIT OR Apache-2.0").unwrap();
    let documents = json!({"library.json":manifest});
    let rule = "pad.number.repeated";
    let optional_rule = "footprint.courtyard.missing";
    for (id, value, accepted) in [
        ("not-a-rule", json!("warning"), false),
        (rule, json!("info"), false),
        (rule, json!("warning"), true),
        (rule, json!("error"), true),
        (rule, json!({"warning":null}), false),
        (optional_rule, json!("info"), true),
        (optional_rule, json!("warning"), true),
        (optional_rule, json!("error"), true),
        ("symbol.contact.mixed", json!("info"), true),
    ] {
        // In this closed object an override is accepted only by its named string enum.
        let admitted = properties
            .get(id)
            .is_some_and(|property| property["type"] == "string" && value.is_string() && property["enum"].as_array().unwrap().contains(&value));
        assert_eq!(admitted, accepted, "discovery: {id} = {value}");
        let params = json!({"documents":documents,"severity":{(id):value}});
        if accepted {
            assert_eq!(session.execute(CHECK, &params).unwrap()["findings"], json!([]));
            assert_eq!(session.apply(CHECK, &params).unwrap(), revision);
        } else {
            assert!(matches!(session.execute(CHECK, &params), Err(CommandError::InvalidParams(_))), "execute: {params}");
            assert!(matches!(session.apply(CHECK, &params), Err(CommandError::InvalidParams(_))), "apply: {params}");
        }
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        assert_eq!((session.undo.len(), session.redo.len()), history_lengths);
        assert_eq!(session.inspect(), before);
    }
}

/// A rule set that registers one identity twice is refused with or without overrides, so an
/// `info` override validated against an optional edit rule cannot lower a required publish rule
/// with the same identity. The built-in rules have unique identities.
#[test]
fn check_duplicate_rule_ids_refused() {
    let fixture = fixture();
    let capture = Capture::from_documents(&edited(&fixture, |text| repeat_pad(text, 2, 2_000_000)), &Catalog::default()).unwrap();
    let duplicated = [Rule { stages: &[Stage::Edit], required: false, ..RULES[0] }, Rule { stages: &[Stage::Publish], required: true, ..RULES[0] }];
    let refused = CheckError::DuplicateRule { rule: "pad.number.repeated".into() };
    let lowered = Options { stage: Stage::Publish, severity: BTreeMap::from([("pad.number.repeated".to_owned(), Severity::Info)]) };
    assert_eq!(check_with(&capture, &lowered, &duplicated).unwrap_err(), refused);
    assert_eq!(check_with(&capture, &Options { stage: Stage::Publish, ..Options::default() }, &duplicated).unwrap_err(), refused);
    assert!(refused.to_string().contains("pad.number.repeated"), "{refused}");
    let ids: BTreeSet<_> = RULES.iter().map(|rule| rule.id).collect();
    assert_eq!(ids.len(), RULES.len());
    let warned = Options { severity: BTreeMap::from([("pad.number.repeated".to_owned(), Severity::Warning)]), ..lowered };
    let report = check_with(&capture, &warned, RULES).unwrap();
    assert_eq!(report.findings()[0].severity, Severity::Warning);
    assert!(!report.blocks_publish());
}

/// `blocks_publish` follows the rule's stages, not the stage that ran: the built-in errors block
/// publication at edit, place and publish, while an error from a rule that never runs at publish
/// is counted but blocks nothing.
#[test]
fn check_blocks_publish_follows_the_rule_stages() {
    let mut fixture = fixture();
    let documents = edited(&fixture, |text| repeat_pad(text, 2, 2_000_000));
    let capture = Capture::from_documents(&documents, &Catalog::default()).unwrap();
    for (stage, name) in [(Stage::Edit, "edit"), (Stage::Place, "place"), (Stage::Publish, "publish")] {
        let report = check_with(&capture, &Options { stage, ..Options::default() }, RULES).unwrap();
        assert_eq!(rules(&report), [RuleId::PadNumberRepeated], "{name}");
        assert_eq!(report.counts(), Counts { error: 1, warning: 0, info: 0 }, "{name}");
        assert!(report.blocks_publish(), "{name}");
        let value = fixture.session.execute(CHECK, &json!({"documents":documents,"stage":name})).unwrap();
        assert_eq!(value, serde_json::to_value(&report).unwrap(), "{name}");
        assert_eq!((&value["stage"], &value["blocks_publish"]), (&json!(name), &json!(true)));
    }
    let edit_only = [Rule { stages: &[Stage::Edit], ..RULES[0] }];
    let report = check_with(&capture, &Options::default(), &edit_only).unwrap();
    assert_eq!(rules(&report), [RuleId::PadNumberRepeated]);
    assert_eq!(report.findings()[0].severity, Severity::Error);
    assert_eq!(report.counts(), Counts { error: 1, warning: 0, info: 0 });
    assert!(!report.blocks_publish(), "an edit-only error does not block publication");
}

/// A rule registered only for placement reports at the place stage and nowhere else; an optional
/// rule at `info`, by default or by override, is counted as info and blocks nothing.
#[test]
fn check_place_stage_and_info_findings() {
    let fixture = fixture();
    let capture = Capture::from_documents(&edited(&fixture, |text| repeat_pad(text, 2, 2_000_000)), &Catalog::default()).unwrap();
    let place_only = [Rule { stages: &[Stage::Place], ..RULES[0] }];
    for stage in [Stage::Edit, Stage::Publish] {
        assert!(check_with(&capture, &Options { stage, ..Options::default() }, &place_only).unwrap().is_clean(), "{stage:?}");
    }
    let place = check_with(&capture, &Options { stage: Stage::Place, ..Options::default() }, &place_only).unwrap();
    assert_eq!((place.stage(), rules(&place)), (Stage::Place, vec![RuleId::PadNumberRepeated]));
    assert!(!place.blocks_publish(), "a place-only rule does not block publication");
    assert_eq!(serde_json::to_value(&place).unwrap()["stage"], "place");

    let note = [Rule { severity: Severity::Info, required: false, ..RULES[0] }];
    let lowered = Options { severity: BTreeMap::from([("pad.number.repeated".to_owned(), Severity::Info)]), ..Options::default() };
    let optional = [Rule { required: false, ..RULES[0] }];
    for report in [check_with(&capture, &Options::default(), &note).unwrap(), check_with(&capture, &lowered, &optional).unwrap()] {
        assert_eq!(rules(&report), [RuleId::PadNumberRepeated]);
        assert_eq!(report.findings()[0].severity, Severity::Info);
        assert_eq!(report.counts(), Counts { error: 0, warning: 0, info: 1 });
        assert!(!report.is_clean());
        assert!(!report.blocks_publish());
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["findings"][0]["severity"], "info");
        assert_eq!(value["counts"], json!({"error":0,"warning":0,"info":1}));
    }
}

#[test]
fn paste_coverage_and_window_ratio_use_resolved_openings() {
    let mut fixture = fixture();
    let mut doc: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    doc["format"] = json!(CURRENT_FORMAT);
    doc["pads"] = json!([{
        "number":"EP", "center":{"x_nm":0,"y_nm":0}, "width_nm":2_000_000,"height_nm":2_000_000,
        "shape":"rectangle", "rotation":0, "copper":"component_side"
    }]);
    let run = |fixture: &mut Fixture, doc: &Value, paste: Value| {
        let docs = edited(fixture, |_| doc.to_string());
        fixture.session.execute(CHECK, &json!({"documents":docs,"paste":paste})).unwrap()
    };
    let full = run(&mut fixture, &doc, json!({}));
    assert_eq!(full["findings"].as_array().unwrap().len(), 1);
    assert_eq!(full["exposed_pad_basis"], "largest_pad_heuristic");
    let finding = &full["findings"][0];
    assert_eq!(finding["rule"], "paste.pad.coverage");
    assert_eq!(finding["subject"]["number"], "EP");
    assert_eq!(finding["measured"], json!({"value":1_000_000,"unit":"ppm"}));
    assert_eq!(finding["limit"], json!({"value":800_000,"unit":"ppm","comparator":"max"}));
    let custom = run(&mut fixture, &doc, json!({"coverage_max_ppm":1_000_000}));
    assert_eq!(custom["findings"], json!([]));
    assert_eq!(full["capture_digest"], custom["capture_digest"]);
    doc["process"] = json!({"paste_margin_nm":-200_000});
    assert_eq!(run(&mut fixture, &doc, json!({}))["findings"], json!([])); // 64%
    doc["pads"][0]["process"] = json!({"paste_margin_nm":100_000});
    // Positive process offsets round the corners: (2.2² - (4 - π) × 0.1²) / 2².
    assert_eq!(run(&mut fixture, &doc, json!({}))["findings"][0]["measured"]["value"], 1_207_854);
    doc["pads"][0]["pad_stack"] = json!({"mounting_paste":{"kind":"omitted"}});
    let empty = run(&mut fixture, &doc, json!({}));
    assert_eq!(empty["findings"][0]["measured"]["value"], 0);
    assert_eq!(empty["findings"][0]["limit"], json!({"value":500_000,"unit":"ppm","comparator":"min"}));
    let window = |x, w, h| json!({"geometry":{"shape":"rectangle","width_nm":w,"height_nm":h,"rotation":0},"offset":{"x_nm":x,"y_nm":0}});
    doc["pads"][0]["pad_stack"] = json!({"mounting_paste_openings":[window(-500_000,800_000,1_625_000),window(500_000,800_000,1_625_000)]});
    assert_eq!(run(&mut fixture, &doc, json!({}))["findings"], json!([])); // 65%
    doc["pads"][0]["pad_stack"]["mounting_paste_openings"][1] = window(500_000, 200_000, 200_000);
    let split = run(&mut fixture, &doc, json!({"exposed_pads":{}}));
    assert_eq!(split["exposed_pad_basis"], "explicit");
    assert_eq!(split["findings"].as_array().unwrap().len(), 1);
    let ratio = &split["findings"][0];
    assert_eq!(ratio["rule"], "pad.paste.area_ratio");
    assert_eq!(ratio["subject"]["number"], "EP");
    // 0.2 x 0.2 mm window at default 0.125 mm foil: 0.04 / (0.8 * 0.125) = 0.400.
    assert_eq!(ratio["measured"], json!({"value":400,"unit":"per_mille"}));
    assert_eq!(ratio["limit"], json!({"value":660,"unit":"per_mille","comparator":"exclusive_min"}));
    assert_eq!(ratio["basis"]["doc"], "IPC-7525");
    // At 0.12 mm foil: 0.04 / (0.8 * 0.12) = 0.4166... -> floored 416; thinner 0.075 mm foil passes (> 0.666).
    let at_120 = run(&mut fixture, &doc, json!({"exposed_pads":{},"stencil_thickness_nm":120_000}));
    assert_eq!(at_120["findings"][0]["measured"], json!({"value":416,"unit":"per_mille"}));
    assert_eq!(run(&mut fixture, &doc, json!({"exposed_pads":{},"stencil_thickness_nm":75_000}))["findings"], json!([]));
    // Exact 0.500 ratio at 0.100 mm foil fails exclusive_min 500 and passes 499; at 0.075 mm foil (0.6666...), 667 flags it.
    let exact_500 = run(&mut fixture, &doc, json!({"exposed_pads":{},"stencil_thickness_nm":100_000,"area_ratio_min_per_mille":500}));
    assert_eq!(exact_500["findings"][0]["measured"], json!({"value":500,"unit":"per_mille"}));
    assert_eq!(exact_500["findings"][0]["limit"], json!({"value":500,"unit":"per_mille","comparator":"exclusive_min"}));
    assert_eq!(exact_500["findings"][0]["basis"]["kind"], "project_rule");
    assert_eq!(
        run(&mut fixture, &doc, json!({"exposed_pads":{},"stencil_thickness_nm":100_000,"area_ratio_min_per_mille":499}))["findings"],
        json!([])
    );
    let at_667 = run(&mut fixture, &doc, json!({"exposed_pads":{},"stencil_thickness_nm":75_000,"area_ratio_min_per_mille":667}));
    assert_eq!(at_667["findings"][0]["measured"], json!({"value":666,"unit":"per_mille"}));
    assert_eq!(at_667["findings"][0]["limit"], json!({"value":667,"unit":"per_mille","comparator":"exclusive_min"}));
    assert_eq!(at_667["findings"][0]["basis"]["kind"], "project_rule");
    // A 350000 nm square on default 0.125 mm foil has ratio 0.700: passes IPC-7525 (>0.660), fails configured 800 with project_rule basis.
    let mut sq = doc.clone();
    sq.as_object_mut().unwrap().remove("process");
    sq["pads"] = json!([{
        "number":"1", "center":{"x_nm":0,"y_nm":0}, "width_nm":350_000,"height_nm":350_000,
        "shape":"rectangle", "rotation":0, "copper":"component_side"
    }]);
    assert_eq!(run(&mut fixture, &sq, json!({}))["findings"], json!([]));
    let custom_min = run(&mut fixture, &sq, json!({"area_ratio_min_per_mille":800}));
    assert_eq!(custom_min["findings"][0]["rule"], "pad.paste.area_ratio");
    assert_eq!(custom_min["findings"][0]["measured"], json!({"value":700,"unit":"per_mille"}));
    assert_eq!(custom_min["findings"][0]["limit"], json!({"value":800,"unit":"per_mille","comparator":"exclusive_min"}));
    assert_eq!(
        custom_min["findings"][0]["basis"],
        json!({"kind":"project_rule","doc":"docs/libraries/footprint-schema.md","section":"Paste coverage"})
    );
    let id = fixture.footprint.id.clone();
    let both = run(&mut fixture, &doc, json!({"exposed_pads":{(id):["EP"]}}));
    assert_eq!(both["counts"]["warning"], 2);
    // An invalid surface pad or invalid footprint process is skipped by paste coverage rather than aborting structural rules.
    let mut bad = doc.clone();
    bad["process"] = json!({"paste_ratio_ppm": 9_999_999});
    bad["pads"] = json!([
        {"number":"1", "center":{"x_nm":0,"y_nm":0}, "width_nm":0,"height_nm":400_000, "shape":"rectangle", "rotation":0, "copper":"component_side"},
        {"number":"1", "center":{"x_nm":1_000_000,"y_nm":0}, "width_nm":400_000,"height_nm":400_000, "shape":"rectangle", "rotation":0, "copper":"component_side"}
    ]);
    let bad_report = run(&mut fixture, &bad, json!({}));
    assert_eq!(bad_report["totals"]["pad.number.repeated"], 1);
    assert_eq!(bad_report["totals"]["paste.pad.coverage"], 0);
    for invalid in [
        json!({"exposed_pads":{"missing":["EP"]}}),
        json!({"stencil_thickness_nm":0}),
        json!({"coverage_min_ppm":800_000}),
        json!([500_000, 800_000, 125_000, 660, {}]),
        json!([]),
    ] {
        assert!(matches!(
            fixture.session.execute(CHECK, &json!({"documents":fixture.documents,"paste":invalid})),
            Err(CommandError::InvalidParams(_))
        ));
    }
}

#[test]
fn paste_coverage_unites_only_mounting_copper_owned_by_the_pad() {
    use user_artwork::{Artwork as LayerArtwork, CopperOwner, LayerRef, LocalSide};

    let mut fixture = fixture();
    let mut doc: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    let first = land("1", 0, (1_000_000, 1_000_000), PadShape::Rectangle, None);
    let second = land("2", 3_000_000, (1_000_000, 1_000_000), PadShape::Rectangle, None);
    doc["format"] = json!(CURRENT_FORMAT);
    doc["pads"] = json!([first, second]);
    let run = |fixture: &mut Fixture, doc: &Value, paste: Value| {
        let docs = edited(fixture, |_| doc.to_string());
        fixture.session.execute(CHECK, &json!({"documents":docs,"paste":paste})).unwrap()
    };
    let explicit = json!({"exposed_pads":{(fixture.footprint.id.clone()):["1"]}});
    let bare = run(&mut fixture, &doc, explicit.clone());
    assert_eq!(bare["findings"][0]["measured"]["value"], 1_000_000);
    let overlay = |side, number: &str, left, right| LayerArtwork::Shape {
        layer: LayerRef::Copper { side, owner: CopperOwner::Pad { number: number.into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: left, y_nm: -500_000 }, max: Point { x_nm: right, y_nm: 500_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    };
    // A 1.5 mm² rectangle overlaps half the base. Neither its overlap nor the extra
    // copper grows the default paste, and exactly 50% is inside the default band.
    let extension = overlay(LocalSide::Mounting, "1", -1_500_000, 0);
    doc["layer_artwork"] = json!([extension]);
    let united = run(&mut fixture, &doc, explicit.clone());
    assert_ne!(bare["capture_digest"], united["capture_digest"]);
    assert_eq!(united["findings"], json!([]));
    // Only the union makes pad 1 twice its runner-up. Raise the minimum to expose the measurement.
    let heuristic = run(&mut fixture, &doc, json!({"coverage_min_ppm":500_001}));
    assert_eq!(heuristic["capture_digest"], united["capture_digest"]);
    assert_eq!(heuristic["findings"][0]["subject"]["number"], "1");
    assert_eq!(heuristic["findings"][0]["measured"], json!({"value":500_000,"unit":"ppm"}));
    doc["layer_artwork"] =
        json!([extension, overlay(LocalSide::Opposite, "1", 0, 1_500_000), overlay(LocalSide::Mounting, "2", 3_000_000, 4_500_000)]);
    assert_eq!(run(&mut fixture, &doc, explicit)["findings"], json!([]));
    assert_eq!(run(&mut fixture, &doc, json!({"coverage_min_ppm":500_001}))["findings"], json!([]), "the two unions tie");

    let mut draft = Item::new(Kind::Footprint).unwrap();
    draft.objects.clear();
    draft.objects.insert(1, Primitive::Pad { pad: first });
    draft.layer_artwork.push(overlay(LocalSide::Mounting, "1", -2_000_000, 0));
    let report = check(&Capture::from_item(&draft).unwrap());
    assert_eq!(measured(&report, RuleId::PastePadCoverage), [("1".into(), 400_000)]);
    draft.layer_artwork.resize(user_artwork::MAX_ARTWORK + 1, extension);
    assert!(matches!(Capture::from_item(&draft), Err(CheckError::TooLarge { limit: user_artwork::MAX_ARTWORK, .. })));
}

#[test]
fn paste_coverage_skips_invalid_and_disconnected_pad_copper() {
    use user_artwork::{Artwork as LayerArtwork, CopperOwner, LayerRef, LocalSide};

    let mut fixture = fixture();
    let mut doc: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    doc["format"] = json!(CURRENT_FORMAT);
    let pad_one = land("1", 0, (1_000_000, 1_000_000), PadShape::Rectangle, None);
    let pad_dup = land("1", 3_000_000, (1_000_000, 1_000_000), PadShape::Rectangle, None);
    let pad_two = land("2", 3_000_000, (1_000_000, 1_000_000), PadShape::Rectangle, None);
    let run = |fixture: &mut Fixture, doc: &Value, paste: Value| {
        let docs = edited(fixture, |_| doc.to_string());
        fixture.session.execute(CHECK, &json!({"documents":docs,"paste":paste})).unwrap()
    };
    let polyline = |points: Vec<Point>| LayerArtwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
        shape: Graphic { geometry: Geometry::Polyline { points, closed: true }, stroke_nm: 0, fill: Fill::Solid },
    };

    // F1: invalid closed pad-owned polylines (self-crossing bowtie and 3-point repeated-endpoint
    // loop) are ignored during capture and never abort structural rules with InvalidParams.
    doc["pads"] = json!([pad_one, pad_dup]);
    let bowtie = polyline(vec![
        Point { x_nm: -500_000, y_nm: -500_000 },
        Point { x_nm: 500_000, y_nm: 500_000 },
        Point { x_nm: 500_000, y_nm: -500_000 },
        Point { x_nm: -500_000, y_nm: 500_000 },
    ]);
    let repeated_loop =
        polyline(vec![Point { x_nm: -500_000, y_nm: -500_000 }, Point { x_nm: 500_000, y_nm: 500_000 }, Point { x_nm: -500_000, y_nm: -500_000 }]);
    let explicit_paste = json!({"exposed_pads":{(fixture.footprint.id.clone()):["1"]}});
    doc["layer_artwork"] = json!([bowtie, repeated_loop]);
    let invalid_report = run(&mut fixture, &doc, explicit_paste.clone());
    assert_eq!(invalid_report["totals"]["pad.number.repeated"], 1);
    assert_eq!(invalid_report["totals"]["paste.pad.coverage"], 2);

    // F2: a disconnected pad-owned mounting copper island is rejected as unconnected rather than
    // summed into copper area, so it neither lowers coverage nor triggers the 2x heuristic.
    // Both base lands must still participate in the ranking: neither is twice the other.
    doc["pads"] = json!([pad_one, pad_two]);
    let disconnected = LayerArtwork::Shape {
        layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::Pad { number: "1".into() } },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: -3_000_000, y_nm: -500_000 }, max: Point { x_nm: -2_000_000, y_nm: 500_000 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    };
    doc["layer_artwork"] = json!([disconnected]);
    let explicit = run(&mut fixture, &doc, explicit_paste);
    assert_eq!(explicit["totals"]["paste.pad.coverage"], 0);
    let heuristic = run(&mut fixture, &doc, json!({"coverage_min_ppm":500_001}));
    assert_eq!(heuristic["totals"]["paste.pad.coverage"], 0);
    // A disconnected runner-up still permits a genuinely dominant pad to be measured.
    doc["pads"][1]["width_nm"] = json!(2_000_000);
    assert_eq!(run(&mut fixture, &doc, json!({}))["totals"]["paste.pad.coverage"], 1);
}

#[test]
fn paste_coverage_skips_separate_mounting_paste_only_on_contact() {
    use crate::board::padstack::{CopperOverride, CopperSelector, PadStack};
    use user_artwork::{Artwork as LayerArtwork, LayerRef, LocalSide, TechnicalPurpose};

    let mut fixture = fixture();
    let mut doc: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    doc["format"] = json!(CURRENT_FORMAT);
    let mut ep = land("EP", 0, (2_000_000, 2_000_000), PadShape::Rectangle, None);
    ep.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Omitted), ..PadStack::default() }));
    doc["pads"] = json!([ep]);
    let run = |fixture: &mut Fixture, doc: &Value, paste: Value| {
        let docs = edited(fixture, |_| doc.to_string());
        fixture.session.execute(CHECK, &json!({"documents":docs,"paste":paste})).unwrap()
    };
    let bare = run(&mut fixture, &doc, json!({}));
    assert_eq!(bare["totals"]["paste.pad.coverage"], 1);
    let artwork = |side, x: i64| LayerArtwork::Shape {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Paste, side },
        shape: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: x - 400_000, y_nm: -812_500 }, max: Point { x_nm: x + 400_000, y_nm: 812_500 } },
            stroke_nm: 0,
            fill: Fill::Solid,
        },
    };
    // Two 0.8 x 1.625 mm rectangles print 65%, not the 0% implied by the omitted pad aperture.
    doc["layer_artwork"] = json!([artwork(LocalSide::Mounting, -500_000), artwork(LocalSide::Mounting, 500_000)]);
    let printed = run(&mut fixture, &doc, json!({}));
    assert_ne!(bare["capture_digest"], printed["capture_digest"]);
    assert_eq!(printed["totals"]["paste.pad.coverage"], 0);
    doc["layer_artwork"] = json!([artwork(LocalSide::Opposite, 0), artwork(LocalSide::Mounting, 3_000_000)]);
    assert_eq!(run(&mut fixture, &doc, json!({}))["totals"]["paste.pad.coverage"], 1);
    doc["layer_artwork"] = json!([]);
    let paste_only = |number, x| {
        let mut pad = land(number, x, (800_000, 1_625_000), PadShape::Rectangle, None);
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
            mounting_paste: Some(LayerFeature::Shape { land: OffsetLand { geometry: pad.land(), offset: Point { x_nm: 0, y_nm: 0 } } }),
            ..PadStack::default()
        }));
        pad
    };
    doc["pads"] = json!([ep, paste_only("P1", -500_000), paste_only("P2", 500_000)]);
    let explicit = json!({"exposed_pads":{(fixture.footprint.id.clone()):["EP"]}});
    assert_eq!(run(&mut fixture, &doc, explicit.clone())["totals"]["paste.pad.coverage"], 0);
    doc["pads"] = json!([ep, paste_only("P1", 3_000_000)]);
    assert_eq!(run(&mut fixture, &doc, json!({}))["totals"]["paste.pad.coverage"], 1);
    // A narrow stroke over pad-owned copper also makes the percentage ambiguous.
    doc["layer_artwork"] = json!([LayerArtwork::Shape {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Paste, side: LocalSide::Mounting },
        shape: Graphic {
            geometry: Geometry::Line { from: Point { x_nm: -1_500_000, y_nm: -200_000 }, to: Point { x_nm: -1_500_000, y_nm: 200_000 } },
            stroke_nm: 100_000,
            fill: Fill::None,
        },
    }]);
    assert_eq!(run(&mut fixture, &doc, explicit.clone())["totals"]["paste.pad.coverage"], 1);
    let mut extension = artwork(LocalSide::Mounting, -1_200_000);
    if let LayerArtwork::Shape { layer, .. } = &mut extension {
        *layer = LayerRef::Copper { side: LocalSide::Mounting, owner: user_artwork::CopperOwner::Pad { number: "EP".into() } };
    }
    doc["layer_artwork"].as_array_mut().unwrap().push(json!(extension));
    assert_eq!(run(&mut fixture, &doc, explicit)["totals"]["paste.pad.coverage"], 0);
}

#[test]
fn paste_coverage_skips_contacting_mounting_paste_text_and_keeps_controls() {
    use crate::board::padstack::PadStack;
    use user_artwork::{Artwork as LayerArtwork, Content, LayerRef, LocalSide, TechnicalPurpose, Text, TextStyle};

    let mut fixture = fixture();
    let mut doc: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    doc["format"] = json!(CURRENT_FORMAT);
    let mut ep = land("EP", 0, (4_000_000, 4_000_000), PadShape::Rectangle, None);
    let aperture =
        OffsetLand { geometry: LandGeometry { width_nm: 1_999_996, height_nm: 4_000_000, ..ep.land() }, offset: Point { x_nm: -1_000_000, y_nm: 0 } };
    ep.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Shape { land: aperture }), ..PadStack::default() }));
    doc["pads"] = json!([ep]);
    let run = |fixture: &mut Fixture, doc: &Value| {
        let docs = edited(fixture, |_| doc.to_string());
        fixture.session.execute(CHECK, &json!({"documents":docs})).unwrap()
    };
    let text = |side, x_nm, content| LayerArtwork::Text {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Paste, side },
        text: Text {
            at: Point { x_nm, y_nm: 0 },
            style: TextStyle {
                height_nm: 1_000_000,
                width_nm: 1_000_000,
                stroke_nm: 150_000,
                rotation_mdeg: 0,
                horizontal: None,
                vertical: None,
                mirrored: false,
            },
            content,
        },
    };
    let bare = run(&mut fixture, &doc);
    assert_eq!(bare["totals"]["paste.pad.coverage"], 1);
    let finding = bare["findings"].as_array().unwrap().iter().find(|f| f["rule"] == "paste.pad.coverage").unwrap();
    assert_eq!(finding["measured"]["value"], 499_999);

    // Literal mounting paste text touching the uncovered half skips the partial coverage finding.
    doc["layer_artwork"] = json!([text(LocalSide::Mounting, 1_000_000, Content::Literal { value: "X".into() })]);
    let touching = run(&mut fixture, &doc);
    assert_ne!(bare["capture_digest"], touching["capture_digest"]);
    assert_eq!(touching["totals"]["paste.pad.coverage"], 0);

    // Controls: moving the literal X off the pad or to the opposite face retains the low finding.
    doc["layer_artwork"] = json!([text(LocalSide::Mounting, 4_000_000, Content::Literal { value: "X".into() })]);
    assert_eq!(run(&mut fixture, &doc)["totals"]["paste.pad.coverage"], 1);
    doc["layer_artwork"] = json!([text(LocalSide::Opposite, 1_000_000, Content::Literal { value: "X".into() })]);
    assert_eq!(run(&mut fixture, &doc)["totals"]["paste.pad.coverage"], 1);

    // Placement-dependent mounting paste text cannot prove separation at library check time.
    doc["layer_artwork"] = json!([text(LocalSide::Mounting, 4_000_000, Content::Reference)]);
    assert_eq!(run(&mut fixture, &doc)["totals"]["paste.pad.coverage"], 0);
    doc["layer_artwork"] = json!([text(LocalSide::Mounting, 5_000_000, Content::Literal { value: "${P}".into() })]);
    assert_eq!(run(&mut fixture, &doc)["totals"]["paste.pad.coverage"], 0);
}

#[test]
fn paste_coverage_rounds_before_comparing_and_rejects_named_through_holes() {
    use crate::board::padstack::PadStack;

    let mut fixture = fixture();
    let mut doc: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    doc["format"] = json!(CURRENT_FORMAT);
    let mut ep = land("EP", 0, (2_500_000, 1_000_000), PadShape::Rectangle, None);
    let hole = land("TH", 5_000_000, (3_000_000, 3_000_000), PadShape::Rectangle, Some(500_000));
    let aperture = OffsetLand { geometry: LandGeometry { width_nm: 2_000_001, ..ep.land() }, offset: Point { x_nm: 0, y_nm: 0 } };
    ep.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Shape { land: aperture }), ..PadStack::default() }));
    doc["pads"] = json!([ep, hole]);
    let docs = edited(&fixture, |_| doc.to_string());
    let report = fixture.session.execute(CHECK, &json!({"documents":docs})).unwrap();
    assert_eq!(report["totals"]["paste.pad.coverage"], 0, "800000.4 ppm rounds into the band");
    let report = fixture.session.execute(CHECK, &json!({"documents":docs,"paste":{"coverage_max_ppm":799_999}})).unwrap();
    let finding = report["findings"].as_array().unwrap().iter().find(|f| f["rule"] == "paste.pad.coverage").unwrap();
    assert_eq!(finding["subject"]["number"], "EP");
    assert_eq!(finding["measured"]["value"], 800_000);
    let paste = json!({"exposed_pads":{(fixture.footprint.id.clone()):["TH"]}});
    assert!(matches!(fixture.session.execute(CHECK, &json!({"documents":docs,"paste":paste})), Err(CommandError::InvalidParams(_))));
}

#[test]
fn paste_coverage_preserves_oversized_measurements_and_other_findings() {
    use crate::board::padstack::PadStack;

    let mut fixture = fixture();
    let mut doc: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    doc["format"] = json!(CURRENT_FORMAT);
    let mut tiny = land("1", 0, (10, 10), PadShape::Rectangle, None);
    let aperture = OffsetLand {
        geometry: LandGeometry { width_nm: 50_000_000, height_nm: 50_000_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
        offset: Point { x_nm: 0, y_nm: 0 },
    };
    tiny.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Shape { land: aperture }), ..PadStack::default() }));
    doc["pads"] = json!([tiny, land("2", 3_000_000, (200_000, 200_000), PadShape::Rectangle, None)]);
    for (width, expected) in [(10, json!({"status":"overflow","decimal":"25000000000000000000"})), (20, json!(12_500_000_000_000_000_000u64))] {
        doc["pads"][0]["width_nm"] = json!(width);
        let docs = edited(&fixture, |_| doc.to_string());
        let params = json!({
            "documents":docs, "paste":{"exposed_pads":{(fixture.footprint.id.clone()):["1"]}},
            "severity":{"paste.pad.coverage":"error"}
        });
        let report = fixture.session.execute(CHECK, &params).unwrap();
        assert_eq!(report["counts"], json!({"error":1,"warning":1,"info":0}));
        assert_eq!(report["blocks_publish"], true);
        assert_eq!(report["totals"]["paste.pad.coverage"], 1);
        assert_eq!(report["totals"]["pad.paste.area_ratio"], 1);
        assert_eq!(report["findings"][0]["subject"]["number"], "2");
        assert_eq!(report["findings"][0]["measured"], json!({"value":400,"unit":"per_mille"}));
        let high = &report["findings"][1];
        assert_eq!(high["rule"], "paste.pad.coverage");
        assert_eq!(high["subject"]["number"], "1");
        assert_eq!(high["measured"], json!({"value":expected,"unit":"ppm"}));
        assert_eq!(high["limit"], json!({"value":800_000,"unit":"ppm","comparator":"max"}));
    }
}

#[test]
fn paste_coverage_skips_unmeasurable_rotated_polygon_without_aborting_report() {
    use crate::board::padstack::PadStack;

    let mut fixture = fixture();
    let mut doc: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    doc["format"] = json!(CURRENT_FORMAT);
    let mut rotated = land("1", 0, (2_000_000, 2_000_000), PadShape::Rectangle, None);
    let collapsed = OffsetLand {
        geometry: LandGeometry {
            width_nm: 1_000_000,
            height_nm: 500_000,
            rotation: 45,
            shape: PadShape::Polygon {
                points: vec![
                    Point { x_nm: 1, y_nm: 0 },
                    Point { x_nm: 2, y_nm: 0 },
                    Point { x_nm: 500_000, y_nm: 500_000 },
                    Point { x_nm: -500_000, y_nm: 500_000 },
                ]
                .into(),
                stroke_nm: 0,
            },
            corner_radius_nm: 0,
        },
        offset: Point { x_nm: 0, y_nm: 0 },
    };
    rotated.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Shape { land: collapsed }), ..PadStack::default() }));
    let repeated_small = land("1", 3_000_000, (200_000, 200_000), PadShape::Rectangle, None);
    let mut omitted = land("2", 6_000_000, (2_000_000, 2_000_000), PadShape::Rectangle, None);
    omitted.pad_stack = Some(Box::new(PadStack { mounting_paste: Some(LayerFeature::Omitted), ..PadStack::default() }));
    doc["pads"] = json!([rotated, repeated_small, omitted]);
    let docs = edited(&fixture, |_| doc.to_string());
    let report = fixture.session.execute(CHECK, &json!({"documents":docs})).unwrap();
    assert_eq!(report["totals"]["pad.number.repeated"], 1);
    assert_eq!(report["totals"]["pad.paste.area_ratio"], 1);
    assert_eq!(report["totals"]["paste.pad.coverage"], 0, "the two large copper lands tie");
    doc["pads"][0]["width_nm"] = json!(4_000_000);
    let docs = edited(&fixture, |_| doc.to_string());
    let report = fixture.session.execute(CHECK, &json!({"documents":docs})).unwrap();
    assert_eq!(report["totals"]["paste.pad.coverage"], 0, "unmeasurable winner must not promote the runner-up");
    let explicit = json!({"exposed_pads":{(fixture.footprint.id.clone()):["2"]}});
    let report = fixture.session.execute(CHECK, &json!({"documents":docs,"paste":explicit})).unwrap();
    let findings = report["findings"].as_array().unwrap();
    let coverage = findings.iter().find(|finding| finding["rule"] == "paste.pad.coverage").unwrap();
    assert_eq!(coverage["subject"]["number"], "2");
    assert_eq!(coverage["measured"], json!({"value":0,"unit":"ppm"}));
}

const NPTH_FORMAT: &str = "pcbcraft-footprint/4";
const SLOT_FORMAT: &str = "pcbcraft-footprint/5";

/// Turn the pad at `index` into a through-hole land with a plated slot and set `format`, the
/// way a published plated-slot footprint is written.
fn slotted(text: &str, index: usize, format: &str) -> String {
    let mut value: Value = serde_json::from_str(text).unwrap();
    value["format"] = json!(format);
    let pad = value["pads"][index].as_object_mut().unwrap();
    pad.remove("corner_radius_nm");
    pad.remove("drill_nm");
    pad.insert("shape".into(), json!("circle"));
    pad.insert("width_nm".into(), json!(1_800_000));
    pad.insert("height_nm".into(), json!(1_800_000));
    pad.insert("copper".into(), json!("all_copper"));
    pad.insert("plated_slot".into(), json!({"width_nm":600_000,"length_nm":1_200_000,"rotation_mdeg":0}));
    serde_json::to_string_pretty(&value).unwrap() + "\n"
}

/// A plated-slot footprint is checked like any other: its slotted pad is a pad, a repeated
/// slotted pad number is one finding, and the slot format must match the authored holes.
#[test]
fn plated_slot_footprints_are_checked() {
    let mut fixture = fixture();
    let slot = edited(&fixture, |text| slotted(text, 2, SLOT_FORMAT));
    assert!(NativeSource::load(&slot).unwrap().problems().is_empty(), "the slotted fixture is a valid footprint");
    let capture = Capture::from_documents(&slot, &Catalog::default()).unwrap();
    let pads = &capture.footprints()[0].pads;
    let numbers: Vec<_> = pads.iter().map(|pad| pad.number.as_str()).collect();
    assert_eq!(numbers, ["1", "2", "3"]);
    assert!(pads[2].pad.plated_slot.is_some());
    assert!(check(&capture).is_clean());
    let value = fixture.session.execute(CHECK, &json!({"documents":slot})).unwrap();
    assert_eq!(value["findings"], json!([]));

    let repeated = edited(&fixture, |text| repeat_pad(&slotted(text, 2, SLOT_FORMAT), 2, 2_000_000));
    let report = check(&Capture::from_documents(&repeated, &Catalog::default()).unwrap());
    assert_eq!(rules(&report), [RuleId::PadNumberRepeated]);
    assert_eq!(report.findings()[0].measured.value, 2);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 2, ordinal: 1 }, PadOccurrenceRef { index: 3, ordinal: 2 }]);

    // The slot format without a slot, and a slot under an older format, are mismatches.
    let unslotted = edited(&fixture, |text| text.replacen(CURRENT_FORMAT, SLOT_FORMAT, 1));
    let older = edited(&fixture, |text| slotted(text, 2, NPTH_FORMAT));
    for (documents, format) in [(unslotted, SLOT_FORMAT), (older, NPTH_FORMAT)] {
        let error = Capture::from_documents(&documents, &Catalog::default()).unwrap_err();
        assert_eq!(error, CheckError::UnsupportedFormat { file: fixture.footprint_path.clone(), format: format.into() });
    }
}

/// 1,024 JEDEC 32x32 BGA ball labels (`A1..AM32`), matching `ball_grid.rs`.
fn bga_1024_labels() -> Vec<String> {
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPRTUVWY";
    let mut labels = Vec::with_capacity(MAX_PADS);
    for row in 0..32usize {
        let prefix = if row < LETTERS.len() { String::from(LETTERS[row] as char) } else { format!("A{}", LETTERS[row - LETTERS.len()] as char) };
        for col in 1..=32usize {
            labels.push(format!("{prefix}{col}"));
        }
    }
    labels
}

/// Build a native 1,024-pad 32x32 BGA footprint document, pretty-printed or compact.
fn bga_1024_footprint_json(library: &str, id: &str, labels: &[String], pretty: bool, repeat_last_as_first: bool) -> String {
    let pads: Vec<Value> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let number = if repeat_last_as_first && i + 1 == labels.len() { &labels[0] } else { label };
            json!({
                "number": number,
                "center": {"x_nm": ((i % 32) as i64) * 800_000, "y_nm": ((i / 32) as i64) * 800_000},
                "width_nm": 400_000,
                "height_nm": 400_000,
                "rotation": 0,
                "shape": "circle",
                "copper": "component_side"
            })
        })
        .collect();
    let value = json!({
        "format": CURRENT_FORMAT,
        "library": library,
        "id": id,
        "revision": 1,
        "name": id,
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": id, "locator": id},
        "pads": pads,
        "graphics": [
            {"purpose":"courtyard", "center":{"x_nm":12_400_000,"y_nm":12_400_000}, "width_nm":27_000_000, "height_nm":27_000_000, "rotation":0},
            {"purpose":"silkscreen", "center":{"x_nm":-400_000,"y_nm":0}, "width_nm":50_000, "height_nm":50_000, "rotation":0}
        ]
    });
    if pretty { serde_json::to_string_pretty(&value).unwrap() + "\n" } else { value.to_string() }
}

/// Build a native 1,024-pin multi-unit `pcbcraft-symbol/4` document with the given terminal labels.
fn bga_1024_symbol_json(id: &str, labels: &[String]) -> String {
    const PINS_PER_UNIT: usize = 128;
    let units: Vec<Value> = labels
        .chunks(PINS_PER_UNIT)
        .enumerate()
        .map(|(unit, chunk)| {
            let pins: Vec<Value> = chunk
                .iter()
                .enumerate()
                .map(|(index, label)| {
                    json!({
                        "terminal": label,
                        "at_nm": [(index as i64 % 16 - 8) * 1_270_000, (index as i64 / 16 - 4) * 1_270_000]
                    })
                })
                .collect();
            json!({
                "id": format!("u{}", unit + 1),
                "drawing": [{"type": "rect", "min_nm": [-11_430_000, -6_350_000], "max_nm": [10_160_000, 5_080_000]}],
                "pins": pins
            })
        })
        .collect();
    let terminals: Vec<Value> = labels.iter().map(|label| json!({"id": label, "electrical_type": "passive"})).collect();
    json!({
        "format": "pcbcraft-symbol/4",
        "id": id,
        "revision": 1,
        "name": id,
        "reference_prefix": "U",
        "default_value": "BGA",
        "terminals": terminals,
        "units": units
    })
    .to_string()
}

/// Build a native part document referencing an optional symbol and `package_count` packages.
fn bga_part_json(library: &str, id: &str, symbol: Option<&str>, footprint: &str, package_count: usize, mapping: &Value) -> String {
    let mut packages = serde_json::Map::new();
    for i in 0..package_count {
        packages.insert(
            format!("p{i}"),
            json!({
                "name": format!("Pkg {i}"),
                "footprint": {"library": library, "id": footprint, "revision": 1},
                "mapping": mapping
            }),
        );
    }
    let mut part = json!({
        "format": PART_FORMAT,
        "library": library,
        "id": id,
        "revision": 1,
        "name": id,
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": id, "locator": id},
        "packages": packages
    });
    if let Some(sym) = symbol {
        part["symbol"] = json!({"library": library, "id": sym, "revision": 1});
    }
    part.to_string()
}

/// Natively loadable BGA-1024 libraries up to the 32 MiB source limit (exceeding the old
/// 92-footprint / 33.5M-unit threshold) must be checkable and report real defects.
#[test]
fn native_limit_bga_footprints_are_checkable_and_report_defects() {
    let labels = bga_1024_labels();
    let manifest = publishing::new_library(LIBRARY, "BGA scale", "MIT OR Apache-2.0").unwrap();
    let template = bga_1024_footprint_json(LIBRARY, "bga-000", &labels, true, false);
    let mut documents = Documents::from([("library.json".into(), manifest)]);
    let count = 128usize;
    for i in 0..count {
        let id = format!("bga-{i:03}");
        let text = template.replace("bga-000", &id);
        documents.insert(format!("footprints/{id}.json"), text);
    }
    let total_bytes: usize = documents.values().map(String::len).sum();
    assert!(total_bytes > 28 * 1024 * 1024 && total_bytes <= crate::library::sources::MAX_SOURCE_BYTES, "bytes={total_bytes}");
    assert!(NativeSource::load(&documents).unwrap().problems().is_empty(), "128 pretty BGA-1024 footprints must load natively");

    let mut session = Session::default();
    let clean = session.execute(CHECK, &json!({"documents": documents})).unwrap();
    assert_eq!(clean["findings"], json!([]));

    let last_id = format!("bga-{:03}", count - 1);
    documents.insert(format!("footprints/{last_id}.json"), bga_1024_footprint_json(LIBRARY, &last_id, &labels, true, true));
    let dirty = session.execute(CHECK, &json!({"documents": documents})).unwrap();
    let findings = dirty["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["rule"], "pad.number.repeated");
    assert_eq!(findings[0]["subject"]["footprint"]["id"], last_id);
    assert_eq!(findings[0]["subject"]["number"], "A1");
    assert_eq!(findings[0]["measured"]["value"], 2);
}

/// Clean symbol-backed 1,024-pin BGA part libraries exceeding the old 33.5M budget are checkable
/// and report missing mappings, while empty-mapping amplification is bounded by the work budget
/// and lists only what fits the report budget.
#[test]
fn native_limit_symbol_backed_bga_parts_are_checkable_and_amplification_is_bounded() {
    let labels = bga_1024_labels();
    let manifest = publishing::new_library(LIBRARY, "BGA parts", "MIT OR Apache-2.0").unwrap();
    let sym = bga_1024_symbol_json("sym-bga", &labels);
    let fp = bga_1024_footprint_json(LIBRARY, "fp-bga", &labels, false, false);
    let full_map: Value = Value::Object(labels.iter().map(|label| (label.clone(), json!([label]))).collect());

    let mut documents = Documents::from([
        ("library.json".into(), manifest.clone()),
        ("symbols/sym-bga.json".into(), sym.clone()),
        ("footprints/fp-bga.json".into(), fp.clone()),
    ]);
    // 4 parts x 40 packages = 160 clean 1,024-pin BGA packages (~44M work units > old 33.5M).
    for i in 0..4usize {
        let id = format!("part-{i:02}");
        documents.insert(format!("parts/{id}.json"), bga_part_json(LIBRARY, &id, Some("sym-bga"), "fp-bga", 40, &full_map));
    }
    assert!(NativeSource::load(&documents).unwrap().problems().is_empty());
    let mut session = Session::default();
    assert_eq!(session.execute(CHECK, &json!({"documents": documents})).unwrap()["findings"], json!([]));

    // Remove one terminal mapping from the last part's packages and verify exact findings.
    let mut partial_map = full_map.as_object().unwrap().clone();
    partial_map.remove("AM32");
    documents.insert("parts/part-03.json".into(), bga_part_json(LIBRARY, "part-03", Some("sym-bga"), "fp-bga", 1, &Value::Object(partial_map)));
    let dirty = session.execute(CHECK, &json!({"documents": documents})).unwrap();
    let rules_found: Vec<&str> = dirty["findings"].as_array().unwrap().iter().map(|f| f["rule"].as_str().unwrap()).collect();
    assert_eq!(rules_found, ["package.terminal.unmapped", "package.pad.unaccounted"]);

    // Amplification: parts of 64 empty-mapping packages on the 1,024-pin symbol. Each package is
    // charged its own copy of the symbol's terminals (51,776 units) before they are checked, so
    // the flood is bounded by MAX_WORK; within it, the report lists a prefix and counts the rest.
    let flood = |parts: usize| {
        let mut flood = Documents::from([
            ("library.json".into(), manifest.clone()),
            ("symbols/sym-bga.json".into(), sym.clone()),
            ("footprints/fp-bga.json".into(), fp.clone()),
        ]);
        for i in 0..parts {
            let id = format!("flood-{i:03}");
            flood.insert(format!("parts/{id}.json"), bga_part_json(LIBRARY, &id, Some("sym-bga"), "fp-bga", MAX_PACKAGES, &json!({})));
        }
        flood
    };
    let per_package: usize = labels.iter().map(|label| 32 + 6 * label.len()).sum();
    assert_eq!(per_package, 51_776);
    let parts = 20usize;
    let mut work = Budget::work(MAX_WORK);
    let capture = Capture::new_bounded(&flood(parts), None, None, &Catalog::default(), &mut work, &mut Budget::report(MAX_REPORT_BYTES)).unwrap();
    assert!(MAX_WORK - work.remaining >= parts * MAX_PACKAGES * per_package, "every package pays for its terminal copy");
    let report = check(&capture);
    // Every package also leaves each of its 1,024 pads unaccounted.
    let unmapped = parts * MAX_PACKAGES * MAX_PADS;
    assert_eq!(report.totals()[&RuleId::PackageTerminalUnmapped], unmapped);
    assert_eq!(report.totals()[&RuleId::PackagePadUnaccounted], unmapped);
    assert_eq!((report.counts().error, report.findings().len() + report.omitted()), (2 * unmapped, 2 * unmapped));
    assert!(report.truncated() && report.findings().len() > 4_000, "{} listed", report.findings().len());
    assert!(serde_json::to_vec(&report).unwrap().len() <= MAX_REPORT_BYTES);
    let Subject::Terminal { part, package, terminal, .. } = &report.findings()[0].subject else { panic!("terminal finding expected") };
    assert_eq!((part.id.as_str(), package.as_str(), terminal.as_str()), ("flood-000", "p0", "A1"));
    // One part more than MAX_WORK pays for refuses on the work budget, before any copy is made.
    let over = MAX_WORK / (MAX_PACKAGES * per_package) + 1;
    let mut work = Budget::work(MAX_WORK);
    let error = Capture::new_bounded(&flood(over), None, None, &Catalog::default(), &mut work, &mut Budget::report(MAX_REPORT_BYTES)).unwrap_err();
    assert_eq!(error, CheckError::TooLarge { what: "Library check work units".into(), limit: MAX_WORK });
}

/// An ordinary registered folder with more findings than one report lists: 5,000 symbol-backed
/// QFN-16 parts whose exposed pad 17 is neither mapped nor unconnected (each about 1,000 report
/// bytes, so about 4,200 fit in 4 MiB). The desktop Check library job and headless
/// `library.check` both list the first findings in report order and count all 5,000. Before,
/// the 4,186th finding refused the whole check with only a report size error and no rows.
#[test]
fn many_defective_parts_get_a_truncated_report_not_a_size_error() {
    const PARTS: usize = 5_000;
    let terminals: Vec<String> = (1..=16).map(|n| n.to_string()).collect();
    let pads: Vec<String> = (1..=17).map(|n| n.to_string()).collect();
    let map = Value::Object(terminals.iter().map(|terminal| (terminal.clone(), json!([terminal]))).collect());
    let mut documents = Documents::from([
        ("library.json".into(), publishing::new_library("acme", "Acme", "MIT OR Apache-2.0").unwrap()),
        ("symbols/tps62130.json".into(), bga_1024_symbol_json("tps62130", &terminals)),
        ("footprints/qfn16-ep.json".into(), bga_1024_footprint_json("acme", "qfn16-ep", &pads, false, false)),
    ]);
    for i in 0..PARTS {
        let id = format!("tps62130-rgt-{i:04}");
        documents.insert(format!("parts/{id}.json"), bga_part_json("acme", &id, Some("tps62130"), "qfn16-ep", 1, &map));
    }
    let source = NativeSource::load(&documents).unwrap();
    assert!(source.problems().is_empty(), "the folder loads natively: {:?}", source.problems().first());

    let params = json!({"documents": documents});
    let mut session = Session::default();
    let start = std::time::Instant::now();
    let desktop = session.library_check_job().run(&params, Arc::new(AtomicBool::new(false))).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(session.execute(CHECK, &params).unwrap(), desktop, "headless and desktop give the same report");
    let listed = desktop["findings"].as_array().unwrap();
    let report_bytes = serde_json::to_vec(&desktop).unwrap().len();
    println!(
        "BENCH many_defective_parts parts={PARTS} listed={} omitted={} report_bytes={report_bytes} elapsed_ms={}",
        listed.len(),
        desktop["omitted"],
        elapsed.as_millis()
    );
    assert!(listed.len() > 4_000 && listed.len() < PARTS, "{} listed", listed.len());
    assert_eq!((&desktop["truncated"], &desktop["omitted"]), (&json!(true), &json!(PARTS - listed.len())));
    assert_eq!((&desktop["counts"]["error"], &desktop["totals"]["package.pad.unaccounted"]), (&json!(PARTS), &json!(PARTS)));
    assert_eq!(desktop["blocks_publish"], true);
    for (i, finding) in listed.iter().enumerate() {
        assert_eq!(finding["rule"], "package.pad.unaccounted");
        assert_eq!(finding["subject"]["part"]["id"], format!("tps62130-rgt-{i:04}"), "listed findings are the report-order prefix");
        assert_eq!(finding["subject"]["number"], "17");
    }
    assert!(report_bytes <= MAX_REPORT_BYTES);
}

/// Numeric terminal and pad labels `1..=1024`, the shortest distinct spelling of a full package.
fn numeric_1024_labels() -> Vec<String> {
    (1..=MAX_PADS).map(|number| number.to_string()).collect()
}

/// Reset this process's peak resident size (`VmHWM`) to its current resident size, so a later
/// reading covers only what ran after the reset. Returns false where `/proc/self/clear_refs`
/// cannot be written; the peak then also includes everything before the reset.
fn reset_peak_resident() -> bool {
    std::fs::write("/proc/self/clear_refs", "5").is_ok()
}

/// Current and peak resident memory of this test process, in KiB, from `/proc/self/status`.
fn resident_kib() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    (field("VmRSS:"), field("VmHWM:"))
}

/// Check a natively loadable library in one capture and print its measured cost: input bytes,
/// work units charged, units per input byte, elapsed time and the resident memory the check
/// itself added. The check runs before the native load so the load's freed pages do not hide
/// its growth; the peak is reset just before the check, so `check_rss_growth_kib` excludes the
/// fixture and source text already held by the caller. Every measured case must stay within
/// the documented 22 work units per source byte; the printed `BENCH` line is the filed measurement.
fn measure_native_library(case: &str, documents: &Documents, catalog: &Catalog, expect_clean: bool) {
    use std::time::Instant;
    let bytes: usize = documents.values().map(String::len).sum();
    assert!(bytes <= crate::library::sources::MAX_SOURCE_BYTES && documents.len() <= MAX_FILES, "{case}: bytes={bytes}");
    let peak_reset = reset_peak_resident();
    let (rss_before, _) = resident_kib();
    let mut work = Budget::work(MAX_WORK);
    let mut output = Budget::report(MAX_REPORT_BYTES);
    let start = Instant::now();
    let capture = Capture::new_bounded(documents, None, None, catalog, &mut work, &mut output).unwrap();
    let report = check(&capture);
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (_, peak) = resident_kib();
    let growth = peak.saturating_sub(rss_before);
    let load = Instant::now();
    assert!(NativeSource::load(documents).unwrap().problems().is_empty(), "{case}: the library must load natively");
    let load_ms = load.elapsed().as_secs_f64() * 1000.0;
    let units = MAX_WORK - work.remaining;
    assert_eq!(report.is_clean(), expect_clean, "{case}");
    let pads: usize = capture.footprints().iter().map(|footprint| footprint.pads.len()).sum();
    let mappings: usize = capture.packages().iter().map(|package| package.mapping.len()).sum();
    let ratio = units as f64 / bytes as f64;
    eprintln!(
        "BENCH {case}: files={} bytes={bytes} footprints={} pads={pads} packages={} mappings={mappings} work_units={units} \
         max_work={MAX_WORK} units_per_byte={ratio:.2} load_ms={load_ms:.1} check_ms={elapsed_ms:.1} rss_before_kib={rss_before} \
         peak_reset={peak_reset} check_peak_rss_kib={peak} check_rss_growth_kib={growth} findings={}",
        documents.len(),
        capture.footprints().len(),
        capture.packages().len(),
        report.findings.len()
    );
    assert!(units <= bytes * 22, "{case}: {units} units for {bytes} bytes exceeds the documented 22 units per source byte");
}

/// Fill a library up to the native 32 MiB source limit with copies of one template document.
fn fill_to_source_limit(documents: &mut Documents, dir: &str, template_id: &str, template: &str, width: usize) -> usize {
    let used: usize = documents.values().map(String::len).sum();
    let count = ((crate::library::sources::MAX_SOURCE_BYTES - used) / (template.len() + template.matches(template_id).count() * (width + 1)))
        .min(MAX_FILES - documents.len());
    for i in 0..count {
        let id = format!("{template_id}-{i:0width$}");
        documents.insert(format!("{dir}/{id}.json"), template.replace(template_id, &id));
    }
    count
}

/// Release measurement: pretty-printed 32x32 BGA footprints up to 32 MiB (the 11B scale case).
#[test]
#[ignore = "release measurement at the 32 MiB native source limit"]
fn measure_native_limit_pretty_bga_footprints() {
    let labels = bga_1024_labels();
    let mut documents = Documents::from([("library.json".into(), publishing::new_library(LIBRARY, "Scale", "MIT OR Apache-2.0").unwrap())]);
    fill_to_source_limit(&mut documents, "footprints", "tplbga", &bga_1024_footprint_json(LIBRARY, "tplbga", &labels, true, false), 4);
    measure_native_library("pretty_bga_footprints", &documents, &Catalog::default(), true);
}

/// Release measurement: compact 1,024-pad footprints with numeric pads up to 32 MiB.
#[test]
#[ignore = "release measurement at the 32 MiB native source limit"]
fn measure_native_limit_compact_footprints() {
    let labels = numeric_1024_labels();
    let mut documents = Documents::from([("library.json".into(), publishing::new_library(LIBRARY, "Scale", "MIT OR Apache-2.0").unwrap())]);
    fill_to_source_limit(&mut documents, "footprints", "tplfp", &bga_1024_footprint_json(LIBRARY, "tplfp", &labels, false, false), 4);
    measure_native_library("compact_numeric_footprints", &documents, &Catalog::default(), true);
}

/// Release measurement: clean 1,024-terminal parts mapped 1:1 with numeric labels, as many
/// packages per part as fit in one 1 MiB part file, up to 32 MiB (the highest units per byte).
#[test]
#[ignore = "release measurement at the 32 MiB native source limit"]
fn measure_native_limit_one_to_one_parts() {
    let labels = numeric_1024_labels();
    let full_map = Value::Object(labels.iter().map(|label| (label.clone(), json!([label]))).collect());
    let package_bytes = full_map.to_string().len() + 128;
    let packages = (MAX_FILE_BYTES / package_bytes).min(MAX_PACKAGES);
    let mut documents = Documents::from([
        ("library.json".into(), publishing::new_library(LIBRARY, "Scale", "MIT OR Apache-2.0").unwrap()),
        ("symbols/sym.json".into(), bga_1024_symbol_json("sym", &labels)),
        ("footprints/fp.json".into(), bga_1024_footprint_json(LIBRARY, "fp", &labels, false, false)),
    ]);
    fill_to_source_limit(&mut documents, "parts", "tplpart", &bga_part_json(LIBRARY, "tplpart", Some("sym"), "fp", packages, &full_map), 4);
    measure_native_library("one_to_one_numeric_parts", &documents, &Catalog::default(), true);
}

/// Release measurement: symbol-backed packages that map one terminal and list the other 1,023
/// pads as unconnected, the densest pad list per byte, up to 32 MiB.
#[test]
#[ignore = "release measurement at the 32 MiB native source limit"]
fn measure_native_limit_unconnected_pad_lists() {
    let labels = numeric_1024_labels();
    let mut packages = serde_json::Map::new();
    for i in 0..MAX_PACKAGES {
        packages.insert(
            format!("p{i}"),
            json!({
                "name": format!("Pkg {i}"),
                "footprint": {"library": LIBRARY, "id": "fp", "revision": 1},
                "mapping": {"1": ["1"]},
                "unconnected_pads": &labels[1..]
            }),
        );
    }
    let part = json!({
        "format": PART_FORMAT, "library": LIBRARY, "id": "tplpart", "revision": 1, "name": "tplpart",
        "license": "MIT OR Apache-2.0", "source": {"kind": "original", "reference": "tplpart", "locator": "tplpart"},
        "symbol": {"library": LIBRARY, "id": "sym", "revision": 1}, "packages": packages
    })
    .to_string();
    let mut documents = Documents::from([
        ("library.json".into(), publishing::new_library(LIBRARY, "Scale", "MIT OR Apache-2.0").unwrap()),
        ("symbols/sym.json".into(), bga_1024_symbol_json("sym", &labels[..1])),
        ("footprints/fp.json".into(), bga_1024_footprint_json(LIBRARY, "fp", &labels, false, false)),
    ]);
    fill_to_source_limit(&mut documents, "parts", "tplpart", &part, 4);
    measure_native_library("unconnected_pad_lists", &documents, &Catalog::default(), true);
}

/// Release measurement: symbol-less parts with 64 packages each on one 1,024-pad footprint,
/// the most packages per byte, up to 32 MiB or 8,192 files.
#[test]
#[ignore = "release measurement at the 32 MiB native source limit"]
fn measure_native_limit_symbolless_packages() {
    let labels = numeric_1024_labels();
    let mut documents = Documents::from([
        ("library.json".into(), publishing::new_library(LIBRARY, "Scale", "MIT OR Apache-2.0").unwrap()),
        ("footprints/fp.json".into(), bga_1024_footprint_json(LIBRARY, "fp", &labels, false, false)),
    ]);
    fill_to_source_limit(&mut documents, "parts", "tplpart", &bga_part_json(LIBRARY, "tplpart", None, "fp", MAX_PACKAGES, &json!({})), 4);
    measure_native_library("symbolless_packages", &documents, &Catalog::default(), true);
}

/// A natively loadable library filled to the 32 MiB source limit with the longest identity text
/// the native formats allow: a 64-character library ID, 64-character part IDs, 128-byte file names
/// and a symbol from another registered library with a 64-character library and symbol ID. Each
/// part has 64 one-terminal packages on a one-pad footprint from a third registered library.
/// Returns the documents and a session whose catalog holds the referenced symbol and footprint.
fn long_identity_library() -> (Documents, Session) {
    let library = "z".repeat(64);
    let symbol_library = "s".repeat(64);
    let symbol_id = "y".repeat(64);
    let terminal = ["1".to_owned()];
    let mut session = Session::default();
    let symbols = Documents::from([
        ("library.json".into(), publishing::new_library(&symbol_library, "Symbols", "MIT OR Apache-2.0").unwrap()),
        (format!("symbols/{symbol_id}.json"), bga_1024_symbol_json(&symbol_id, &terminal)),
    ]);
    let footprints = Documents::from([
        ("library.json".into(), publishing::new_library("x", "Footprints", "MIT OR Apache-2.0").unwrap()),
        ("footprints/f.json".into(), bga_1024_footprint_json("x", "f", &terminal, false, false)),
    ]);
    for (id, documents) in [("long-symbols", &symbols), ("short-footprints", &footprints)] {
        let source = NativeSource::load(documents).unwrap();
        assert!(source.problems().is_empty(), "{id}: {:?}", source.problems());
        session.install_library_source(id, Arc::new(source)).unwrap();
    }
    // The shortest valid package IDs: `a`..`z`, then `aa`..`bl`.
    let letter = |i: usize| char::from(b'a' + u8::try_from(i % 26).unwrap());
    let key = |i: usize| if i < 26 { letter(i).to_string() } else { format!("{}{}", letter((i - 26) / 26), letter(i - 26)) };
    let packages: serde_json::Map<String, Value> = (0..MAX_PACKAGES)
        .map(|i| (key(i), json!({"name": "a", "footprint": {"library": "x", "id": "f", "revision": 1}, "mapping": {"1": ["1"]}})))
        .collect();
    let mut documents =
        Documents::from([("library.json".into(), publishing::new_library(&library, "Long identities", "MIT OR Apache-2.0").unwrap())]);
    let mut used: usize = documents.values().map(String::len).sum();
    for n in 0..MAX_FILES - 1 {
        let id = format!("p{n:05}{}", "p".repeat(58));
        let part = json!({
            "format": PART_FORMAT, "library": library, "id": id, "revision": 1, "name": "n",
            "license": "MIT OR Apache-2.0", "source": {"kind": "original", "reference": "r", "locator": "l"},
            "symbol": {"library": symbol_library, "id": symbol_id, "revision": 1}, "packages": packages
        })
        .to_string();
        if used + part.len() > crate::library::sources::MAX_SOURCE_BYTES {
            break;
        }
        used += part.len();
        documents.insert(format!("parts/{n:05}{}.json", "q".repeat(118)), part);
    }
    (documents, session)
}

/// The identity of a part (its reference, file path and symbol reference) is stored and charged
/// once per part, not once per package. Charging it for each of the 64 packages, as before, costs
/// this natively loadable 32 MiB folder about 32 work units per byte, over `MAX_WORK`, so headless
/// `library.check` and the desktop Check library job refused it instead of reporting.
#[test]
fn native_limit_long_identities_are_charged_once_per_part() {
    let (documents, session) = long_identity_library();
    let bytes: usize = documents.values().map(String::len).sum();
    let path = documents.keys().find(|path| path.starts_with("parts/")).unwrap();
    assert_eq!(path.len(), "parts/".len() + 128);
    assert!(bytes > crate::library::sources::MAX_SOURCE_BYTES - 8 * 1024 && documents.len() <= MAX_FILES, "bytes={bytes}");
    let source = NativeSource::load(&documents).unwrap();
    assert!(source.problems().is_empty(), "the folder must load natively: {:?}", source.problems().first());

    let mut work = Budget::work(MAX_WORK);
    let mut output = Budget::report(MAX_REPORT_BYTES);
    let capture = Capture::new_bounded(&documents, None, None, session.libraries(), &mut work, &mut output).unwrap();
    assert!(check(&capture).is_clean());
    assert_eq!(capture.packages().len(), (documents.len() - 1) * MAX_PACKAGES);
    let [first, second, ..] = capture.packages() else { panic!("expected packages") };
    assert!(Arc::ptr_eq(&first.part, &second.part) && Arc::ptr_eq(&first.source, &second.source));
    let units = MAX_WORK - work.remaining;
    assert!(units <= bytes * 12, "{units} work units for {bytes} bytes; per-package identity charges reach about 32 per byte");

    let params = json!({"documents": documents});
    let desktop = session.library_check_job().run(&params, Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(desktop["findings"], json!([]));
}

/// Release measurement: the longest-identity folder of `long_identity_library` at 32 MiB.
#[test]
#[ignore = "release measurement at the 32 MiB native source limit"]
fn measure_native_limit_long_identity_packages() {
    let (documents, session) = long_identity_library();
    measure_native_library("long_identity_packages", &documents, session.libraries(), true);
}

/// The slot is 0.600 mm wide but 1.200 mm long: the ends, not the width, limit the ring.
#[test]
fn plated_slot_ring_measures_the_ends_in_both_formats() {
    let fixture = fixture();
    for format in [SLOT_FORMAT, CURRENT_FORMAT] {
        for (diameter, expected) in [(1_280_000, vec![(String::from("3"), 40_000)]), (1_300_000, vec![]), (1_320_000, vec![])] {
            let documents = edited(&fixture, |text| {
                let mut value: Value = serde_json::from_str(&slotted(text, 2, format)).unwrap();
                value["pads"][2]["width_nm"] = json!(diameter);
                value["pads"][2]["height_nm"] = json!(diameter);
                serde_json::to_string(&value).unwrap()
            });
            assert!(NativeSource::load(&documents).unwrap().problems().is_empty(), "{format}, diameter {diameter}");
            let report = check(&Capture::from_documents(&documents, &Catalog::default()).unwrap());
            assert_eq!(measured(&report, RuleId::PadAnnularRingPlated), expected, "{format}, diameter {diameter}");
        }
    }
}

/// A land at `x_nm` on the footprint axis, numbered `number`.
fn land(number: &str, x_nm: i64, (width_nm, height_nm): (i64, i64), shape: PadShape, drill_nm: Option<i64>) -> RectPad {
    RectPad {
        number: number.into(),
        center: Point { x_nm, y_nm: 0 },
        width_nm,
        height_nm,
        rotation: 0,
        shape,
        copper: if drill_nm.is_some() { CopperBinding::AllCopper } else { CopperBinding::ComponentSide },
        corner_radius_nm: 0,
        drill_nm,
        plated_slot: None,
        machining: Vec::new(),
        opposite_copper: None,
        pad_stack: None,
        process: None,
        finished_hole: None,
        castellated: false,
    }
}

/// A simple circular non-plated hole with no post-machining operations.
fn npth(center: Point, diameter_nm: i64) -> CircularNpth {
    CircularNpth { center, diameter_nm, machining: Vec::new(), finished_hole: None }
}

/// The fixture footprint editor with more lands and non-plated holes inserted by ordinary
/// editor transactions, which validate each as the native format does.
fn drawn(pads: &[RectPad], holes: &[CircularNpth]) -> crate::authoring::Session {
    let mut editor = footprint_editor();
    for pad in pads {
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad: pad.clone() } }).unwrap();
    }
    for hole in holes {
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::NonPlatedHole { hole: hole.clone() } }).unwrap();
    }
    editor
}

/// Measured value of every finding with `rule`, by subject pad number or hole index.
fn measured(report: &Report, rule: RuleId) -> Vec<(String, i128)> {
    report
        .findings()
        .iter()
        .filter(|finding| finding.rule == rule)
        .map(|finding| match &finding.subject {
            Subject::Pad { number, .. } => (number.clone(), finding.measured.value),
            Subject::Hole { hole, .. } => (hole.to_string(), finding.measured.value),
            other => panic!("unexpected subject {other:?}"),
        })
        .collect()
}

/// Done test: a plated land 1.08 mm across with a 1.00 mm drill leaves a 0.04 mm ring, and a
/// 0.25 mm square surface land on the 0.125 mm foil has an area ratio of 0.5. Both are drawn in
/// the footprint editor and published through the shared preparation command; the read-only
/// command flags each with its measured value, the limit and the standard clause, and the draft
/// gives the same values.
#[test]
fn ring_of_forty_microns_and_area_ratio_of_one_half_are_flagged_with_values() {
    let mut fixture = fixture();
    let plated = land("4", 3_000_000, (1_080_000, 1_080_000), PadShape::Circle, Some(1_000_000));
    let small = land("5", 5_000_000, (250_000, 250_000), PadShape::Rectangle, None);
    let editor = drawn(&[plated, small], &[]);
    let item = editor.snapshot();
    let manifest = fixture.documents["library.json"].clone();
    let (footprint, path, text) = publish(&mut fixture.session, &item, &manifest, None);
    let documents = Documents::from([("library.json".into(), manifest), (path.clone(), text)]);
    let revision = fixture.session.revision();

    let report = fixture.session.execute(CHECK, &json!({"documents":documents})).unwrap();
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{report}");
    let source = json!({"kind":"document","path":path});
    assert_eq!(findings[0]["rule"], "pad.annular_ring.plated");
    assert_eq!((&findings[0]["severity"], &findings[1]["severity"]), (&json!("warning"), &json!("warning")));
    assert_eq!((&report["counts"], &report["blocks_publish"]), (&json!({"error":0,"warning":2,"info":0}), &json!(false)));
    assert_eq!(findings[0]["subject"], json!({"kind":"pad","footprint":footprint,"number":"4","source":source}));
    assert_eq!(findings[0]["measured"], json!({"value":40_000,"unit":"nm"}));
    assert_eq!(findings[0]["limit"], json!({"value":50_000,"unit":"nm","comparator":"min"}));
    assert_eq!(
        findings[0]["basis"],
        json!({"kind":"standard","doc":"IPC-2221A","edition":"2003","clause":"9.1.2","table":"9-2",
               "condition":"external layer, supported (plated) hole"})
    );
    assert_eq!(findings[1]["rule"], "pad.paste.area_ratio");
    assert_eq!(findings[1]["subject"]["number"], "5");
    assert_eq!(findings[1]["measured"], json!({"value":500,"unit":"per_mille"}));
    assert_eq!(findings[1]["limit"], json!({"value":660,"unit":"per_mille","comparator":"exclusive_min"}));
    assert_eq!(findings[1]["basis"]["doc"], "IPC-7525");
    assert_eq!(findings[1]["basis"]["clause"], "3.2.1.1");
    assert_eq!(fixture.session.revision(), revision, "the check records no step");

    let draft = check(&Capture::from_item(&item).unwrap());
    assert_eq!(measured(&draft, RuleId::PadAnnularRingPlated), [("4".into(), 40_000)]);
    assert_eq!(measured(&draft, RuleId::PadPasteAreaRatio), [("5".into(), 500)]);
    assert!(draft.findings().iter().all(|finding| matches!(&finding.subject, Subject::Pad { source: CaptureSource::Draft, .. })));
}

/// Last good and first bad values of each geometry rule, as one case table: a 0.050 mm plated
/// ring is clean and half a nanometre less is measured 49 999 nm; an oval ring is measured
/// across its shorter side. Paste equality fails for a square and a circle; one nanometre
/// larger passes even though the reported ratio would still floor to 660. Rounding the corners
/// of a just-below square makes it pass because it loses less wall than area. Through-hole
/// pads have no default paste aperture; an explicit format-9 paste shape on either side is measured.
#[test]
fn geometry_limits_are_exact_at_the_boundary() {
    let rounded = |pad: RectPad| RectPad { corner_radius_nm: 75_000, ..pad };
    let cases: [(RectPad, Option<(RuleId, i128)>); 10] = [
        (land("4", 3_000_000, (1_100_000, 1_100_000), PadShape::Circle, Some(1_000_000)), None),
        (land("5", 5_000_000, (1_099_999, 1_099_999), PadShape::Circle, Some(1_000_000)), Some((RuleId::PadAnnularRingPlated, 49_999))),
        (land("6", 7_000_000, (1_500_000, 1_099_999), PadShape::Oval, Some(1_000_000)), Some((RuleId::PadAnnularRingPlated, 49_999))),
        (land("7", 9_000_000, (330_000, 330_000), PadShape::Rectangle, None), Some((RuleId::PadPasteAreaRatio, 660))),
        (land("8", 10_000_000, (329_999, 329_999), PadShape::Rectangle, None), Some((RuleId::PadPasteAreaRatio, 659))),
        (rounded(land("9", 11_000_000, (329_999, 329_999), PadShape::RoundedRectangle, None)), None),
        (land("10", 12_000_000, (250_000, 2_000_000), PadShape::Oval, None), None),
        (land("11", 13_000_000, (330_001, 330_001), PadShape::Rectangle, None), None),
        (land("12", 14_000_000, (330_000, 330_000), PadShape::Circle, None), Some((RuleId::PadPasteAreaRatio, 660))),
        (land("13", 15_000_000, (330_001, 330_001), PadShape::Circle, None), None),
    ];
    let pads: Vec<RectPad> = cases.iter().map(|(pad, _)| pad.clone()).collect();
    let report = check(&Capture::from_item(&drawn(&pads, &[]).snapshot()).unwrap());
    let mut expected: Vec<(RuleId, String, i128)> =
        cases.iter().filter_map(|(pad, finding)| finding.map(|(rule, value)| (rule, pad.number.clone(), value))).collect();
    expected.sort();
    let flagged: Vec<(RuleId, String, i128)> = report
        .findings()
        .iter()
        .map(|finding| match &finding.subject {
            Subject::Pad { number, .. } => (finding.rule, number.clone(), finding.measured.value),
            other => panic!("unexpected subject {other:?}"),
        })
        .collect();
    assert_eq!(flagged, expected);
}

/// Analytic plated and non-plated annular-ring thresholds stay invariant under footprint
/// translation, distinguishing exact limit contact (`extra == 0`) from 1 nm under-ring.
#[test]
fn analytic_ring_limits_are_independent_of_translation() {
    let shape = PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 0, chamfered: [false; 4], offset_nm: 0 };
    for x_nm in [0, 4_000_000] {
        for extra in [0, 1] {
            let plated = land("4", x_nm, (1_100_000, 2_000_000), shape.clone(), Some(1_000_000 + extra));
            let surface = land("5", x_nm + 4_000_000, (1_100_000, 2_000_000), shape.clone(), None);
            let hole = npth(surface.center, 800_000 + extra);
            let item = drawn(&[plated, surface], &[hole]).snapshot();
            let report = check(&Capture::from_item(&item).unwrap());
            // Moving lands relative to the fixture's fixed graphics can change unrelated marker findings.
            let rings: Vec<_> = report
                .findings()
                .iter()
                .filter(|finding| matches!(finding.rule, RuleId::PadAnnularRingPlated | RuleId::HoleAnnularRingNonPlated))
                .map(|finding| (finding.rule, finding.measured.value))
                .collect();
            let expected = match extra {
                0 => vec![],
                _ => vec![(RuleId::PadAnnularRingPlated, 49_999), (RuleId::HoleAnnularRingNonPlated, 149_999)],
            };
            assert_eq!(rings, expected, "translation {x_nm} nm, extra diameter {extra} nm");
        }
    }
}

/// A surface land 1.2 mm across centred on a 1.0 mm non-plated hole leaves a 0.10 mm ring,
/// below the 0.15 mm unsupported-hole minimum. Off centre in a 2.0 x 1.4 mm land, the ring is
/// 0.20 mm and clean, but turning that land by 90 degrees brings its short side across the
/// offset and the ring falls to 0.10 mm. A hole outside every land has no ring.
#[test]
fn ring_around_a_non_plated_hole_follows_land_rotation() {
    let hole = |x_nm| npth(Point { x_nm, y_nm: 0 }, 1_000_000);
    let centred = land("4", 4_000_000, (1_200_000, 1_200_000), PadShape::Circle, None);
    let offset = land("5", 8_000_000, (2_000_000, 1_400_000), PadShape::Rectangle, None);
    let turned = RectPad { rotation: 90, ..land("6", 12_000_000, (2_000_000, 1_400_000), PadShape::Rectangle, None) };
    let holes = [hole(4_000_000), hole(8_100_000), hole(12_100_000), hole(20_000_000)];
    let item = drawn(&[centred, offset, turned], &holes).snapshot();
    let ids: Vec<u64> =
        item.objects.iter().filter(|(_, primitive)| matches!(primitive, Primitive::NonPlatedHole { .. })).map(|(id, _)| *id).collect();
    let &[first, _, third, _] = ids.as_slice() else { panic!("four holes: {ids:?}") };
    let report = check(&Capture::from_item(&item).unwrap());
    assert_eq!(measured(&report, RuleId::HoleAnnularRingNonPlated), [(first.to_string(), 100_000), (third.to_string(), 100_000)]);
    let finding = report.findings().iter().find(|finding| finding.rule == RuleId::HoleAnnularRingNonPlated).unwrap();
    assert_eq!(finding.limit, Limit { value: 150_000, unit: Unit::Nm, comparator: Comparator::Min });
    assert!(matches!(&finding.subject, Subject::Hole { number, .. } if number == "4"));
    assert_eq!(finding.occurrences.len(), 1, "the finding names the land around the hole");
    assert!(matches!(finding.basis, Basis::Standard { doc: "IPC-2221A", clause: "9.1.2", table: Some("9-2"), .. }));
    assert_eq!(report.findings().len(), 2, "no other rule fires: {:?}", report.findings());
}

/// A native odd-width rectangle has an integer-projected short side at -floor(width/2),
/// not at -width/2. An odd-diameter opening can thus be half a nanometre below the minimum.
#[test]
fn circular_openings_use_native_odd_rectangle_edges() {
    let plated = |diameter| land("4", 4_000_000, (1_100_001, 2_000_000), PadShape::Rectangle, Some(diameter));
    let surface = land("5", 8_000_000, (1_300_001, 2_000_000), PadShape::Rectangle, None);
    for (diameter, expected) in [(1_000_000, None), (1_000_001, Some((49_999, 149_999)))] {
        let hole = npth(surface.center, diameter);
        let item = drawn(&[plated(diameter), surface.clone()], &[hole]).snapshot();
        let report = check(&Capture::from_item(&item).unwrap());
        let results: Vec<_> = report
            .findings()
            .iter()
            .filter(|finding| matches!(finding.rule, RuleId::PadAnnularRingPlated | RuleId::HoleAnnularRingNonPlated))
            .map(|finding| (finding.rule, finding.measured.value))
            .collect();
        let expected: Vec<_> = expected
            .into_iter()
            .flat_map(|(plated, npth)| [(RuleId::PadAnnularRingPlated, plated), (RuleId::HoleAnnularRingNonPlated, npth)])
            .collect();
        assert_eq!(results, expected, "opening diameter {diameter}");
    }
}

/// A tangential one-nanometre move reduces the ring by less than a millionth of a nanometre.
/// Equality passes; the genuinely smaller ring still reports 149,999 nm.
#[test]
fn circular_non_plated_ring_detects_a_tangential_one_nanometre_move() {
    let pad = RectPad { rotation: 137, ..land("4", 4_000_000, (2_600_000, 2_600_000), PadShape::Circle, None) };
    for (y_nm, expected) in [(0, vec![]), (1, vec![149_999])] {
        let hole = npth(Point { x_nm: 4_650_000, y_nm }, 1_000_000);
        let item = drawn(std::slice::from_ref(&pad), &[hole]).snapshot();
        let report = check(&Capture::from_item(&item).unwrap());
        let rings: Vec<_> = measured(&report, RuleId::HoleAnnularRingNonPlated).into_iter().map(|(_, value)| value).collect();
        assert_eq!(rings, expected, "tangential offset {y_nm} nm");
    }
}

/// The ring stays inclusive both for an exact half turn and for a curved outline at an
/// oblique angle. Moving the hole just one nanometre towards the outline must still flag it.
#[test]
fn rotated_non_plated_ring_passes_at_the_minimum_but_not_below() {
    let rectangle = RectPad { rotation: 180, ..land("4", 4_000_000, (4_000_000, 1_400_000), PadShape::Rectangle, None) };
    let circle = RectPad { rotation: 137, ..land("5", 12_000_000, (2_300_000, 2_300_000), PadShape::Circle, None) };
    for (pad, exact, below) in [
        (rectangle, Point { x_nm: 4_900_000, y_nm: -50_000 }, Point { x_nm: 4_900_000, y_nm: -50_001 }),
        (circle, Point { x_nm: 12_300_000, y_nm: 400_000 }, Point { x_nm: 12_300_001, y_nm: 400_000 }),
    ] {
        for (center, expected) in [(exact, vec![]), (below, vec![149_999])] {
            let hole = npth(center, 1_000_000);
            let item = drawn(std::slice::from_ref(&pad), &[hole]).snapshot();
            let report = check(&Capture::from_item(&item).unwrap());
            let rings: Vec<_> = measured(&report, RuleId::HoleAnnularRingNonPlated).into_iter().map(|(_, value)| value).collect();
            assert_eq!(rings, expected, "rotation {} at {center:?}", pad.rotation);
        }
    }
}

/// Format 8 opposite-face copper overrides and format 9 per-layer copper and paste overrides
/// are checked on both external faces and resolved paste apertures.
#[test]
fn format_eight_and_nine_overrides_are_measured_by_geometry_rules() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::definition::{LAYER_PADSTACK_FORMAT, PADSTACK_FORMAT};

    let fixture = fixture();
    // Format 8: mounting face has 0.100 mm ring (passes), opposite face has 0.040 mm ring (fails).
    let mut v8: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    v8["format"] = json!(PADSTACK_FORMAT);
    let pad = v8["pads"][0].as_object_mut().ok_or("pad 0")?;
    pad.remove("corner_radius_nm");
    pad.insert("shape".into(), json!("circle"));
    pad.insert("width_nm".into(), json!(1_200_000));
    pad.insert("height_nm".into(), json!(1_200_000));
    pad.insert("copper".into(), json!("all_copper"));
    pad.insert("drill_nm".into(), json!(1_000_000));
    pad.insert("opposite_copper".into(), json!({"shape":"circle","width_nm":1_080_000,"height_nm":1_080_000,"rotation":0,"corner_radius_nm":0}));
    let v8_report = check(&Capture::from_documents(&edited(&fixture, |_| v8.to_string()), &Catalog::default())?);
    assert_eq!(measured(&v8_report, RuleId::PadAnnularRingPlated), [("1".into(), 40_000)]);

    // Format 9: offset mounting land shrinks one side of a 1.20 mm land around a 1.00 mm drill to
    // 0.040 mm; omitted mounting paste suppresses the paste rule on a 0.25 mm surface pad; explicit
    // small mounting_paste or opposite_paste triggers pad.paste.area_ratio.
    let mut v9: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    v9["format"] = json!(LAYER_PADSTACK_FORMAT);
    let pads = v9["pads"].as_array_mut().ok_or("pads")?;
    // Pad 1: through-hole with offset mounting copper (0.040 mm on -x side).
    let p0 = pads[0].as_object_mut().ok_or("pad 0")?;
    p0.remove("corner_radius_nm");
    p0.insert("shape".into(), json!("circle"));
    p0.insert("width_nm".into(), json!(1_200_000));
    p0.insert("height_nm".into(), json!(1_200_000));
    p0.insert("copper".into(), json!("all_copper"));
    p0.insert("drill_nm".into(), json!(1_000_000));
    p0.insert(
        "pad_stack".into(),
        json!({
            "copper": [{
                "layer": {"side": "mounting"},
                "feature": {"kind": "shape", "land": {
                    "geometry": {"width_nm": 1_200_000, "height_nm": 1_200_000, "rotation": 0, "shape": "circle"},
                    "offset": {"x_nm": 60_000, "y_nm": 0}
                }}
            }]
        }),
    );
    // Pad 2: 0.25 mm surface land with mounting_paste omitted -> no paste finding.
    let p1 = pads[1].as_object_mut().ok_or("pad 1")?;
    p1.insert("width_nm".into(), json!(250_000));
    p1.insert("height_nm".into(), json!(250_000));
    p1.insert("pad_stack".into(), json!({"mounting_paste": {"kind": "omitted"}}));
    // Pad 3: large surface land with small 0.25 mm opposite_paste override -> flagged at 500.
    let p2 = pads[2].as_object_mut().ok_or("pad 2")?;
    p2.insert(
        "pad_stack".into(),
        json!({
            "opposite_paste": {"kind": "shape", "land": {
                "geometry": {"width_nm": 250_000, "height_nm": 250_000, "rotation": 0, "shape": "rectangle"},
                "offset": {"x_nm": 0, "y_nm": 0}
            }}
        }),
    );
    let v9_report = check(&Capture::from_documents(&edited(&fixture, |_| v9.to_string()), &Catalog::default())?);
    assert_eq!(measured(&v9_report, RuleId::PadAnnularRingPlated), [("1".into(), 40_000)]);
    assert_eq!(measured(&v9_report, RuleId::PadPasteAreaRatio), [("3".into(), 500)]);

    // Format 9: omitted mounting copper on a through-hole pad still checks the inherited opposite face.
    let mut v9_omitted: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
    v9_omitted["format"] = json!(LAYER_PADSTACK_FORMAT);
    let p0 = v9_omitted["pads"][0].as_object_mut().ok_or("pad 0")?;
    p0.remove("corner_radius_nm");
    p0.insert("shape".into(), json!("circle"));
    p0.insert("width_nm".into(), json!(1_080_000));
    p0.insert("height_nm".into(), json!(1_080_000));
    p0.insert("copper".into(), json!("all_copper"));
    p0.insert("drill_nm".into(), json!(1_000_000));
    p0.insert("pad_stack".into(), json!({"copper": [{"layer": {"side": "mounting"}, "feature": {"kind": "omitted"}}]}));
    let omitted_report = check(&Capture::from_documents(&edited(&fixture, |_| v9_omitted.to_string()), &Catalog::default())?);
    assert_eq!(measured(&omitted_report, RuleId::PadAnnularRingPlated), [("1".into(), 40_000)]);
    Ok(())
}

/// A malformed land must not overflow during paste expansion or hide a different pad's warning.
#[test]
fn transported_invalid_paste_source_skips_only_that_land() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture();
    let mut rounded = land("1", 0, (400_000, 400_000), PadShape::RoundedRectangle, None);
    rounded.corner_radius_nm = i64::MAX;
    let polygon = land(
        "1",
        0,
        (400_000, 400_000),
        PadShape::Polygon {
            points: vec![
                Point { x_nm: -200_000, y_nm: -200_000 },
                Point { x_nm: 200_000, y_nm: -200_000 },
                Point { x_nm: 200_000, y_nm: 200_000 },
                Point { x_nm: -200_000, y_nm: 200_000 },
            ]
            .into(),
            stroke_nm: i64::MAX,
        },
        None,
    );
    for invalid in [rounded, polygon] {
        let mut def: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
        def["format"] = json!(crate::board::definition::USER_ARTWORK_FORMAT);
        def["pads"][0] = json!(invalid);
        def["pads"][0]["process"] = json!({"paste_margin_nm": 1});
        def["pads"][1] = json!(land("2", 1_000_000, (250_000, 250_000), PadShape::Rectangle, None));
        let docs = edited(&fixture, |_| def.to_string());
        let report = check(&Capture::from_documents(&docs, &Catalog::default())?);
        assert_eq!(measured(&report, RuleId::PadPasteAreaRatio), [("2".into(), 500)]);
    }
    Ok(())
}

/// Process paste margins/ratios (pad-level and footprint-inherited), windowed paste openings
/// (formats 15/21), and polygon/analytic lands are resolved and measured consistently.
#[test]
fn process_overrides_windowed_paste_and_extended_shapes_are_measured() -> Result<(), Box<dyn std::error::Error>> {
    use crate::board::definition::{USER_ARTWORK_FORMAT, WINDOWED_PASTE_FORMAT};

    let fixture = fixture();
    // Format 14/21 process paste margin & ratio: negative margin shrinks 0.40 mm to 0.25 mm (500),
    // closing margin suppresses paste, positive margin restores 0.25 mm to 0.40 mm (clean), and
    // footprint-level process is inherited by pads without per-pad overrides (changing digest).
    let mut digests = BTreeSet::new();
    let process_cases = [
        (None, json!({"paste_margin_nm": -75_000}), 400_000, vec![("1".to_owned(), 500)]),
        (None, json!({"paste_margin_nm": -125_000}), 250_000, vec![]),
        (None, json!({"paste_margin_nm": 75_000}), 250_000, vec![]),
        (Some(json!({"paste_margin_nm": -75_000})), json!(null), 400_000, vec![("1".to_owned(), 500)]),
    ];
    for (fp_proc, pad_proc, size_nm, expected) in process_cases {
        let mut def: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
        def["format"] = json!(USER_ARTWORK_FORMAT);
        if let Some(proc) = fp_proc {
            def["process"] = proc;
        }
        let p0 = def["pads"][0].as_object_mut().ok_or("pad 0")?;
        p0.remove("corner_radius_nm");
        p0.insert("shape".into(), json!("rectangle"));
        p0.insert("width_nm".into(), json!(size_nm));
        p0.insert("height_nm".into(), json!(size_nm));
        if !pad_proc.is_null() {
            p0.insert("process".into(), pad_proc);
        }
        let docs = edited(&fixture, |_| def.to_string());
        assert!(NativeSource::load(&docs).unwrap().problems().is_empty(), "{def}");
        let capture = Capture::from_documents(&docs, &Catalog::default())?;
        digests.insert(capture.digest().to_owned());
        let report = check(&capture);
        assert_eq!(measured(&report, RuleId::PadPasteAreaRatio), expected, "{def}");
    }
    assert_eq!(digests.len(), 4, "process paste settings change capture_digest");

    // Format 15/21 windowed paste openings: two separate windows on a 1.00 mm land, one 0.40 mm
    // (passes) and one 0.25 mm (area ratio 500); process paste margin does not resize windows.
    for format in [WINDOWED_PASTE_FORMAT, CURRENT_FORMAT] {
        let mut def: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path])?;
        def["format"] = json!(format);
        def["process"] = json!({"paste_margin_nm": 100_000});
        let p0 = def["pads"][0].as_object_mut().ok_or("pad 0")?;
        p0.insert("width_nm".into(), json!(1_200_000));
        p0.insert("height_nm".into(), json!(1_200_000));
        p0.insert(
            "pad_stack".into(),
            json!({
                "mounting_paste_openings": [
                    {
                        "geometry": {"width_nm": 400_000, "height_nm": 400_000, "rotation": 0, "shape": "rectangle"},
                        "offset": {"x_nm": -300_000, "y_nm": 0}
                    },
                    {
                        "geometry": {"width_nm": 250_000, "height_nm": 250_000, "rotation": 0, "shape": "rectangle"},
                        "offset": {"x_nm": 300_000, "y_nm": 0}
                    }
                ]
            }),
        );
        let docs = edited(&fixture, |_| def.to_string());
        assert!(NativeSource::load(&docs).unwrap().problems().is_empty(), "{format}");
        let report = check(&Capture::from_documents(&docs, &Catalog::default())?);
        assert_eq!(measured(&report, RuleId::PadPasteAreaRatio), [("1".into(), 500)], "{format}");
    }

    // Polygon (0.25 mm square polygon -> 500) and chamfered rectangle analytic pad (small vs large).
    let poly_pad = land(
        "4",
        4_000_000,
        (250_000, 250_000),
        PadShape::Polygon {
            points: vec![
                Point { x_nm: -125_000, y_nm: -125_000 },
                Point { x_nm: 125_000, y_nm: -125_000 },
                Point { x_nm: 125_000, y_nm: 125_000 },
                Point { x_nm: -125_000, y_nm: 125_000 },
            ]
            .into(),
            stroke_nm: 0,
        },
        None,
    );
    let chamfer_small = land(
        "5",
        6_000_000,
        (250_000, 250_000),
        PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 0, chamfered: [false; 4], offset_nm: 0 },
        None,
    );
    let chamfer_large = land(
        "6",
        8_000_000,
        (400_000, 400_000),
        PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 200_000, chamfered: [true, false, false, false], offset_nm: 0 },
        None,
    );
    let item = drawn(&[poly_pad, chamfer_small, chamfer_large], &[]).snapshot();
    let shape_report = check(&Capture::from_item(&item)?);
    assert_eq!(measured(&shape_report, RuleId::PadPasteAreaRatio), [("4".into(), 500), ("5".into(), 500)]);
    Ok(())
}

/// Non-plated hole capture stops at MAX_HOLES (128) in both transported documents and drafts.
#[test]
fn non_plated_hole_capture_enforces_max_holes() {
    let fixture = fixture();
    let with_holes = |count: usize| {
        edited(&fixture, |text| {
            let mut value: Value = serde_json::from_str(text).unwrap();
            value["format"] = json!(NPTH_FORMAT);
            value["non_plated_holes"] = Value::Array(
                (0..count).map(|i| json!({"center":{"x_nm": (i as i64) * 500_000,"y_nm": 5_000_000},"diameter_nm": 1_000_000})).collect(),
            );
            value.to_string()
        })
    };
    assert!(Capture::from_documents(&with_holes(MAX_HOLES), &Catalog::default()).is_ok());
    let transported_err = Capture::from_documents(&with_holes(MAX_HOLES + 1), &Catalog::default()).unwrap_err();
    assert!(matches!(transported_err, CheckError::Malformed { .. }), "got {transported_err:?}");

    let mut draft = (*footprint_editor().snapshot()).clone();
    for i in 0..=(MAX_HOLES as u64) {
        draft.objects.insert(10_000 + i, Primitive::NonPlatedHole { hole: npth(Point { x_nm: (i as i64) * 500_000, y_nm: 5_000_000 }, 1_000_000) });
    }
    let draft_err = Capture::from_item(&draft).unwrap_err();
    assert!(matches!(draft_err, CheckError::TooLarge { limit: MAX_HOLES, .. }), "got {draft_err:?}");
}

/// Geometry findings respect the report byte budget, list the report-order prefix, count the
/// rest in `omitted` and `totals`, and keep the serialized JSON within `MAX_REPORT_BYTES`.
#[test]
fn geometry_findings_truncate_cleanly_within_report_budget() {
    let manifest = publishing::new_library(LIBRARY, "Budget", "MIT OR Apache-2.0").unwrap();
    let mut documents = Documents::from([("library.json".into(), manifest)]);
    let pads: Vec<Value> = (0..100i64)
        .map(|i| {
            json!({
                "number": format!("{i:03}"),
                "center": {"x_nm": i * 500_000, "y_nm": 0},
                "width_nm": 250_000,
                "height_nm": 250_000,
                "rotation": 0,
                "shape": "rectangle",
                "copper": "component_side"
            })
        })
        .collect();
    let footprint = json!({
        "format": CURRENT_FORMAT,
        "library": LIBRARY,
        "id": "small-pads",
        "revision": 1,
        "name": "Small pads",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "small-pads", "locator": "small-pads"},
        "pads": pads,
        "graphics": []
    });
    documents.insert("footprints/small-pads.json".into(), footprint.to_string());
    let mut work = Budget::work(MAX_WORK);
    let mut output = Budget::report(16 * 1024);
    let capture = Capture::new_bounded(&documents, None, None, &Catalog::default(), &mut work, &mut output).unwrap();
    let report = check(&capture);
    assert!(report.truncated());
    assert_eq!(report.findings().len() + report.omitted(), 101);
    assert_eq!(report.totals()[&RuleId::PadPasteAreaRatio], 100);
    assert_eq!(report.totals()[&RuleId::FootprintCourtyardMissing], 1);
    assert_eq!(report.counts().warning, 101);
    assert!(!report.blocks_publish());
    assert!(serde_json::to_vec(&report).unwrap().len() <= 16 * 1024);
}

/// Done test: a footprint without a courtyard and with a silkscreen line across pad 1 is built
/// through ordinary editor transactions and published through the shared preparation command.
/// Checking it through the shared read-only command gives exactly two findings (`footprint.courtyard.missing`
/// and `pad.silkscreen.overlap`) with measured values, limits and standard clauses, leaves the
/// session revision and undo history untouched, and matches the draft check.
#[test]
fn missing_courtyard_and_silkscreen_on_pad_give_two_findings() {
    let mut session = Session::default();
    let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let over_pad_one = SilkPath { points: vec![Point { x_nm: -500_000, y_nm: -400_000 }, Point { x_nm: -500_000, y_nm: 400_000 }], closed: false };
    editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Silkscreen { path: over_pad_one } }).unwrap();
    let item = editor.snapshot();
    let manifest = publishing::new_library(LIBRARY, "Check workshop", &item.license).unwrap();
    let (footprint, path, text) = publish(&mut session, &item, &manifest, None);
    let documents = Documents::from([("library.json".into(), manifest), (path.clone(), text)]);
    let revision = session.revision();
    let editor_before = (editor.revision(), editor.can_undo(), editor.can_redo());

    let report = session.execute(CHECK, &json!({"documents":documents})).unwrap();
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{report}");
    let source = json!({"kind":"document","path":path});
    assert_eq!(findings[0]["rule"], "footprint.courtyard.missing");
    assert_eq!(findings[0]["subject"], json!({"kind":"footprint","footprint":footprint,"source":source}));
    assert_eq!(findings[0]["measured"], json!({"value":0,"unit":"count"}));
    assert_eq!(findings[0]["limit"], json!({"value":1,"unit":"count","comparator":"min"}));
    assert_eq!(findings[0]["basis"]["doc"], "IPC-7351");
    assert_eq!(findings[0]["basis"]["clause"], "3.1.5.4");
    assert_eq!(findings[1]["rule"], "pad.silkscreen.overlap");
    assert_eq!(findings[1]["subject"], json!({"kind":"pad","footprint":footprint,"number":"1","source":source}));
    assert_eq!(findings[1]["measured"], json!({"value":-325_000,"unit":"nm"}));
    assert_eq!(findings[1]["limit"], json!({"value":0,"unit":"nm","comparator":"min"}));
    assert_eq!(findings[1]["basis"]["doc"], "IPC-2221A");
    assert_eq!(findings[1]["basis"]["clause"], "4.6");
    assert_eq!(session.revision(), revision, "the check records no step");
    assert_eq!((editor.revision(), editor.can_undo(), editor.can_redo()), editor_before);

    let draft = check(&Capture::from_item(&item).unwrap());
    assert_eq!(rules(&draft), [RuleId::FootprintCourtyardMissing, RuleId::PadSilkscreenOverlap]);
    assert_eq!(draft.findings()[1].measured.value, -325_000);
}

/// Evaluate geometry from a real draft under the same aggregate budget as the command.
#[test]
fn courtyard_sweep_observes_work_budget_and_cancellation() {
    let capture = Capture::from_item(&footprint_editor().snapshot()).unwrap();
    let footprint = &capture.footprints()[0];
    let mut report = Budget::report(MAX_REPORT_BYTES);
    let mut listing = Listing::new(&mut report).unwrap();
    let mut work = Budget::work(3);
    assert!(matches!(courtyard_findings(footprint, &mut work, &mut listing), Err(CheckError::TooLarge { limit: 3, .. })));
    let cancelled = Arc::new(AtomicBool::new(true));
    let mut work = Budget::work(MAX_WORK).with_cancel(Some(cancelled));
    assert_eq!(courtyard_findings(footprint, &mut work, &mut listing), Err(CheckError::Cancelled));
    assert!(listing.finish().0.is_empty());
}

/// Courtyard enclosure is exact at the zero-protrusion boundary: touching the outermost land and
/// fabrication edge is clean (0 nm), one nanometre shy reports `-1 nm` with the protruding pad
/// occurrence, a fabrication outline extending beyond the courtyard reports with empty pad
/// occurrences, and rotated or artwork courtyards follow the same limit.
#[test]
fn courtyard_enclosure_is_exact_at_the_boundary() {
    let base_item = || crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    // Default two-pad footprint: pads span X in [-750_000, 750_000], Y in [-300_000, 300_000];
    // fabrication outline spans X in [-800_000, 800_000], Y in [-400_000, 400_000].
    let mut exact = base_item();
    let fit = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 1_600_000,
        height_nm: 800_000,
        rotation: 0,
    };
    exact.execute(exact.revision(), Action::Insert { primitive: Primitive::Outline { graphic: fit } }).unwrap();
    assert!(check(&Capture::from_item(&exact.snapshot()).unwrap()).is_clean());

    // Shrink by 2 nm in X so fabrication protrudes by 1 nm on each side (pads still enclosed).
    let mut fab_protrudes = base_item();
    let tight_fab = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 1_599_998,
        height_nm: 800_000,
        rotation: 0,
    };
    fab_protrudes.execute(fab_protrudes.revision(), Action::Insert { primitive: Primitive::Outline { graphic: tight_fab } }).unwrap();
    let report = check(&Capture::from_item(&fab_protrudes.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured, Quantity { value: -1, unit: Unit::Nm });
    assert!(report.findings()[0].occurrences.is_empty(), "only the fabrication outline protrudes");
    assert_eq!(report.findings()[0].fabrication, [FabricationRef::Graphic { index: 0 }]);

    // Shrink further so pad 2 protrudes outside a shifted courtyard while pad 1 stays inside.
    let mut pad_protrudes = base_item();
    let shifted = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: -200_000, y_nm: 0 },
        width_nm: 1_400_000,
        height_nm: 1_000_000,
        rotation: 0,
    };
    pad_protrudes.execute(pad_protrudes.revision(), Action::Insert { primitive: Primitive::Outline { graphic: shifted } }).unwrap();
    let report = check(&Capture::from_item(&pad_protrudes.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -300_000);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 2, ordinal: 1 }]);
    assert_eq!(report.findings()[0].fabrication, [FabricationRef::Graphic { index: 0 }]);

    let artwork = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Fabrication,
        graphic: Graphic {
            geometry: Geometry::Line { from: Point { x_nm: 900_000, y_nm: 0 }, to: Point { x_nm: 900_000, y_nm: 100_000 } },
            stroke_nm: 100_000,
            fill: Fill::None,
        },
    };
    pad_protrudes.execute(pad_protrudes.revision(), Action::Insert { primitive: Primitive::Artwork { artwork } }).unwrap();
    let report = check(&Capture::from_item(&pad_protrudes.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -400_000);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 2, ordinal: 1 }]);
    assert_eq!(report.findings()[0].fabrication, [FabricationRef::Graphic { index: 0 }, FabricationRef::Artwork { index: 0 }]);

    // A 90-degree rotated courtyard of 800_000 x 1_600_000 encloses the same 1_600_000 x 800_000 bounds cleanly.
    let mut rotated = base_item();
    let rot_cy = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 800_000,
        height_nm: 1_600_000,
        rotation: 90,
    };
    rotated.execute(rotated.revision(), Action::Insert { primitive: Primitive::Outline { graphic: rot_cy } }).unwrap();
    assert!(check(&Capture::from_item(&rotated.snapshot()).unwrap()).is_clean());

    // A circular artwork courtyard enclosing radius 1_000_000 nm is clean (corners are at hypot(800k, 400k) ≈ 894k).
    let mut circle_cy = base_item();
    let circle = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic {
            geometry: Geometry::Circle { center: Point { x_nm: 0, y_nm: 0 }, radius_nm: 1_000_000 },
            stroke_nm: 50_000,
            fill: Fill::None,
        },
    };
    circle_cy.execute(circle_cy.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: circle } }).unwrap();
    assert!(check(&Capture::from_item(&circle_cy.snapshot()).unwrap()).is_clean());
}

/// Silkscreen-to-pad clearance is exact at the ink edge: a `SilkPath` uses the 0.15 mm default
/// stroke (half-width 75 000 nm), so a centreline 75 000 nm outside a land is clean and 74 999 nm
/// is measured `-1 nm`. Silkscreen `Artwork` uses its own `stroke_nm`, and `GraphicRect` outlines
/// on silkscreen are checked the same way.
#[test]
fn silkscreen_pad_clearance_is_exact_at_the_boundary() {
    let with_courtyard = || {
        let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let cy = GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: 0, y_nm: 0 },
            width_nm: 4_000_000,
            height_nm: 2_000_000,
            rotation: 0,
        };
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Outline { graphic: cy } }).unwrap();
        editor
    };
    // Pad 1 left edge is at x = -750_000. Half default stroke is 75_000 -> x = -825_000 is clean.
    let mut clean = with_courtyard();
    let touch_ok = SilkPath { points: vec![Point { x_nm: -825_000, y_nm: -200_000 }, Point { x_nm: -825_000, y_nm: 200_000 }], closed: false };
    clean.execute(clean.revision(), Action::Insert { primitive: Primitive::Silkscreen { path: touch_ok } }).unwrap();
    assert!(check(&Capture::from_item(&clean.snapshot()).unwrap()).is_clean());

    let mut one_nm_in = with_courtyard();
    let touch_bad = SilkPath { points: vec![Point { x_nm: -824_999, y_nm: -200_000 }, Point { x_nm: -824_999, y_nm: 200_000 }], closed: false };
    one_nm_in.execute(one_nm_in.revision(), Action::Insert { primitive: Primitive::Silkscreen { path: touch_bad } }).unwrap();
    let report = check(&Capture::from_item(&one_nm_in.snapshot()).unwrap());
    assert_eq!(measured(&report, RuleId::PadSilkscreenOverlap), [("1".into(), -1)]);

    // Artwork silkscreen with stroke_nm = 200_000 (half-width 100_000): clean at -850_000, -1 nm at -849_999.
    let art_line = |x_nm| Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Silkscreen,
        graphic: Graphic {
            geometry: Geometry::Line { from: Point { x_nm, y_nm: -200_000 }, to: Point { x_nm, y_nm: 200_000 } },
            stroke_nm: 200_000,
            fill: Fill::None,
        },
    };
    let mut art_clean = with_courtyard();
    art_clean.execute(art_clean.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: art_line(-850_000) } }).unwrap();
    assert!(check(&Capture::from_item(&art_clean.snapshot()).unwrap()).is_clean());

    let mut art_bad = with_courtyard();
    art_bad.execute(art_bad.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: art_line(-849_999) } }).unwrap();
    let report = check(&Capture::from_item(&art_bad.snapshot()).unwrap());
    assert_eq!(measured(&report, RuleId::PadSilkscreenOverlap), [("1".into(), -1)]);

    // A silkscreen GraphicRect crossing pad 2 is also flagged.
    let mut rect_silk = with_courtyard();
    let silk_box = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Silkscreen,
        center: Point { x_nm: 500_000, y_nm: 0 },
        width_nm: 200_000,
        height_nm: 200_000,
        rotation: 0,
    };
    rect_silk.execute(rect_silk.revision(), Action::Insert { primitive: Primitive::Outline { graphic: silk_box } }).unwrap();
    let report = check(&Capture::from_item(&rect_silk.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
    assert!(matches!(&report.findings()[0].subject, Subject::Pad { number, .. } if number == "2"));
}

/// An odd-width rectangular pad (`1_000_001` nm wide, native X bounds `[-500_000, 500_001]`)
/// accepts exact courtyard and silkscreen contact on both edges (under inherited and explicit
/// full mask openings) and reports `-1 nm` on 1 nm protrusion or overlap.
#[test]
fn odd_rectangle_edges_distinguish_courtyard_and_silk_contact_from_one_nm_overlap() {
    use crate::board::padstack::PadStack;

    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    let mut pad = land("1", 0, (1_000_001, 800_000), PadShape::Rectangle, None);
    item.objects.insert(1, Primitive::Pad { pad: pad.clone() });
    let courtyard = |left, right| {
        let geometry = Geometry::Rectangle { min: Point { x_nm: left, y_nm: -600_000 }, max: Point { x_nm: right, y_nm: 600_000 } };
        let graphic = Graphic { geometry, stroke_nm: 10_000, fill: Fill::None };
        Primitive::Artwork { artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose: GraphicPurpose::Courtyard, graphic } }
    };
    let report = |item: &Item| check(&Capture::from_item(item).unwrap());
    for (fit, tight) in [((-500_000, 600_000), (-499_999, 600_000)), ((-600_000, 500_001), (-600_000, 500_000))] {
        item.objects.insert(2, courtyard(fit.0, fit.1));
        assert!(report(&item).is_clean());
        item.objects.insert(2, courtyard(tight.0, tight.1));
        let result = report(&item);
        assert_eq!(rules(&result), [RuleId::FootprintCourtyardEnclosure]);
        assert_eq!(result.findings()[0].measured, Quantity { value: -1, unit: Unit::Nm });
        assert_eq!(result.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    }

    item.objects.insert(2, courtyard(-600_000, 600_000));
    let opening = OffsetLand {
        offset: Point { x_nm: 0, y_nm: 0 },
        geometry: LandGeometry { width_nm: 1_400_000, height_nm: 1_200_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
    };
    for mask in [None, Some(LayerFeature::Shape { land: opening })] {
        pad.pad_stack = mask.map(|feature| Box::new(PadStack { mounting_mask: Some(feature), ..PadStack::default() }));
        item.objects.insert(1, Primitive::Pad { pad: pad.clone() });
        let mut at = |x_nm| {
            let path = SilkPath { points: vec![Point { x_nm, y_nm: -100_000 }, Point { x_nm, y_nm: 100_000 }], closed: false };
            item.objects.insert(3, Primitive::Silkscreen { path });
            report(&item)
        };
        for (contact, overlap) in [(-575_000, -574_999), (575_001, 575_000)] {
            assert!(at(contact).is_clean());
            let result = at(overlap);
            assert_eq!(rules(&result), [RuleId::PadSilkscreenOverlap]);
            assert_eq!(measured(&result, RuleId::PadSilkscreenOverlap), [("1".into(), -1)]);
        }
    }
}

/// Offset odd-height and non-cardinally rotated rectangular lands derive their polygon vertices
/// directly from the native placed `footprint_contour` corners.
#[test]
fn offset_rectangles_follow_native_odd_height_and_projected_corners() {
    let pad = land("1", 123_456, (800_000, 600_000), PadShape::Rectangle, None);
    for (height_nm, rotation) in [(600_001, 0), (600_001, 90), (600_000, 37)] {
        let mut raw = pad.mounting_land().unwrap();
        raw.offset = Point { x_nm: 41_000, y_nm: -23_456 };
        raw.geometry.height_nm = height_nm;
        raw.geometry.rotation = rotation;
        let contour = raw.geometry.footprint_contour(Point { x_nm: 164_456, y_nm: -23_456 }).unwrap();
        let expected: Vec<_> = contour.vertices().iter().map(|p| (p.x_nm as f64, p.y_nm as f64)).collect();
        let measured = MeasuredLand::from_offset(&pad, raw, &mut Budget::work(MAX_WORK)).unwrap().unwrap();
        let MeasuredLand::Polygon { vertices, radius_nm } = measured else { panic!("expected native rectangle corners") };
        assert_eq!(vertices, expected);
        assert_eq!(radius_nm, 0.);
    }
}

/// Odd-width and rotated rounded rectangles and ovals derive their measured core and radius
/// from the native `footprint_contour` so contact boundaries match native integer bounds while
/// even cardinal lands and circles keep their fast analytic path.
#[test]
fn odd_rounded_rectangle_and_oval_follow_native_contours_at_contact_boundary() {
    use crate::board::padstack::PadStack;

    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    let mut pad = land("1", 0, (1_000_001, 800_000), PadShape::RoundedRectangle, None);
    pad.corner_radius_nm = 100_000;
    item.objects.insert(1, Primitive::Pad { pad: pad.clone() });
    let courtyard = |left, right| {
        let geometry = Geometry::Rectangle { min: Point { x_nm: left, y_nm: -600_000 }, max: Point { x_nm: right, y_nm: 600_000 } };
        let graphic = Graphic { geometry, stroke_nm: 10_000, fill: Fill::None };
        Primitive::Artwork { artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose: GraphicPurpose::Courtyard, graphic } }
    };
    let report = |item: &Item| check(&Capture::from_item(item).unwrap());
    for (fit, tight) in [((-500_000, 600_000), (-499_999, 600_000)), ((-600_000, 500_001), (-600_000, 500_000))] {
        item.objects.insert(2, courtyard(fit.0, fit.1));
        assert!(report(&item).is_clean());
        item.objects.insert(2, courtyard(tight.0, tight.1));
        let result = report(&item);
        assert_eq!(rules(&result), [RuleId::FootprintCourtyardEnclosure]);
        assert_eq!(result.findings()[0].measured, Quantity { value: -1, unit: Unit::Nm });
        assert_eq!(result.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    }

    item.objects.insert(2, courtyard(-600_000, 600_000));
    let opening = OffsetLand {
        offset: Point { x_nm: 0, y_nm: 0 },
        geometry: LandGeometry { width_nm: 1_400_000, height_nm: 1_200_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
    };
    for mask in [None, Some(LayerFeature::Shape { land: opening })] {
        pad.pad_stack = mask.map(|feature| Box::new(PadStack { mounting_mask: Some(feature), ..PadStack::default() }));
        item.objects.insert(1, Primitive::Pad { pad: pad.clone() });
        let mut at = |x_nm| {
            let path = SilkPath { points: vec![Point { x_nm, y_nm: -100_000 }, Point { x_nm, y_nm: 100_000 }], closed: false };
            item.objects.insert(3, Primitive::Silkscreen { path });
            report(&item)
        };
        for (contact, overlap) in [(-575_000, -574_999), (575_001, 575_000)] {
            assert!(at(contact).is_clean());
            let result = at(overlap);
            assert_eq!(rules(&result), [RuleId::PadSilkscreenOverlap]);
            assert_eq!(measured(&result, RuleId::PadSilkscreenOverlap), [("1".into(), -1)]);
        }
    }

    // Even-width cardinal control keeps the symmetric fast path.
    let mut even_rr = land("1", 0, (1_000_000, 800_000), PadShape::RoundedRectangle, None);
    even_rr.corner_radius_nm = 100_000;
    let even_measured = MeasuredLand::from_offset(&even_rr, even_rr.mounting_land().unwrap(), &mut Budget::work(MAX_WORK)).unwrap().unwrap();
    assert!(matches!(even_measured, MeasuredLand::RoundedRect { width_nm: 1_000_000, height_nm: 800_000, radius_nm, .. } if radius_nm == 100_000.));

    // Odd-width oval native core rounds to [-100_001, 100_001] with radius 400_000 -> X bounds [-500_001, 500_001].
    let mut oval_item = Item::new(Kind::Footprint).unwrap();
    oval_item.objects.clear();
    let oval_pad = land("1", 0, (1_000_001, 800_000), PadShape::Oval, None);
    let oval_raw = oval_pad.mounting_land().unwrap();
    let oval_contour = oval_raw.geometry.footprint_contour(Point { x_nm: 0, y_nm: 0 }).unwrap();
    let oval_measured = MeasuredLand::from_offset(&oval_pad, oval_raw, &mut Budget::work(MAX_WORK)).unwrap().unwrap();
    let MeasuredLand::Polygon { vertices, radius_nm } = oval_measured else { panic!("expected native oval contour") };
    let expected_oval: Vec<_> = oval_contour.vertices().iter().map(|p| (p.x_nm as f64, p.y_nm as f64)).collect();
    assert_eq!(vertices, expected_oval);
    assert_eq!(radius_nm, oval_contour.radius);
    oval_item.objects.insert(1, Primitive::Pad { pad: oval_pad });
    oval_item.objects.insert(2, courtyard(-500_001, 600_000));
    assert!(report(&oval_item).is_clean());
    oval_item.objects.insert(2, courtyard(-500_000, 600_000));
    let oval_result = report(&oval_item);
    assert_eq!(rules(&oval_result), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(oval_result.findings()[0].measured, Quantity { value: -1, unit: Unit::Nm });

    // Rotated rounded rectangles and ovals follow native contour projection; odd rotated circles stay exact.
    for (shape, radius) in [(PadShape::RoundedRectangle, 100_000), (PadShape::Oval, 0)] {
        let mut rotated = land("1", 50_000, (800_000, 600_000), shape, None);
        rotated.corner_radius_nm = radius;
        rotated.rotation = 37;
        let raw = rotated.mounting_land().unwrap();
        let contour = raw.geometry.footprint_contour(rotated.center).unwrap();
        let expected: Vec<_> = contour.vertices().iter().map(|p| (p.x_nm as f64, p.y_nm as f64)).collect();
        let measured = MeasuredLand::from_offset(&rotated, raw, &mut Budget::work(MAX_WORK)).unwrap().unwrap();
        let MeasuredLand::Polygon { vertices, radius_nm } = measured else { panic!("expected native rotated contour") };
        assert_eq!(vertices, expected);
        assert_eq!(radius_nm, contour.radius);
    }

    let mut odd_circle = land("1", 0, (1_000_001, 1_000_001), PadShape::Circle, None);
    odd_circle.rotation = 37;
    let circle_measured = MeasuredLand::from_offset(&odd_circle, odd_circle.mounting_land().unwrap(), &mut Budget::work(MAX_WORK)).unwrap().unwrap();
    assert!(matches!(
        circle_measured,
        MeasuredLand::RoundedRect { width_nm: 1_000_001, height_nm: 1_000_001, radius_nm, .. } if radius_nm == 500_000.5
    ));
}

/// Silkscreen overlap checks clip mounting copper against inherited mask erosion, per-pad
/// overrides, omitted openings, and partial explicit mask openings.
#[test]
fn silkscreen_checks_only_copper_exposed_by_the_mounting_mask() {
    use crate::board::padstack::PadStack;

    let margin = |value| Process { mask_margin_nm: Some(value), ..Process::default() };
    let overlaps = |x_nm, pad_margin: Option<i32>, mask| {
        let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let path = SilkPath { points: vec![Point { x_nm, y_nm: -100_000 }, Point { x_nm, y_nm: 100_000 }], closed: false };
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Silkscreen { path } }).unwrap();
        let mut item = (*editor.snapshot()).clone();
        item.process = Some(margin(-500_000));
        let Some(Primitive::Pad { pad }) = item.objects.get_mut(&1) else { panic!("pad expected") };
        pad.center = Point { x_nm: -1_000_000, y_nm: 0 };
        pad.width_nm = 1_000_000;
        pad.height_nm = 1_000_000;
        pad.shape = PadShape::Rectangle;
        pad.corner_radius_nm = 0;
        pad.process = pad_margin.map(margin);
        if let Some(feature) = mask {
            pad.pad_stack = Some(Box::new(PadStack { mounting_mask: Some(feature), ..PadStack::default() }));
        }
        measured(&check(&Capture::from_item(&item).unwrap()), RuleId::PadSilkscreenOverlap).len()
    };
    // Inherited closure, per-pad erosion, and a zero override restoring the whole land.
    assert_eq!(overlaps(-1_000_000, None, None), 0);
    assert_eq!(overlaps(-1_000_000, Some(-250_000), None), 1);
    assert_eq!(overlaps(-1_400_000, Some(-250_000), None), 0);
    assert_eq!(overlaps(-1_400_000, Some(0), None), 1);
    assert_eq!(overlaps(-1_000_000, Some(0), Some(LayerFeature::Omitted)), 0);

    // The explicit opening spans [-0.9, -0.3] mm; copper ends at -0.5 mm.
    let opening = || {
        Some(LayerFeature::Shape {
            land: OffsetLand {
                offset: Point { x_nm: 400_000, y_nm: 0 },
                geometry: LandGeometry { width_nm: 600_000, height_nm: 400_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
            },
        })
    };
    assert_eq!(overlaps(-1_200_000, None, opening()), 0);
    assert_eq!(overlaps(-700_000, None, opening()), 1);
    assert_eq!(overlaps(-400_000, None, opening()), 0);
}

/// Multi-pad footprints (3 or more pads with pin 1) require either a distinct pin-1 land shape
/// or an unambiguous local orientation mark near pin 1. Symmetric bars on opposite pads do not
/// identify pin 1, while a single local tick, artwork dot or distinct pad-1 shape clears the rule.
#[test]
fn pin_one_marker_requires_distinct_land_or_unambiguous_mark_on_multi_pad_footprints() {
    let unmarked_three_pad = || {
        let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let Primitive::Pad { mut pad } = editor.snapshot().objects[&1].clone() else { panic!("pad expected") };
        pad.number = "3".into();
        pad.center = Point { x_nm: 0, y_nm: 1_200_000 };
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
        let cy = GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: 0, y_nm: 500_000 },
            width_nm: 3_000_000,
            height_nm: 3_000_000,
            rotation: 0,
        };
        editor.execute(editor.revision(), Action::Insert { primitive: Primitive::Outline { graphic: cy } }).unwrap();
        editor
    };

    // Unmarked 3-pad footprint is flagged with IPC-2221A 10.2.4.
    let unmarked = unmarked_three_pad();
    let report = check(&Capture::from_item(&unmarked.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintPin1Missing]);
    assert_eq!(report.findings()[0].measured, Quantity { value: 0, unit: Unit::Count });
    assert_eq!(report.findings()[0].limit, Limit { value: 1, unit: Unit::Count, comparator: Comparator::Min });
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    assert!(matches!(report.findings()[0].basis, Basis::Standard { doc: "IPC-2221A", clause: "10.2.4", .. }));

    // Symmetric left and right silkscreen bars near pad 1 and pad 2 remain ambiguous.
    let mut symmetric = unmarked_three_pad();
    let left_bar = SilkPath { points: vec![Point { x_nm: -1_100_000, y_nm: -200_000 }, Point { x_nm: -1_100_000, y_nm: 200_000 }], closed: false };
    let right_bar = SilkPath { points: vec![Point { x_nm: 1_100_000, y_nm: -200_000 }, Point { x_nm: 1_100_000, y_nm: 200_000 }], closed: false };
    symmetric.execute(symmetric.revision(), Action::Insert { primitive: Primitive::Silkscreen { path: left_bar } }).unwrap();
    symmetric.execute(symmetric.revision(), Action::Insert { primitive: Primitive::Silkscreen { path: right_bar } }).unwrap();
    assert_eq!(rules(&check(&Capture::from_item(&symmetric.snapshot()).unwrap())), [RuleId::FootprintPin1Missing]);

    let duplicate = SilkPath { points: vec![Point { x_nm: -1_100_000, y_nm: 200_000 }, Point { x_nm: -1_100_000, y_nm: -200_000 }], closed: false };
    symmetric.execute(symmetric.revision(), Action::Insert { primitive: Primitive::Silkscreen { path: duplicate } }).unwrap();
    for (start, end) in [(-200_000, 0), (0, 200_000)] {
        let partial = SilkPath { points: vec![Point { x_nm: -1_100_000, y_nm: start }, Point { x_nm: -1_100_000, y_nm: end }], closed: false };
        symmetric.execute(symmetric.revision(), Action::Insert { primitive: Primitive::Silkscreen { path: partial } }).unwrap();
    }
    assert_eq!(rules(&check(&Capture::from_item(&symmetric.snapshot()).unwrap())), [RuleId::FootprintPin1Missing]);

    // A diagonal tick has the same vote when split into reversed contiguous paths.
    for split in [false, true] {
        let mut ticks = unmarked_three_pad();
        let mut tick = |x0, y0, x1, y1| {
            let path = SilkPath { points: vec![Point { x_nm: x0, y_nm: y0 }, Point { x_nm: x1, y_nm: y1 }], closed: false };
            ticks.execute(ticks.revision(), Action::Insert { primitive: Primitive::Silkscreen { path } }).unwrap();
        };
        tick(1_100_000, -200_000, 1_300_000, 200_000);
        if split {
            tick(-1_100_000, -200_000, -1_200_000, 0);
            tick(-1_300_000, 200_000, -1_200_000, 0);
        } else {
            tick(-1_100_000, -200_000, -1_300_000, 200_000);
        }
        assert_eq!(rules(&check(&Capture::from_item(&ticks.snapshot()).unwrap())), [RuleId::FootprintPin1Missing]);
    }

    // Adding a silkscreen artwork dot near pad 1 breaks the symmetry and clears the finding.
    let dot = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Silkscreen,
        graphic: Graphic {
            geometry: Geometry::Circle { center: Point { x_nm: -1_050_000, y_nm: -550_000 }, radius_nm: 100_000 },
            stroke_nm: 100_000,
            fill: Fill::None,
        },
    };
    symmetric.execute(symmetric.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: dot } }).unwrap();
    assert!(check(&Capture::from_item(&symmetric.snapshot()).unwrap()).is_clean());

    // A distinct pad-1 shape (Rectangle vs RoundedRectangle on pads 2 and 3) also satisfies pin 1.
    let mut distinct_land = unmarked_three_pad();
    let Primitive::Pad { mut pad } = distinct_land.snapshot().objects[&1].clone() else { panic!("pad expected") };
    pad.shape = PadShape::Rectangle;
    pad.corner_radius_nm = 0;
    distinct_land.execute(distinct_land.revision(), Action::Replace { object: 1, primitive: Primitive::Pad { pad } }).unwrap();
    assert!(check(&Capture::from_item(&distinct_land.snapshot()).unwrap()).is_clean());

    // Only the resolved mounting face can provide evidence of a distinct land.
    use crate::board::padstack::{CopperOverride, CopperSelector, PadStack};
    let overridden = |item: &Item, feature| {
        let mut item = item.clone();
        let Some(Primitive::Pad { pad }) = item.objects.get_mut(&1) else { panic!("pad expected") };
        pad.pad_stack = Some(Box::new(PadStack { copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature }], ..PadStack::default() }));
        rules(&check(&Capture::from_item(&item).unwrap())).contains(&RuleId::FootprintPin1Missing)
    };
    let mounting = |item: &Item| {
        let Primitive::Pad { pad } = &item.objects[&1] else { panic!("pad expected") };
        LayerFeature::Shape { land: pad.mounting_land().unwrap() }
    };
    assert!(overridden(&distinct_land.snapshot(), mounting(&unmarked.snapshot())));
    assert!(!overridden(&unmarked.snapshot(), mounting(&distinct_land.snapshot())));
    assert!(overridden(&distinct_land.snapshot(), LayerFeature::Omitted));
}

/// Pin-1 distinct-land checks compare normalized visible shapes (so a fully rounded square or
/// square oval does not falsely count as distinct from circles), and candidate marks must lie
/// within the nearest pad's locality bound to cast a pin-1 vote.
#[test]
fn pin_one_normalizes_equivalent_land_shapes_and_bounds_distant_marks() {
    let three_pads = |pin1_shape: PadShape, pin1_radius: i64, size: (i64, i64), other_shape: PadShape| {
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.objects.clear();
        for (id, num, x_nm, y_nm, shape, radius) in
            [(1, "1", -1_000_000, 0, pin1_shape, pin1_radius), (2, "2", 1_000_000, 0, other_shape.clone(), 0), (3, "3", 0, 1_500_000, other_shape, 0)]
        {
            let mut pad = land(num, x_nm, size, shape, None);
            pad.center.y_nm = y_nm;
            pad.corner_radius_nm = radius;
            item.objects.insert(id, Primitive::Pad { pad });
        }
        let cy = GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: 0, y_nm: 500_000 },
            width_nm: 4_000_000,
            height_nm: 4_000_000,
            rotation: 0,
        };
        item.objects.insert(4, Primitive::Outline { graphic: cy });
        item
    };

    // Visually circular pin 1 (fully rounded square or square oval) matches circular pads 2 and 3.
    let fully_rounded_square = three_pads(PadShape::RoundedRectangle, 500_000, (1_000_000, 1_000_000), PadShape::Circle);
    assert_eq!(rules(&check(&Capture::from_item(&fully_rounded_square).unwrap())), [RuleId::FootprintPin1Missing]);

    let square_oval = three_pads(PadShape::Oval, 0, (1_000_000, 1_000_000), PadShape::Circle);
    assert_eq!(rules(&check(&Capture::from_item(&square_oval).unwrap())), [RuleId::FootprintPin1Missing]);

    // Fully rounded non-square rectangle matches an oval of the same dimensions.
    let rounded_as_oval = three_pads(PadShape::RoundedRectangle, 300_000, (1_200_000, 600_000), PadShape::Oval);
    assert_eq!(rules(&check(&Capture::from_item(&rounded_as_oval).unwrap())), [RuleId::FootprintPin1Missing]);

    // True rectangle-vs-circle distinction still satisfies pin 1.
    let rect_vs_circle = three_pads(PadShape::Rectangle, 0, (1_000_000, 1_000_000), PadShape::Circle);
    assert!(check(&Capture::from_item(&rect_vs_circle).unwrap()).is_clean());

    // Distant silkscreen or fabrication marks cannot vote for pin 1 even when pin 1 is nearest.
    let base_distant = || {
        let mut item = three_pads(PadShape::Circle, 0, (600_000, 600_000), PadShape::Circle);
        let wide_cy = GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: -5_000_000, y_nm: 500_000 },
            width_nm: 16_000_000,
            height_nm: 6_000_000,
            rotation: 0,
        };
        item.objects.insert(4, Primitive::Outline { graphic: wide_cy });
        item
    };
    let mut far_silk = base_distant();
    let far_bar = SilkPath { points: vec![Point { x_nm: -10_000_000, y_nm: -200_000 }, Point { x_nm: -10_000_000, y_nm: 200_000 }], closed: false };
    far_silk.objects.insert(5, Primitive::Silkscreen { path: far_bar });
    assert_eq!(rules(&check(&Capture::from_item(&far_silk).unwrap())), [RuleId::FootprintPin1Missing]);

    let mut far_fab = base_distant();
    far_fab.objects.insert(
        5,
        Primitive::Artwork {
            artwork: Artwork {
                height_min_nm: None,
                height_max_nm: None,
                purpose: GraphicPurpose::Fabrication,
                graphic: Graphic {
                    geometry: Geometry::Line { from: Point { x_nm: -10_000_000, y_nm: -200_000 }, to: Point { x_nm: -10_000_000, y_nm: 200_000 } },
                    stroke_nm: 100_000,
                    fill: Fill::None,
                },
            },
        },
    );
    assert_eq!(rules(&check(&Capture::from_item(&far_fab).unwrap())), [RuleId::FootprintPin1Missing]);

    // Bringing the same mark adjacent to pin 1 clears the finding.
    let mut near_silk = base_distant();
    let near_bar = SilkPath { points: vec![Point { x_nm: -1_700_000, y_nm: -200_000 }, Point { x_nm: -1_700_000, y_nm: 200_000 }], closed: false };
    near_silk.objects.insert(5, Primitive::Silkscreen { path: near_bar });
    assert!(check(&Capture::from_item(&near_silk).unwrap()).is_clean());
}

/// Fabrication segments outside a non-convex courtyard (whether a union of overlapping rectangles
/// or a single concave polygon) report the true worst protrusion where the maximizing shape or
/// edge changes, rather than sampling only the sub-interval midpoint.
#[test]
fn non_convex_courtyard_fabrication_segment_reports_true_minimum_margin() {
    let pt = |x_mm: i64, y_mm: i64| Point { x_nm: x_mm * 1_000_000, y_nm: y_mm * 1_000_000 };
    let fab_line = || Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Fabrication,
        graphic: Graphic { geometry: Geometry::Polyline { points: vec![pt(0, -1), pt(2, 0)], closed: false }, stroke_nm: 100_000, fill: Fill::None },
    };

    // 1. Overlapping rectangles A=[-2,0]x[-2,2] mm and B=[-0.5,2]x[0,2] mm; worst margin is -2/3 mm at t=1/3.
    let mut union_item = Item::new(Kind::Footprint).unwrap();
    union_item.objects.clear();
    let pad = land("1", -1_000_000, (400_000, 400_000), PadShape::Rectangle, None);
    union_item.objects.insert(1, Primitive::Pad { pad });
    let rect_a = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic { geometry: Geometry::Rectangle { min: pt(-2, -2), max: pt(0, 2) }, stroke_nm: 10_000, fill: Fill::None },
    };
    let rect_b = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic {
            geometry: Geometry::Rectangle { min: Point { x_nm: -500_000, y_nm: 0 }, max: pt(2, 2) },
            stroke_nm: 10_000,
            fill: Fill::None,
        },
    };
    union_item.objects.insert(2, Primitive::Artwork { artwork: rect_a });
    union_item.objects.insert(3, Primitive::Artwork { artwork: rect_b });
    union_item.objects.insert(4, Primitive::Artwork { artwork: fab_line() });
    let report = check(&Capture::from_item(&union_item).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured, Quantity { value: -666_667, unit: Unit::Nm });
    assert_eq!(report.findings()[0].fabrication, [FabricationRef::Artwork { index: 2 }]);

    // 2. Single non-convex L-shaped polygon courtyard with the same notch and fabrication segment.
    let mut poly_item = Item::new(Kind::Footprint).unwrap();
    poly_item.objects.clear();
    let pad = land("1", -1_000_000, (400_000, 400_000), PadShape::Rectangle, None);
    poly_item.objects.insert(1, Primitive::Pad { pad });
    let l_poly = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic {
            geometry: Geometry::Polyline { points: vec![pt(-2, -2), pt(0, -2), pt(0, 0), pt(2, 0), pt(2, 2), pt(-2, 2)], closed: true },
            stroke_nm: 10_000,
            fill: Fill::None,
        },
    };
    poly_item.objects.insert(2, Primitive::Artwork { artwork: l_poly });
    poly_item.objects.insert(3, Primitive::Artwork { artwork: fab_line() });
    let poly_report = check(&Capture::from_item(&poly_item).unwrap());
    assert_eq!(rules(&poly_report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(poly_report.findings()[0].measured, Quantity { value: -666_667, unit: Unit::Nm });
    assert_eq!(poly_report.findings()[0].fabrication, [FabricationRef::Artwork { index: 1 }]);
}

/// A fixed 64 splits sample only integer millimetres here, missing every half-pitch minimum.
#[test]
fn courtyard_refines_many_circle_handoffs_or_returns_a_budget_error() {
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    let mut pad = land("1", 0, (400_000, 400_000), PadShape::Circle, None);
    pad.center.y_nm = 1_000_000;
    item.objects.insert(1, Primitive::Pad { pad });
    let mut terms = Vec::new();
    for i in 0..=128 {
        let center = Point { x_nm: i as i64 * 1_000_000, y_nm: 1_000_000 };
        let artwork = Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            graphic: Graphic { geometry: Geometry::Circle { center, radius_nm: 250_000 }, stroke_nm: 10_000, fill: Fill::None },
        };
        item.objects.insert(i + 2, Primitive::Artwork { artwork });
        terms.push(OutsideMarginTerm::Circle { center: (center.x_nm as f64, center.y_nm as f64), radius: 250_000. });
    }
    let points = vec![Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 128_000_000, y_nm: 0 }];
    let artwork = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Fabrication,
        graphic: Graphic { geometry: Geometry::Polyline { points, closed: false }, stroke_nm: 100_000, fill: Fill::None },
    };
    item.objects.insert(131, Primitive::Artwork { artwork });
    let report = check(&Capture::from_item(&item).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured, Quantity { value: -868_034, unit: Unit::Nm });
    assert_eq!(report.findings()[0].fabrication, [FabricationRef::Artwork { index: 129 }]);

    let at = |t| (128_000_000. * t, 0.);
    let refine = |work: &mut Budget| min_outside_margin_on_piece(&terms, at, 0., 1., -750_000., work);
    assert!(matches!(refine(&mut Budget::work(12_000)), Err(CheckError::TooLarge { limit: 12_000, .. })));
    let mut work = Budget::work(MAX_WORK).with_cancel(Some(Arc::new(AtomicBool::new(true))));
    assert_eq!(refine(&mut work), Err(CheckError::Cancelled));
}

#[test]
fn curved_artwork_keeps_between_vertex_protrusions_and_silk_overlap() {
    let center = Point { x_nm: 0, y_nm: 0 };
    let circle = Geometry::Circle { center, radius_nm: 1_000_000 };
    let arc = |start_degrees, sweep_degrees| Geometry::Arc { center, radius_nm: 1_000_000, start_degrees, sweep_degrees };
    let artwork = |purpose, geometry| Primitive::Artwork {
        artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose, graphic: Graphic { geometry, stroke_nm: 100_000, fill: Fill::None } },
    };
    let courtyard = |half: i64| Primitive::Outline {
        graphic: GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center,
            width_nm: 2 * half,
            height_nm: 4_000_000,
            rotation: 2,
        },
    };
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    // This small land would independently trigger the stencil area-ratio rule.
    let mut pad = land("1", 0, (200_000, 200_000), PadShape::Circle, None);
    pad.pad_stack = Some(Box::new(crate::board::padstack::PadStack { mounting_paste: Some(LayerFeature::Omitted), ..Default::default() }));
    item.objects.insert(1, Primitive::Pad { pad: pad.clone() });
    let inner_courtyard = Primitive::Outline {
        graphic: GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center,
            width_nm: 1_000_000,
            height_nm: 1_000_000,
            rotation: 0,
        },
    };
    for with_inner in [false, true] {
        if with_inner {
            item.objects.insert(4, inner_courtyard.clone());
        } else {
            item.objects.remove(&4);
        }
        for geometry in [circle.clone(), arc(0, 240), arc(240, -240)] {
            item.objects.insert(3, artwork(GraphicPurpose::Fabrication, geometry));
            for (half, expected) in [(999_700, -300), (999_999, -1)] {
                item.objects.insert(2, courtyard(half));
                let report = check(&Capture::from_item(&item).unwrap());
                assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
                assert_eq!(report.findings()[0].measured.value, expected);
                assert_eq!(report.findings()[0].fabrication, [FabricationRef::Artwork { index: 0 }]);
            }
            item.objects.insert(2, courtyard(1_000_000));
            assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
        }
    }
    item.objects.remove(&4);
    item.objects.insert(2, courtyard(2_000_000));
    pad.center = Point { x_nm: 1_149_284, y_nm: 37_624 };
    item.objects.insert(1, Primitive::Pad { pad });
    for geometry in [circle, arc(0, 240), arc(240, -240)] {
        item.objects.insert(3, artwork(GraphicPurpose::Silkscreen, geometry));
        let report = check(&Capture::from_item(&item).unwrap());
        assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
        assert_eq!(report.findings()[0].measured.value, -101);
    }
    item.objects.insert(3, artwork(GraphicPurpose::Silkscreen, arc(90, 180)));
    assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
}

#[test]
fn cardinal_arc_endpoints_keep_exact_contact_and_one_nm_overlap() {
    let center = Point { x_nm: 0, y_nm: 0 };
    let artwork = |purpose, start_degrees, sweep_degrees| Primitive::Artwork {
        artwork: Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose,
            graphic: Graphic {
                geometry: Geometry::Arc { center, radius_nm: 1_000_000, start_degrees, sweep_degrees },
                stroke_nm: 100_000,
                fill: Fill::None,
            },
        },
    };
    let rect_courtyard = |cx, width_nm, height_nm| Primitive::Outline {
        graphic: GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: cx, y_nm: 0 },
            width_nm,
            height_nm,
            rotation: 0,
        },
    };
    let poly_courtyard = |left| Primitive::Artwork {
        artwork: Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            graphic: Graphic {
                geometry: Geometry::Polyline {
                    points: vec![
                        Point { x_nm: left, y_nm: -2_000_000 },
                        Point { x_nm: 2_000_000, y_nm: -2_000_000 },
                        Point { x_nm: 2_000_000, y_nm: 2_000_000 },
                        Point { x_nm: left, y_nm: 2_000_000 },
                    ],
                    closed: true,
                },
                stroke_nm: 10_000,
                fill: Fill::None,
            },
        },
    };
    let arcs = [(270, 90), (-90, 90), (0, -90), (360, -90)];

    // Fabrication arc touching a courtyard face at its 270-degree endpoint (0, -1_000_000).
    let mut fab_item = Item::new(Kind::Footprint).unwrap();
    fab_item.objects.clear();
    let fab_pad = land("1", 1_000_000, (400_000, 400_000), PadShape::Rectangle, None);
    fab_item.objects.insert(1, Primitive::Pad { pad: fab_pad });
    for (start_degrees, sweep_degrees) in arcs {
        fab_item.objects.insert(3, artwork(GraphicPurpose::Fabrication, start_degrees, sweep_degrees));
        let courtyards = [
            (rect_courtyard(1_000_000, 2_000_000, 4_000_000), rect_courtyard(1_000_001, 2_000_000, 4_000_000)),
            (poly_courtyard(0), poly_courtyard(1)),
        ];
        for (clean, overlap) in courtyards {
            fab_item.objects.insert(2, clean);
            assert!(check(&Capture::from_item(&fab_item).unwrap()).is_clean());
            fab_item.objects.insert(2, overlap);
            let report = check(&Capture::from_item(&fab_item).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
            assert_eq!(report.findings()[0].measured.value, -1);
        }
    }

    // Silkscreen arc touching an exposed square land at its 270-degree endpoint (0, -1_000_000).
    let mut silk_item = Item::new(Kind::Footprint).unwrap();
    silk_item.objects.clear();
    silk_item.objects.insert(2, rect_courtyard(0, 4_000_000, 4_000_000));
    let mut silk_pad = land("1", -150_000, (200_000, 200_000), PadShape::Rectangle, None);
    silk_pad.pad_stack = Some(Box::new(crate::board::padstack::PadStack { mounting_paste: Some(LayerFeature::Omitted), ..Default::default() }));
    for (start_degrees, sweep_degrees) in arcs {
        silk_item.objects.insert(3, artwork(GraphicPurpose::Silkscreen, start_degrees, sweep_degrees));
        silk_pad.center = Point { x_nm: -150_000, y_nm: -1_000_000 };
        silk_item.objects.insert(1, Primitive::Pad { pad: silk_pad.clone() });
        assert!(check(&Capture::from_item(&silk_item).unwrap()).is_clean());
        silk_pad.center = Point { x_nm: -149_999, y_nm: -1_000_000 };
        silk_item.objects.insert(1, Primitive::Pad { pad: silk_pad.clone() });
        let report = check(&Capture::from_item(&silk_item).unwrap());
        assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
        assert_eq!(report.findings()[0].measured.value, -1);
    }
}

#[test]
fn half_radius_arc_endpoints_keep_exact_contact_and_one_nm_overlap() {
    let center = Point { x_nm: 0, y_nm: 0 };
    let artwork = |purpose, start_degrees, sweep_degrees| Primitive::Artwork {
        artwork: Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose,
            graphic: Graphic {
                geometry: Geometry::Arc { center, radius_nm: 1_000_000, start_degrees, sweep_degrees },
                stroke_nm: 100_000,
                fill: Fill::None,
            },
        },
    };
    let rect_courtyard = |width_nm, height_nm, rotation| Primitive::Outline {
        graphic: GraphicRect { height_min_nm: None, height_max_nm: None, purpose: GraphicPurpose::Courtyard, center, width_nm, height_nm, rotation },
    };
    let poly_courtyard = |right| Primitive::Artwork {
        artwork: Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            graphic: Graphic {
                geometry: Geometry::Polyline {
                    points: vec![
                        Point { x_nm: -500_000, y_nm: -2_000_000 },
                        Point { x_nm: right, y_nm: -2_000_000 },
                        Point { x_nm: right, y_nm: 2_000_000 },
                        Point { x_nm: -500_000, y_nm: 2_000_000 },
                    ],
                    closed: true,
                },
                stroke_nm: 10_000,
                fill: Fill::None,
            },
        },
    };
    let arcs = [(60, 30), (-300, 30), (90, -30), (450, -30)];

    // Fabrication arc touching a courtyard face at its 60-degree endpoint (x = 500_000).
    let mut fab_item = Item::new(Kind::Footprint).unwrap();
    fab_item.objects.clear();
    let fab_pad = land("1", 0, (400_000, 400_000), PadShape::Rectangle, None);
    fab_item.objects.insert(1, Primitive::Pad { pad: fab_pad });
    for (start_degrees, sweep_degrees) in arcs {
        fab_item.objects.insert(3, artwork(GraphicPurpose::Fabrication, start_degrees, sweep_degrees));
        let courtyards =
            [(rect_courtyard(1_000_000, 4_000_000, 0), rect_courtyard(999_998, 4_000_000, 0)), (poly_courtyard(500_000), poly_courtyard(499_999))];
        for (clean, overlap) in courtyards {
            fab_item.objects.insert(2, clean);
            assert!(check(&Capture::from_item(&fab_item).unwrap()).is_clean());
            fab_item.objects.insert(2, overlap);
            let report = check(&Capture::from_item(&fab_item).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
            assert_eq!(report.findings()[0].measured.value, -1);
        }
    }

    // Rotated rectangle courtyards whose combined angle (endpoint + rotation) hits 60 degrees.
    for (rotation, sweeps) in [(60, [(0, 30), (30, -30)]), (45, [(15, 30), (45, -30)])] {
        for (start_degrees, sweep_degrees) in sweeps {
            fab_item.objects.insert(3, artwork(GraphicPurpose::Fabrication, start_degrees, sweep_degrees));
            fab_item.objects.insert(2, rect_courtyard(1_000_000, 4_000_000, rotation));
            assert!(check(&Capture::from_item(&fab_item).unwrap()).is_clean());
            fab_item.objects.insert(2, rect_courtyard(999_998, 4_000_000, rotation));
            let report = check(&Capture::from_item(&fab_item).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
            assert_eq!(report.findings()[0].measured.value, -1);
        }
    }

    // Translated fabrication arc in a 60-degree rectangle courtyard (single and multi-shape):
    // local center x = 500_000 + endpoint half-radius 500_000 = 1_000_000.
    let translated_arc = |start_degrees, sweep_degrees| Primitive::Artwork {
        artwork: Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Fabrication,
            graphic: Graphic {
                geometry: Geometry::Arc { center: Point { x_nm: 1_000_000, y_nm: 0 }, radius_nm: 1_000_000, start_degrees, sweep_degrees },
                stroke_nm: 100_000,
                fill: Fill::None,
            },
        },
    };
    for (start_degrees, sweep_degrees) in [(0, 30), (30, -30)] {
        fab_item.objects.insert(3, translated_arc(start_degrees, sweep_degrees));
        for multi_shape in [false, true] {
            if multi_shape {
                fab_item.objects.insert(4, rect_courtyard(1_000_000, 1_000_000, 0));
            } else {
                fab_item.objects.remove(&4);
            }
            fab_item.objects.insert(2, rect_courtyard(2_000_000, 6_000_000, 60));
            assert!(check(&Capture::from_item(&fab_item).unwrap()).is_clean());
            fab_item.objects.insert(2, rect_courtyard(1_999_998, 6_000_000, 60));
            let report = check(&Capture::from_item(&fab_item).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
            assert_eq!(report.findings()[0].measured.value, -1);
        }
    }
    fab_item.objects.remove(&4);

    // Circular silkscreen tangent to an exposed rectangular pad corner at exact distance 1_040_000:
    // radius 1_000_000 + half-stroke 40_000 is clean; stroke 80_002 reports -1 nm overlap.
    let mut corner_silk_item = Item::new(Kind::Footprint).unwrap();
    corner_silk_item.objects.clear();
    corner_silk_item.objects.insert(2, rect_courtyard(4_000_000, 4_000_000, 0));
    let mut corner_pad = land("1", 1_160_000, (400_000, 400_000), PadShape::Rectangle, None);
    corner_pad.center = Point { x_nm: 1_160_000, y_nm: 600_000 };
    corner_silk_item.objects.insert(1, Primitive::Pad { pad: corner_pad });
    let silk_circle = |stroke_nm| Primitive::Artwork {
        artwork: Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Silkscreen,
            graphic: Graphic { geometry: Geometry::Circle { center, radius_nm: 1_000_000 }, stroke_nm, fill: Fill::None },
        },
    };
    corner_silk_item.objects.insert(3, silk_circle(80_000));
    assert!(check(&Capture::from_item(&corner_silk_item).unwrap()).is_clean());
    corner_silk_item.objects.insert(3, silk_circle(80_002));
    let report = check(&Capture::from_item(&corner_silk_item).unwrap());
    assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
    assert_eq!(report.findings()[0].measured.value, -1);

    // Silkscreen arc touching an exposed square land at its 60-degree endpoint (x = 500_000).
    let mut silk_item = Item::new(Kind::Footprint).unwrap();
    silk_item.objects.clear();
    silk_item.objects.insert(2, rect_courtyard(4_000_000, 4_000_000, 0));
    let mut silk_pad = land("1", 650_000, (200_000, 200_000), PadShape::Rectangle, None);
    silk_pad.pad_stack = Some(Box::new(crate::board::padstack::PadStack { mounting_paste: Some(LayerFeature::Omitted), ..Default::default() }));
    for (start_degrees, sweep_degrees) in arcs {
        silk_item.objects.insert(3, artwork(GraphicPurpose::Silkscreen, start_degrees, sweep_degrees));
        silk_pad.center = Point { x_nm: 650_000, y_nm: 866_025 };
        silk_item.objects.insert(1, Primitive::Pad { pad: silk_pad.clone() });
        assert!(check(&Capture::from_item(&silk_item).unwrap()).is_clean());
        silk_pad.center = Point { x_nm: 649_999, y_nm: 866_025 };
        silk_item.objects.insert(1, Primitive::Pad { pad: silk_pad.clone() });
        let report = check(&Capture::from_item(&silk_item).unwrap());
        assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
        assert_eq!(report.findings()[0].measured.value, -1);
    }
}

#[test]
fn translated_arc_endpoint_keeps_circular_courtyard_contact_and_one_nm_protrusion() {
    let center = Point { x_nm: 4_600_000, y_nm: 5_400_000 };
    let artwork = |purpose, geometry| Primitive::Artwork {
        artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose, graphic: Graphic { geometry, stroke_nm: 100_000, fill: Fill::None } },
    };
    let courtyard = |radius_nm| artwork(GraphicPurpose::Courtyard, Geometry::Circle { center, radius_nm });
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    let mut pad = land("1", center.x_nm, (400_000, 400_000), PadShape::Circle, None);
    pad.center = center;
    item.objects.insert(1, Primitive::Pad { pad });

    // At 45 degrees the radius is perpendicular to the center displacement:
    // 2 * 400_000² + 700_000² = 900_000². The farther radial direction is outside the sweep.
    for (start_degrees, sweep_degrees) in [(45, 45), (90, -45)] {
        let arc = Geometry::Arc { center: Point { x_nm: 5_000_000, y_nm: 5_000_000 }, radius_nm: 700_000, start_degrees, sweep_degrees };
        item.objects.insert(2, artwork(GraphicPurpose::Fabrication, arc));
        for with_inner in [false, true] {
            if with_inner {
                item.objects.insert(4, courtyard(400_000));
            } else {
                item.objects.remove(&4);
            }
            item.objects.insert(3, courtyard(900_000));
            assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
            item.objects.insert(3, courtyard(899_999));
            let report = check(&Capture::from_item(&item).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
            assert_eq!(report.findings()[0].measured, Quantity { value: -1, unit: Unit::Nm });
            assert_eq!(report.findings()[0].fabrication, [FabricationRef::Artwork { index: 0 }]);
        }
    }
}

#[test]
fn translated_silk_arc_preserves_circle_endpoint_and_concentric_oval_endcap_contact() {
    let center = Point { x_nm: 20_000_000, y_nm: 20_000_000 };
    let silk = |radius_nm, start_degrees, sweep_degrees, stroke_nm| Primitive::Artwork {
        artwork: Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Silkscreen,
            graphic: Graphic { geometry: Geometry::Arc { center, radius_nm, start_degrees, sweep_degrees }, stroke_nm, fill: Fill::None },
        },
    };
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    let graphic = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center,
        width_nm: 6_000_000,
        height_nm: 6_000_000,
        rotation: 0,
    };
    item.objects.insert(2, Primitive::Outline { graphic });
    let mut circle = land("1", 19_600_000, (1_700_000, 1_700_000), PadShape::Circle, None);
    circle.center.y_nm = 20_400_000;
    let mut oval = land("1", 19_500_000, (2_900_000, 1_900_000), PadShape::Oval, None);
    oval.center.y_nm = 20_000_000;
    // The circle is closest at 45 degrees; the right oval cap is equally close throughout.
    for (mut pad, radius) in [(circle, 700_000), (oval, 1_000_000)] {
        // Keep paste in the coverage band without moving the copper edge under test.
        pad.process = Some(Process { paste_margin_nm: Some(-150_000), ..Default::default() });
        item.objects.insert(1, Primitive::Pad { pad });
        for (start, sweep) in [(0, 45), (45, -45)] {
            item.objects.insert(3, silk(radius, start, sweep, 100_000));
            assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
            item.objects.insert(3, silk(radius, start, sweep, 100_002));
            let report = check(&Capture::from_item(&item).unwrap());
            assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
            assert_eq!(report.findings()[0].measured, Quantity { value: -1, unit: Unit::Nm });
        }
    }
    // Extending the sweep inward reaches the opposite end of the oval's core.
    item.objects.insert(3, silk(1_000_000, 0, 180, 100_000));
    let report = check(&Capture::from_item(&item).unwrap());
    assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
    assert_eq!(report.findings()[0].measured.value, -1_000_000);
}

#[test]
fn multi_shape_seam_and_circular_contact_keep_exact_zero_margin() {
    let origin = Point { x_nm: 0, y_nm: 0 };
    let artwork = |purpose, geometry, stroke_nm| Primitive::Artwork {
        artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose, graphic: Graphic { geometry, stroke_nm, fill: Fill::None } },
    };
    let rect_courtyard = |cx, width_nm, height_nm, rotation| Primitive::Outline {
        graphic: GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: cx, y_nm: 0 },
            width_nm,
            height_nm,
            rotation,
        },
    };
    let circle_courtyard = |radius_nm| artwork(GraphicPurpose::Courtyard, Geometry::Circle { center: origin, radius_nm }, 10_000);
    let right_poly_courtyard = artwork(
        GraphicPurpose::Courtyard,
        Geometry::Polyline {
            points: vec![
                Point { x_nm: 0, y_nm: -2_000_000 },
                Point { x_nm: 2_000_000, y_nm: -2_000_000 },
                Point { x_nm: 2_000_000, y_nm: 2_000_000 },
                Point { x_nm: 0, y_nm: 2_000_000 },
            ],
            closed: true,
        },
        10_000,
    );

    // Abutting courtyard shapes: circular fabrication artwork crossing the interior seam x = 0
    // must pass cleanly instead of aborting, and report -1 nm when protruding by 1 nm.
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    let pad = land("1", 0, (400_000, 400_000), PadShape::Rectangle, None);
    item.objects.insert(1, Primitive::Pad { pad });
    item.objects.insert(2, rect_courtyard(-1_000_000, 2_000_000, 4_000_000, 0));
    for right_half in [rect_courtyard(1_000_000, 2_000_000, 4_000_000, 0), right_poly_courtyard] {
        item.objects.insert(3, right_half);
        item.objects.insert(
            4,
            artwork(GraphicPurpose::Fabrication, Geometry::Circle { center: Point { x_nm: 100_000, y_nm: 0 }, radius_nm: 1_000_000 }, 100_000),
        );
        assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
        for (cx, radius_nm) in [(100_000, 1_900_001), (1_000_001, 1_000_000)] {
            item.objects
                .insert(4, artwork(GraphicPurpose::Fabrication, Geometry::Circle { center: Point { x_nm: cx, y_nm: 0 }, radius_nm }, 100_000));
            let report = check(&Capture::from_item(&item).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
            assert_eq!(report.findings()[0].measured.value, -1);
        }
    }

    // On this slanted seam both polygons' own margins round to about -7e-10 nm at a crossing.
    let polygon_courtyard = |points: [(i64, i64); 4]| {
        let points = points.map(|(x_nm, y_nm)| Point { x_nm, y_nm }).to_vec();
        artwork(GraphicPurpose::Courtyard, Geometry::Polyline { points, closed: true }, 10_000)
    };
    let (a, b) = ((130_000, -3_000_000), (-1_270_000, 3_000_000));
    item.objects.insert(2, polygon_courtyard([(-5_000_000, -3_000_000), a, b, (-5_000_000, 3_000_000)]));
    item.objects.insert(3, polygon_courtyard([a, (5_000_000, -3_000_000), (5_000_000, 3_000_000), b]));
    let fab_circle =
        |x_nm, y_nm, radius_nm| artwork(GraphicPurpose::Fabrication, Geometry::Circle { center: Point { x_nm, y_nm }, radius_nm }, 100_000);
    // Opposite directions along the seam give crossing angles a few ULPs apart, and the last three
    // circles put the midpoint of such a pair on the seam.
    for (x_nm, y_nm, radius_nm) in
        [(-800_000, -70_000, 540_000), (-1_000_000, 750_000, 1_000_000), (-1_000_000, 470_000, 600_000), (-1_000_000, -300_000, 600_000)]
    {
        item.objects.insert(4, fab_circle(x_nm, y_nm, radius_nm));
        assert!(check(&Capture::from_item(&item).unwrap()).is_clean(), "circle ({x_nm}, {y_nm}) radius {radius_nm}");
    }
    item.objects.insert(4, fab_circle(4_000_001, 0, 1_000_000));
    let report = check(&Capture::from_item(&item).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -1);

    // A circle centered on the seam: the directions to the two seam ends differ by ULPs from
    // opposite, so their radial cuts also bracket a point on the seam.
    let (a, b) = ((197_690, -587_203), (-378_977, 895_655));
    item.objects.insert(2, polygon_courtyard([(-9_000_000, -587_203), a, b, (-9_000_000, 895_655)]));
    item.objects.insert(3, polygon_courtyard([a, (9_000_000, -587_203), (9_000_000, 895_655), b]));
    item.objects.insert(4, fab_circle(-167_969, 353_063, 150_858));
    assert!(check(&Capture::from_item(&item).unwrap()).is_clean());

    // The left polygon's edge spans two right polygons, so the shapes interpolate the seam from
    // different ends. Both a fabrication circle and a circular pad centered on it are clean.
    let (a, t, b) = ((-150_688, -1_640_679), (-209_848, -1_344_879), (-543_946, 325_611));
    item.objects.insert(2, polygon_courtyard([(-9_000_000, -1_640_679), a, b, (-9_000_000, 325_611)]));
    item.objects.insert(3, polygon_courtyard([a, (9_000_000, -1_640_679), (9_000_000, -1_344_879), t]));
    item.objects.insert(5, polygon_courtyard([t, (9_000_000, -1_344_879), (9_000_000, 325_611), b]));
    item.objects.insert(4, fab_circle(-472_210, -33_069, 226_681));
    assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
    let mut seam_pad = land("1", 0, (453_362, 453_362), PadShape::Circle, None);
    seam_pad.center = Point { x_nm: -472_210, y_nm: -33_069 };
    let square_pad = item.objects.insert(1, Primitive::Pad { pad: seam_pad }).unwrap();
    assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
    item.objects.insert(1, square_pad);
    item.objects.insert(4, fab_circle(8_500_001, -1_000_000, 500_000));
    let report = check(&Capture::from_item(&item).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -1);
    item.objects.remove(&5);

    // Concentric circular courtyard contact (single and multi-shape with rotated inner rect).
    item.objects.remove(&3);
    item.objects.insert(2, circle_courtyard(1_000_000));
    for with_inner in [false, true] {
        if with_inner {
            item.objects.insert(3, rect_courtyard(0, 500_000, 500_000, 351));
        } else {
            item.objects.remove(&3);
        }
        for geometry in [
            Geometry::Arc { center: origin, radius_nm: 1_000_000, start_degrees: 9, sweep_degrees: 90 },
            Geometry::Circle { center: origin, radius_nm: 1_000_000 },
        ] {
            item.objects.insert(4, artwork(GraphicPurpose::Fabrication, geometry, 100_000));
            assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
        }
        item.objects.insert(
            4,
            artwork(
                GraphicPurpose::Fabrication,
                Geometry::Arc { center: origin, radius_nm: 1_000_001, start_degrees: 9, sweep_degrees: 90 },
                100_000,
            ),
        );
        let report = check(&Capture::from_item(&item).unwrap());
        assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
        assert_eq!(report.findings()[0].measured.value, -1);
    }

    // Non-concentric internally tangent circle-in-circle multi-shape courtyard contact (exact
    // center distance hypot(15_000, 8_000) = 17_000) vs 1 nm protrusion.
    item.objects.insert(2, circle_courtyard(1_017_000));
    item.objects.insert(3, rect_courtyard(0, 500_000, 500_000, 0));
    item.objects.insert(
        4,
        artwork(GraphicPurpose::Fabrication, Geometry::Circle { center: Point { x_nm: 15_000, y_nm: 8_000 }, radius_nm: 1_000_000 }, 100_000),
    );
    assert!(check(&Capture::from_item(&item).unwrap()).is_clean());
    item.objects.insert(
        4,
        artwork(GraphicPurpose::Fabrication, Geometry::Circle { center: Point { x_nm: 15_000, y_nm: 8_000 }, radius_nm: 1_000_001 }, 100_000),
    );
    let report = check(&Capture::from_item(&item).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -1);

    // Concentric silkscreen arc excluding angle 0 around an exposed circular land:
    // radius 1_000_000 - pad radius 950_000 - half-stroke 50_000 = 0 nm (clean) vs -1 nm.
    let mut silk_item = Item::new(Kind::Footprint).unwrap();
    silk_item.objects.clear();
    let mut circle = land("1", 0, (1_900_000, 1_900_000), PadShape::Circle, None);
    circle.process = Some(Process { paste_margin_nm: Some(-150_000), ..Default::default() });
    silk_item.objects.insert(1, Primitive::Pad { pad: circle });
    silk_item.objects.insert(2, rect_courtyard(0, 4_000_000, 4_000_000, 0));
    let silk_arc = Geometry::Arc { center: origin, radius_nm: 1_000_000, start_degrees: 4, sweep_degrees: 90 };
    silk_item.objects.insert(3, artwork(GraphicPurpose::Silkscreen, silk_arc.clone(), 100_000));
    assert!(check(&Capture::from_item(&silk_item).unwrap()).is_clean());
    silk_item.objects.insert(3, artwork(GraphicPurpose::Silkscreen, silk_arc, 100_002));
    let report = check(&Capture::from_item(&silk_item).unwrap());
    assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
    assert_eq!(report.findings()[0].measured.value, -1);
}

/// The worst margin is a whole number of nanometres midway between two courtyard edges, where
/// the two edge distances round to either side of it.
#[test]
fn curved_outlines_report_whole_nanometre_courtyard_handoffs() {
    let artwork = |purpose, geometry, stroke_nm| Primitive::Artwork {
        artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose, graphic: Graphic { geometry, stroke_nm, fill: Fill::None } },
    };
    let polygon = |points: &[(i64, i64)]| {
        let points = points.iter().map(|&(x_nm, y_nm)| Point { x_nm, y_nm }).collect();
        artwork(GraphicPurpose::Courtyard, Geometry::Polyline { points, closed: true }, 10_000)
    };
    let rect = |cx| Primitive::Outline {
        graphic: GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: cx, y_nm: 0 },
            width_nm: 2_000_000,
            height_nm: 4_000_000,
            rotation: 0,
        },
    };
    let slot = |gap: i64| {
        let right = 2_000_000 + gap;
        vec![polygon(&[
            (-2_000_000, -2_000_000),
            (right, -2_000_000),
            (right, 2_000_000),
            (gap, 2_000_000),
            (gap, -1_000_000),
            (0, -1_000_000),
            (0, 2_000_000),
            (-2_000_000, 2_000_000),
        ])]
    };
    let gap = |gap: i64| vec![rect(-1_000_000), rect(1_000_000 + gap)];
    // This circle passes through (50000, 50000), equally far from both edges of the notch.
    let notch =
        || vec![polygon(&[(-2_000_000, -2_000_000), (2_000_000, -2_000_000), (2_000_000, 0), (0, 0), (0, 2_000_000), (-2_000_000, 2_000_000)])];
    let cases = [
        (slot(100_000), (0, 0), -50_000),
        (slot(100_000), (200_000, 0), -50_000),
        (slot(100_002), (0, 0), -50_001),
        (gap(100_000), (0, 0), -50_000),
        (gap(100_000), (200_000, 0), -50_000),
        (gap(100_002), (200_000, 0), -50_001),
        (notch(), (-250_000, -350_000), -50_000),
    ];
    for (courtyard, (x_nm, y_nm), expected) in cases {
        let center = Point { x_nm, y_nm };
        let radius_nm = 500_000;
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.objects.clear();
        for (index, shape) in courtyard.into_iter().enumerate() {
            item.objects.insert(10 + index as u64, shape);
        }
        let inside = land("1", -1_000_000, (400_000, 400_000), PadShape::Rectangle, None);
        item.objects.insert(1, Primitive::Pad { pad: inside });
        for geometry in [Geometry::Circle { center, radius_nm }, Geometry::Arc { center, radius_nm, start_degrees: -45, sweep_degrees: 270 }] {
            item.objects.insert(2, artwork(GraphicPurpose::Fabrication, geometry, 100_000));
            let report = check(&Capture::from_item(&item).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
            assert_eq!(report.findings()[0].measured, Quantity { value: expected, unit: Unit::Nm });
            assert_eq!(report.findings()[0].fabrication, [FabricationRef::Artwork { index: 0 }]);
        }

        item.objects.remove(&2);
        let mut pad = land("1", x_nm, (1_000_000, 1_000_000), PadShape::Circle, None);
        pad.center = center;
        let mut pads = vec![pad.clone()];
        if y_nm == 0 {
            for rotation in [0, 45] {
                let size_nm = 600_000;
                pads.push(RectPad {
                    width_nm: size_nm,
                    height_nm: size_nm,
                    rotation,
                    shape: PadShape::RoundedRectangle,
                    corner_radius_nm: 150_000,
                    ..pad.clone()
                });
            }
        }
        for pad in pads {
            item.objects.insert(1, Primitive::Pad { pad });
            let report = check(&Capture::from_item(&item).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
            assert_eq!(report.findings()[0].measured, Quantity { value: expected, unit: Unit::Nm });
            assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
        }
    }
}

/// Inside copper the deepest ink can lie where the nearest pad edge changes: here on the pad's
/// long center line, which the circle crosses at x = -53939.
#[test]
fn curved_silkscreen_reports_its_deepest_point_inside_a_pad() {
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    item.objects.insert(
        2,
        Primitive::Outline {
            graphic: GraphicRect {
                height_min_nm: None,
                height_max_nm: None,
                purpose: GraphicPurpose::Courtyard,
                center: Point { x_nm: 0, y_nm: 0 },
                width_nm: 8_000_000,
                height_nm: 8_000_000,
                rotation: 0,
            },
        },
    );
    let center = Point { x_nm: 900_000, y_nm: 300_000 };
    let chamfered = PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 200_000, chamfered: [true; 4], offset_nm: 0 };
    let trapezoid = PadShape::Trapezoid { delta_nm: [0, 200_000], offset_nm: 0 };
    let rect = |width, height| land("1", 0, (width, height), PadShape::Rectangle, None);
    let rounded = |width| RectPad { corner_radius_nm: 150_000, ..land("1", 0, (width, 600_000), PadShape::RoundedRectangle, None) };
    let masked = |height_nm| {
        use crate::board::padstack::PadStack;
        let opening = OffsetLand {
            offset: Point { x_nm: 0, y_nm: 0 },
            geometry: LandGeometry { width_nm: 800_000, height_nm, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 },
        };
        let stack = PadStack { mounting_mask: Some(LayerFeature::Shape { land: opening }), ..PadStack::default() };
        RectPad { pad_stack: Some(Box::new(stack)), ..rect(1_000_000, 600_000) }
    };
    let cases = [
        (rect(1_000_000, 600_000), 100_000, -350_000),
        (rounded(1_000_000), 100_000, -350_000),
        (land("1", 0, (1_000_000, 600_000), PadShape::Oval, None), 100_000, -350_000),
        // Native polygons and analytic boundaries have the same centerline depth.
        (rect(1_000_001, 600_000), 100_000, -350_000),
        (rounded(1_000_001), 100_000, -350_000),
        (land("1", 0, (1_000_000, 600_000), chamfered.clone(), None), 100_000, -350_000),
        (land("1", 0, (1_000_000, 600_000), trapezoid, None), 100_000, -350_000),
        (masked(800_000), 100_000, -350_000),
        (masked(400_000), 100_000, -250_000),
        // An odd height is half a nanometre deeper; an odd stroke restores an integer clearance.
        (rect(1_000_000, 600_001), 100_000, -350_001),
        (rect(1_000_000, 600_001), 100_001, -350_001),
        (land("1", 0, (1_000_000, 600_001), chamfered, None), 100_000, -350_001),
    ];
    for (pad, stroke_nm, expected) in cases {
        item.objects.insert(1, Primitive::Pad { pad });
        for geometry in [
            Geometry::Circle { center, radius_nm: 1_000_000 },
            Geometry::Arc { center, radius_nm: 1_000_000, start_degrees: 90, sweep_degrees: 180 },
            Geometry::Arc { center, radius_nm: 1_000_000, start_degrees: 270, sweep_degrees: -180 },
        ] {
            let graphic = Graphic { geometry, stroke_nm, fill: Fill::None };
            let artwork = Artwork { height_min_nm: None, height_max_nm: None, purpose: GraphicPurpose::Silkscreen, graphic };
            item.objects.insert(3, Primitive::Artwork { artwork });
            let report = check(&Capture::from_item(&item).unwrap());
            assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
            assert_eq!(report.findings()[0].measured, Quantity { value: expected, unit: Unit::Nm });
        }
    }
}

#[test]
fn curved_silkscreen_refines_across_a_nanometre_boundary() {
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    let pad = land("1", 0, (400_000, 400_000), PadShape::Rectangle, None);
    item.objects.insert(1, Primitive::Pad { pad });
    let artwork = |purpose, geometry| Primitive::Artwork {
        artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose, graphic: Graphic { geometry, stroke_nm: 100_000, fill: Fill::None } },
    };
    let courtyard = Geometry::Circle { center: Point { x_nm: 0, y_nm: 0 }, radius_nm: 500_000 };
    item.objects.insert(2, artwork(GraphicPurpose::Courtyard, courtyard));

    // The circle reaches the pad diagonal just below (87_504, 87_504): its squared radius
    // exceeds the squared distance to that point by 1 nm². Including the half stroke, the
    // clearance is just below -162_496 nm, even though the overlap is already certain.
    let center = Point { x_nm: 1_595_516, y_nm: 2_096_516 };
    let circle = Geometry::Circle { center, radius_nm: 2_512_017 };
    item.objects.insert(3, artwork(GraphicPurpose::Silkscreen, circle));
    let report = check(&Capture::from_item(&item).unwrap());
    assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
    assert_eq!(report.findings()[0].measured, Quantity { value: -162_497, unit: Unit::Nm });
}

#[test]
fn transported_curved_silkscreen_with_maximum_stroke_settles_within_budget() {
    let docs = edited(&fixture(), |text| {
        let mut value: Value = serde_json::from_str(text).unwrap();
        value["pads"] = json!([land("1", 0, (400_000, 400_000), PadShape::Rectangle, None)]);
        value["silkscreen"] = json!([]);
        // At the diagonal the signed distance is about -129_289 nm. Adding the half
        // stroke back to the reported clearance gives -129_024 nm, above that minimum.
        let circle = Geometry::Circle { center: Point { x_nm: 0, y_nm: 0 }, radius_nm: 100_000 };
        value["artwork"] = json!([{
            "purpose": "silkscreen", "graphic": { "geometry": circle, "stroke_nm": i64::MAX, "fill": "none" }
        }]);
        value.to_string()
    });
    let report = check(&Capture::from_documents(&docs, &Catalog::default()).unwrap());
    assert_eq!(rules(&report), [RuleId::PadSilkscreenOverlap]);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 0, ordinal: 1 }]);
}

/// Only a rounding-sized margin away from every exposed boundary counts as seam contact.
#[test]
fn seam_rounding_never_hides_a_protrusion_at_an_exposed_boundary() {
    let exposed = [
        ExposedBoundary::Segment(((0., 0.), (0., 1_000.))),
        ExposedBoundary::Arc { center: (0., 0.), radius: 500., theta0: 0., theta1: std::f64::consts::FRAC_PI_2 },
    ];
    let mut work = Budget::work(MAX_WORK);
    let mut settle = |margin, point| settle_seam_margin(margin, point, &exposed, &mut work).unwrap();
    assert_eq!(settle(-5e-7, (-5e-7, 700.)), -5e-7);
    assert_eq!(settle(-5e-7, (500. + 5e-7, 0.)), -5e-7);
    assert_eq!(settle(-5e-7, (100., 100.)), 0.);
    // The hidden remainder of the circle is not an exposed boundary.
    assert_eq!(settle(-5e-7, (-500., 0.)), 0.);
    assert_eq!(settle(-1e-3, (100., 100.)), -1e-3);
    assert_eq!(settle(2., (100., 100.)), 2.);
    let exhausted = settle_seam_margin(-5e-7, (100., 100.), &exposed, &mut Budget::work(1));
    assert!(matches!(exhausted, Err(CheckError::TooLarge { .. })));
}

/// Exact-integer handoffs at non-dyadic segment parameters must converge cleanly instead of
/// failing with a precision error when the secant lower bound rounds a few ULPs below `best.floor()`.
#[test]
fn non_convex_courtyard_exact_integer_non_dyadic_handoffs_do_not_abort() {
    let mm = |x_mm: i64, y_mm: i64| Point { x_nm: x_mm * 1_000_000, y_nm: y_mm * 1_000_000 };
    let nm = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let l_poly = vec![mm(-5, -5), mm(0, -5), mm(0, 0), mm(5, 0), mm(5, 5), mm(-5, 5)];
    for (start, end, expected_nm) in [(nm(0, -2_070_000), nm(630_000, 0), -483_000), (nm(0, -4_140_000), nm(1_260_000, 0), -966_000)] {
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.objects.clear();
        let pad = land("1", -1_000_000, (400_000, 400_000), PadShape::Rectangle, None);
        item.objects.insert(1, Primitive::Pad { pad });
        let courtyard = Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            graphic: Graphic { geometry: Geometry::Polyline { points: l_poly.clone(), closed: true }, stroke_nm: 10_000, fill: Fill::None },
        };
        let fab = Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Fabrication,
            graphic: Graphic { geometry: Geometry::Polyline { points: vec![start, end], closed: false }, stroke_nm: 100_000, fill: Fill::None },
        };
        item.objects.insert(2, Primitive::Artwork { artwork: courtyard });
        item.objects.insert(3, Primitive::Artwork { artwork: fab });
        let report = check(&Capture::from_item(&item).unwrap());
        assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
        assert_eq!(report.findings()[0].measured, Quantity { value: expected_nm, unit: Unit::Nm });
        assert_eq!(report.findings()[0].fabrication, [FabricationRef::Artwork { index: 1 }]);
    }

    // Offset rotated 3-4-5 notch with a small exact -12 nm handoff where coordinate-scale ULP
    // noise narrows the interval to adjacent `f64` parameters before the bound matches `best.floor()`.
    let off = 100_000_000.;
    let terms = [
        OutsideMarginTerm::Edge(((off, off), (off + 3_000_000., off - 4_000_000.))),
        OutsideMarginTerm::Edge(((off, off), (off + 4_000_000., off + 3_000_000.))),
    ];
    let a = (off + 12., off - 16.);
    let b = (off + 24., off + 18.);
    let at = |t: f64| (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
    let mut work = Budget::work(MAX_WORK);
    let margin = min_outside_margin_on_piece(&terms, at, 0., 1., -10., &mut work).unwrap();
    assert_eq!(margin.floor() as i64, -12);
}

#[test]
fn adjacent_parameters_without_a_floor_certificate_fail_closed() {
    let terms =
        [OutsideMarginTerm::Circle { center: (-2., 0.), radius: 1. }, OutsideMarginTerm::Circle { center: (2. + 4. * f64::EPSILON, 0.), radius: 1. }];
    let at = |t: f64| ((t - 0.5) * 8., 0.);
    let result = min_outside_margin_on_piece(&terms, at, 0.5, 0.5_f64.next_up(), -1., &mut Budget::work(MAX_WORK));
    assert!(matches!(result, Err(CheckError::TooLarge { .. })));
}

/// A representable handoff just below an integer floor must still be split and evaluated rather
/// than pruned by premature ULP slack before the first subdivision.
#[test]
fn non_convex_courtyard_representable_handoff_crossing_floor_is_evaluated() {
    let mm = |x_mm: i64, y_mm: i64| Point { x_nm: x_mm * 1_000_000, y_nm: y_mm * 1_000_000 };
    let nm = |x_nm: i64, y_nm: i64| Point { x_nm, y_nm };
    let p0 = nm(29_999_999, -59_999_999);
    let p1 = nm(30_000_001, -3);
    for (start, end) in [(p0, p1), (p1, p0)] {
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.objects.clear();
        let pad = land("1", -5_000_000, (400_000, 400_000), PadShape::Rectangle, None);
        item.objects.insert(1, Primitive::Pad { pad });
        let rect_a = Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            graphic: Graphic { geometry: Geometry::Rectangle { min: mm(-10, -70), max: mm(0, 10) }, stroke_nm: 10_000, fill: Fill::None },
        };
        let rect_b = Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            graphic: Graphic { geometry: Geometry::Rectangle { min: mm(-10, 0), max: mm(40, 10) }, stroke_nm: 10_000, fill: Fill::None },
        };
        let fab = Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Fabrication,
            graphic: Graphic { geometry: Geometry::Polyline { points: vec![start, end], closed: false }, stroke_nm: 100_000, fill: Fill::None },
        };
        item.objects.insert(2, Primitive::Artwork { artwork: rect_a });
        item.objects.insert(3, Primitive::Artwork { artwork: rect_b });
        item.objects.insert(4, Primitive::Artwork { artwork: fab });
        let report = check(&Capture::from_item(&item).unwrap());
        assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
        assert_eq!(report.findings()[0].measured, Quantity { value: -30_000_001, unit: Unit::Nm });
        assert_eq!(report.findings()[0].fabrication, [FabricationRef::Artwork { index: 2 }]);
    }
}

#[test]
fn transported_extreme_polyline_falls_back_to_mark_bounds() {
    let fixture = fixture();
    let points = [Point { x_nm: i64::MIN, y_nm: i64::MIN }, Point { x_nm: i64::MAX, y_nm: i64::MAX - 1 }, Point { x_nm: i64::MIN, y_nm: i64::MAX }];
    // The third point's intercept would overflow even though the endpoints' fit.
    assert!(diagonal_stroke(&points).is_none());
    for legacy in [true, false] {
        let docs = edited(&fixture, |text| {
            let mut value: Value = serde_json::from_str(text).unwrap();
            if legacy {
                value["silkscreen"] = json!([{ "points": points, "closed": false }]);
            } else {
                value["silkscreen"] = json!([]);
                value["artwork"] = json!([{
                    "purpose": "silkscreen",
                    "graphic": { "geometry": { "type": "polyline", "points": points, "closed": false }, "stroke_nm": 150_000, "fill": "none" }
                }]);
            }
            value.to_string()
        });
        let report = check(&Capture::from_documents(&docs, &Catalog::default()).unwrap());
        assert!(rules(&report).contains(&RuleId::FootprintPin1Missing), "a box spanning the footprint is not a local mark");
    }
}

#[test]
fn transported_curves_skip_nonpositive_radii_and_retrace_only_one_turn() {
    let fixture = fixture();
    let run = |fabrication: Geometry, silk: Geometry| {
        let docs = edited(&fixture, |text| {
            let mut value: Value = serde_json::from_str(text).unwrap();
            value["silkscreen"] = json!([]);
            value["artwork"] = json!([
                { "purpose": "fabrication", "graphic": { "geometry": fabrication, "stroke_nm": 100_000, "fill": "none" } },
                { "purpose": "silkscreen", "graphic": { "geometry": silk, "stroke_nm": 100_000, "fill": "none" } }
            ]);
            value.to_string()
        });
        check(&Capture::from_documents(&docs, &Catalog::default()).unwrap())
    };
    let outside = Point { x_nm: -3_000_000, y_nm: 0 };
    let on_pad = Point { x_nm: -500_000, y_nm: 0 };
    for radius_nm in [0, -100_000] {
        let circle = |center| Geometry::Circle { center, radius_nm };
        let arc = |center| Geometry::Arc { center, radius_nm, start_degrees: 0, sweep_degrees: 90 };
        for report in [run(circle(outside), circle(on_pad)), run(arc(outside), arc(on_pad))] {
            assert_eq!(rules(&report), [RuleId::FootprintPin1Missing]);
        }
    }

    // Centered on the left courtyard edge, the full turn reaches the left edge of pad 1.
    for sweep_degrees in [360, -360, 361, -361, i16::MAX, i16::MIN] {
        let arc = Geometry::Arc { center: Point { x_nm: -2_000_000, y_nm: 0 }, radius_nm: 1_250_000, start_degrees: 90, sweep_degrees };
        let report = run(arc.clone(), arc);
        let enclosure = report.findings().iter().find(|f| f.rule == RuleId::FootprintCourtyardEnclosure).unwrap();
        assert_eq!(enclosure.measured.value, -1_250_000);
        assert_eq!(enclosure.fabrication, [FabricationRef::Artwork { index: 0 }]);
        assert_eq!(measured(&report, RuleId::PadSilkscreenOverlap), [("1".into(), -50_000)]);
    }
}

/// Exceeding the native format limits for graphics, artwork or silkscreen is a capture error.
#[test]
fn oversized_graphics_artwork_or_silkscreen_is_an_error() {
    let fixture = fixture();
    let over_graphics = edited(&fixture, |text| {
        let mut value: Value = serde_json::from_str(text).unwrap();
        let rect = value["graphics"][0].clone();
        value["graphics"] = Value::Array(vec![rect; MAX_GRAPHICS + 1]);
        value.to_string()
    });
    let error = Capture::from_documents(&over_graphics, &Catalog::default()).unwrap_err();
    assert!(matches!(error, CheckError::TooLarge { limit: MAX_GRAPHICS, .. }), "{error}");

    let over_artwork = edited(&fixture, |text| {
        let mut value: Value = serde_json::from_str(text).unwrap();
        let art = json!({
            "purpose": "silkscreen",
            "graphic": { "geometry": { "type": "line", "from": {"x_nm": -1_000_000, "y_nm": 0}, "to": {"x_nm": -900_000, "y_nm": 0} }, "stroke_nm": 150_000, "fill": "none" }
        });
        value["artwork"] = Value::Array(vec![art; MAX_ARTWORK + 1]);
        value.to_string()
    });
    let error = Capture::from_documents(&over_artwork, &Catalog::default()).unwrap_err();
    assert!(matches!(error, CheckError::TooLarge { limit: MAX_ARTWORK, .. }), "{error}");

    let over_silk = edited(&fixture, |text| {
        let mut value: Value = serde_json::from_str(text).unwrap();
        let line = value["silkscreen"][0].clone();
        value["silkscreen"] = Value::Array(vec![line; MAX_SILKSCREEN + 1]);
        value.to_string()
    });
    let error = Capture::from_documents(&over_silk, &Catalog::default()).unwrap_err();
    assert!(matches!(error, CheckError::TooLarge { limit: MAX_SILKSCREEN, .. }), "{error}");
}

/// Open or degenerate zero-area artwork on `Courtyard` (such as a single diagonal line or a
/// collinear closed polyline) does not count as a valid courtyard and still fires
/// `footprint.courtyard.missing`.
#[test]
fn open_or_degenerate_courtyard_artwork_still_reports_missing() {
    let mut open_line = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let diag = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic {
            geometry: Geometry::Line { from: Point { x_nm: -2_000_000, y_nm: -2_000_000 }, to: Point { x_nm: 2_000_000, y_nm: 2_000_000 } },
            stroke_nm: 50_000,
            fill: Fill::None,
        },
    };
    open_line.execute(open_line.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: diag } }).unwrap();
    assert_eq!(rules(&check(&Capture::from_item(&open_line.snapshot()).unwrap())), [RuleId::FootprintCourtyardMissing]);

    let mut collinear = Item::new(Kind::Footprint).unwrap();
    let flat_poly = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic {
            geometry: Geometry::Polyline {
                points: vec![Point { x_nm: -2_000_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 0 }],
                closed: true,
            },
            stroke_nm: 50_000,
            fill: Fill::None,
        },
    };
    collinear.objects.insert(100, Primitive::Artwork { artwork: flat_poly });
    assert_eq!(rules(&check(&Capture::from_item(&collinear).unwrap())), [RuleId::FootprintCourtyardMissing]);
}

/// Filled silkscreen artwork (`Fill::Solid`) whose perimeter clears a land still overlaps that
/// land through its filled interior and fires `pad.silkscreen.overlap`.
#[test]
fn filled_silkscreen_artwork_covering_pad_is_flagged() {
    let fixture = fixture();
    let circle_with_fill = |fill: &str| {
        edited(&fixture, |text| {
            let mut value: Value = serde_json::from_str(text).unwrap();
            if fill == "solid" {
                value["format"] = json!(crate::board::definition::FILLED_SILK_FORMAT);
            }
            value["artwork"] = json!([{
                "purpose": "silkscreen",
                "graphic": {
                    "geometry": { "type": "circle", "center": { "x_nm": -500_000, "y_nm": 0 }, "radius_nm": 450_000 },
                    "stroke_nm": 50_000,
                    "fill": fill
                }
            }]);
            value.to_string()
        })
    };
    let outline_only = check(&Capture::from_documents(&circle_with_fill("none"), &Catalog::default()).unwrap());
    assert!(outline_only.is_clean(), "perimeter at 425 um clears pad 1 (max corner 340 um): {:?}", outline_only.findings());

    let filled = check(&Capture::from_documents(&circle_with_fill("solid"), &Catalog::default()).unwrap());
    assert_eq!(measured(&filled, RuleId::PadSilkscreenOverlap), [("1".into(), -450_000)]);
}

#[test]
fn filled_silkscreen_distinguishes_coincident_lands_from_shared_edges() {
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive as CompoundPrim};
    use crate::board::padstack::PadStack;

    let overlaps = |pad: RectPad, geometry| {
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.objects.clear();
        item.objects.insert(1, Primitive::Pad { pad });
        let artwork = Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Silkscreen,
            graphic: Graphic { geometry, stroke_nm: 0, fill: Fill::Solid },
        };
        item.objects.insert(2, Primitive::Artwork { artwork });
        measured(&check(&Capture::from_item(&item).unwrap()), RuleId::PadSilkscreenOverlap).len()
    };
    let pt = |x: i64, y: i64| Point { x_nm: x * 100_000, y_nm: y * 100_000 };
    let corners = |x0, y0, x1, y1| vec![pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)];
    let solid = |points| Geometry::Polyline { points, closed: true };
    let square = || solid(corners(-5, -5, 5, 5));
    let mut masked = land("1", 0, (1_200_000, 1_200_000), PadShape::Rectangle, None);
    let opening = land("1", 0, (1_000_000, 1_000_000), PadShape::Rectangle, None).mounting_land().unwrap();
    masked.pad_stack = Some(Box::new(PadStack { mounting_mask: Some(LayerFeature::Shape { land: opening }), ..PadStack::default() }));
    assert_eq!(overlaps(masked.clone(), square()), 1);
    assert_eq!(overlaps(masked, solid(corners(5, -5, 15, 5))), 0);

    // The bounding-box center is outside this concave polygon.
    let points = vec![pt(-5, -5), pt(5, -5), pt(5, -2), pt(-2, -2), pt(-2, 5), pt(-5, 5)];
    let polygon = PadShape::Polygon { points: points.clone().into(), stroke_nm: 0 };
    assert_eq!(overlaps(land("1", 0, (1_000_000, 1_000_000), polygon, None), solid(points)), 1);

    // The left rail is the anchor. The other three rails enclose a void at the fill center.
    let rail = |points| CompoundPrim::Polygon { points, stroke_nm: 0, filled: true };
    let geometry = CompoundPad {
        anchor: Anchor::Rectangle,
        primitives: vec![rail(corners(0, -5, 9, -3)), rail(corners(7, -5, 9, 5)), rail(corners(0, 3, 9, 5))],
    };
    let shape = PadShape::Compound { geometry: Arc::new(geometry), offset_nm: 0, paste_anchor_height_nm: None };
    let frame = land("1", -400_000, (200_000, 1_000_000), shape, None);
    assert_eq!(overlaps(frame.clone(), Geometry::Rectangle { min: pt(-5, -5), max: pt(5, 5) }), 1);
    assert_eq!(overlaps(frame.clone(), square()), 1);
    assert_eq!(overlaps(frame, solid(corners(-3, -3, 3, 3))), 0);
}

#[test]
fn extended_edges_touch_translated_analytic_lands_without_penetrating() {
    // The right edge is 0.1 + 0.2 mm in the planar kernel, versus 0.3 mm in the artwork.
    let shape = PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 200_000, chamfered: [true, false, false, true], offset_nm: 0 };
    let pad = land("1", 100_000, (400_000, 400_000), shape, None);
    let mut item = Item::new(Kind::Footprint).unwrap();
    item.objects.clear();
    item.objects.insert(1, Primitive::Pad { pad });
    let pt = |x_nm, y_nm| Point { x_nm, y_nm };
    let courtyard = |left, right| {
        let points = vec![pt(left, -400_000), pt(right, -400_000), pt(right, 400_000), pt(left, 400_000)];
        let graphic = Graphic { geometry: Geometry::Polyline { points, closed: true }, stroke_nm: 10_000, fill: Fill::None };
        Primitive::Artwork { artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose: GraphicPurpose::Courtyard, graphic } }
    };
    let silk = |left| {
        let geometry = Geometry::Rectangle { min: pt(left, -400_000), max: pt(600_000, 400_000) };
        let graphic = Graphic { geometry, stroke_nm: 0, fill: Fill::Solid };
        Primitive::Artwork { artwork: Artwork { height_min_nm: None, height_max_nm: None, purpose: GraphicPurpose::Silkscreen, graphic } }
    };
    let count = |item: &Item, rule| check(&Capture::from_item(item).unwrap()).findings().iter().filter(|f| f.rule == rule).count();
    item.objects.insert(2, courtyard(-200_000, 300_000));
    item.objects.insert(3, silk(300_000));
    assert_eq!(count(&item, RuleId::FootprintCourtyardEnclosure), 0);
    assert_eq!(count(&item, RuleId::PadSilkscreenOverlap), 0);
    item.objects.insert(3, silk(299_999));
    assert_eq!(count(&item, RuleId::PadSilkscreenOverlap), 1);
    item.objects.insert(4, courtyard(-400_000, 0));
    assert_eq!(count(&item, RuleId::FootprintCourtyardEnclosure), 0);
    item.objects.insert(2, courtyard(-200_000, 299_999));
    assert_eq!(count(&item, RuleId::FootprintCourtyardEnclosure), 1);
}

/// Non-rectangular and multi-shape courtyards catch protrusions that corner or angular sampling
/// would miss: a gap between two courtyard rectangles under a pad, an L-shaped concave polyline
/// whose inner reflex vertex enters a pad whose four corners stay inside, and a circular pad
/// protruding 5 um across a slanted polygon edge oriented halfway between 22.5-degree samples.
#[test]
fn multi_shape_concave_and_slanted_courtyard_protrusions_are_caught() {
    let setup = |pad1: RectPad, pad2: RectPad, fab_center: Point| {
        let mut editor = crate::authoring::Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        editor.execute(editor.revision(), Action::Replace { object: 1, primitive: Primitive::Pad { pad: pad1 } }).unwrap();
        editor.execute(editor.revision(), Action::Replace { object: 2, primitive: Primitive::Pad { pad: pad2 } }).unwrap();
        let fab = GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Fabrication,
            center: fab_center,
            width_nm: 200_000,
            height_nm: 200_000,
            rotation: 0,
        };
        editor.execute(editor.revision(), Action::Replace { object: 3, primitive: Primitive::Outline { graphic: fab } }).unwrap();
        editor
    };

    // 1. Two courtyard rectangles with a 0.10 mm gap (x in (0, 100_000)) under a 1.0 x 0.5 mm pad.
    let pad1 = land("1", 50_000, (1_000_000, 500_000), PadShape::Rectangle, None);
    let pad2 = land("2", 1_200_000, (500_000, 500_000), PadShape::Rectangle, None);
    let mut gap = setup(pad1, pad2, Point { x_nm: -1_000_000, y_nm: 0 });
    let left = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: -1_000_000, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 2_000_000,
        rotation: 0,
    };
    let right = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 1_050_000, y_nm: 0 },
        width_nm: 1_900_000,
        height_nm: 2_000_000,
        rotation: 0,
    };
    gap.execute(gap.revision(), Action::Insert { primitive: Primitive::Outline { graphic: left } }).unwrap();
    gap.execute(gap.revision(), Action::Insert { primitive: Primitive::Outline { graphic: right } }).unwrap();
    let report = check(&Capture::from_item(&gap.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    assert_eq!(report.findings()[0].measured.value, -50_000);

    // Cover the gap at both pad edges and at its anchor, leaving only an interior slit.
    for (bottom, top) in [(-1_000_000, 50_000), (100_000, 1_000_000)] {
        let graphic = GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center: Point { x_nm: 50_000, y_nm: (bottom + top) / 2 },
            width_nm: 300_000,
            height_nm: top - bottom,
            rotation: 0,
        };
        gap.execute(gap.revision(), Action::Insert { primitive: Primitive::Outline { graphic } }).unwrap();
    }
    let report = check(&Capture::from_item(&gap.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert!(report.findings()[0].measured.value < 0);

    // 2. Concave L-shaped closed-polyline courtyard: all four corners of pad 1 lie inside the L,
    //    while the inner reflex corner (0, 0) penetrates the pad interior.
    let straddle = RectPad {
        center: Point { x_nm: -150_000, y_nm: 150_000 },
        rotation: 135,
        ..land("1", -150_000, (1_200_000, 500_000), PadShape::Rectangle, None)
    };
    let inside =
        RectPad { center: Point { x_nm: -1_200_000, y_nm: 1_200_000 }, ..land("2", -1_200_000, (400_000, 400_000), PadShape::Rectangle, None) };
    let mut concave = setup(straddle, inside, Point { x_nm: -1_200_000, y_nm: 1_200_000 });
    let l_shape = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic {
            geometry: Geometry::Polyline {
                points: vec![
                    Point { x_nm: -2_000_000, y_nm: -2_000_000 },
                    Point { x_nm: 0, y_nm: -2_000_000 },
                    Point { x_nm: 0, y_nm: 0 },
                    Point { x_nm: 2_000_000, y_nm: 0 },
                    Point { x_nm: 2_000_000, y_nm: 2_000_000 },
                    Point { x_nm: -2_000_000, y_nm: 2_000_000 },
                ],
                closed: true,
            },
            stroke_nm: 50_000,
            fill: Fill::None,
        },
    };
    concave.execute(concave.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: l_shape } }).unwrap();
    let report = check(&Capture::from_item(&concave.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    assert!(report.findings()[0].measured.value < 0);

    // 3. Circular pad (r = 500 um) protruding ~5 um past a slanted polygon edge at 11.25 degrees.
    let circle_pad = land("1", 0, (1_000_000, 1_000_000), PadShape::Circle, None);
    let safe_pad = land("2", -1_200_000, (400_000, 400_000), PadShape::Circle, None);
    let mut slanted = setup(circle_pad, safe_pad, Point { x_nm: -1_200_000, y_nm: 0 });
    let slanted_poly = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic {
            geometry: Geometry::Polyline {
                points: vec![
                    Point { x_nm: -2_000_000, y_nm: -2_000_000 },
                    Point { x_nm: 894_756, y_nm: -2_000_000 },
                    Point { x_nm: 114_396, y_nm: 2_000_000 },
                    Point { x_nm: -2_000_000, y_nm: 2_000_000 },
                ],
                closed: true,
            },
            stroke_nm: 50_000,
            fill: Fill::None,
        },
    };
    slanted.execute(slanted.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: slanted_poly } }).unwrap();
    let report = check(&Capture::from_item(&slanted.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    assert_eq!(report.findings()[0].measured.value, -4_761);

    // 4. Two abutting courtyard rectangles ([-2, 0] + [0, 2] x [-1, 1] mm) cleanly enclose a
    //    1.0 x 0.5 mm pad centred on the shared seam at (0, 0).
    let seam_pad = land("1", 0, (1_000_000, 500_000), PadShape::Rectangle, None);
    let side_pad = land("2", 1_200_000, (400_000, 400_000), PadShape::Rectangle, None);
    let mut abutting = setup(seam_pad, side_pad, Point { x_nm: -1_000_000, y_nm: 0 });
    let left_abut = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: -1_000_000, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 2_000_000,
        rotation: 0,
    };
    let right_abut = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 1_000_000, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 2_000_000,
        rotation: 0,
    };
    abutting.execute(abutting.revision(), Action::Insert { primitive: Primitive::Outline { graphic: left_abut } }).unwrap();
    abutting.execute(abutting.revision(), Action::Insert { primitive: Primitive::Outline { graphic: right_abut } }).unwrap();
    assert!(check(&Capture::from_item(&abutting.snapshot()).unwrap()).is_clean());

    // 5. Two overlapping rectangles forming an L-shape ([-2, 0] x [-2, 2] + [-0.5, 2] x [0, 2] mm,
    //    notch at x > 0, y < 0) catch the 135-degree pad straddling the notch at (0, 0).
    let notch_pad = RectPad {
        center: Point { x_nm: -150_000, y_nm: 150_000 },
        rotation: 135,
        ..land("1", -150_000, (1_200_000, 500_000), PadShape::Rectangle, None)
    };
    let safe_l_pad =
        RectPad { center: Point { x_nm: -1_200_000, y_nm: 1_200_000 }, ..land("2", -1_200_000, (400_000, 400_000), PadShape::Rectangle, None) };
    let mut overlap_l = setup(notch_pad, safe_l_pad, Point { x_nm: -1_200_000, y_nm: 1_200_000 });
    let vert_bar = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: -1_000_000, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 4_000_000,
        rotation: 0,
    };
    let horiz_bar = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 750_000, y_nm: 1_000_000 },
        width_nm: 2_500_000,
        height_nm: 2_000_000,
        rotation: 0,
    };
    overlap_l.execute(overlap_l.revision(), Action::Insert { primitive: Primitive::Outline { graphic: vert_bar } }).unwrap();
    overlap_l.execute(overlap_l.revision(), Action::Insert { primitive: Primitive::Outline { graphic: horiz_bar } }).unwrap();
    let report = check(&Capture::from_item(&overlap_l.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    assert!(report.findings()[0].measured.value < 0);

    // 6. Circle (r = 1 mm at origin) plus a disjoint rectangle (x in [3, 4], y in [-0.5, 0.5] mm)
    //    catches a 1.0 mm circular pad at (0.8, 0) mm protruding 0.3 mm past the circle arc.
    let arc_pad = land("1", 800_000, (1_000_000, 1_000_000), PadShape::Circle, None);
    let far_pad = land("2", 3_500_000, (400_000, 400_000), PadShape::Circle, None);
    let circle_cy = Artwork {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        graphic: Graphic {
            geometry: Geometry::Circle { center: Point { x_nm: 0, y_nm: 0 }, radius_nm: 1_000_000 },
            stroke_nm: 50_000,
            fill: Fill::None,
        },
    };
    let mut circle_disjoint = setup(arc_pad.clone(), far_pad, Point { x_nm: 0, y_nm: 0 });
    let disjoint_rect = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 3_500_000, y_nm: 0 },
        width_nm: 1_000_000,
        height_nm: 1_000_000,
        rotation: 0,
    };
    circle_disjoint.execute(circle_disjoint.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: circle_cy.clone() } }).unwrap();
    circle_disjoint.execute(circle_disjoint.revision(), Action::Insert { primitive: Primitive::Outline { graphic: disjoint_rect } }).unwrap();
    let report = check(&Capture::from_item(&circle_disjoint.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    assert_eq!(report.findings()[0].measured.value, -300_000);

    // 7. Circle (r = 1 mm at origin) overlapping a left-side rectangle (x in [-2, 0], y in [-1, 1] mm)
    //    still catches the 1.0 mm circular pad at (0.8, 0) mm protruding through the exposed right arc,
    //    while overlapping a right-side rectangle (x in [0, 2], y in [-1.5, 1.5] mm) encloses it cleanly.
    let left_pad = land("2", -1_000_000, (400_000, 400_000), PadShape::Circle, None);
    let mut circle_overlap_out = setup(arc_pad.clone(), left_pad, Point { x_nm: 0, y_nm: 0 });
    let left_overlap = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: -1_000_000, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 2_000_000,
        rotation: 0,
    };
    circle_overlap_out
        .execute(circle_overlap_out.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: circle_cy.clone() } })
        .unwrap();
    circle_overlap_out.execute(circle_overlap_out.revision(), Action::Insert { primitive: Primitive::Outline { graphic: left_overlap } }).unwrap();
    let report = check(&Capture::from_item(&circle_overlap_out.snapshot()).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    assert_eq!(report.findings()[0].measured.value, -300_000);

    let inner_pad = land("2", -300_000, (400_000, 400_000), PadShape::Circle, None);
    let mut circle_overlap_in = setup(arc_pad, inner_pad, Point { x_nm: 0, y_nm: 0 });
    let right_overlap = GraphicRect {
        height_min_nm: None,
        height_max_nm: None,
        purpose: GraphicPurpose::Courtyard,
        center: Point { x_nm: 1_000_000, y_nm: 0 },
        width_nm: 2_000_000,
        height_nm: 3_000_000,
        rotation: 0,
    };
    circle_overlap_in.execute(circle_overlap_in.revision(), Action::Insert { primitive: Primitive::Artwork { artwork: circle_cy } }).unwrap();
    circle_overlap_in.execute(circle_overlap_in.revision(), Action::Insert { primitive: Primitive::Outline { graphic: right_overlap } }).unwrap();
    assert!(check(&Capture::from_item(&circle_overlap_in.snapshot()).unwrap()).is_clean());
}

/// Polygon, compound, chamfered-rectangle and trapezoid pads use their native geometry — not their
/// anchor `width_nm x height_nm` bounding rectangle — for both courtyard enclosure and silkscreen
/// overlap checks.
#[test]
fn polygon_compound_chamfered_and_trapezoid_pads_use_native_geometry_for_courtyard_and_silkscreen() {
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive as CompoundPrim};

    let build = |pad1: RectPad, pad2: RectPad| {
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.objects.insert(1, Primitive::Pad { pad: pad1 });
        item.objects.insert(2, Primitive::Pad { pad: pad2 });
        let fab = GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Fabrication,
            center: Point { x_nm: 0, y_nm: 0 },
            width_nm: 100_000,
            height_nm: 100_000,
            rotation: 0,
        };
        item.objects.insert(3, Primitive::Outline { graphic: fab });
        item
    };
    let safe_pad2 = land("2", 0, (400_000, 400_000), PadShape::Circle, None);
    let rect_cy = |center: Point, width_nm: i64, height_nm: i64| Primitive::Outline {
        graphic: GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            center,
            width_nm,
            height_nm,
            rotation: 0,
        },
    };
    let circle_cy = |radius_nm: i64| Primitive::Artwork {
        artwork: Artwork {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Courtyard,
            graphic: Graphic { geometry: Geometry::Circle { center: Point { x_nm: 0, y_nm: 0 }, radius_nm }, stroke_nm: 50_000, fill: Fill::None },
        },
    };

    // 1. Polygon: concave L-shaped pad (stroke_nm = 0) clears silkscreen inside its top-right notch
    //    while flagging silkscreen on its vertical leg; convex stroked diamond extends past width/height.
    let l_poly = land(
        "1",
        0,
        (1_000_000, 1_000_000),
        PadShape::Polygon {
            points: vec![
                Point { x_nm: -500_000, y_nm: -500_000 },
                Point { x_nm: 500_000, y_nm: -500_000 },
                Point { x_nm: 500_000, y_nm: 0 },
                Point { x_nm: 0, y_nm: 0 },
                Point { x_nm: 0, y_nm: 500_000 },
                Point { x_nm: -500_000, y_nm: 500_000 },
            ]
            .into(),
            stroke_nm: 0,
        },
        None,
    );
    let mut concave_clean = build(l_poly.clone(), safe_pad2.clone());
    concave_clean.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 2_000_000, 2_000_000));
    concave_clean.objects.insert(
        5,
        Primitive::Silkscreen {
            path: SilkPath { points: vec![Point { x_nm: 250_000, y_nm: 250_000 }, Point { x_nm: 400_000, y_nm: 250_000 }], closed: false },
        },
    );
    let report = check(&Capture::from_item(&concave_clean).unwrap());
    assert!(report.is_clean(), "concave notch silkscreen should be clean: {:?}", report.findings());

    let mut concave_hit = build(l_poly, safe_pad2.clone());
    concave_hit.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 2_000_000, 2_000_000));
    concave_hit.objects.insert(
        5,
        Primitive::Silkscreen {
            path: SilkPath { points: vec![Point { x_nm: -300_000, y_nm: 250_000 }, Point { x_nm: -150_000, y_nm: 250_000 }], closed: false },
        },
    );
    assert_eq!(rules(&check(&Capture::from_item(&concave_hit).unwrap())), [RuleId::PadSilkscreenOverlap]);

    // Stroked convex diamond polygon: vertices at ±600 um + 100 um half-stroke = ±700 um extent,
    // even though width_nm/height_nm are 400 um.
    let mut stroked_poly = land(
        "1",
        0,
        (400_000, 400_000),
        PadShape::Polygon {
            points: vec![
                Point { x_nm: 0, y_nm: -600_000 },
                Point { x_nm: 600_000, y_nm: 0 },
                Point { x_nm: 0, y_nm: 600_000 },
                Point { x_nm: -600_000, y_nm: 0 },
            ]
            .into(),
            stroke_nm: 200_000,
        },
        None,
    );
    // The copper includes the stroke; the paste uses just the diamond (~66% coverage).
    stroked_poly.process = Some(Process { paste_margin_nm: Some(-100_000), ..Default::default() });
    let mut poly_cy_fit = build(stroked_poly.clone(), safe_pad2.clone());
    poly_cy_fit.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 1_400_000, 1_400_000));
    assert!(check(&Capture::from_item(&poly_cy_fit).unwrap()).is_clean());
    let mut poly_cy_tight = build(stroked_poly.clone(), safe_pad2.clone());
    poly_cy_tight.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 1_399_998, 1_400_000));
    let report = check(&Capture::from_item(&poly_cy_tight).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -1);
    let mut poly_circle_fit = build(stroked_poly.clone(), safe_pad2.clone());
    poly_circle_fit.objects.insert(4, circle_cy(700_000));
    assert!(check(&Capture::from_item(&poly_circle_fit).unwrap()).is_clean());
    let mut poly_circle_tight = build(stroked_poly, safe_pad2.clone());
    poly_circle_tight.objects.insert(4, circle_cy(699_999));
    let report = check(&Capture::from_item(&poly_circle_tight).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -1);

    // 2. Compound pad: 600 x 600 um anchor with a round-capped arm extending to x = +800 um.
    let compound_pad = land(
        "1",
        0,
        (600_000, 600_000),
        PadShape::Compound {
            geometry: Arc::new(CompoundPad {
                anchor: Anchor::Rectangle,
                primitives: vec![CompoundPrim::Line { start: Point { x_nm: 0, y_nm: 0 }, end: Point { x_nm: 700_000, y_nm: 0 }, stroke_nm: 200_000 }],
            }),
            offset_nm: 0,
            paste_anchor_height_nm: None,
        },
        None,
    );
    // Courtyard covering only the 600 x 600 anchor fails by -400 um because of the arm to +800 um.
    let mut comp_protrudes = build(compound_pad.clone(), safe_pad2.clone());
    comp_protrudes.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 800_000, 800_000));
    let report = check(&Capture::from_item(&comp_protrudes).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -400_000);
    assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);

    // Courtyard [-400, +800] x [-400, +400] um encloses the circular arc tip cleanly; circle r = 800 vs 799.999 um is exact.
    let mut comp_fit = build(compound_pad.clone(), safe_pad2.clone());
    comp_fit.objects.insert(4, rect_cy(Point { x_nm: 200_000, y_nm: 0 }, 1_200_000, 800_000));
    assert!(check(&Capture::from_item(&comp_fit).unwrap()).is_clean());
    let mut comp_circle_fit = build(compound_pad.clone(), safe_pad2.clone());
    comp_circle_fit.objects.insert(4, circle_cy(800_000));
    assert!(check(&Capture::from_item(&comp_circle_fit).unwrap()).is_clean());
    let mut comp_circle_tight = build(compound_pad.clone(), safe_pad2.clone());
    comp_circle_tight.objects.insert(4, circle_cy(799_999));
    let report = check(&Capture::from_item(&comp_circle_tight).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -1);

    // Silkscreen at x = +875 um clears the round arm tip (+800 um + 75 um half-stroke); x = +874.999 um flags -1 nm.
    let mut comp_silk_ok = build(compound_pad.clone(), safe_pad2.clone());
    comp_silk_ok.objects.insert(4, rect_cy(Point { x_nm: 200_000, y_nm: 0 }, 2_000_000, 2_000_000));
    comp_silk_ok.objects.insert(
        5,
        Primitive::Silkscreen {
            path: SilkPath { points: vec![Point { x_nm: 875_000, y_nm: -100_000 }, Point { x_nm: 875_000, y_nm: 100_000 }], closed: false },
        },
    );
    assert!(check(&Capture::from_item(&comp_silk_ok).unwrap()).is_clean());
    let mut comp_silk_hit = build(compound_pad.clone(), safe_pad2.clone());
    comp_silk_hit.objects.insert(4, rect_cy(Point { x_nm: 200_000, y_nm: 0 }, 2_000_000, 2_000_000));
    comp_silk_hit.objects.insert(
        5,
        Primitive::Silkscreen {
            path: SilkPath { points: vec![Point { x_nm: 874_999, y_nm: -100_000 }, Point { x_nm: 874_999, y_nm: 100_000 }], closed: false },
        },
    );
    assert_eq!(measured(&check(&Capture::from_item(&comp_silk_hit).unwrap()), RuleId::PadSilkscreenOverlap), [("1".into(), -1)]);

    // Multi-shape/polygon courtyard also tracks the protruding compound arm (outside anchor).
    let mut comp_poly_cy = build(compound_pad.clone(), safe_pad2.clone());
    comp_poly_cy.objects.insert(
        4,
        Primitive::Artwork {
            artwork: Artwork {
                height_min_nm: None,
                height_max_nm: None,
                purpose: GraphicPurpose::Courtyard,
                graphic: Graphic {
                    geometry: Geometry::Polyline {
                        points: vec![
                            Point { x_nm: -600_000, y_nm: -600_000 },
                            Point { x_nm: 600_000, y_nm: -600_000 },
                            Point { x_nm: 600_000, y_nm: 600_000 },
                            Point { x_nm: -600_000, y_nm: 600_000 },
                        ],
                        closed: true,
                    },
                    stroke_nm: 50_000,
                    fill: Fill::None,
                },
            },
        },
    );
    let report = check(&Capture::from_item(&comp_poly_cy).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -200_000);

    // Filled silkscreen rectangle over the protruding compound arm (outside the anchor) is caught.
    let mut comp_filled = build(compound_pad, safe_pad2.clone());
    comp_filled.objects.insert(4, rect_cy(Point { x_nm: 200_000, y_nm: 0 }, 2_000_000, 2_000_000));
    comp_filled.objects.insert(
        5,
        Primitive::Artwork {
            artwork: Artwork {
                height_min_nm: None,
                height_max_nm: None,
                purpose: GraphicPurpose::Silkscreen,
                graphic: Graphic {
                    geometry: Geometry::Rectangle { min: Point { x_nm: 550_000, y_nm: -50_000 }, max: Point { x_nm: 650_000, y_nm: 50_000 } },
                    stroke_nm: 10_000,
                    fill: Fill::Solid,
                },
            },
        },
    );
    assert_eq!(rules(&check(&Capture::from_item(&comp_filled).unwrap())), [RuleId::PadSilkscreenOverlap]);

    // 3. ChamferedRectangle: 1.0 x 1.0 mm with 50% chamfers on all 4 corners -> diamond of radius 500 um.
    let chamfer_pad = land(
        "1",
        0,
        (1_000_000, 1_000_000),
        PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 500_000, chamfered: [true; 4], offset_nm: 0 },
        None,
    );
    let mut chamf_circle = build(chamfer_pad.clone(), safe_pad2.clone());
    chamf_circle.objects.insert(4, circle_cy(500_000));
    assert!(check(&Capture::from_item(&chamf_circle).unwrap()).is_clean(), "chamfered corners fit inside r=500 um circle");
    let mut chamf_silk_corner = build(chamfer_pad.clone(), safe_pad2.clone());
    chamf_silk_corner.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 2_000_000, 2_000_000));
    chamf_silk_corner.objects.insert(
        5,
        Primitive::Silkscreen {
            path: SilkPath { points: vec![Point { x_nm: 400_000, y_nm: 400_000 }, Point { x_nm: 450_000, y_nm: 450_000 }], closed: false },
        },
    );
    assert!(check(&Capture::from_item(&chamf_silk_corner).unwrap()).is_clean(), "cut corner avoids false silkscreen overlap");
    let mut chamf_silk_hit = build(chamfer_pad, safe_pad2.clone());
    chamf_silk_hit.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 2_000_000, 2_000_000));
    chamf_silk_hit.objects.insert(
        5,
        Primitive::Silkscreen {
            path: SilkPath { points: vec![Point { x_nm: 200_000, y_nm: 200_000 }, Point { x_nm: 300_000, y_nm: 200_000 }], closed: false },
        },
    );
    assert_eq!(rules(&check(&Capture::from_item(&chamf_silk_hit).unwrap())), [RuleId::PadSilkscreenOverlap]);

    // 4. Trapezoid: 1.0 x 1.0 mm with delta_nm = [400_000, 0] widens left edge to y in [-700, +700] um
    //    and narrows right edge to y in [-300, +300] um.
    let mut trap_pad = land("1", 0, (1_000_000, 1_000_000), PadShape::Trapezoid { delta_nm: [400_000, 0], offset_nm: 0 }, None);
    trap_pad.process = Some(Process { paste_margin_nm: Some(-100_000), ..Default::default() });
    let mut trap_protrudes = build(trap_pad.clone(), safe_pad2.clone());
    trap_protrudes.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 1_200_000, 1_000_000));
    let report = check(&Capture::from_item(&trap_protrudes).unwrap());
    assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure]);
    assert_eq!(report.findings()[0].measured.value, -200_000);

    let mut trap_fit = build(trap_pad.clone(), safe_pad2.clone());
    trap_fit.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 1_200_000, 1_400_000));
    // Silkscreen in the tapered right corner (inside 1.0 x 1.0 mm box, outside trapezoid) is clean.
    trap_fit.objects.insert(
        5,
        Primitive::Silkscreen {
            path: SilkPath { points: vec![Point { x_nm: 450_000, y_nm: 450_000 }, Point { x_nm: 480_000, y_nm: 450_000 }], closed: false },
        },
    );
    assert!(check(&Capture::from_item(&trap_fit).unwrap()).is_clean());

    // Silkscreen across the widened left edge (outside 1.0 x 1.0 mm box, inside trapezoid) is flagged.
    let mut trap_hit = build(trap_pad, safe_pad2);
    trap_hit.objects.insert(4, rect_cy(Point { x_nm: 0, y_nm: 0 }, 1_200_000, 1_600_000));
    trap_hit.objects.insert(
        5,
        Primitive::Silkscreen {
            path: SilkPath { points: vec![Point { x_nm: -450_000, y_nm: 650_000 }, Point { x_nm: -400_000, y_nm: 650_000 }], closed: false },
        },
    );
    assert_eq!(rules(&check(&Capture::from_item(&trap_hit).unwrap())), [RuleId::PadSilkscreenOverlap]);
}

/// Polygon and analytic (`Trapezoid`, `ChamferedRectangle`, `Compound`) pads that sit outside a
/// polygon or multi-shape courtyard while touching its boundary at their anchor vertex must still
/// fail `footprint.courtyard.enclosure`, while inside-touching pads remain clean at 0 nm.
#[test]
fn outside_boundary_touching_polygon_and_analytic_pads_fail_courtyard_enclosure() {
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive as CompoundPrim};

    let cy_verts = [(0., 0.), (1_000_000., 0.), (1_000_000., 1_000_000.), (0., 1_000_000.)];
    let build = |pad1: RectPad, multi_shape: bool| {
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.objects.insert(1, Primitive::Pad { pad: pad1 });
        let mut pad2 = land("2", 300_000, (400_000, 400_000), PadShape::Circle, None);
        pad2.center = Point { x_nm: 300_000, y_nm: 500_000 };
        item.objects.insert(2, Primitive::Pad { pad: pad2 });
        let fab = GraphicRect {
            height_min_nm: None,
            height_max_nm: None,
            purpose: GraphicPurpose::Fabrication,
            center: Point { x_nm: 500_000, y_nm: 500_000 },
            width_nm: 100_000,
            height_nm: 100_000,
            rotation: 0,
        };
        item.objects.insert(3, Primitive::Outline { graphic: fab });
        if multi_shape {
            // Two overlapping courtyard rectangles spanning [0, 1_000_000] x [0, 1_000_000].
            item.objects.insert(
                4,
                Primitive::Outline {
                    graphic: GraphicRect {
                        height_min_nm: None,
                        height_max_nm: None,
                        purpose: GraphicPurpose::Courtyard,
                        center: Point { x_nm: 300_000, y_nm: 500_000 },
                        width_nm: 600_000,
                        height_nm: 1_000_000,
                        rotation: 0,
                    },
                },
            );
            item.objects.insert(
                5,
                Primitive::Outline {
                    graphic: GraphicRect {
                        height_min_nm: None,
                        height_max_nm: None,
                        purpose: GraphicPurpose::Courtyard,
                        center: Point { x_nm: 700_000, y_nm: 500_000 },
                        width_nm: 600_000,
                        height_nm: 1_000_000,
                        rotation: 0,
                    },
                },
            );
        } else {
            item.objects.insert(
                4,
                Primitive::Artwork {
                    artwork: Artwork {
                        height_min_nm: None,
                        height_max_nm: None,
                        purpose: GraphicPurpose::Courtyard,
                        graphic: Graphic {
                            geometry: Geometry::Polyline {
                                points: vec![
                                    Point { x_nm: 0, y_nm: 0 },
                                    Point { x_nm: 1_000_000, y_nm: 0 },
                                    Point { x_nm: 1_000_000, y_nm: 1_000_000 },
                                    Point { x_nm: 0, y_nm: 1_000_000 },
                                ],
                                closed: true,
                            },
                            stroke_nm: 50_000,
                            fill: Fill::None,
                        },
                    },
                },
            );
        }
        item
    };
    let anchor_of = |pad: &RectPad| {
        let mut work = Budget::work(MAX_WORK);
        let raw = pad.mounting_land().unwrap();
        let measured = MeasuredLand::from_offset(pad, raw, &mut work).unwrap().unwrap();
        measured.anchor_points()[0]
    };

    // 1. Polygon pad (stroke_nm = 0) completely outside [0, 1_000_000]^2 with anchor vertex on x = 1_000_000.
    let poly_outside = land(
        "1",
        0,
        (500_000, 500_000),
        PadShape::Polygon {
            points: vec![
                Point { x_nm: 1_000_000, y_nm: 200_000 },
                Point { x_nm: 1_500_000, y_nm: 200_000 },
                Point { x_nm: 1_500_000, y_nm: 700_000 },
                Point { x_nm: 1_000_000, y_nm: 700_000 },
            ]
            .into(),
            stroke_nm: 0,
        },
        None,
    );
    assert!(polygon_signed_margin(&cy_verts, anchor_of(&poly_outside)).abs() <= 1e-6);
    for multi in [false, true] {
        let report = check(&Capture::from_item(&build(poly_outside.clone(), multi)).unwrap());
        assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure], "polygon multi={multi}");
        assert_eq!(report.findings()[0].measured.value, -500_000, "polygon multi={multi}");
        assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
    }
    // Positive control: inside-touching polygon pad with anchor on x = 1_000_000 stays clean.
    let poly_inside = land(
        "1",
        0,
        (500_000, 500_000),
        PadShape::Polygon {
            points: vec![
                Point { x_nm: 1_000_000, y_nm: 200_000 },
                Point { x_nm: 1_000_000, y_nm: 700_000 },
                Point { x_nm: 500_000, y_nm: 700_000 },
                Point { x_nm: 500_000, y_nm: 200_000 },
            ]
            .into(),
            stroke_nm: 0,
        },
        None,
    );
    assert!(polygon_signed_margin(&cy_verts, anchor_of(&poly_inside)).abs() <= 1e-6);
    for multi in [false, true] {
        let report = check(&Capture::from_item(&build(poly_inside.clone(), multi)).unwrap());
        assert!(report.is_clean(), "inside-touching polygon multi={multi}: {:?}", report.findings());
    }

    // 2. Analytic pads (Trapezoid, ChamferedRectangle, Compound) shifted so their outer anchor
    //    vertex touches a side of [0, 1_000_000]^2 while the entire pad lies outside.
    let compound_arm = CompoundPrim::Line { start: Point { x_nm: 0, y_nm: 0 }, end: Point { x_nm: 200_000, y_nm: 0 }, stroke_nm: 400_000 };
    let analytic_cases: [(&str, RectPad); 3] = [
        ("trapezoid", land("1", 0, (500_000, 500_000), PadShape::Trapezoid { delta_nm: [100_000, 0], offset_nm: 0 }, None)),
        (
            "chamfered",
            land(
                "1",
                0,
                (500_000, 500_000),
                PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 200_000, chamfered: [true; 4], offset_nm: 0 },
                None,
            ),
        ),
        (
            "compound",
            land(
                "1",
                0,
                (400_000, 400_000),
                PadShape::Compound {
                    geometry: Arc::new(CompoundPad { anchor: Anchor::Rectangle, primitives: vec![compound_arm] }),
                    offset_nm: 0,
                    paste_anchor_height_nm: None,
                },
                None,
            ),
        ),
    ];
    for (label, base_pad) in analytic_cases {
        let mut work = Budget::work(MAX_WORK);
        let raw = base_pad.mounting_land().unwrap();
        let measured = MeasuredLand::from_offset(&base_pad, raw, &mut work).unwrap().unwrap();
        let (ax, ay) = measured.anchor_points()[0];
        let pts = pad_boundary_points(&measured);
        let min_x = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min).round() as i64;
        let max_x = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max).round() as i64;
        let min_y = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min).round() as i64;
        let max_y = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max).round() as i64;

        let mut outside = base_pad.clone();
        let (center, expected_margin) = if (ax - min_x as f64).abs() <= 1. {
            (Point { x_nm: 1_000_000 - min_x, y_nm: 500_000 }, -(max_x - min_x))
        } else if (ax - max_x as f64).abs() <= 1. {
            (Point { x_nm: -max_x, y_nm: 500_000 }, -(max_x - min_x))
        } else if (ay - min_y as f64).abs() <= 1. {
            (Point { x_nm: 500_000, y_nm: 1_000_000 - min_y }, -(max_y - min_y))
        } else {
            (Point { x_nm: 500_000, y_nm: -max_y }, -(max_y - min_y))
        };
        outside.center = center;
        assert!(polygon_signed_margin(&cy_verts, anchor_of(&outside)).abs() <= 1e-3, "{label} anchor should lie on courtyard boundary");
        for multi in [false, true] {
            let report = check(&Capture::from_item(&build(outside.clone(), multi)).unwrap());
            assert_eq!(rules(&report), [RuleId::FootprintCourtyardEnclosure], "{label} outside multi={multi}");
            assert_eq!(report.findings()[0].measured.value, i128::from(expected_margin), "{label} outside multi={multi}");
            assert_eq!(report.findings()[0].occurrences, [PadOccurrenceRef { index: 1, ordinal: 1 }]);
        }

        // Positive control: same analytic pad placed inside [0, 1_000_000]^2 touching x = 1_000_000 stays clean.
        let mut inside = base_pad;
        inside.center = Point { x_nm: 1_000_000 - max_x, y_nm: 500_000 };
        for multi in [false, true] {
            let report = check(&Capture::from_item(&build(inside.clone(), multi)).unwrap());
            assert!(report.is_clean(), "{label} inside multi={multi}: {:?}", report.findings());
        }
    }
}

/// A format-1 footprint with an explicit null height key is rejected by `library.check`,
/// while a valid format-22 footprint with null height keys is accepted.
#[test]
fn historical_null_height_keys_are_rejected_by_library_check() {
    let mut fixture = fixture();
    let mut historical: Value = serde_json::from_str(&fixture.documents[&fixture.footprint_path]).unwrap();
    historical["format"] = json!("pcbcraft-footprint/1");
    historical["graphics"] = json!([{
        "purpose": "courtyard",
        "center": {"x_nm": 0, "y_nm": 0},
        "width_nm": 4_000_000,
        "height_nm": 2_000_000,
        "rotation": 0,
        "height_max_nm": null
    }]);
    let documents = edited(&fixture, |_| historical.to_string());
    assert!(matches!(
        Capture::from_documents(&documents, fixture.session.libraries()),
        Err(CheckError::UnsupportedFormat { ref file, ref format }) if file == &fixture.footprint_path && format == "pcbcraft-footprint/1"
    ));
    let refused = fixture.session.execute(CHECK, &json!({"documents": documents})).unwrap_err();
    assert!(matches!(refused, CommandError::InvalidParams(message) if message.contains("pcbcraft-footprint/1")));

    historical["format"] = json!(crate::board::definition::CURRENT_FORMAT);
    let current_docs = edited(&fixture, |_| historical.to_string());
    let clean = fixture.session.execute(CHECK, &json!({"documents": current_docs})).unwrap();
    assert_eq!(clean["findings"], json!([]));
}

/// Footprints with `courtyard_required: true`, pads, and no courtyard receive a nonblocking
/// `footprint.courtyard.missing` warning in `library.check` for both transported documents and
/// authoring drafts; footprints with an enclosing courtyard or with no pads
/// stay clean.
#[test]
fn missing_required_courtyard_is_reported_through_library_check() {
    let mut fixture = fixture();
    let base_documents = fixture.documents.clone();
    let footprint_path = fixture.footprint_path.clone();
    let make_doc = |required: bool, keep_pads: bool, courtyard: Option<&str>| {
        let mut value: Value = serde_json::from_str(&base_documents[&footprint_path]).unwrap();
        value["format"] = json!(crate::board::definition::CURRENT_FORMAT);
        if required {
            value["courtyard_required"] = json!(true);
        }
        if !keep_pads {
            value["pads"] = json!([]);
            value["non_plated_holes"] = json!([{"center": {"x_nm": 0, "y_nm": 0}, "diameter_nm": 1_000_000}]);
        }
        value["graphics"] = match courtyard {
            Some("graphics") => json!([{
                "purpose": "courtyard",
                "center": {"x_nm": 0, "y_nm": 0},
                "width_nm": 4_000_000,
                "height_nm": 4_000_000,
                "rotation": 0
            }]),
            _ => json!([]),
        };
        if courtyard == Some("artwork") {
            value["artwork"] = json!([{
                "purpose": "courtyard",
                "graphic": {
                    "geometry": {
                        "type": "rectangle",
                        "min": {"x_nm": -2_000_000, "y_nm": -2_000_000},
                        "max": {"x_nm": 2_000_000, "y_nm": 2_000_000}
                    },
                    "stroke_nm": 50_000,
                    "fill": "none"
                }
            }]);
        }
        let mut documents = base_documents.clone();
        documents.insert(footprint_path.clone(), value.to_string());
        documents
    };

    // Required, unique pads, no courtyard -> nonblocking warning finding.
    let missing_docs = make_doc(true, true, None);
    let report = fixture.session.execute(CHECK, &json!({"documents": missing_docs})).unwrap();
    assert_eq!(report["blocks_publish"], json!(false));
    assert_eq!(report["counts"], json!({"error": 0, "warning": 1, "info": 0}));
    assert_eq!(report["totals"]["footprint.courtyard.missing"], json!(1));
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["rule"], json!("footprint.courtyard.missing"));
    assert_eq!(findings[0]["severity"], json!("warning"));
    assert_eq!(findings[0]["measured"], json!({"value": 0, "unit": "count"}));
    assert_eq!(findings[0]["limit"], json!({"value": 1, "unit": "count", "comparator": "min"}));
    assert_eq!(
        findings[0]["subject"],
        json!({
            "kind": "footprint",
            "footprint": fixture.footprint,
            "source": {"kind": "document", "path": fixture.footprint_path}
        })
    );
    assert_eq!(findings[0]["occurrences"], json!([]));

    // Severity override to "info" is permitted (optional rule), and "error" sets blocks_publish.
    let as_info = fixture.session.execute(CHECK, &json!({"documents": missing_docs, "severity": {"footprint.courtyard.missing": "info"}})).unwrap();
    assert_eq!(as_info["findings"][0]["severity"], json!("info"));
    assert_eq!(as_info["counts"], json!({"error": 0, "warning": 0, "info": 1}));
    assert_eq!(as_info["blocks_publish"], json!(false));

    let as_error = fixture.session.execute(CHECK, &json!({"documents": missing_docs, "severity": {"footprint.courtyard.missing": "error"}})).unwrap();
    assert_eq!(as_error["findings"][0]["severity"], json!("error"));
    assert_eq!(as_error["counts"], json!({"error": 1, "warning": 0, "info": 0}));
    assert_eq!(as_error["blocks_publish"], json!(true));

    // The standards check also covers land patterns without an explicit requirement.
    let optional = fixture.session.execute(CHECK, &json!({"documents":make_doc(false, true, None)})).unwrap();
    assert_eq!(optional["totals"]["footprint.courtyard.missing"], 1);

    // Clean cases: courtyard drawn (graphics or artwork), or no pads.
    for (label, docs) in [
        ("courtyard rectangle", make_doc(true, true, Some("graphics"))),
        ("courtyard artwork", make_doc(true, true, Some("artwork"))),
        ("no pads", make_doc(true, false, None)),
    ] {
        let clean = fixture.session.execute(CHECK, &json!({"documents": docs})).unwrap();
        assert_eq!(clean["findings"], json!([]), "{label}: {clean}");
        assert_eq!(clean["blocks_publish"], json!(false), "{label}");
    }

    // Authoring draft checks carry courtyard_required and courtyard presence too.
    let mut draft = (*fixture.footprint_editor.snapshot()).clone();
    draft.objects.retain(|_, primitive| {
        !matches!(primitive, Primitive::Outline { graphic } if graphic.purpose == crate::board::definition::GraphicPurpose::Courtyard)
            && !matches!(primitive, Primitive::Artwork { artwork } if artwork.purpose == crate::board::definition::GraphicPurpose::Courtyard)
    });
    draft.courtyard_required = true;
    draft.refresh_footprint_format();
    let draft_report = fixture.session.execute(CHECK, &json!({"documents": {}, "item": draft})).unwrap();
    assert_eq!(draft_report["blocks_publish"], json!(false));
    assert_eq!(draft_report["counts"], json!({"error": 0, "warning": 1, "info": 0}));
    assert_eq!(draft_report["findings"].as_array().unwrap().len(), 1);
    assert_eq!(draft_report["findings"][0]["rule"], json!("footprint.courtyard.missing"));
    assert_eq!(draft_report["findings"][0]["subject"]["source"], json!({"kind": "draft"}));

    // Adding a courtyard outline to the draft makes it clean again and changes the capture digest.
    let mut editor = crate::authoring::Session::new(draft, false).unwrap();
    editor
        .execute(
            0,
            Action::Insert {
                primitive: Primitive::Outline {
                    graphic: crate::board::definition::GraphicRect {
                        purpose: crate::board::definition::GraphicPurpose::Courtyard,
                        center: Point { x_nm: 0, y_nm: 0 },
                        width_nm: 4_000_000,
                        height_nm: 4_000_000,
                        rotation: 0,
                        height_min_nm: None,
                        height_max_nm: None,
                    },
                },
            },
        )
        .unwrap();
    let clean_draft = fixture.session.execute(CHECK, &json!({"documents": {}, "item": editor.snapshot().as_ref()})).unwrap();
    assert_eq!(clean_draft["findings"], json!([]));
    assert_ne!(clean_draft["capture_digest"], draft_report["capture_digest"]);
}

/// The fixture documents with the transported symbol edited as JSON, raising an older document
/// to `pcbcraft-symbol/7`, the first format that lets pins share a contact.
fn edit_symbol(documents: &Documents, edit: impl FnOnce(&mut Value)) -> Documents {
    let mut documents = documents.clone();
    let text = documents.iter_mut().find(|(path, _)| path.starts_with("symbols/")).map(|(_, text)| text).unwrap();
    let mut value: Value = serde_json::from_str(text).unwrap();
    let version = |format: &Value| format.as_str().and_then(|format| format.strip_prefix("pcbcraft-symbol/")?.parse::<u32>().ok()).unwrap();
    if version(&value["format"]) < 7 {
        value["format"] = json!(crate::library::SYMBOL_FORMAT_V7);
    }
    edit(&mut value);
    *text = serde_json::to_string_pretty(&value).unwrap() + "\n";
    documents
}

/// Move terminal `moved` onto the contact of terminal `onto` in the first unit, and give each
/// listed terminal a name (or none) and an electrical type. A generator that rounds half-grid
/// pin positions onto one grid point writes such a symbol (#968).
fn stack_pins(documents: &Documents, moved: &str, onto: &str, terminals: &[(&str, Option<&str>, &str)]) -> Documents {
    edit_symbol(documents, |value| {
        let pins = value["units"][0]["pins"].as_array_mut().unwrap();
        let at = |terminal: &str| pins.iter().position(|pin| pin["terminal"] == terminal).unwrap();
        let (from, to) = (at(moved), at(onto));
        pins[from]["at_nm"] = pins[to]["at_nm"].clone();
        for (id, name, electrical_type) in terminals {
            let terminal = value["terminals"].as_array_mut().unwrap().iter_mut().find(|terminal| terminal["id"] == *id).unwrap();
            let fields = terminal.as_object_mut().unwrap();
            match name {
                Some(name) => fields.insert("name".into(), json!(name)),
                None => fields.remove("name"),
            };
            fields.insert("electrical_type".into(), json!(electrical_type));
        }
    })
}

/// The mixed-contact findings of a transported library.
fn contact_findings(documents: &Documents, catalog: &Catalog) -> Vec<Finding> {
    let report = check(&Capture::from_documents(documents, catalog).unwrap());
    report.findings().iter().filter(|finding| finding.rule == RuleId::SymbolContactMixed).cloned().collect()
}

/// Terminals 3 ("P3") and 4 ("P4") stacked on one contact are joined on every net that touches
/// it. The check warns once for that contact, names each terminal's number, name and type, and
/// still allows publication.
#[test]
fn differently_named_terminals_on_one_contact_are_a_warning() {
    let fixture = fixture();
    let documents = stack_pins(&fixture.documents, "4", "3", &[]);
    let capture = Capture::from_documents(&documents, fixture.session.libraries()).unwrap();
    let direct = check(&capture);
    let report = serde_json::to_value(&direct).unwrap();

    let [finding] = direct.findings() else { panic!("exactly one finding: {report}") };
    let (path, text) = documents.iter().find(|(path, _)| path.starts_with("symbols/")).unwrap();
    let symbol: Value = serde_json::from_str(text).unwrap();
    let pins = symbol["units"][0]["pins"].as_array().unwrap();
    let at = pins.iter().find(|pin| pin["terminal"] == "3").unwrap()["at_nm"].clone();
    let terminal = |id: &str| {
        let declared = symbol["terminals"].as_array().unwrap().iter().find(|terminal| terminal["id"] == id).unwrap();
        ContactTerminal {
            terminal: id.into(),
            name: declared["name"].as_str().map(Into::into),
            electrical_type: serde_json::from_value(declared["electrical_type"].clone()).unwrap(),
        }
    };
    assert_eq!(
        *finding,
        Finding {
            rule: RuleId::SymbolContactMixed,
            severity: Severity::Warning,
            subject: Subject::Contact {
                symbol: Reference { library: LIBRARY.into(), id: symbol["id"].as_str().unwrap().into(), revision: 1 },
                unit: symbol["units"][0]["id"].as_str().unwrap().into(),
                at_nm: serde_json::from_value(at).unwrap(),
                terminals: vec![terminal("3"), terminal("4")],
                source: CaptureSource::Document { path: path.clone() },
            },
            occurrences: Vec::new(),
            fabrication: Vec::new(),
            measured: Quantity { value: 2, unit: Unit::Count },
            limit: Limit { value: 1, unit: Unit::Count, comparator: Comparator::Max },
            basis: Basis::ProjectRule { doc: "docs/libraries/symbol-schema.md", section: "Identity and ownership" },
        }
    );
    assert_eq!(report["findings"][0]["rule"], "symbol.contact.mixed");
    assert_eq!(report["findings"][0]["subject"]["kind"], "contact");
    let declared = &symbol["terminals"].as_array().unwrap().iter().find(|terminal| terminal["id"] == "4").unwrap();
    assert_eq!(
        report["findings"][0]["subject"]["terminals"][1],
        json!({"terminal": "4", "name": declared["name"], "electrical_type": declared["electrical_type"]})
    );
    assert_eq!((direct.counts().warning, direct.counts().error), (1, 0));
    assert!(!direct.blocks_publish());
    assert_eq!(capture.contacts().len(), 1);
    // The same symbol with the pins apart is clean, and the contact changes the capture digest.
    let apart = Capture::from_documents(&fixture.documents, fixture.session.libraries()).unwrap();
    assert!(check(&apart).is_clean());
    assert_ne!(apart.digest(), capture.digest());
}

/// One stacked pair per case: terminals with the same name and electrical type stay silent
/// whatever their pin numbers, including two `power_out` and two unnamed terminals; a
/// different name or a different type, such as a `power_out` with a `power_in`, warns.
#[test]
fn stacked_contact_groups_by_name_and_electrical_type() {
    let fixture = fixture();
    let catalog = fixture.session.libraries();
    for (case, terminals, measured) in [
        ("same name and type", [("3", Some("GND"), "passive"), ("4", Some("GND"), "passive")], None),
        ("same name, power_in and passive", [("3", Some("VDD"), "power_in"), ("4", Some("VDD"), "passive")], Some(2)),
        ("same name, power_out and power_in", [("3", Some("VDD"), "power_out"), ("4", Some("VDD"), "power_in")], Some(2)),
        ("same name, two power_out", [("3", Some("VOUT"), "power_out"), ("4", Some("VOUT"), "power_out")], None),
        ("different names", [("3", Some("VDD12A"), "power_in"), ("4", Some("VDD25_OUT"), "power_in")], Some(2)),
        ("unnamed, same type", [("3", None, "passive"), ("4", None, "passive")], None),
        ("one unnamed", [("3", None, "passive"), ("4", Some("P4"), "passive")], Some(2)),
    ] {
        let findings = contact_findings(&stack_pins(&fixture.documents, "4", "3", &terminals), catalog);
        assert_eq!(findings.iter().map(|finding| finding.measured.value).collect::<Vec<_>>(), Vec::from_iter(measured), "{case}");
    }
    // A severity override changes the report but never the capture digest.
    let documents = stack_pins(&fixture.documents, "4", "3", &[]);
    let capture = Capture::from_documents(&documents, catalog).unwrap();
    let options = Options { severity: BTreeMap::from([("symbol.contact.mixed".to_owned(), Severity::Error)]), ..Options::default() };
    let raised = check_with(&capture, &options, RULES).unwrap();
    assert_eq!((raised.counts().error, raised.blocks_publish(), raised.capture_digest()), (1, true, capture.digest()));
}

/// Noted `.pcrelease.json` symbol, footprint and part records unwrap to the same findings as their
/// enclosed native documents while keeping the original path as the finding source, duplicate keys
/// in an enclosed symbol are still rejected, and malformed release wrappers fail as `Malformed`.
#[test]
fn library_check_unwraps_noted_symbol_footprint_and_part_and_refuses_malformed_wrappers() {
    use crate::library::revision_change::{Change, Reason};

    let fixture = fixture();
    let stacked = stack_pins(&fixture.documents, "4", "3", &[]);
    let symbol_text = stacked.iter().find(|(path, _)| path.starts_with("symbols/")).unwrap().1.clone();
    let footprint_text = repeat_pad(&stacked[&fixture.footprint_path], 2, 2_000_000);
    let Record::Part(part) = fixture.part_editor.record() else { panic!("part expected") };
    let mut saved_part = part.clone();
    saved_part.library = LIBRARY.into();
    let part_text = serde_json::to_string(&saved_part).unwrap();

    let (sym_path, fp_path, part_path) =
        ("symbols/sym.pcrelease.json".to_owned(), "footprints/fp.pcrelease.json".to_owned(), "parts/part.pcrelease.json".to_owned());
    let manifest = fixture.documents["library.json"].clone();
    let plain_docs = Documents::from([
        ("library.json".into(), manifest.clone()),
        (sym_path.clone(), symbol_text.clone()),
        (fp_path.clone(), footprint_text.clone()),
        (part_path.clone(), part_text.clone()),
    ]);
    let change = Change { reason: Reason::ErrorFix, note: "Fix pin labels and pad map".into() };
    let noted_docs = Documents::from([
        ("library.json".into(), manifest),
        (sym_path.clone(), change.encode_record(&symbol_text).unwrap()),
        (fp_path.clone(), change.encode_record(&footprint_text).unwrap()),
        (part_path.clone(), change.encode_record(&part_text).unwrap()),
    ]);

    let catalog = Catalog::default();
    let plain_report = check(&Capture::from_documents(&plain_docs, &catalog).unwrap());
    let noted_report = check(&Capture::from_documents(&noted_docs, &catalog).unwrap());
    assert_eq!(noted_report.findings(), plain_report.findings());
    let found_rules = rules(&noted_report);
    assert!(found_rules.contains(&RuleId::SymbolContactMixed), "{found_rules:?}");
    assert!(found_rules.contains(&RuleId::PadNumberRepeated), "{found_rules:?}");
    assert!(found_rules.contains(&RuleId::PackageTerminalUnmapped), "{found_rules:?}");

    // Duplicate JSON keys inside an enclosed symbol are still caught on the unwrapped text.
    let dup_symbol = symbol_text.replacen("\"revision\":", "\"revision\": 1, \"revision\":", 1);
    assert_ne!(dup_symbol, symbol_text);
    let mut dup_docs = noted_docs.clone();
    dup_docs.insert(sym_path.clone(), change.encode_record(&dup_symbol).unwrap());
    let err = Capture::from_documents(&dup_docs, &catalog).unwrap_err();
    assert!(matches!(&err, CheckError::Malformed { file, reason } if file == &sym_path && reason.contains("duplicate")), "{err:?}");

    // Malformed release wrappers report `CheckError::Malformed` attributed to that exact file.
    let bad_wrapper = json!({
        "format": "pcbcraft-library-release/1",
        "change": {"reason": "typo", "note": "Bad reason"},
        "native": "{}"
    })
    .to_string();
    // An unrelated directory is still outside the checker, even with the release suffix.
    let mut unrelated = noted_docs.clone();
    unrelated.insert("categories/ignored.pcrelease.json".into(), bad_wrapper.clone());
    assert_eq!(check(&Capture::from_documents(&unrelated, &catalog).unwrap()).findings(), plain_report.findings());
    for path in [&sym_path, &fp_path, &part_path] {
        let mut bad_docs = noted_docs.clone();
        bad_docs.insert(path.clone(), bad_wrapper.clone());
        let err = Capture::from_documents(&bad_docs, &catalog).unwrap_err();
        assert!(
            matches!(&err, CheckError::Malformed { file, reason } if file == path && reason.contains("release change reason")),
            "{path}: {err:?}"
        );
    }
}
