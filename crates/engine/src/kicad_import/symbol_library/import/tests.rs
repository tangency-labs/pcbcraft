use super::*;
use crate::kicad_import::symbol_library::{CONVERSIONS, convert_library_symbol};
use pcbcraft_kicad::symbol_library::{read_symbol_directory, read_symbol_library};

const KICAD10: &str = include_str!("../../../../../kicad/tests/fixtures/symbols-kicad10.kicad_sym");
const BROKEN: &str = include_str!("../../../../../kicad/tests/fixtures/symbols-broken.kicad_sym");
const DIRECTORY: [(&str, &str); 3] = [
    ("R_TEST.kicad_sym", include_str!("../../../../../kicad/tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST.kicad_sym")),
    ("R_TEST_1K.kicad_sym", include_str!("../../../../../kicad/tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST_1K.kicad_sym")),
    ("R_TEST_1K_PRECISE.kicad_sym", include_str!("../../../../../kicad/tests/fixtures/symbols-kicad10.kicad_symdir/R_TEST_1K_PRECISE.kicad_sym")),
];

/// The position of the symbol named `name`, which must be in `library`.
fn position(library: &KicadSymbolLibrary, name: &str) -> usize {
    library.symbols().iter().position(|symbol| symbol.name == name).unwrap_or_else(|| panic!("no symbol {name}"))
}

/// Each symbol converts through the index as it does from the whole library read at once, with
/// the same text and revision, or is refused for the same reason; packed and unpacked alike.
#[test]
fn symbols_convert_as_from_the_whole_library() {
    let packed = (KicadSymbolLibrary::packed(KICAD10).unwrap(), read_symbol_library(KICAD10).unwrap());
    let broken = (KicadSymbolLibrary::packed(BROKEN).unwrap(), read_symbol_library(BROKEN).unwrap());
    let unpacked =
        (KicadSymbolLibrary::unpacked(DIRECTORY.map(|(file, text)| (file.to_owned(), text))).unwrap(), read_symbol_directory(DIRECTORY).unwrap());
    for (library, whole) in [packed, broken, unpacked] {
        for (position, symbol) in whole.symbols.iter().enumerate() {
            let indexed = library.convert(position).map(|converted| (converted.text, converted.revision));
            let direct = convert_library_symbol(symbol).map(|converted| (converted.text, converted.revision));
            assert_eq!(indexed, direct, "{}", symbol.name);
        }
    }
}

/// Names that map to the same native ID get distinct ones; a position past the end is refused,
/// and the library's own notes are listed as its problems.
#[test]
fn native_ids_and_library_problems() {
    let library = KicadSymbolLibrary::packed(
        r#"(kicad_symbol_lib (version 20251024) (symbol "+3V3" (power) (property "Value" "+3V3" (at 0 0 0))) (symbol "-3V3" (power) (property "Value" "-3V3" (at 0 0 0))) (oddity))"#,
    )
    .unwrap();
    let ids: Vec<&str> = (0..2).map(|position| library.native_id(position).unwrap().unwrap()).collect();
    assert_ne!(ids[0], ids[1]);
    assert_eq!(native_ids(["+3V3", "-3V3"].into_iter()), ids);
    assert_eq!(library.native_id(2), None);
    assert_eq!(library.convert(2).unwrap_err(), "the library has no such symbol");
    assert_eq!(library.problems(), ["library item `oddity` left out"]);
    let empty = KicadSymbolLibrary::packed("(kicad_symbol_lib (version 20251024))").unwrap();
    assert_eq!(empty.problems(), ["the library has no symbols"]);
}

/// Names sharing a native ID each get a suffix from their exact name, whatever their order.
#[test]
fn names_sharing_a_native_id_get_stable_suffixes() {
    let forward = native_ids(["+3V3", "-3V3", "GND"].into_iter());
    assert_eq!(forward[2], "gnd");
    assert!(forward[0].starts_with("3v3-") && forward[1].starts_with("3v3-") && forward[0] != forward[1], "{forward:?}");
    assert_eq!(forward[0].len(), "3v3-".len() + 6);
    let backward = native_ids(["-3V3", "+3V3"].into_iter());
    assert_eq!((&backward[1], &backward[0]), (&forward[0], &forward[1]));
}

/// Previewing or importing one symbol converts that symbol only, even when the library's other
/// symbols together are larger than a native library may be (review of #1471).
#[test]
fn converting_one_symbol_leaves_the_others_unconverted() {
    // Two symbols whose descriptions alone take more than a native library may hold, beside the
    // fixture's resistors.
    let filler = "x".repeat(crate::library::sources::MAX_SOURCE_BYTES / 2 + 1);
    let big = |name: &str| format!(r#" (symbol "{name}" (property "Value" "{name}" (at 0 0 0)) (property "Description" "{filler}" (at 0 0 0)))"#);
    let end = KICAD10.rfind(')').unwrap();
    let text = format!("{}{}{})", &KICAD10[..end], big("BIG_A"), big("BIG_B"));
    assert!(text.len() > crate::library::sources::MAX_SOURCE_BYTES);
    let library = KicadSymbolLibrary::packed(text).unwrap();

    let before = CONVERSIONS.with(|count| count.get());
    assert!(library.convert(position(&library, "R_TEST")).is_ok());
    assert_eq!(CONVERSIONS.with(|count| count.get()), before + 1);
    // A derived symbol reads its parents but converts only itself.
    assert!(library.convert(position(&library, "R_TEST_1K_PRECISE")).is_ok());
    assert_eq!(CONVERSIONS.with(|count| count.get()), before + 2);
}

/// A file of an unpacked library that can't be read refuses only its own symbol: it takes no
/// native ID, so a symbol of the same name read from another file keeps its own and converts
/// (review of #1471).
#[test]
fn an_unread_file_takes_no_id_from_a_symbol_named_like_it() {
    let real = r#"(kicad_symbol_lib (version 20251024) (symbol "A" (property "Value" "A" (at 0 0 0))))"#;
    let files = [("A.kicad_sym".to_owned(), "(kicad_sch)"), ("Z.kicad_sym".to_owned(), real)];
    let library = KicadSymbolLibrary::unpacked(files).unwrap();
    let names: Vec<(&str, bool)> = library.symbols().iter().map(|symbol| (symbol.name.as_str(), symbol.was_read())).collect();
    assert_eq!(names, [("A", false), ("A", true)]);
    let unread = library.native_id(0).unwrap().unwrap_err();
    assert!(unread.contains("its file `A.kicad_sym` can't be read"), "{unread}");
    assert_eq!(library.convert(0).unwrap_err(), unread);
    assert_eq!(library.native_id(1), Some(Ok("a")));
    assert_eq!(library.convert(1).unwrap().id, "a");
}
