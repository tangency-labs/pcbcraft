use super::*;
use crate::library::Behavior;
use pcbcraft_kicad::symbol_library::{SymbolLibrary, read_symbol_directory, read_symbol_library};

const KICAD6: &str = include_str!("../../../../kicad/tests/fixtures/symbols-kicad6.kicad_sym");
const KICAD10: &str = include_str!("../../../../kicad/tests/fixtures/symbols-kicad10.kicad_sym");
const BROKEN: &str = include_str!("../../../../kicad/tests/fixtures/symbols-broken.kicad_sym");
const DIRECTORY: [(&str, &str); 3] = [
    ("R_TEST.kicad_sym", include_str!("../../../../kicad/tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST.kicad_sym")),
    ("R_TEST_1K.kicad_sym", include_str!("../../../../kicad/tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST_1K.kicad_sym")),
    ("R_TEST_1K_PRECISE.kicad_sym", include_str!("../../../../kicad/tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST_1K_PRECISE.kicad_sym")),
];

/// The symbol named `name`, which must be in `library`.
fn find<'l>(library: &'l SymbolLibrary, name: &str) -> &'l LibrarySymbol {
    library.symbols.iter().find(|symbol| symbol.name == name).unwrap_or_else(|| panic!("no symbol {name}"))
}

/// The symbol named `name` of `library`, converted.
fn converted(library: &SymbolLibrary, name: &str) -> ConvertedLibrarySymbol {
    convert_library_symbol(find(library, name)).unwrap_or_else(|reason| panic!("{name} refused: {reason}"))
}

/// The value of the default field `id`, if the symbol has one.
fn field<'s>(symbol: &'s ConvertedLibrarySymbol, id: &str) -> Option<&'s str> {
    symbol.definition.defaults.as_ref()?.metadata.fields.get(id).map(|field| field.value.as_str())
}

/// A resistor and a symbol derived from it keep their fields, keywords and footprint candidates, and convert the same way twice.
#[test]
fn a_resistor_keeps_its_fields_keywords_and_footprint_candidates() {
    let library = read_symbol_library(KICAD10).unwrap();
    let base = converted(&library, "R_TEST");
    assert_eq!(base.id, "r-test");
    assert_eq!(base.definition.reference_prefix(), "R");
    assert_eq!(base.definition.default_value(), "R_TEST");
    assert_eq!(base.definition.pins().len(), 2);
    assert_eq!(field(&base, "datasheet"), Some("https://example.com/r-test.pdf"));
    assert_eq!(field(&base, "description"), Some("Test resistor"));
    assert_eq!(base.keywords, ["resistor", "test"]);
    assert_eq!(base.footprint, None);
    assert_eq!(base.footprint_filters, ["R_*", "TestR_*"]);
    assert_eq!(base.report.notes().count(), 0, "{:?}", base.report);

    // A derived symbol draws as its parent, with its own value and footprint; KiCad 10 wrote
    // its datasheet and description blank, and its keywords and filters as its parent's.
    let child = converted(&library, "R_TEST_1K");
    assert_eq!(child.definition.default_value(), "1k");
    assert_eq!(child.definition.pins(), base.definition.pins());
    assert!(child.definition.defaults.is_none());
    assert_eq!(child.footprint.as_deref(), Some("TestR:R_0603"));
    assert_eq!(child.keywords, ["resistor", "test"]);
    // Converting again gives the same document.
    assert_eq!(converted(&library, "R_TEST_1K").text, child.text);
}

/// KiCad 6's `ki_description` becomes the native Description field.
#[test]
fn kicad6_descriptions_become_the_description_field() {
    let library = read_symbol_library(KICAD6).unwrap();
    assert_eq!(field(&converted(&library, "R_TEST"), "description"), Some("Test resistor"));
    assert_eq!(field(&converted(&library, "GATE_DUAL"), "description"), Some("Two test gates with shared supply"));
}

/// A multi-unit gate and a power symbol convert with the rules of the schematic import.
#[test]
fn gates_and_power_symbols_convert_as_a_placed_symbol_would() {
    let library = read_symbol_library(KICAD10).unwrap();
    let gate = converted(&library, "GATE_DUAL");
    assert_eq!(gate.definition.units().len(), 2);
    assert_eq!(gate.definition.pins().len(), 8);
    assert_eq!(gate.report.notes().collect::<Vec<_>>(), [("alternate (De Morgan) body of `GATE_DUAL` left out", 1)]);

    let power = converted(&library, "PWR_TEST");
    assert_eq!(power.definition.behavior, Some(Behavior::Power { terminal: "1".into() }));
    // As for a placed power symbol, the prefix keeps only its letters.
    assert_eq!(power.definition.reference_prefix(), "PWR");
    assert_eq!(power.keywords, ["power-flag", "test"]);
}

/// Each symbol that cannot be converted faithfully is refused with its own reason.
#[test]
fn symbols_that_cant_be_converted_faithfully_are_refused_one_by_one() {
    let library = read_symbol_library(KICAD10).unwrap();
    assert_eq!(
        convert_library_symbol(find(&library, "HIDDEN_SUPPLY")).unwrap_err(),
        "hidden power pin 2 joins a net by its name, which PCBCraft doesn't do"
    );

    let broken = read_symbol_library(BROKEN).unwrap();
    assert!(convert_library_symbol(find(&broken, "SOLID")).is_ok());
    assert_eq!(convert_library_symbol(find(&broken, "ORPHAN")).unwrap_err(), "it extends `NOT_HERE`, which the library doesn't have");
    assert_eq!(
        convert_library_symbol(find(&broken, "ODD_UNIT")).unwrap_err(),
        "reading it left out what could carry a connection: symbol unit item `wobble` left out"
    );

    let jumpers = r#"(kicad_symbol_lib (version 20251024)
        (symbol "LINK" (jumper_pin_groups ("1" "2")) (symbol "LINK_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1")) (pin passive line (at 0 2.54 0) (length 2.54) (number "2"))))
        (symbol "LINK_COPY" (extends "LINK") (property "Value" "LINK_COPY" (at 0 0 0)))
        (symbol "TWINS" (duplicate_pin_numbers_are_jumpers yes) (symbol "TWINS_1_1" (pin passive line (at 0 0 0) (length 2.54) (number "1")))))"#;
    let jumpers = read_symbol_library(jumpers).unwrap();
    for name in ["LINK", "LINK_COPY"] {
        assert_eq!(
            convert_library_symbol(find(&jumpers, name)).unwrap_err(),
            "it joins pins 1+2 inside the part (a KiCad 10 jumper pin group), which PCBCraft doesn't have yet",
            "{name}"
        );
    }
    assert!(convert_library_symbol(find(&jumpers, "TWINS")).unwrap_err().starts_with("it joins pins that share a number inside the part"));

    let long = format!(
        r##"(kicad_symbol_lib (version 20251024)
        (symbol "LONG" (power) (property "Reference" "#PWR" (at 0 0 0)) (property "Value" "{}" (at 0 0 0))
            (symbol "LONG_1_1" (pin power_in line (at 0 0 90) (length 0) (hide yes) (name "LONG") (number "1")))))"##,
        "V".repeat(70)
    );
    let long = read_symbol_library(&long).unwrap();
    assert!(convert_library_symbol(find(&long, "LONG")).unwrap_err().starts_with("its net name `VVVV"));

    let local = r##"(kicad_symbol_lib (version 20251024)
        (symbol "LOCAL" (power local) (property "Reference" "#PWR" (at 0 0 0)) (property "Value" "LOCAL" (at 0 0 0))
            (symbol "LOCAL_1_1" (pin power_in line (at 0 0 90) (length 0) (hide yes) (name "LOCAL") (number "1")))))"##;
    let local = read_symbol_library(local).unwrap();
    assert_eq!(
        convert_library_symbol(find(&local, "LOCAL")).unwrap_err(),
        "it is a power symbol whose net stays on its sheet, which a native symbol can't be yet"
    );
}

/// The revision is the same for packed and unpacked copies and changes with the symbol's or a parent's content.
#[test]
fn the_revision_follows_the_content_and_its_chain() {
    let packed = read_symbol_library(KICAD10).unwrap();
    let unpacked = read_symbol_directory(DIRECTORY).unwrap();
    let revision = |library: &SymbolLibrary, name: &str| library_symbol_revision(find(library, name));
    let child = revision(&packed, "R_TEST_1K_PRECISE");
    assert!(child.starts_with("kicad-symbol-sha256-1:") && child.len() == "kicad-symbol-sha256-1:".len() + 64, "{child}");
    // The same symbol in a packed and an unpacked library has the same revision.
    for name in ["R_TEST", "R_TEST_1K", "R_TEST_1K_PRECISE"] {
        assert_eq!(revision(&unpacked, name), revision(&packed, name), "{name}");
    }
    // Editing the root changes every symbol that extends it, and nothing else.
    let edited = read_symbol_library(&KICAD10.replace("\"https://example.com/r-test.pdf\"", "\"https://example.com/r-test-2.pdf\"")).unwrap();
    assert_ne!(revision(&edited, "R_TEST_1K_PRECISE"), child);
    assert_ne!(revision(&edited, "R_TEST"), revision(&packed, "R_TEST"));
    assert_eq!(revision(&edited, "GATE_DUAL"), revision(&packed, "GATE_DUAL"));
    // A refused symbol still has a revision, so a change to it can be seen.
    assert!(revision(&read_symbol_library(BROKEN).unwrap(), "ORPHAN").starts_with("kicad-symbol-sha256-1:"));
}
