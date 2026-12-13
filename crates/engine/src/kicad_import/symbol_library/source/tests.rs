use super::*;
use crate::{
    PLACE_SYMBOL, Session,
    library::sources::{Kind, symbol_digest},
};
use pcbcraft_kicad::symbol_library::read_symbol_library;
use std::sync::Arc;

const KICAD10: &str = include_str!("../../../../../kicad/tests/fixtures/symbols-kicad10.kicad_sym");
const BROKEN: &str = include_str!("../../../../../kicad/tests/fixtures/symbols-broken.kicad_sym");

/// The browse-only source of the KiCad 10 fixture library, as library `kicad-test`.
fn kicad10(text: &str) -> Arc<NativeSource> {
    Arc::new(library_source(&read_symbol_library(text).unwrap(), "kicad-test", "Test symbols").unwrap())
}

/// The native IDs of a source's symbols, sorted.
fn ids(source: &NativeSource) -> Vec<&str> {
    let mut ids: Vec<&str> = source.items().iter().filter(|item| item.key.kind == Kind::Symbol).map(|item| item.key.id.as_str()).collect();
    ids.sort_unstable();
    ids
}

/// Every symbol that converts is offered as revision 1; a refused one is named in the problems
/// with its reason, and the source is browse-only with KiCad's unstated license.
#[test]
fn converted_symbols_are_offered_and_refused_ones_named() {
    let source = kicad10(KICAD10);
    assert_eq!(source.library(), "kicad-test");
    assert_eq!(source.name(), "Test symbols");
    assert_eq!(ids(&source), ["gate-dual", "pwr-test", "r-test", "r-test-1k", "r-test-1k-precise"]);
    assert!(source.items().iter().all(|item| item.key.revision == 1 && item.license == LICENSE));
    let refused: Vec<&String> = source.problems().iter().filter(|problem| problem.starts_with("`HIDDEN_SUPPLY`: ")).collect();
    assert_eq!(refused.len(), 1, "{:?}", source.problems());
    assert_eq!(source.placement_refusal(), Some(PLACEMENT_REFUSAL));

    let broken = library_source(&read_symbol_library(BROKEN).unwrap(), "kicad-broken", "Broken").unwrap();
    assert!(broken.problems().iter().any(|problem| problem.starts_with("`ORPHAN`: it extends")), "{:?}", broken.problems());
    assert!(!broken.items().is_empty(), "one bad symbol hid the rest");

    let empty = read_symbol_library("(kicad_symbol_lib (version 20251024) (generator \"test\"))").unwrap();
    let empty = library_source(&empty, "kicad-empty", "Empty").unwrap();
    assert!(empty.problems().iter().any(|problem| problem == "the library has no symbols"), "{:?}", empty.problems());
}

/// Names that map to the same native ID all get a suffix from their exact name, so neither ID
/// depends on the other; a name no other shares keeps its plain ID.
#[test]
fn names_sharing_a_native_id_get_stable_suffixes() {
    let forward = native_ids(["+3V3", "-3V3", "GND"].into_iter());
    assert_eq!(forward[2], "gnd");
    assert!(forward[0].starts_with("3v3-") && forward[1].starts_with("3v3-") && forward[0] != forward[1], "{forward:?}");
    assert_eq!(forward[0].len(), "3v3-".len() + 6);
    let backward = native_ids(["-3V3", "+3V3"].into_iter());
    assert_eq!((&backward[1], &backward[0]), (&forward[0], &forward[1]));
}

/// The catalog searches a KiCad source like any other, refuses to place its symbols or use them
/// in a part, and reads an edited library as the same symbols changed rather than as conflicts.
#[test]
fn the_catalog_browses_but_does_not_place_a_kicad_source() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.install_library_source("kicad-1", kicad10(KICAD10)).unwrap();
    let catalog = session.libraries();
    let found: Vec<&str> = catalog.search("r_test", Some(Kind::Symbol)).iter().map(|(_, item)| item.key.id.as_str()).collect();
    assert!(found.contains(&"r-test"), "{found:?}");
    assert_eq!(catalog.placement_refusal("kicad-test"), Some(PLACEMENT_REFUSAL));
    assert_eq!(catalog.placement_refusal("basic-components"), None);
    let listed = catalog.inspect();
    let listed = listed.as_array().unwrap().iter().find(|source| source["source"] == "kicad-1").unwrap();
    assert_eq!(listed["placement_refusal"], PLACEMENT_REFUSAL);

    let definition = catalog.symbol("kicad-test", "r-test", 1).unwrap();
    let revision = session.revision();
    let error = session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":"kicad-test","definition":"r-test","definition_revision":1,
                "definition_digest":symbol_digest(&definition).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":revision}),
        )
        .unwrap_err();
    assert!(error.to_string().contains(PLACEMENT_REFUSAL), "{error}");
    assert_eq!(session.revision(), revision);

    session.install_library_source("kicad-1", kicad10(&KICAD10.replace("Test resistor", "Changed resistor"))).unwrap();
    let changed = session.libraries().symbol("kicad-test", "r-test", 1).unwrap();
    assert_ne!(symbol_digest(&changed).unwrap(), symbol_digest(&definition).unwrap());
    let key = crate::library::sources::Key { library: "kicad-test".into(), kind: Kind::Symbol, id: "r-test".into(), revision: 1 };
    assert!(!session.libraries().conflicting(&key));

    // A native source under the same library ID is refused in either order, through the shared
    // install path that `library.load` also uses.
    let manifest = crate::authoring::publishing::new_library("kicad-test", "Native", "MIT OR Apache-2.0").unwrap();
    let native = Arc::new(NativeSource::load(&crate::library::sources::Documents::from([("library.json".into(), manifest)])).unwrap());
    let error = session.install_library_source("native-1", native.clone()).unwrap_err();
    assert!(error.to_string().contains("Another loaded library already uses the ID kicad-test"), "{error}");
    let mut fresh = Session::default();
    fresh.install_library_source("native-1", native.clone()).unwrap();
    assert!(fresh.install_library_source("kicad-1", kicad10(KICAD10)).is_err());

    // A KiCad library whose refresh failed still holds its ID: its snapshot remains in conflict checks.
    session.mark_library_unavailable("kicad-1");
    assert!(session.install_library_source("native-1", native).is_err());
    assert!(session.install_library_source("kicad-2", kicad10(KICAD10)).is_err());
}
