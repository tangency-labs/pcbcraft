use super::*;

const KICAD10: &str = include_str!("../../../../../../kicad/tests/fixtures/symbols-kicad10.kicad_sym");
const BROKEN: &str = include_str!("../../../../../../kicad/tests/fixtures/symbols-broken.kicad_sym");
const FILE: &str = "symbols-kicad10.kicad_sym";

/// A KiCad symbol with one passive pin, named `name`.
fn symbol(name: &str) -> String {
    format!(
        r#"(symbol "{name}" (property "Reference" "J" (at 0 2.54 0) (effects (font (size 1.27 1.27))))
            (property "Value" "{name}" (at 0 -2.54 0) (effects (font (size 1.27 1.27))))
            (symbol "{name}_1_1" (pin passive line (at -2.54 0 0) (length 2.54)
                (name "P" (effects (font (size 1.27 1.27)))) (number "1" (effects (font (size 1.27 1.27)))))))"#
    )
}

/// An empty writable destination library `mine`: its manifest and documents.
fn empty() -> (String, Documents) {
    let manifest = crate::authoring::publishing::new_library("mine", "Mine", "MIT").unwrap();
    let documents = Documents::from([("library.json".to_owned(), manifest.clone())]);
    (manifest, documents)
}

/// Adds every new record of `outcomes` to `documents`, as a host publishing them would.
fn publish(documents: &mut Documents, outcomes: &[(String, Outcome)]) {
    for (_, outcome) in outcomes {
        if let Outcome::New(prepared) = outcome {
            documents.extend(prepared.documents().clone());
        }
    }
}

fn choose(name: &str) -> Choice {
    Choice { name: name.into(), copy_as: None }
}

/// The prepared record of a new outcome as JSON.
fn record(outcome: &Outcome) -> Value {
    let Outcome::New(prepared) = outcome else { panic!("not new: {outcome:?}") };
    serde_json::from_str(prepared.documents().values().next().unwrap()).unwrap()
}

/// A new symbol becomes revision 1 under its own ID, in format 9 with a source record naming
/// the KiCad file, the symbol and its content revision, and the destination reads it cleanly.
#[test]
fn a_new_symbol_records_where_it_came_from() {
    let library = KicadSymbolLibrary::packed(KICAD10).unwrap();
    let (manifest, mut documents) = empty();
    let outcomes = prepare(&library, FILE, &[choose("R_TEST")], &NativeSource::load(&documents).unwrap(), &Default::default(), &manifest).unwrap();
    let document = record(&outcomes[0].1);
    assert_eq!(document["format"], library::SYMBOL_FORMAT_V9);
    assert_eq!((document["id"].as_str(), document["revision"].as_u64()), (Some("r-test"), Some(1)));
    assert_eq!(document["source"]["kind"], SOURCE_KIND);
    assert_eq!(document["source"]["locator"], "symbols-kicad10.kicad_sym:R_TEST");
    let revision = library.convert(library.symbols().iter().position(|s| s.name == "R_TEST").unwrap()).unwrap().revision;
    assert_eq!(document["source"]["reference"], revision.as_str());
    assert_eq!(outcomes[0].1.inspect()["status"], "new");
    publish(&mut documents, &outcomes);
    let destination = NativeSource::load(&documents).unwrap();
    assert!(destination.problems().is_empty(), "{:?}", destination.problems());
    assert_eq!(latest(&destination, "r-test").unwrap().source.as_ref().unwrap().kind, SOURCE_KIND);
}

/// Importing a symbol again reports it as available. Once the destination's copy is edited, it
/// differs and is skipped, keeping the edit; importing it as a copy gives it a new ID.
#[test]
fn an_existing_symbol_is_kept_and_a_copy_is_explicit() {
    let library = KicadSymbolLibrary::packed(KICAD10).unwrap();
    let (manifest, mut documents) = empty();
    let first = prepare(&library, FILE, &[choose("R_TEST")], &NativeSource::load(&documents).unwrap(), &Default::default(), &manifest).unwrap();
    publish(&mut documents, &first);
    let again = prepare(&library, FILE, &[choose("R_TEST")], &NativeSource::load(&documents).unwrap(), &Default::default(), &manifest).unwrap();
    assert!(matches!(&again[0].1, Outcome::Available { id } if id == "r-test"), "{:?}", again[0].1);

    let path = first.iter().find_map(|(_, outcome)| match outcome {
        Outcome::New(prepared) => Some(prepared.path().to_owned()),
        _ => None,
    });
    let path = path.unwrap();
    let mut edited: Value = serde_json::from_str(&documents[&path]).unwrap();
    edited["default_value"] = json!("10k");
    documents.insert(path, edited.to_string());
    let destination = NativeSource::load(&documents).unwrap();
    let changed = prepare(&library, FILE, &[choose("R_TEST")], &destination, &Default::default(), &manifest).unwrap();
    assert!(matches!(&changed[0].1, Outcome::Differs { id } if id == "r-test"), "{:?}", changed[0].1);

    let copy = Choice { name: "R_TEST".into(), copy_as: Some("r-test-kicad".into()) };
    let copied = prepare(&library, FILE, &[copy], &destination, &Default::default(), &manifest).unwrap();
    assert_eq!(record(&copied[0].1)["id"], "r-test-kicad");
    publish(&mut documents, &copied);
    let destination = NativeSource::load(&documents).unwrap();
    assert!(destination.problems().is_empty(), "{:?}", destination.problems());
    assert_eq!(latest(&destination, "r-test").unwrap().value, "10k");
}

/// Each refusal names its reason and leaves the other choices alone.
#[test]
fn refusals_name_their_reason() {
    let library = KicadSymbolLibrary::packed(KICAD10).unwrap();
    let (manifest, mut documents) = empty();
    let first = prepare(&library, FILE, &[choose("R_TEST")], &NativeSource::load(&documents).unwrap(), &Default::default(), &manifest).unwrap();
    publish(&mut documents, &first);
    let destination = NativeSource::load(&documents).unwrap();
    let choices = [
        choose("NOT_THERE"),
        Choice { name: "R_TEST".into(), copy_as: Some("R Test".into()) },
        Choice { name: "R_TEST".into(), copy_as: Some("r-test".into()) },
        choose("R_TEST_1K"),
        Choice { name: "R_TEST_1K_PRECISE".into(), copy_as: Some("r-test-1k".into()) },
    ];
    let outcomes = prepare(&library, FILE, &choices, &destination, &Default::default(), &manifest).unwrap();
    let reasons: Vec<String> = outcomes
        .iter()
        .map(|(_, outcome)| match outcome {
            Outcome::Refused { reason } => reason.clone(),
            other => other.inspect()["status"].as_str().unwrap().to_owned(),
        })
        .collect();
    assert!(reasons[0].contains("no symbol named `NOT_THERE`"), "{}", reasons[0]);
    assert!(reasons[1].contains("isn't a valid native ID"), "{}", reasons[1]);
    assert!(reasons[2].contains("already has a symbol `r-test`"), "{}", reasons[2]);
    assert_eq!(reasons[3], "new");
    assert!(reasons[4].contains("another chosen symbol is imported as `r-test-1k`"), "{}", reasons[4]);

    let broken = KicadSymbolLibrary::packed(BROKEN).unwrap();
    let outcomes =
        prepare(&broken, "symbols-broken.kicad_sym", &[choose("ORPHAN"), choose("SOLID")], &destination, &Default::default(), &manifest).unwrap();
    assert!(matches!(&outcomes[0].1, Outcome::Refused { reason } if reason.contains("NOT_HERE")), "{:?}", outcomes[0].1);
    assert_eq!(outcomes[1].1.inspect()["status"], "new");
}

/// Symbols of one import whose names give the same file name stem get distinct files.
#[test]
fn one_import_gets_distinct_file_names() {
    let text = format!("(kicad_symbol_lib (version 20251024) (generator \"pcbcraft_fixture\")\n{}\n{}\n)", symbol("A+B"), symbol("A-B"));
    let library = KicadSymbolLibrary::packed(text).unwrap();
    let (manifest, mut documents) = empty();
    let outcomes = prepare(
        &library,
        "pair.kicad_sym",
        &[choose("A+B"), choose("A-B")],
        &NativeSource::load(&documents).unwrap(),
        &Default::default(),
        &manifest,
    )
    .unwrap();
    let paths: BTreeSet<&str> = outcomes
        .iter()
        .map(|(_, outcome)| match outcome {
            Outcome::New(prepared) => prepared.path(),
            other => panic!("not new: {other:?}"),
        })
        .collect();
    assert_eq!(paths.len(), 2, "{paths:?}");
    publish(&mut documents, &outcomes);
    let destination = NativeSource::load(&documents).unwrap();
    assert!(destination.problems().is_empty(), "{:?}", destination.problems());
    assert_eq!(destination.items().len(), 2);
}

/// The destination must be the library its manifest names.
#[test]
fn a_mismatched_destination_is_refused() {
    let library = KicadSymbolLibrary::packed(KICAD10).unwrap();
    let (_, documents) = empty();
    let other = crate::authoring::publishing::new_library("other", "Other", "MIT").unwrap();
    let error = prepare(&library, FILE, &[choose("R_TEST")], &NativeSource::load(&documents).unwrap(), &Default::default(), &other).unwrap_err();
    assert!(error.contains("do not match"), "{error}");
}

/// A symbol counts as available when only where it came from or its published revision differs:
/// here it was first imported from a KiCad file under another name, then republished unchanged
/// as revision 2.
#[test]
fn the_same_symbol_from_a_renamed_file_is_available() {
    let library = KicadSymbolLibrary::packed(KICAD10).unwrap();
    let (manifest, mut documents) = empty();
    let first =
        prepare(&library, "old-name.kicad_sym", &[choose("R_TEST")], &NativeSource::load(&documents).unwrap(), &Default::default(), &manifest)
            .unwrap();
    let mut republished = record(&first[0].1);
    republished["revision"] = json!(2);
    documents.insert("symbols/r-test-r2.json".into(), republished.to_string());
    publish(&mut documents, &first);
    let destination = NativeSource::load(&documents).unwrap();
    assert!(destination.problems().is_empty(), "{:?}", destination.problems());
    let again = prepare(&library, FILE, &[choose("R_TEST")], &destination, &Default::default(), &manifest).unwrap();
    assert!(matches!(&again[0].1, Outcome::Available { id } if id == "r-test"), "{:?}", again[0].1);
}

/// The `symbols` parameter takes names with optional copy IDs, and refuses an empty or too long
/// list, unknown fields and a name chosen twice.
#[test]
fn choices_are_read_and_bounded() {
    let read = parse_choices(&json!([{"name":"R_TEST"},{"name":"C","copy_as":"c-kicad"}])).unwrap();
    assert_eq!(read, vec![choose("R_TEST"), Choice { name: "C".into(), copy_as: Some("c-kicad".into()) }]);
    assert!(parse_choices(&json!([])).unwrap_err().contains("1 to 500"));
    assert!(parse_choices(&json!([{"name":"R","as":"x"}])).is_err());
    assert!(parse_choices(&json!([{"name":"R"},{"name":"R"}])).unwrap_err().contains("chosen twice"));
    let many: Vec<Value> = (0..=MAX_CHOICES).map(|n| json!({"name":format!("S{n}")})).collect();
    assert!(parse_choices(&Value::from(many)).is_err());
}

/// Importing one symbol converts that symbol only, however many the library has (review of
/// #1471).
#[test]
fn importing_one_symbol_converts_only_that_symbol() {
    use crate::kicad_import::symbol_library::CONVERSIONS;
    let library = KicadSymbolLibrary::packed(KICAD10).unwrap();
    assert!(library.symbols().len() > 1);
    let (manifest, documents) = empty();
    let before = CONVERSIONS.with(|count| count.get());
    let outcomes = prepare(&library, FILE, &[choose("R_TEST")], &NativeSource::load(&documents).unwrap(), &Default::default(), &manifest).unwrap();
    assert_eq!(outcomes[0].1.inspect()["status"], "new");
    assert_eq!(CONVERSIONS.with(|count| count.get()), before + 1);
}

/// Choosing a name finds the symbol read under it before a file named like it that can't be
/// read, with or without a copy ID; the unread file is refused only when no symbol has the
/// name (review of #1471).
#[test]
fn a_choice_finds_the_symbol_before_an_unread_file_of_its_name() {
    let real = format!("(kicad_symbol_lib (version 20251024)\n{}\n)", symbol("A"));
    let files = [
        ("A.kicad_sym".to_owned(), "(kicad_sch)".to_owned()),
        ("Z.kicad_sym".to_owned(), real),
        ("B.kicad_sym".to_owned(), "(kicad_sch)".to_owned()),
    ];
    let library = KicadSymbolLibrary::unpacked(files).unwrap();
    let (manifest, documents) = empty();
    let choices = [choose("A"), Choice { name: "A".into(), copy_as: Some("a-copy".into()) }, choose("B")];
    let outcomes =
        prepare(&library, "mine.kicad_symdir", &choices, &NativeSource::load(&documents).unwrap(), &Default::default(), &manifest).unwrap();
    assert_eq!(record(&outcomes[0].1)["id"], "a");
    assert_eq!(record(&outcomes[1].1)["id"], "a-copy");
    assert!(matches!(&outcomes[2].1, Outcome::Refused { reason } if reason.contains("its file `B.kicad_sym` can't be read")), "{:?}", outcomes[2].1);
}

/// An ID the catalog remembers in the destination but whose files are gone is refused, under
/// its own name or as a copy, so its revision 1 never gets other content; one still on disk is
/// judged as before (review of #1471).
#[test]
fn an_id_remembered_without_its_files_is_refused() {
    let library = KicadSymbolLibrary::packed(KICAD10).unwrap();
    let (manifest, documents) = empty();
    let destination = NativeSource::load(&documents).unwrap();
    let remembered = std::collections::BTreeMap::from([("r-test".to_owned(), 2)]);
    let choices = [choose("R_TEST"), Choice { name: "R_TEST_1K".into(), copy_as: Some("r-test".into()) }, choose("R_TEST_1K")];
    let outcomes = prepare(&library, FILE, &choices, &destination, &remembered, &manifest).unwrap();
    for (_, outcome) in &outcomes[..2] {
        assert!(matches!(outcome, Outcome::Refused { reason } if reason.contains("`r-test` (up to r2) whose files are gone")), "{outcome:?}");
    }
    assert_eq!(outcomes[2].1.inspect()["status"], "new");

    let mut documents = documents;
    let first = prepare(&library, FILE, &[choose("R_TEST")], &destination, &Default::default(), &manifest).unwrap();
    publish(&mut documents, &first);
    let again = prepare(&library, FILE, &[choose("R_TEST")], &NativeSource::load(&documents).unwrap(), &remembered, &manifest).unwrap();
    assert_eq!(again[0].1.inspect()["status"], "available");
}

/// New symbols must fit beside what the destination holds; the message says by how much not.
#[test]
fn new_symbols_must_fit_into_the_destination() {
    let (files, bytes) = (10, 32 << 20);
    assert_eq!(fits((9, bytes - 5), (1, 5), (files, bytes)), Ok(()));
    let error = fits((1, bytes - (1 << 20)), (2, (1 << 20) + 1), (files, bytes)).unwrap_err();
    assert_eq!(error, "The new symbols take 1.1 MiB, but this library has 1.0 MiB left of 32 MiB. Choose fewer symbols or another library.");
    let error = fits((9, 0), (2, 5), (files, bytes)).unwrap_err();
    assert_eq!(error, "The new symbols take 2 files, but this library has room for 1 of 10. Choose fewer symbols or another library.");
    // No other library would take them either.
    let error = fits((1, 0), (2, bytes + 1), (files, bytes)).unwrap_err();
    assert_eq!(error, "The new symbols take 32.1 MiB, but a library holds at most 32 MiB. Choose fewer symbols.");
    // Nothing to write fits also into a library that is over its limit.
    assert_eq!(fits((files + 1, bytes + 1), (0, 0), (files, bytes)), Ok(()));
}

/// Only new symbols count, with the exact text that is published.
#[test]
fn only_new_symbols_count_against_the_size() {
    let (manifest, mut documents) = empty();
    let library = KicadSymbolLibrary::packed(KICAD10).unwrap();
    let choices = [choose("R_TEST")];
    let before = NativeSource::load(&documents).unwrap();
    assert_eq!(before.size(), (1, manifest.len()));
    let outcomes = prepare(&library, FILE, &choices, &before, &BTreeMap::new(), &manifest).unwrap();
    assert_eq!(check_size(before.size(), outcomes.iter().map(|(_, outcome)| outcome)), Ok(()));
    publish(&mut documents, &outcomes);
    let after = NativeSource::load(&documents).unwrap();
    assert_eq!(after.size(), (2, documents.values().map(String::len).sum()));
    let again = prepare(&library, FILE, &choices, &after, &BTreeMap::new(), &manifest).unwrap();
    assert!(matches!(again[0].1, Outcome::Available { .. }));
    assert_eq!(check_size(after.size(), again.iter().map(|(_, outcome)| outcome)), Ok(()));
}
