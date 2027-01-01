use super::*;
use pcbcraft_engine::authoring::{
    Action, Item, Kind as EditorKind, Session,
    publishing::{new_library, prepare},
};
use serde_json::json;
use std::sync::Arc;

/// Native publication survives a fresh load and retains every immutable revision and item identity.
#[test]
fn publish_restart_reopen_and_publish_again_preserves_older_revisions() {
    for kind in [EditorKind::Symbol, EditorKind::Footprint] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
        create(&root, &manifest).unwrap();
        let first = prepare(Arc::new(Item::new(kind).unwrap()), &manifest, 0, None, false).unwrap();
        publish(&root, &first).unwrap();
        confirm(&root, &first).unwrap();
        if kind == EditorKind::Symbol {
            assert_eq!(first.item().export_native().unwrap()["format"], "pcbcraft-symbol/5");
        }
        let first_bytes = first.documents().keys().map(|path| (path.clone(), std::fs::read(root.join(path)).unwrap())).collect::<Vec<_>>();
        let loaded = super::super::load(&root).unwrap();
        let record = &loaded.items()[0];
        let reopened = if kind == EditorKind::Symbol {
            let symbol = record.symbol().unwrap();
            assert_eq!(symbol.format(), "pcbcraft-symbol/5");
            Item::edit_symbol(&symbol).unwrap()
        } else {
            Item::edit_footprint(&record.footprint().unwrap()).unwrap()
        };
        assert_eq!(reopened.id, first.item().id);
        let mut session = Session::new(reopened, true).unwrap();
        session.bind_published(record.symbol());
        session.execute(0, Action::Delete { objects: vec![3] }).unwrap();
        let second = prepare(session.snapshot(), &manifest, first.item().revision, Some(first.item().revision), false).unwrap();
        publish(&root, &second).unwrap();
        session.confirm_publication(&second);
        assert!(!session.dirty());
        let loaded = super::super::load(&root).unwrap();
        assert_eq!(loaded.items().len(), 2);
        assert!(loaded.items().iter().all(|record| record.key.id == first.item().id));
        assert!(second.item().revision > first.item().revision);
        for (path, bytes) in first_bytes {
            assert_eq!(std::fs::read(root.join(path)).unwrap(), bytes);
        }
        assert!(publish(&root, &first).is_err());
        assert!(create(&root, &manifest).is_err());
    }
}

/// Publishing an edited historical symbol preserves its old file and existing project pin.
#[test]
fn publish_legacy_symbol_as_current_and_reopen_both_revisions() {
    use pcbcraft_engine::{
        PLACE_SYMBOL, Session as ProjectSession,
        library::{
            SYMBOL_FORMAT_V5,
            sources::{Documents, symbol_digest},
        },
        persistence::{decode_documents, encode_documents},
    };

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let path = "symbols/gnd.json";
    let original = include_str!("../../../../../libraries/power/symbols/gnd.json");
    std::fs::create_dir(root.join("symbols")).unwrap();
    std::fs::write(root.join(path), original).unwrap();
    let mut documents = Documents::from([("library.json".into(), manifest.clone()), (path.into(), original.into())]);
    let mut project = ProjectSession::default();
    project.apply("project.new", &json!({"create_board":false})).unwrap();
    project.execute("library.load_source", &json!({"source":"workshop","documents":documents})).unwrap();
    let old = project.libraries().symbol("workshop", "gnd", 1).unwrap();
    project
        .apply(
            PLACE_SYMBOL,
            &json!({"library":"workshop","definition":"gnd","definition_revision":1,
        "definition_digest":symbol_digest(&old).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":project.revision()}),
        )
        .unwrap();

    let mut item = Item::edit_symbol(&old).unwrap();
    item.name = "Local ground".into();
    let prepared = prepare(Arc::new(item), &manifest, 1, Some(1), false).unwrap();
    publish(&root, &prepared).unwrap();
    assert_eq!(std::fs::read_to_string(root.join(path)).unwrap(), original);
    let loaded = super::super::load(&root).unwrap();
    assert!(loaded.problems().is_empty());
    let revision = prepared.item().revision;
    let new = loaded.items().iter().find(|record| record.key.revision == revision).unwrap().symbol().unwrap();
    assert_eq!(new.format(), SYMBOL_FORMAT_V5);
    assert_eq!(new.name, "Local ground");
    assert_eq!(new.units(), old.units());
    assert_eq!(new.pins(), old.pins());
    assert_eq!(new.power_terminal(), Some("1"));
    assert_eq!(new.defaults, old.defaults);

    documents.extend(prepared.documents().clone());
    project.execute("library.load_source", &json!({"source":"workshop","documents":documents})).unwrap();
    project
        .apply(
            PLACE_SYMBOL,
            &json!({"library":"workshop","definition":"gnd","definition_revision":revision,
        "definition_digest":symbol_digest(&new).unwrap(),"x_nm":25_400_000,"y_nm":0,"expected_revision":project.revision()}),
        )
        .unwrap();
    let saved = encode_documents(project.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    let pins: Vec<_> = reopened.components().map(|part| part.definition.clone()).collect();
    assert_eq!(old.format(), "pcbcraft-symbol/2");
    assert_eq!(pins, [old, new]);
}

/// Republishing an older footprint retains its exact file and publishes matching land geometry.
#[test]
fn footprint_publication_keeps_legacy_revision_and_uses_current_format() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let mut legacy: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../libraries/basic-components/footprints/resistor-0402.json")).unwrap();
    legacy["library"] = json!("workshop");
    let bytes = serde_json::to_vec_pretty(&legacy).unwrap();
    let path = root.join("footprints/resistor-0402.json");
    std::fs::create_dir(root.join("footprints")).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let source = super::super::load(&root).unwrap();
    let old = source.items()[0].footprint().unwrap();
    assert_eq!(old.format, "pcbcraft-footprint/1");

    let mut item = Item::edit_footprint(&old).unwrap();
    item.name = "Workshop resistor".into();
    let prepared = prepare(Arc::new(item), &manifest, old.revision, Some(old.revision), false).unwrap();
    publish(&root, &prepared).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);

    let source = super::super::load(&root).unwrap();
    assert!(source.problems().is_empty());
    let mut catalog = pcbcraft_engine::library::sources::Catalog::default();
    catalog.install("workshop", Arc::new(source)).unwrap();
    let retained = catalog.footprint("workshop", &old.id, old.revision).unwrap();
    let new = catalog.footprint("workshop", &old.id, prepared.item().revision).unwrap();
    assert_eq!(retained, old);
    assert_eq!(new.format, "pcbcraft-footprint/22");
    assert!(new.orientation.is_none());
    assert_eq!(new.pads, old.pads);
}

/// A revision created after preparation is never overwritten, including after a second publisher races.
#[test]
fn raced_revision_and_replaced_manifest_preserve_draft_and_original() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let mut session = Session::new(Item::new(EditorKind::Footprint).unwrap(), false).unwrap();
    let snapshot = session.snapshot();
    let first = prepare(snapshot.clone(), &manifest, 0, None, false).unwrap();
    publish(&root, &first).unwrap();
    assert!(matches!(publish(&root, &first), Err(Failure::BeforeWrite(_))));
    assert!(Arc::ptr_eq(&session.snapshot(), &snapshot));
    assert!(session.dirty());
    let other = new_library("replacement", "Replacement", "MIT").unwrap();
    std::fs::write(root.join("library.json"), other).unwrap();
    assert!(matches!(publish(&root, &first), Err(Failure::BeforeWrite(_))));
    assert!(confirm(&root, &first).is_err());
    session.execute(0, Action::Delete { objects: vec![3] }).unwrap();
    assert!(session.dirty());
    assert_eq!(session.snapshot().library, "user");
}

/// A new symbol for the library `manifest`, named `name`.
fn symbol(manifest: &str, name: &str) -> pcbcraft_engine::authoring::publishing::Prepared {
    let mut item = Item::new(EditorKind::Symbol).unwrap();
    item.id = name.into();
    item.name = name.into();
    prepare(Arc::new(item), manifest, 0, None, false).unwrap()
}

/// A batch keeps the library locked, publishes record after record and leaves it as single
/// publications do; a record it refuses doesn't stop the next one.
#[test]
fn a_batch_publishes_many_records_into_one_locked_library() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let [first, second, third, other] = ["one", "two", "three", "four"].map(|name| symbol(&manifest, name));
    publish(&root, &first).unwrap();
    let mut batch = Batch::open(&root, &manifest).unwrap();
    // Both the library as read and what this batch wrote count.
    assert!(matches!(batch.publish(&first), Err(Failure::BeforeWrite(_))));
    batch.publish(&second).unwrap();
    assert!(matches!(batch.publish(&second), Err(Failure::BeforeWrite(_))));
    assert!(matches!(publish(&root, &other), Err(Failure::BeforeWrite(error)) if error.contains("Another publisher")));
    assert!(Batch::open(&root, &manifest).is_err());
    batch.publish(&third).unwrap();
    drop(batch);
    publish(&root, &other).unwrap();
    let loaded = super::super::load(&root).unwrap();
    assert!(loaded.problems().is_empty());
    assert_eq!(loaded.items().len(), 4);
    for prepared in [&first, &second, &third, &other] {
        confirm(&root, prepared).unwrap();
    }
}

/// The manifest on disk is compared before every record, and a file another program put where
/// a record goes is never replaced.
#[test]
fn a_batch_notices_changes_on_disk() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let [first, second, third] = ["one", "two", "three"].map(|name| symbol(&manifest, name));
    let mut batch = Batch::open(&root, &manifest).unwrap();
    batch.publish(&first).unwrap();
    let raced = root.join(second.documents().keys().next().unwrap());
    std::fs::write(&raced, "someone else's").unwrap();
    assert!(matches!(batch.publish(&second), Err(Failure::BeforeWrite(_))));
    assert_eq!(std::fs::read_to_string(&raced).unwrap(), "someone else's");
    // Free again: the refused record isn't taken for one in the library.
    std::fs::remove_file(&raced).unwrap();
    batch.publish(&second).unwrap();
    std::fs::write(root.join("library.json"), new_library("other", "Other", "MIT OR Apache-2.0").unwrap()).unwrap();
    assert!(matches!(batch.publish(&third), Err(Failure::BeforeWrite(error)) if error == CHANGED));
    assert!(!root.join(third.documents().keys().next().unwrap()).exists());
    let foreign = symbol(&new_library("other", "Other", "MIT OR Apache-2.0").unwrap(), "four");
    assert!(matches!(batch.publish(&foreign), Err(Failure::BeforeWrite(error)) if error == CHANGED));
}

/// A record that would take the library over its size limit is refused before anything is
/// written, and a smaller one still fits afterwards.
#[test]
fn a_batch_keeps_the_size_limit() {
    use pcbcraft_engine::library::sources::MAX_SOURCE_BYTES;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let [small, large] = ["a", "a-symbol-with-a-much-longer-name"].map(|name| symbol(&manifest, name));
    let bytes = |prepared: &pcbcraft_engine::authoring::publishing::Prepared| prepared.documents().values().map(String::len).sum::<usize>();
    assert!(bytes(&small) < bytes(&large));
    let mut batch = Batch::open(&root, &manifest).unwrap();
    // Fill the batch's view of the library until exactly the small record fits.
    let mut fill = MAX_SOURCE_BYTES - manifest.len() - bytes(&small);
    for index in 0.. {
        let size = fill.min(MAX_FILE_BYTES);
        batch.documents.insert(format!("symbols/fill-{index}.json"), "x".repeat(size));
        fill -= size;
        if fill == 0 {
            break;
        }
    }
    assert!(matches!(batch.publish(&large), Err(Failure::BeforeWrite(error)) if error.contains("32 MiB")));
    assert!(!root.join(large.documents().keys().next().unwrap()).exists());
    batch.publish(&small).unwrap();
}

/// A crash before final publication leaves only an ignored root stage, and retry uses another stage.
#[test]
fn interrupted_stage_does_not_poison_source_or_prevent_retry() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let prepared = prepare(Arc::new(Item::new(EditorKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let path = prepared.documents().keys().next().unwrap();
    let name = path.split_once('/').unwrap().1;
    let stage = root.join(format!(".pcbcraft-{name}-0.pending"));
    std::fs::write(&stage, b"interrupted").unwrap();
    publish(&root, &prepared).unwrap();
    assert_eq!(std::fs::read(stage).unwrap(), b"interrupted");
    assert!(super::super::load(&root).unwrap().problems().is_empty());
}

/// Destination links cannot redirect native revision writes or borrow an unrelated source root.
#[cfg(unix)]
#[test]
fn publication_refuses_symlink_roots_directories_and_locks() {
    for obstruction in ["root", "symbols", "lock"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
        create(&root, &manifest).unwrap();
        let prepared = prepare(Arc::new(Item::new(EditorKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
        match obstruction {
            "root" => {
                std::fs::rename(&root, temp.path().join("original")).unwrap();
                std::os::unix::fs::symlink(&outside, &root).unwrap();
            }
            "symbols" => {
                std::os::unix::fs::symlink(&outside, root.join("symbols")).unwrap();
            }
            _ => {
                std::fs::write(outside.join("lock"), "unchanged").unwrap();
                std::os::unix::fs::symlink(outside.join("lock"), root.join(".library-publish.pcbcraft-lock")).unwrap();
            }
        }
        assert!(publish(&root, &prepared).is_err());
        assert!(!outside.join(prepared.documents().keys().next().unwrap().split_once('/').unwrap().1).exists());
        if obstruction == "lock" {
            assert_eq!(std::fs::read(outside.join("lock")).unwrap(), b"unchanged");
        }
    }
}

/// New Library in a chosen empty folder writes the library there without a subfolder; a folder
/// with anything in it, or a file at the path, is refused and left exactly as it was (#728).
#[test]
fn create_uses_an_empty_chosen_folder_and_refuses_an_occupied_one() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = new_library("mcu", "MCU", "MIT OR Apache-2.0").unwrap();

    let empty = temp.path().join("MCU");
    std::fs::create_dir(&empty).unwrap();
    let source = create(&empty, &manifest).unwrap();
    assert_eq!(source.items().len(), 0);
    assert!(empty.join("library.json").is_file());
    assert!(!empty.join("mcu").exists());
    assert_eq!(super::super::load(&empty).unwrap().items().len(), 0);

    let occupied = temp.path().join("notes");
    std::fs::create_dir(&occupied).unwrap();
    std::fs::write(occupied.join("readme.txt"), "keep").unwrap();
    let refusal = create(&occupied, &manifest).unwrap_err();
    assert!(refusal.contains("empty folder"), "{refusal}");
    assert_eq!(std::fs::read_dir(&occupied).unwrap().count(), 1);
    assert_eq!(std::fs::read_to_string(occupied.join("readme.txt")).unwrap(), "keep");

    let file = temp.path().join("file.txt");
    std::fs::write(&file, "keep").unwrap();
    assert!(create(&file, &manifest).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");

    // A second library cannot be created in the folder the first one now fills.
    assert!(create(&empty, &manifest).is_err());
}

/// A chosen empty folder whose parent may be written and entered but not listed still becomes
/// the library: nothing new is added to the parent, so it is not opened (#728 review).
#[cfg(unix)]
#[test]
fn create_in_an_empty_folder_does_not_need_a_readable_parent() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("drop-box");
    let chosen = parent.join("MCU");
    std::fs::create_dir_all(&chosen).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o300)).unwrap();
    let manifest = new_library("mcu", "MCU", "MIT OR Apache-2.0").unwrap();
    let result = create(&chosen, &manifest);
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
    result.unwrap();
    assert!(chosen.join("library.json").is_file());
}

/// A filesystem root has no parent or folder name, but may still be chosen as an existing
/// folder: it reaches the emptiness check instead of being refused for its shape (#728 review).
#[cfg(unix)]
#[test]
fn a_chosen_root_is_judged_as_an_existing_folder() {
    let manifest = new_library("root-library", "Root library", "MIT OR Apache-2.0").unwrap();
    let refusal = create(std::path::Path::new("/"), &manifest).unwrap_err();
    assert!(refusal.contains("empty folder"), "{refusal}");
}

/// A generated one-solid STEP box from the geometry crate's fixtures.
const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

/// A model import prepared against the library on disk at `root`.
fn model_import(root: &std::path::Path, manifest: &str) -> pcbcraft_engine::library::model_import::Prepared {
    use pcbcraft_engine::library::model_import::{Metadata, prepare};
    let metadata = Metadata::parse(&json!({"name":"Box body","license":"CC0-1.0","redistribution":"allowed",
        "source":{"kind":"original","reference":"pcbcraft","locator":"geometry fixtures"}}))
    .unwrap();
    prepare(BOX, &metadata, &super::super::load(root).unwrap(), manifest, 0, None, false).unwrap()
}

/// The asset is written before the record, both with their exact bytes; the reopened library
/// lists the model and ignores the asset directory.
#[test]
fn model_import_writes_the_asset_then_the_record() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let prepared = model_import(&root, &manifest);
    publish(&root, &prepared).unwrap();
    confirm(&root, &prepared).unwrap();
    let (asset, bytes) = prepared.asset().unwrap();
    assert_eq!(std::fs::read(root.join(asset)).unwrap(), bytes);
    let (path, text) = prepared.documents().iter().next().unwrap();
    assert_eq!(std::fs::read_to_string(root.join(path)).unwrap(), *text);
    let loaded = super::super::load(&root).unwrap();
    assert!(loaded.problems().is_empty(), "{:?}", loaded.problems());
    assert_eq!(loaded.items().iter().filter_map(|item| item.model()).count(), 1);
    let leftovers: Vec<_> =
        std::fs::read_dir(&root).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().ends_with(".pending")).collect();
    assert!(leftovers.is_empty());
}

/// An asset already on disk is reused when its bytes are identical, and a differing one is
/// refused before the record is written and left unchanged.
#[test]
fn an_existing_asset_is_reused_only_when_identical() {
    for identical in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
        create(&root, &manifest).unwrap();
        let prepared = model_import(&root, &manifest);
        let (asset, bytes) = prepared.asset().unwrap();
        let existing = if identical { bytes.to_vec() } else { b"other bytes".to_vec() };
        std::fs::create_dir_all(root.join("models/assets")).unwrap();
        std::fs::write(root.join(asset), &existing).unwrap();
        let result = publish(&root, &prepared);
        let record = root.join(prepared.documents().keys().next().unwrap());
        assert_eq!(std::fs::read(root.join(asset)).unwrap(), existing);
        if identical {
            result.unwrap();
            assert!(record.exists());
        } else {
            let Err(Failure::BeforeWrite(error)) = result else { panic!("a differing asset must be refused before writing") };
            assert!(error.contains(asset), "{error}");
            assert!(!record.exists());
        }
    }
}

/// A record that is already published is never replaced, even when its asset matches.
#[test]
fn a_published_model_record_is_not_written_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let prepared = model_import(&root, &manifest);
    let record = root.join(prepared.documents().keys().next().unwrap());
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    let raced = prepared.documents().values().next().unwrap().replace("Box body", "Raced body");
    std::fs::write(&record, &raced).unwrap();
    assert!(matches!(publish(&root, &prepared), Err(Failure::BeforeWrite(_))));
    assert_eq!(std::fs::read_to_string(&record).unwrap(), raced);
}

/// A failure after the asset and before the record leaves a harmless asset: the library still
/// loads, recovery publishes the record, and confirmation checks both files.
#[test]
fn recovery_after_the_asset_and_before_the_record_publishes_the_record() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let prepared = model_import(&root, &manifest);
    let (asset, bytes) = prepared.asset().unwrap();
    std::fs::create_dir_all(root.join("models/assets")).unwrap();
    std::fs::write(root.join(asset), bytes).unwrap();
    assert!(super::super::load(&root).unwrap().problems().is_empty());
    assert!(confirm(&root, &prepared).is_err(), "no record yet");
    recover(&root, &prepared).unwrap();
    confirm(&root, &prepared).unwrap();
    recover(&root, &prepared).unwrap();
    std::fs::write(root.join(asset), b"tampered").unwrap();
    assert!(confirm(&root, &prepared).is_err(), "a changed asset is not confirmed");
}

/// Recovery that can't tell whether the record is there, because the library folder can't be
/// opened, reports it as possibly published, never as unwritten; a record known to be absent
/// that can't be written now is unwritten.
#[test]
fn recovery_reports_unknown_presence_as_possibly_published() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let prepared = model_import(&root, &manifest);
    assert!(matches!(recover(&temp.path().join("gone"), &prepared), Err(Failure::Published(_))));
    std::fs::write(root.join("library.json"), format!("{manifest}\n")).unwrap();
    assert!(matches!(recover(&root, &prepared), Err(Failure::BeforeWrite(_))));
}

/// A linked asset directory cannot redirect the model bytes, and no record is published.
#[cfg(unix)]
#[test]
fn a_linked_asset_directory_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let prepared = model_import(&root, &manifest);
    std::fs::create_dir(root.join("models")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("models/assets")).unwrap();
    assert!(matches!(publish(&root, &prepared), Err(Failure::BeforeWrite(_))));
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    assert!(!root.join(prepared.documents().keys().next().unwrap()).exists());
}

/// A new category and its next revision publish through the same storage path as drawings and
/// parts; revision 1 stays byte-for-byte unchanged and cannot be published again (#2138).
#[test]
fn category_revisions_publish_beside_each_other() {
    use pcbcraft_engine::library::{category_publication, parts::Category, sources::Catalog};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    create(&root, &manifest).unwrap();
    let mut category = Category::read(include_str!("../../../../../examples/native-parts/categories/resistor.json")).unwrap();
    category.library = "user".into();
    let tolerance = category.fields.remove("pcbcraft:tolerance").unwrap();
    let catalog = Catalog::default();
    let (documents, _) = super::super::read_documents(&root).unwrap();
    let first = category_publication::prepare(&category, &documents, &catalog, None).unwrap();
    publish(&root, &first).unwrap();
    assert_eq!(first.documents().keys().collect::<Vec<_>>(), ["categories/resistor-r1.json"]);
    let first_bytes = std::fs::read(root.join("categories/resistor-r1.json")).unwrap();

    category.fields.insert("pcbcraft:tolerance".into(), tolerance);
    let (documents, _) = super::super::read_documents(&root).unwrap();
    let second = category_publication::prepare(&category, &documents, &catalog, Some(1)).unwrap();
    publish(&root, &second).unwrap();
    assert!(publish(&root, &first).is_err());
    let loaded = super::super::load(&root).unwrap();
    let mut revisions: Vec<_> = loaded.items().iter().map(|item| item.key.revision).collect();
    revisions.sort_unstable();
    assert_eq!(revisions, [1, 2]);
    assert_eq!(std::fs::read(root.join("categories/resistor-r1.json")).unwrap(), first_bytes);
    assert_eq!(std::fs::read(root.join("categories/resistor-r2.json")).unwrap(), second.documents()["categories/resistor-r2.json"].as_bytes());
}
