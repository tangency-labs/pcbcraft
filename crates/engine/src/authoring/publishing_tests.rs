use super::*;
use publishing::{new_library, prepare};

/// Publication carries the definition as text. A packaged reference needs project binary custody.
#[test]
fn native_library_publication_refuses_packaged_footprint_assets() {
    use crate::board::footprint_assets::{Asset, MediaType, ReferenceImage, Storage};

    let digest = "a".repeat(64);
    let mut asset =
        Asset { id: "drawing".into(), path: format!("assets/{digest}"), sha256: digest, media_type: MediaType::Png, storage: Storage::Packaged };
    let image = ReferenceImage {
        asset: "drawing".into(),
        source_layer: None,
        center: Point { x_nm: 0, y_nm: 0 },
        width_nm: 1_000_000,
        height_nm: 2_000_000,
        rotation_mdeg: None,
        opacity_ppm: None,
        visible: None,
    };
    let mut editor = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let set_asset =
        |asset| Action::SetFootprintAssets { assets: vec![asset], imported_body_models: Vec::new(), reference_images: vec![image.clone()] };
    editor.execute(0, set_asset(asset.clone())).unwrap();
    let captured = editor.snapshot();
    let manifest = new_library("workshop", "Workshop", &captured.license).unwrap();
    let draft = captured.encode().unwrap();
    let expected = "Standalone library definitions cannot carry packaged footprint assets. Keep them in the project archive.";
    assert_eq!(prepare(captured.clone(), &manifest, 0, None, false).unwrap_err(), expected);
    assert_eq!(publishing::prepare_copy(captured.clone(), &manifest).unwrap_err(), expected);
    assert_eq!(captured.export_native().unwrap_err(), expected);
    assert_eq!(captured.encode().unwrap(), draft);
    assert_eq!(captured.footprint().unwrap().assets[0].storage, Storage::Packaged);

    asset.storage = Storage::LibraryRelative;
    asset.path = "assets/drawing.png".into();
    editor.execute(editor.revision(), set_asset(asset)).unwrap();
    let item = editor.snapshot();
    assert_eq!(item.export_native().unwrap()["assets"][0]["path"], "assets/drawing.png");
    let prepared = prepare(item, &manifest, 0, None, false).unwrap();
    assert_eq!(prepared.item().footprint().unwrap().assets[0].storage, Storage::LibraryRelative);
}

/// Native source limits remain editable without validating a temporary fork label first.
#[test]
fn footprint_reconstruction_preserves_maximum_native_source_text() {
    let base = Item::new(Kind::Footprint).unwrap().footprint().unwrap();
    for length in [1000, 1024, 2048] {
        let mut definition = base.clone();
        definition.source.reference = "a".repeat(length);
        let item = Item::edit_footprint(&definition).unwrap();
        assert_eq!(item.source, definition.source.reference);
        assert_eq!(item.footprint().unwrap().source.reference, definition.source.reference);
        assert!(Item::from_footprint(&definition).unwrap().source.len() <= 2048);
    }
}

/// Copy attribution uses UTF-8 byte limits including its prefix, retaining valid code points.
#[test]
fn edit_copy_bounds_multibyte_source_and_preserves_the_original() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        let mut item = Item::new(kind).unwrap();
        item.source = "é".repeat(500);
        let before = item.encode().unwrap();
        let copy = item.edit_copy().unwrap();
        assert!(copy.source.len() <= 1024);
        assert!(copy.source.starts_with("Fork of "));
        copy.validate().unwrap();
        assert_eq!(item.encode().unwrap(), before);
    }
}

/// A native name near the copy-label boundary stays valid through every copy entry point.
#[test]
fn copy_names_reserve_a_complete_suffix_without_trailing_whitespace() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        for name in ["a".repeat(63), "a".repeat(64), format!("{} z", "a".repeat(58)), "é".repeat(64)] {
            let mut item = Item::new(kind).unwrap();
            item.name = name;
            let before = item.encode().unwrap();
            let check = |copy: Item| {
                assert!(copy.name.ends_with(" copy"), "{}", copy.name);
                assert_eq!(copy.name.trim(), copy.name);
                assert!(copy.name.len() <= 64);
                copy.validate().unwrap();
            };
            check(item.edit_copy().unwrap());
            match kind {
                Kind::Symbol => check(Item::from_symbol(&item.symbol().unwrap()).unwrap()),
                Kind::Footprint => check(Item::from_footprint(&item.footprint().unwrap()).unwrap()),
            }
            let manifest = new_library("workshop", "Workshop", &item.license).unwrap();
            let prepared = publishing::prepare_copy(Arc::new(item.clone()), &manifest).unwrap();
            assert_eq!(prepared.item().name, item.name, "Save As retains the requested original name");
            assert_eq!(item.encode().unwrap(), before);
        }
    }
}

/// Legacy bundled definitions without embedded attribution retain the bundled license on copy.
#[test]
fn legacy_starter_copy_infers_recorded_license() {
    let symbol = library::compatibility::starter().symbol("connector").unwrap();
    assert!(symbol.provenance.is_none());
    let copy = Item::from_symbol(symbol).unwrap();
    assert_eq!(copy.license, "MIT OR Apache-2.0");
    let manifest = new_library("workshop", "Workshop", &copy.license).unwrap();
    prepare(Arc::new(copy), &manifest, 0, None, false).unwrap();
}

/// Preparation is a read-only validation boundary, shared with transported MCP documents.
#[test]
fn publication_preparation_does_not_save_or_touch_project_history() {
    let item = Arc::new(Item::new(Kind::Symbol).unwrap());
    let manifest = new_library("workshop", "Workshop", &item.license).unwrap();
    let mut editor = Session::new((*item).clone(), false).unwrap();
    let mut project = crate::Session::default();
    project.apply("project.new", &json!({})).unwrap();
    let before = project.inspect();
    let prepared = prepare(item.clone(), &manifest, 0, None, false).unwrap();
    let result = project
        .execute(
            library::sources::PREPARE_PUBLICATION,
            &json!({
                "item":item.as_ref(),"documents":{"library.json":manifest}
            }),
        )
        .unwrap();
    assert_eq!(prepared.inspect(), result);
    assert_eq!(before, project.inspect());
    assert!(editor.dirty());
    assert!(editor.published().is_none());
    editor.confirm_publication(&prepared);
    assert!(!editor.dirty());
    assert!(!editor.publication_dirty());
    assert_eq!(editor.snapshot().library, "workshop");
    assert_eq!(editor.snapshot().id, item.id);
    assert_eq!(editor.published().unwrap().revision, 1);
    assert!(
        project
            .execute(library::sources::PREPARE_PUBLICATION, &json!({"item":item.as_ref(),"documents":{"library.json":manifest},"path":"/tmp/unsafe"}))
            .is_err()
    );
}

/// Late completion binds the new address across Undo/Redo while retaining later geometry as dirty.
#[test]
fn publication_completion_preserves_newer_edits_and_history_identity() {
    for kind in [Kind::Symbol, Kind::Footprint] {
        let item = Item::new(kind).unwrap();
        let manifest = new_library("workshop", "Workshop", &item.license).unwrap();
        let mut editor = Session::new(item, false).unwrap();
        let prepared = prepare(editor.snapshot(), &manifest, 25, None, true).unwrap();
        editor.execute(0, Action::Delete { objects: vec![3] }).unwrap();
        let geometry = editor.snapshot().objects.clone();
        editor.confirm_publication(&prepared);
        assert_eq!(editor.snapshot().objects, geometry);
        assert!(editor.dirty());
        assert_eq!(editor.snapshot().library, "workshop");
        editor.execute(1, Action::Undo).unwrap();
        assert_eq!(editor.snapshot().library, "workshop");
        assert_eq!(editor.snapshot().id, prepared.item().id);
        editor.execute(2, Action::Redo).unwrap();
        let next = prepare(editor.snapshot(), &manifest, 26, Some(26), false).unwrap();
        assert!(next.item().revision > 26);
        assert_eq!(next.item().id, prepared.item().id);
    }
}

/// A later known revision requires consent and revision allocation never rewinds or wraps.
#[test]
fn older_base_requires_confirmation_and_allocation_is_bounded() {
    let item = Arc::new(Item::new(Kind::Symbol).unwrap());
    let manifest = new_library("workshop", "Workshop", &item.license).unwrap();
    assert!(prepare(item.clone(), &manifest, 7, Some(1), false).unwrap_err().contains("intervening changes"));
    assert_eq!(prepare(item.clone(), &manifest, 7, Some(1), true).unwrap().item().revision, 8);
    assert!(prepare(item, &manifest, u32::MAX, Some(1), true).is_err());
}

/// Published reconstruction preserves legacy graphics instead of performing Edit copy's lead migration.
#[test]
fn published_symbol_reconstruction_is_repeatable_and_preserves_terminal_geometry() {
    let documents = library::sources::Documents::from([
        ("library.json".into(), new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap()),
        ("symbols/connector.json".into(), include_str!("../../../../libraries/basic-components/symbols/connector.json").into()),
    ]);
    let source = library::sources::NativeSource::load(&documents).unwrap();
    let original = source.items()[0].symbol().unwrap();
    let item = Item::edit_symbol(&original).unwrap();
    assert_eq!(item.encode().unwrap(), Item::edit_symbol(&original).unwrap().encode().unwrap());
    assert_eq!(item.symbol().unwrap().units, original.units);
    assert_eq!((&item.library, &item.id, item.revision), (&original.library, &original.id, original.revision()));
    let copy = Item::from_symbol(&original).unwrap();
    assert_eq!(copy.library, "user");
    assert_ne!(copy.id, original.id);
}

/// Reserved external manifests fail without preventing already pinned project records from decoding.
#[test]
fn reserved_destinations_and_external_project_manifests_are_refused() {
    let item = Arc::new(Item::new(Kind::Footprint).unwrap());
    for id in ["user", "project-reserved", "basic-components", "starter", "power"] {
        let manifest = json!({"format":"pcbcraft-library/1","id":id,"name":"Reserved","license":"MIT"}).to_string();
        assert!(prepare(item.clone(), &manifest, 0, None, false).is_err());
        if id.starts_with("project-") {
            assert!(library::sources::NativeSource::load(&library::sources::Documents::from([("library.json".into(), manifest)])).is_err());
        }
    }
    let mut pinned = (*item).clone();
    pinned.library = "project-retained".into();
    assert!(pinned.native().is_ok());
}

/// A symbol's manifest attribution must not silently change the license recorded in its draft.
#[test]
fn symbol_publication_does_not_silently_relicense() {
    let item = Arc::new(Item::new(Kind::Symbol).unwrap());
    let manifest = new_library("workshop", "Workshop", "MIT").unwrap();
    assert!(prepare(item, &manifest, 0, None, false).unwrap_err().contains("license"));
}

/// Save As binds the same editor to a derivative only after confirmation; Undo retains that
/// new address and fields captured for the original identity cannot commit into it.
#[test]
fn publish_copy_rebinds_history_only_after_confirmation() {
    let mut item = Item::new(Kind::Symbol).unwrap();
    item.library = "original".into();
    let symbol = item.symbol().unwrap();
    let mut session = Session::new(item, true).unwrap();
    session.bind_published(Some(symbol));
    session.execute(0, Action::Delete { objects: vec![3] }).unwrap();
    let original = session.snapshot();
    let manifest = new_library("destination", "Destination", &original.license).unwrap();
    let prepared = publishing::prepare_copy(original.clone(), &manifest).unwrap();
    assert!(Arc::ptr_eq(&session.snapshot(), &original));
    assert_eq!(session.published().unwrap().library, "original");
    assert_ne!(prepared.item().id, original.id);
    assert_eq!(prepared.item().name, original.name);
    session.confirm_publication(&prepared);
    assert!(!session.dirty());
    assert_eq!(session.snapshot().library, "destination");
    let mut documents = prepared.documents().clone();
    documents.insert("library.json".into(), manifest.clone());
    let native = crate::library::sources::NativeSource::load(&documents).unwrap();
    assert_eq!(session.published_symbol().cloned(), native.items().iter().find_map(|item| item.symbol()));
    assert_eq!(session.snapshot().objects, original.objects);
    assert!(session.execute(1, Action::Undo).is_err());
    session.execute(2, Action::Undo).unwrap();
    assert_eq!(session.snapshot().library, "destination");
    assert_eq!(session.snapshot().id, prepared.item().id);
    assert!(session.snapshot().objects.contains_key(&3));
    // Published revisions have their own counter (#618): the copy's next revision follows r1,
    // however many content revisions the draft history has allocated.
    let next = prepare(session.snapshot(), &manifest, 1, Some(1), false).unwrap();
    assert_eq!(next.item().revision, 2);
}

/// New items publish as `r1` under a name-derived file, later revisions reuse that stem, a second
/// item with the same name gets a suffix, and older `item-<id>` files keep their stem (#618).
#[test]
fn publication_uses_readable_file_names_and_its_own_revision_counter() {
    let manifest = new_library("mcu", "MCU", "MIT OR Apache-2.0").unwrap();
    let draft = |name: &str| {
        let mut session = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        session.execute(0, Action::Delete { objects: vec![3] }).unwrap();
        let mut item = (*session.snapshot()).clone();
        item.name = name.into();
        assert!(item.revision > 1, "draft edits have consumed content revisions");
        item
    };
    let path = |prepared: &publishing::Prepared| prepared.documents().keys().next().unwrap().clone();
    let first = prepare(Arc::new(draft("ATmega8")), &manifest, 0, None, false).unwrap();
    assert_eq!(first.item().revision, 1, "the first publication is r1 after draft edits");
    assert_eq!(path(&first), "symbols/atmega8-r1.json");

    let mut documents = first.documents().clone();
    documents.insert("library.json".into(), manifest.clone());
    let library = crate::library::sources::NativeSource::load(&documents).unwrap();
    let next = prepare(first.item().clone(), &manifest, 1, Some(1), false).unwrap().in_library(&library).unwrap();
    assert_eq!((next.item().revision, path(&next)), (2, "symbols/atmega8-r2.json".into()));
    let other = prepare(Arc::new(draft("ATmega8")), &manifest, 0, None, false).unwrap().in_library(&library).unwrap();
    assert_eq!(path(&other), "symbols/atmega8-2-r1.json");

    let legacy = format!("symbols/{}-r1.json", first.item().id);
    let text = documents.remove("symbols/atmega8-r1.json").unwrap();
    documents.insert(legacy, text);
    let library = crate::library::sources::NativeSource::load(&documents).unwrap();
    let next = prepare(first.item().clone(), &manifest, 1, Some(1), false).unwrap().in_library(&library).unwrap();
    assert_eq!(path(&next), format!("symbols/{}-r2.json", first.item().id), "existing items keep their stem");
}

/// A reused stem whose next file name already belongs to another item falls back to a free
/// suffixed stem, ignoring case, so both existing files are kept (#618 review).
#[test]
fn reused_stem_skips_a_file_name_held_by_another_item() {
    let manifest = new_library("mcu", "MCU", "MIT OR Apache-2.0").unwrap();
    let draft = |name: &str| {
        let mut item = Item::new(Kind::Symbol).unwrap();
        item.name = name.into();
        Arc::new(item)
    };
    let first = prepare(draft("Widget"), &manifest, 0, None, false).unwrap();
    let other = prepare(draft("Widget"), &manifest, 0, None, false).unwrap();
    for held in ["symbols/widget-r2.json", "symbols/Widget-R2.json"] {
        let mut documents = std::collections::BTreeMap::new();
        documents.insert("library.json".to_owned(), manifest.clone());
        documents.insert("symbols/widget-r1.json".to_owned(), first.documents().values().next().unwrap().clone());
        documents.insert(held.to_owned(), other.documents().values().next().unwrap().clone());
        let library = crate::library::sources::NativeSource::load(&documents).unwrap();
        let next = prepare(first.item().clone(), &manifest, 1, Some(1), false).unwrap().in_library(&library).unwrap();
        assert_eq!(next.documents().keys().next().unwrap(), "symbols/widget-2-r2.json", "{held}");
    }
}

/// Keep a reused stem at the exact file-name limit and check the final suffix length when
/// other records occupy the short suffixes.
#[test]
fn reused_stem_checks_the_actual_filename_length() {
    let manifest = new_library("mcu", "MCU", "MIT OR Apache-2.0").unwrap();
    let draft = |name: &str| {
        let mut item = Item::new(Kind::Symbol).unwrap();
        item.name = name.into();
        Arc::new(item)
    };
    let first = prepare(draft("Widget"), &manifest, 0, None, false).unwrap();
    let first_text = first.documents().values().next().unwrap().clone();
    let mut documents = crate::library::sources::Documents::from([("library.json".into(), manifest.clone())]);
    let next_file = |documents: &crate::library::sources::Documents| {
        let source = crate::library::sources::NativeSource::load(documents).unwrap();
        assert!(source.problems().is_empty(), "{:?}", source.problems());
        let next = prepare(first.item().clone(), &manifest, 1, Some(1), false).unwrap().in_library(&source).unwrap();
        let file = next.documents().keys().next().unwrap();
        assert!(crate::library::sources::is_document_path(file), "{file}");
        file.clone()
    };
    let longest = "a".repeat(120);
    let longest_file = format!("symbols/{longest}-r1.json");
    documents.insert(longest_file.clone(), first_text.clone());
    assert_eq!(next_file(&documents), format!("symbols/{longest}-r2.json"));

    documents.remove(&longest_file);
    let stem = "b".repeat(117);
    documents.insert(format!("symbols/{stem}-r1.json"), first_text);
    let other_text = || prepare(draft("Other"), &manifest, 0, None, false).unwrap().documents().values().next().unwrap().clone();
    documents.insert(format!("symbols/{stem}-r2.json"), other_text());
    documents.insert("symbols/widget-r1.json".into(), other_text());
    for suffix in 2..99 {
        documents.insert(format!("symbols/{stem}-{suffix}-r1.json"), other_text());
    }
    assert_eq!(next_file(&documents), format!("symbols/{stem}-99-r2.json"));
    documents.insert(format!("symbols/{stem}-99-r1.json"), other_text());
    assert_eq!(next_file(&documents), "symbols/widget-2-r2.json");
}
