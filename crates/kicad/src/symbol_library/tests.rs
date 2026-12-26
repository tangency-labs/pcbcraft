use super::*;

const KICAD6: &str = include_str!("../../tests/fixtures/symbols-kicad6.kicad_sym");
const KICAD10: &str = include_str!("../../tests/fixtures/symbols-kicad10.kicad_sym");
const BROKEN: &str = include_str!("../../tests/fixtures/symbols-broken.kicad_sym");
const DIRECTORY: [(&str, &str); 6] = [
    ("GATE_DUAL.kicad_sym", include_str!("../../tests/fixtures/symbols-kicad10.kicad_symdir/GATE_DUAL.kicad_sym")),
    ("HIDDEN_SUPPLY.kicad_sym", include_str!("../../tests/fixtures/symbols-kicad10.kicad_symdir/HIDDEN_SUPPLY.kicad_sym")),
    ("PWR_TEST.kicad_sym", include_str!("../../tests/fixtures/symbols-kicad10.kicad_symdir/PWR_TEST.kicad_sym")),
    ("R_TEST.kicad_sym", include_str!("../../tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST.kicad_sym")),
    ("R_TEST_1K.kicad_sym", include_str!("../../tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST_1K.kicad_sym")),
    ("R_TEST_1K_PRECISE.kicad_sym", include_str!("../../tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST_1K_PRECISE.kicad_sym")),
];

/// The symbol named `name`, which must be in `library`.
fn find<'l>(library: &'l SymbolLibrary, name: &str) -> &'l LibrarySymbol {
    library.symbols.iter().find(|symbol| symbol.name == name).unwrap_or_else(|| panic!("no symbol {name}"))
}

/// The read symbol named `name`, which must have been read.
fn read<'l>(library: &'l SymbolLibrary, name: &str) -> &'l LibSymbol {
    find(library, name).symbol.as_ref().unwrap_or_else(|reason| panic!("{name} not read: {reason}"))
}

/// Each unit's pins as (unit, style, number, name, type), for comparing what two files connect.
fn pins(symbol: &LibSymbol) -> Vec<(u32, u32, String, String, String)> {
    let mut pins: Vec<_> = symbol
        .units
        .iter()
        .flat_map(|unit| unit.pins.iter().map(|pin| (unit.unit, unit.style, pin.number.clone(), pin.name.clone(), format!("{:?}", pin.electrical))))
        .collect();
    pins.sort();
    pins
}

/// A hand-written KiCad 6 library reads every symbol, shares drawings along `extends` chains and inherits only keywords and footprint filters.
#[test]
fn a_kicad6_library_resolves_its_extends_chains() {
    let library = read_symbol_library(KICAD6).unwrap();
    assert_eq!(library.version, Some(20_211_014));
    assert!(library.notes.is_empty(), "{:?}", library.notes);
    let names: Vec<&str> = library.symbols.iter().map(|symbol| symbol.name.as_str()).collect();
    assert_eq!(names, ["R_TEST", "R_TEST_1K", "R_TEST_1K_PRECISE", "GATE_DUAL", "PWR_TEST", "HIDDEN_SUPPLY"]);
    for symbol in &library.symbols {
        assert!(symbol.notes.is_empty() && symbol.lost.is_empty(), "{}: {:?} {:?}", symbol.name, symbol.notes, symbol.lost);
    }

    let base = read(&library, "R_TEST");
    let child = read(&library, "R_TEST_1K");
    let grandchild = read(&library, "R_TEST_1K_PRECISE");
    // Derived symbols draw with their root's drawing, held once.
    assert!(Arc::ptr_eq(&base.units, &child.units) && Arc::ptr_eq(&base.units, &grandchild.units));
    assert_eq!(find(&library, "R_TEST_1K_PRECISE").extends.as_deref(), Some("R_TEST_1K"));
    // Own fields are kept as written; a field a derived symbol doesn't write is not inherited,
    // except its keywords and footprint filters.
    assert_eq!(child.property("Value"), Some("1k"));
    assert_eq!(child.property("Footprint"), Some("TestR:R_0603"));
    assert_eq!(child.property("ki_keywords"), Some("resistor test"));
    assert_eq!(child.property("ki_fp_filters"), Some("R_* TestR_*"));
    assert_eq!(child.property("ki_description"), None);
    assert_eq!(grandchild.property("Value"), Some("1k 0.1%"));
    assert_eq!(grandchild.property("Footprint"), None);
    assert_eq!(grandchild.property("ki_keywords"), Some("resistor precise"));
    assert_eq!(grandchild.property("ki_fp_filters"), Some("R_* TestR_*"));
    // Inherited fields are shared with the symbol that writes them, not copied.
    assert!(child.properties.iter().all(|p| p.key != "ki_keywords"));
    let filters = |symbol: &LibSymbol| Arc::clone(symbol.inherited.iter().find(|p| p.key == "ki_fp_filters").unwrap());
    assert!(Arc::ptr_eq(&filters(child), &filters(grandchild)));

    let power = read(&library, "PWR_TEST");
    assert!(power.power && !power.power_local);
    let gate = read(&library, "GATE_DUAL");
    assert!(!gate.de_morgan, "KiCad 6 has no body_styles setting");
    assert_eq!(gate.units.iter().filter(|unit| unit.style == 2).count(), 2);
}

/// Each symbol's content holds its own text and its parents' texts, shared, and stays the same when only the layout changes.
#[test]
fn content_holds_the_symbol_and_its_chain_and_ignores_layout() {
    let library = read_symbol_library(KICAD6).unwrap();
    let content = |name: &str| find(&library, name).content.clone();
    let [base] = content("R_TEST").try_into().unwrap();
    let [child, child_base] = content("R_TEST_1K").try_into().unwrap();
    let [grandchild, grandchild_child, grandchild_base] = content("R_TEST_1K_PRECISE").try_into().unwrap();
    // Parents' texts are shared, not copied.
    assert!(Arc::ptr_eq(&base, &child_base) && Arc::ptr_eq(&base, &grandchild_base) && Arc::ptr_eq(&child, &grandchild_child));
    assert!(!base.contains('\n') && base.starts_with("(symbol \"R_TEST\" (pin_numbers hide)"), "{base}");
    assert!(grandchild.starts_with("(symbol \"R_TEST_1K_PRECISE\" (extends \"R_TEST_1K\")"), "{grandchild}");

    // The same library laid out differently has the same content.
    // No string in the fixture holds `) (` or a line break.
    let relaid = KICAD6.replace(") (", ")\r\n\t\t(").replace("\n  ", "\n");
    assert_ne!(relaid, KICAD6);
    assert_eq!(read_symbol_library(&relaid).unwrap().symbols, library.symbols);

    // Editing the root changes the root's text, which every symbol on its chain carries.
    let edited = read_symbol_library(&KICAD6.replace(
        "(width 0.254) (type default) (color 0 0 0 0)) (fill (type none)))\n    )\n    (symbol \"R_TEST_1_1\"",
        "(width 0.3) (type default) (color 0 0 0 0)) (fill (type none)))\n    )\n    (symbol \"R_TEST_1_1\"",
    ))
    .unwrap();
    let edited_content = &find(&edited, "R_TEST_1K_PRECISE").content;
    assert_eq!(edited_content[0], grandchild);
    assert_eq!(edited_content[1], child);
    assert_ne!(edited_content[2], base);
}

/// The packed and unpacked libraries KiCad 10 saved read alike, and connect each symbol as the KiCad 6 original does.
#[test]
fn packed_and_unpacked_kicad10_libraries_read_alike() {
    let packed = read_symbol_library(KICAD10).unwrap();
    // Given in any order, the files are read by name.
    let unpacked = read_symbol_directory(DIRECTORY.iter().rev().copied()).unwrap();
    assert_eq!(packed.version, Some(20_251_024));
    assert_eq!(unpacked.version, Some(20_251_024));
    assert!(packed.notes.is_empty() && unpacked.notes.is_empty(), "{:?} {:?}", packed.notes, unpacked.notes);
    assert_eq!(packed.symbols, unpacked.symbols);
    // A symbol in one file extends a symbol in another.
    let child = read(&unpacked, "R_TEST_1K_PRECISE");
    assert_eq!(child.property("ki_fp_filters"), Some("R_* TestR_*"));
    assert_eq!(find(&unpacked, "R_TEST_1K_PRECISE").content.len(), 3);

    // KiCad 10 resaved the KiCad 6 library: what each symbol connects is unchanged, and the
    // gate's alternate body is now declared.
    let kicad6 = read_symbol_library(KICAD6).unwrap();
    for symbol in &kicad6.symbols {
        let name = symbol.name.as_str();
        assert_eq!(pins(read(&packed, name)), pins(read(&kicad6, name)), "{name}");
    }
    assert!(read(&packed, "GATE_DUAL").de_morgan);
    assert_eq!(read(&packed, "GATE_DUAL").property("Description"), Some("Two test gates with shared supply"));
}

/// Broken symbols are listed with their reasons while the other symbols of the library are read.
#[test]
fn a_symbol_that_cant_be_used_leaves_the_others_readable() {
    let library = read_symbol_library(BROKEN).unwrap();
    let names: Vec<&str> = library.symbols.iter().map(|symbol| symbol.name.as_str()).collect();
    assert_eq!(names, ["SOLID", "ORPHAN", "LOOP_A", "LOOP_B", "ODD_UNIT"]);
    let notes: Vec<(&str, usize)> = library.notes.iter().collect();
    assert_eq!(notes, [("library item `sticker` left out", 1), ("library symbol named twice: the first kept", 1)]);

    assert_eq!(read(&library, "SOLID").property("Value"), Some("SOLID"));
    assert_eq!(find(&library, "ORPHAN").symbol, Err("it extends `NOT_HERE`, which the library doesn't have".to_owned()));
    assert_eq!(find(&library, "ORPHAN").content.len(), 1);
    for name in ["LOOP_A", "LOOP_B"] {
        assert_eq!(find(&library, name).symbol, Err("its `extends` chain loops or takes more than 16 steps".to_owned()));
    }
    // An unknown unit item could carry a connection: the symbol is read, with it counted lost.
    let odd = find(&library, "ODD_UNIT");
    assert!(odd.symbol.is_ok());
    let [lost] = odd.lost.as_slice() else { panic!("{:?}", odd.lost) };
    assert_eq!(lost.iter().collect::<Vec<_>>(), [("symbol unit item `wobble` left out", 1)]);
}

/// A derived symbol lists, shared, what reading its parent left out.
#[test]
fn a_derived_symbol_carries_what_its_parents_left_out() {
    let text = r#"(kicad_symbol_lib (version 20251024)
        (symbol "BASE" (symbol "BASE_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1")) (wobble)))
        (symbol "CHILD" (extends "BASE") (property "Value" "CHILD" (at 0 0 0))))"#;
    let library = read_symbol_library(text).unwrap();
    let child = find(&library, "CHILD");
    // The parent's notes are shared, not copied.
    assert!(Arc::ptr_eq(&child.lost[0], &find(&library, "BASE").lost[0]));
    assert_eq!(child.lost.len(), 1);
    assert_eq!(child.lost[0].iter().collect::<Vec<_>>(), [("symbol unit item `wobble` left out", 1)]);
}

/// A file of an unpacked library that cannot be read is listed by its file name, and a symbol extending it is refused.
#[test]
fn an_unreadable_file_of_an_unpacked_library_is_listed_on_its_own() {
    let child = r#"(kicad_symbol_lib (version 20251024) (symbol "CHILD" (extends "BASE") (property "Value" "CHILD" (at 0 0 0))))"#;
    let files = [("CHILD.kicad_sym", child), ("BASE.kicad_sym", "(kicad_symbol_lib (symbol \"BASE\""), ("NOTES.kicad_sym", "(kicad_sch)")];
    let library = read_symbol_directory(files).unwrap();
    let names: Vec<&str> = library.symbols.iter().map(|symbol| symbol.name.as_str()).collect();
    assert_eq!(names, ["BASE", "CHILD", "NOTES"]);
    let base = find(&library, "BASE").symbol.as_ref().unwrap_err();
    assert!(base.starts_with("its file `BASE.kicad_sym` can't be read: line 1:"), "{base}");
    assert_eq!(find(&library, "CHILD").symbol, Err("it extends `BASE`, which the library doesn't have".to_owned()));
    assert_eq!(find(&library, "NOTES").symbol, Err("its file `NOTES.kicad_sym` can't be read: this is not a KiCad symbol library".to_owned()));
}

/// Files that are not symbol libraries, or not well-formed, are refused as a whole.
#[test]
fn other_files_are_refused() {
    assert_eq!(read_symbol_library("(kicad_sch (version 20251024))"), Err(Error::WrongFormat("a KiCad symbol library")));
    assert!(matches!(read_symbol_library("(kicad_symbol_lib (symbol \"A\""), Err(Error::Syntax { .. })));
}

/// `library` indexed, read through the index symbol by symbol and all at once, gives what reading
/// it whole gives: the same names in the same order, version, notes and symbols.
fn assert_index_reads_alike(index: &SymbolIndex, library: &SymbolLibrary) {
    let names: Vec<&str> = index.symbols.iter().map(|symbol| symbol.name.as_str()).collect();
    let whole: Vec<&str> = library.symbols.iter().map(|symbol| symbol.name.as_str()).collect();
    assert_eq!(names, whole);
    assert_eq!((index.version, &index.notes), (library.version, &library.notes));
    let every: Vec<usize> = (0..index.symbols.len()).collect();
    assert_eq!(index.read(&every), library.symbols);
    for (position, symbol) in library.symbols.iter().enumerate() {
        assert_eq!(index.read(&[position]), std::slice::from_ref(symbol), "{}", symbol.name);
    }
}

/// Reading a symbol through an index gives exactly what reading the whole library gives,
/// content revision included, for packed and unpacked libraries, broken chains, a symbol
/// named twice, unreadable files and a leading byte-order mark.
#[test]
fn an_index_reads_each_symbol_as_the_whole_library_does() {
    for text in [KICAD6, KICAD10, BROKEN] {
        assert_index_reads_alike(&SymbolIndex::packed(text).unwrap(), &read_symbol_library(text).unwrap());
    }
    let marked = format!("\u{feff}{KICAD10}");
    assert_index_reads_alike(&SymbolIndex::packed(marked.as_str()).unwrap(), &read_symbol_library(&marked).unwrap());
    let unpacked = SymbolIndex::unpacked(DIRECTORY.map(|(file, text)| (file.to_owned(), text))).unwrap();
    assert_index_reads_alike(&unpacked, &read_symbol_directory(DIRECTORY).unwrap());
    let child = r#"(kicad_symbol_lib (version 20251024) (symbol "CHILD" (extends "BASE") (property "Value" "CHILD" (at 0 0 0))))"#;
    let files = [("CHILD.kicad_sym", child), ("BASE.kicad_sym", "(kicad_symbol_lib (symbol \"BASE\""), ("NOTES.kicad_sym", "(kicad_sch)")];
    let unreadable = SymbolIndex::unpacked(files.map(|(file, text)| (file.to_owned(), text))).unwrap();
    assert_index_reads_alike(&unreadable, &read_symbol_directory(files).unwrap());
}

/// An index holds what a search shows, with keywords inherited as reading inherits them, and
/// knows, without reading them, which symbols can't be read.
#[test]
fn an_index_holds_what_a_search_shows_and_what_cant_be_read() {
    let index = SymbolIndex::packed(KICAD6).unwrap();
    let get = |name: &str| index.symbols.iter().find(|symbol| symbol.name == name).unwrap_or_else(|| panic!("no {name}"));
    let resistor = get("R_TEST");
    assert_eq!((resistor.description.as_deref(), resistor.keywords.as_deref()), (Some("Test resistor"), Some("resistor test")));
    let derived = get("R_TEST_1K");
    assert_eq!((derived.extends.as_deref(), derived.keywords.as_deref()), (Some("R_TEST"), Some("resistor test")));
    assert_eq!(get("R_TEST_1K_PRECISE").keywords.as_deref(), Some("resistor precise"));
    assert!(index.symbols.iter().all(|symbol| symbol.problem.is_none()));
    // A blank Description and no `ki_description` leave none.
    let kicad10 = SymbolIndex::packed(KICAD10).unwrap();
    assert_eq!(kicad10.symbols.iter().find(|symbol| symbol.name == "HIDDEN_SUPPLY").unwrap().description, None);
    // A long value is kept only as far as a search needs.
    let long = format!("(kicad_symbol_lib (symbol \"LONG\" (property \"Description\" \"{}\")))", "ü".repeat(MAX_INDEXED_CHARS + 10));
    let kept = SymbolIndex::packed(long.as_str()).unwrap().symbols[0].description.clone().unwrap();
    assert_eq!(kept, "ü".repeat(MAX_INDEXED_CHARS));

    let broken = SymbolIndex::packed(BROKEN).unwrap();
    let problem = |name: &str| broken.symbols.iter().find(|symbol| symbol.name == name).unwrap().problem.clone();
    assert_eq!(problem("SOLID"), None);
    assert_eq!(problem("ORPHAN").as_deref(), Some("it extends `NOT_HERE`, which the library doesn't have"));
    assert_eq!(problem("LOOP_A").as_deref(), Some("its `extends` chain loops or takes more than 16 steps"));
}

/// Reading one symbol through an index reads it and the symbols up its chain, and nothing else
/// of the library.
#[test]
fn reading_through_an_index_reads_only_the_symbols_asked_for() {
    let index = SymbolIndex::packed(KICAD10).unwrap();
    let position = |name: &str| index.symbols.iter().position(|symbol| symbol.name == name).unwrap();
    let needed = |names: &[&str]| {
        let wanted: Vec<&IndexedSymbol> = names.iter().map(|name| &index.symbols[position(name)]).collect();
        index.needed(&wanted).into_iter().collect::<Vec<_>>()
    };
    assert_eq!(needed(&["R_TEST_1K_PRECISE"]), ["R_TEST", "R_TEST_1K", "R_TEST_1K_PRECISE"]);
    assert_eq!(needed(&["GATE_DUAL"]), ["GATE_DUAL"]);
    let read = index.read(&[position("PWR_TEST")]);
    assert_eq!(read.iter().map(|symbol| symbol.name.as_str()).collect::<Vec<_>>(), ["PWR_TEST"]);
    assert!(index.read(&[index.symbols.len()]).is_empty());
}

/// A library with more symbols than an index holds is refused as a whole; an unpacked one is
/// not listed with an unreadable file.
#[test]
fn an_index_refuses_a_library_with_too_many_symbols() {
    let mut text = String::from("(kicad_symbol_lib (version 20251024)");
    for i in 0..=MAX_ITEMS {
        text.push_str(&format!(" (symbol \"S{i}\")"));
    }
    text.push(')');
    assert!(matches!(SymbolIndex::packed(text.as_str()), Err(Error::TooLarge(_))));
    let files = [("A.kicad_sym".to_owned(), text.as_str()), ("B.kicad_sym".to_owned(), "(kicad_symbol_lib (symbol \"B\"))")];
    assert!(matches!(SymbolIndex::unpacked(files), Err(Error::TooLarge(_))));
}

/// An index counts every item a symbol holds, as reading the library does, not only its
/// symbols: two symbols whose fields together pass [`MAX_ITEMS`] are refused, in one file or
/// across the files of an unpacked library.
#[test]
fn an_index_counts_every_item_as_reading_does() {
    let symbol = |name: &str| format!("(symbol \"{name}\"{})", " (property \"a\" \"b\")".repeat(MAX_ITEMS / 2));
    let library = |symbols: &[&str]| format!("(kicad_symbol_lib {})", symbols.join(" "));
    let (a, b) = (symbol("A"), symbol("B"));
    let packed = library(&[&a, &b]);
    assert!(matches!(read_symbol_library(&packed), Err(Error::TooLarge(_))));
    assert!(matches!(SymbolIndex::packed(packed.as_str()), Err(Error::TooLarge(_))));
    let (a, b) = (library(&[&a]), library(&[&b]));
    let files = [("A.kicad_sym", a.as_str()), ("B.kicad_sym", b.as_str())];
    assert!(matches!(read_symbol_directory(files), Err(Error::TooLarge(_))));
    assert!(matches!(SymbolIndex::unpacked(files.map(|(file, text)| (file.to_owned(), text))), Err(Error::TooLarge(_))));
    // One of them alone fits.
    assert!(SymbolIndex::packed(a.as_str()).is_ok());
}

/// A field written without a value is skipped, as reading the symbol skips it, so a later
/// complete one is what a search shows.
#[test]
fn an_index_skips_a_field_without_a_value() {
    let text = r#"(kicad_symbol_lib (symbol "K" (property "ki_keywords") (property "ki_keywords" "actual") (property "Footprint") (property "Footprint" "R_0603")))"#;
    let index = SymbolIndex::packed(text).unwrap();
    assert_eq!((index.symbols[0].keywords.as_deref(), index.symbols[0].footprint.as_deref()), (Some("actual"), Some("R_0603")));
    assert_index_reads_alike(&index, &read_symbol_library(text).unwrap());
}
