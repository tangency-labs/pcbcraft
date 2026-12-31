//! Bounded native library I/O and lifecycle operations. Call from a worker, never the editor loop.
use pcbcraft_engine::library::sources::{Documents, MAX_FILE_BYTES, MAX_FILES, MAX_SOURCE_BYTES, NativeSource, is_document_path};
use std::{
    fs,
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
pub mod deletion;
pub mod git;
pub mod model_assets;
pub mod publishing;

/// Folder of hash-named model geometry files inside `models/`; skipped by the document reader.
const MODEL_ASSETS: &str = "models/assets";

/// Shown when a chosen folder has no `library.json`, instead of the operating system's
/// file-not-found text, so the reader learns what a library folder needs and how to make one.
pub const NOT_A_LIBRARY: &str = "This folder is not a PCBcraft library: it has no library.json. Choose the folder that contains library.json, or create a library with New → Library.";

/// Read only library.json and flat native item directories. Symlinks and special
/// files are refused. A regular `models/assets/` directory is skipped. Bad item files become individual
/// diagnostics; a bad manifest or source exceeding aggregate bounds fails without returning a
/// partial snapshot. No locks or writes occur.
pub fn load(root: &Path) -> Result<NativeSource, String> {
    let (documents, problems) = read_documents(root)?;
    let mut source = NativeSource::load(&documents)?;
    source.add_adapter_problems(problems);
    source.load_reference_images(|relative, limit| read_reference_image(root, relative, limit));
    // Embed reads a model's exact bytes from this folder's `models/assets/` when asked.
    let root = root.to_path_buf();
    Ok(source.with_model_reader(move |record| model_assets::read(&root, record)))
}

/// Traverse only the declared relative path from a bound library directory.
fn read_reference_image(root: &Path, relative: &str, limit: usize) -> Result<Vec<u8>, String> {
    let (parents, name) = relative.rsplit_once('/').map_or(("", relative), |(parents, name)| (parents, name));
    let mut folder = crate::bound::Directory::open(root).map_err(|e| e.to_string())?;
    for part in parents.split('/').filter(|part| !part.is_empty()) {
        folder = folder.child(part, false).map_err(|e| e.to_string())?.ok_or("missing reference image folder")?;
    }
    let file = folder.open_file(name).map_err(|e| e.to_string())?.ok_or("missing reference image file")?;
    if file.metadata().map_err(|e| e.to_string())?.len() > limit as u64 {
        return Err("reference image exceeds the read size limit".into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("reference image exceeds the read size limit".into());
    }
    Ok(bytes)
}

/// Read a folder for the shared checker without installing it. A filesystem diagnostic
/// refuses the report rather than letting omitted files appear clean. Call from a worker.
pub fn documents_for_check(root: &Path, cancel: &AtomicBool) -> Result<Documents, String> {
    let (documents, problems) = read_documents_with(root, &|| {
        if cancel.load(Ordering::Relaxed) { Err("Library check canceled".into()) } else { Ok(()) }
    })?;
    if let Some(problem) = problems.first() {
        return Err(format!("Cannot check this library: {problem}"));
    }
    Ok(documents)
}

/// Retain bounded original text without re-encoding prior revisions.
/// A folder without `library.json` fails with [`NOT_A_LIBRARY`]; other read errors keep their detail.
fn read_documents(root: &Path) -> Result<(Documents, Vec<String>), String> {
    read_documents_with(root, &|| Ok(()))
}

/// Check for cancellation before directory and file operations. An individual OS read is not interruptible here.
fn read_documents_with(root: &Path, checkpoint: &impl Fn() -> Result<(), String>) -> Result<(Documents, Vec<String>), String> {
    checkpoint()?;
    let metadata = fs::symlink_metadata(root).map_err(|e| e.to_string())?;
    if !metadata.is_dir() {
        return Err("Library source must be a directory, not a symlink or special file".into());
    }
    let mut documents = Documents::new();
    let manifest = root.join("library.json");
    if matches!(fs::symlink_metadata(&manifest), Err(error) if error.kind() == std::io::ErrorKind::NotFound) {
        return Err(NOT_A_LIBRARY.into());
    }
    documents.insert("library.json".into(), read_file(&manifest)?);
    let mut problems = recovery_problems(root, checkpoint)?;
    let mut total = documents["library.json"].len();
    let mut count = 1;
    for directory in ["symbols", "footprints", "categories", "parts", "manufacturer-parts", "models", "lifecycle-assertions"] {
        checkpoint()?;
        let path = root.join(directory);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{directory}: {error}")),
        };
        if !metadata.is_dir() {
            problems.push(format!("{directory}: must be a regular directory, not a symlink"));
            continue;
        }
        let mut paths = Vec::new();
        for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
            checkpoint()?;
            count += 1;
            if count > MAX_FILES {
                return Err(format!("Library source exceeds {MAX_FILES} files"));
            }
            paths.push(entry.map_err(|e| e.to_string())?.path());
        }
        paths.sort();
        for path in paths {
            checkpoint()?;
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                problems.push(format!("{directory}: non-UTF-8 filename is unsupported"));
                continue;
            };
            let relative = format!("{directory}/{name}");
            // Model geometry bytes live beside the records; they are read by hash, not as documents.
            if relative == MODEL_ASSETS && fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
                continue;
            }
            if !is_document_path(&relative) {
                problems.push(format!("{relative}: unsupported native item path"));
                continue;
            }
            match read_file(&path) {
                Ok(text) => {
                    total += text.len();
                    if total > MAX_SOURCE_BYTES {
                        return Err("Library source exceeds 32 MiB".into());
                    }
                    documents.insert(relative, text);
                }
                Err(error) => problems.push(format!("{relative}: {error}")),
            }
        }
    }
    Ok((documents, problems))
}

/// Surface interrupted/retained deletion archives instead of presenting an incomplete source
/// as clean. Inspect only bounded root-entry metadata; never adopt or follow recovery links.
fn recovery_problems(root: &Path, checkpoint: &impl Fn() -> Result<(), String>) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    for (index, entry) in fs::read_dir(root).map_err(|e| e.to_string())?.enumerate() {
        checkpoint()?;
        if index >= MAX_FILES {
            problems.push("Library root entry limit reached; item-deletion recovery inspection is incomplete.".into());
            break;
        }
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_name().to_str().is_some_and(|name| name.starts_with(deletion::RECOVERY_PREFIX)) {
            problems.push(format!(
                "Pending item-deletion recovery: {}. Inspect and restore or move this recovery folder before publishing or deleting more library items.",
                entry.path().display()
            ));
        }
    }
    problems.sort();
    Ok(problems)
}

/// Bound regular-file reads even if a file grows after metadata was checked; invalid UTF-8 fails.
fn read_file(path: &Path) -> Result<String, String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("Not a regular file (symlinks and special files are unsupported)".into());
    }
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Err("File exceeds 1 MiB".into());
    }
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Not a regular file".into());
    }
    let mut text = String::new();
    file.take(MAX_FILE_BYTES as u64 + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() > MAX_FILE_BYTES {
        return Err("File exceeds 1 MiB".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_reference_image_is_verified_and_reopens_from_the_pinned_project() {
        use pcbcraft_engine::{ASSIGN_FOOTPRINT, PLACE_RESISTOR, Session, persistence};
        use serde_json::{Value, json};
        use sha2::{Digest, Sha256};
        use std::sync::Arc;

        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        fs::create_dir(root.join("footprints")).unwrap();
        fs::create_dir(root.join("images")).unwrap();
        fs::write(root.join("library.json"), include_str!("../../../examples/native-parts/library.json")).unwrap();

        let png: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 4, 8, 2, 0, 0, 0, 43, 141, 121, 110, 0, 0, 0, 9, 112,
            72, 89, 115, 0, 0, 15, 97, 0, 0, 15, 97, 1, 168, 63, 167, 105, 0, 0, 0, 18, 73, 68, 65, 84, 120, 156, 99, 80, 105, 168, 87, 48, 232, 100,
            192, 70, 1, 0, 109, 232, 7, 241, 230, 141, 131, 244, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let digest = format!("{:x}", Sha256::digest(png));
        let mut definition: Value = serde_json::from_str(include_str!("../../../examples/native-parts/footprints/resistor-0603.json")).unwrap();
        definition["format"] = json!("pcbcraft-footprint/14");
        definition["assets"] =
            json!([{"id":"photo","sha256":digest,"media_type":"image/png","storage":"library_relative","path":"images/photo.png"}]);
        definition["reference_images"] = json!([{"asset":"photo","center":{"x_nm":0,"y_nm":0},"width_nm":2_000_000,"height_nm":4_000_000}]);
        fs::write(root.join("footprints/resistor-0603.json"), serde_json::to_vec(&definition).unwrap()).unwrap();
        let image = root.join("images/photo.png");
        fs::write(&image, png).unwrap();
        let source = load(root).unwrap();
        assert!(source.problems().is_empty(), "{:?}", source.problems());
        let original = source.items()[0].footprint().unwrap();

        let mut session = Session::default();
        session.install_library_source("photo-fixture", Arc::new(source)).unwrap();
        assert_eq!(session.libraries().reference_image_payload(&digest), Some(png));
        session.apply("project.new", &json!({})).unwrap();
        session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.inspect()["project"]["components"][0]["id"].clone();
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":"parts-demo","definition":"resistor-0603",
            "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
        let encoded = persistence::encode_packed(session.snapshot().unwrap()).unwrap();

        let mut changed = png.to_vec();
        changed[20] ^= 1;
        fs::write(&image, changed).unwrap();
        let source = load(root).unwrap();
        assert!(source.problems().iter().any(|note| note.contains("SHA-256")));
        session.install_library_source("photo-fixture", Arc::new(source)).unwrap();
        assert!(session.libraries().reference_image_payload(&digest).is_none());

        let reopened = persistence::decode_packed(&encoded).unwrap().project;
        let pinned = reopened.footprint_catalog().into_iter().find(|d| d.library == "parts-demo").unwrap();
        assert_eq!(pinned, original);
        assert_eq!(reopened.reference_image_payload(&pinned.assets[0]), Some(png));
        assert_eq!(persistence::encode_packed(reopened).unwrap(), encoded);

        #[cfg(unix)]
        {
            fs::remove_file(&image).unwrap();
            fs::write(root.join("photo.png"), png).unwrap();
            std::os::unix::fs::symlink(root.join("photo.png"), &image).unwrap();
            let linked = load(root).unwrap();
            assert!(linked.problems().iter().any(|note| note.starts_with("images/photo.png:")));
        }
    }

    /// Categorized parts and a multi-unit part resolve through the real bounded folder adapter.
    #[test]
    fn native_part_examples_resolve_exact_dependencies_from_a_folder() {
        use pcbcraft_engine::library::{parts::Reference, sources::Catalog};
        use std::sync::Arc;
        let source = load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts"))).unwrap();
        assert_eq!(source.items().len(), 14);
        assert!(source.problems().is_empty(), "{:?}", source.problems());
        let mut catalog = Catalog::default();
        catalog.install("demo", Arc::new(source)).unwrap();
        for id in ["resistor", "connector", "ic"] {
            let reference = Reference { library: "parts-demo".into(), id: id.into(), revision: 1 };
            let result = catalog.resolve_part(&reference).unwrap();
            assert!(result.category.is_some());
            assert_eq!(result.footprints.is_empty(), id != "resistor");
        }
        let reference = Reference { library: "parts-demo".into(), id: "dual-amplifier".into(), revision: 1 };
        let result = catalog.resolve_part(&reference).unwrap();
        assert_eq!(result.symbol.as_ref().unwrap().units().len(), 2);
        assert_eq!(result.footprints.len(), 1);
    }

    /// The documented original fixture is an actual loadable symbol-and-footprint source.
    #[test]
    fn documented_fixture_loads_both_native_item_kinds() {
        let source = load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-library"))).unwrap();
        assert!(source.problems().is_empty());
        assert_eq!(source.items().len(), 2);
    }

    /// A folder without library.json is named as not being a library, with the way to make one,
    /// instead of the operating system's file-not-found text (#615). A library.json that exists
    /// but cannot be read as a file keeps its specific diagnostic.
    #[test]
    fn folder_without_manifest_says_it_is_not_a_library() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(load(root.path()).unwrap_err(), NOT_A_LIBRARY);
        fs::create_dir(root.path().join("library.json")).unwrap();
        assert_eq!(load(root.path()).unwrap_err(), "Not a regular file (symlinks and special files are unsupported)");
    }

    /// An original source reuses our licensed starter geometry under a different library identity.
    fn fixture(root: &Path) {
        fs::create_dir(root.join("symbols")).unwrap();
        fs::write(
            root.join("library.json"),
            r#"{"format":"pcbcraft-library/1","id":"local-demo","name":"Local demo","license":"MIT OR Apache-2.0"}"#,
        )
        .unwrap();
        fs::write(root.join("symbols/resistor.json"), include_str!("../../../libraries/basic-components/symbols/resistor.json")).unwrap();
    }

    /// Folder reads retain source release metadata without rewriting it or hiding adjacent items.
    #[test]
    fn folder_reads_revision_reason_with_the_exact_native_record() {
        use pcbcraft_engine::library::revision_change::{Change, Reason};
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let plain = root.path().join("symbols/resistor.json");
        let bytes = fs::read_to_string(&plain).unwrap();
        let change = Change { reason: Reason::Specification, note: "Update the specified title".into() };
        let wrapped = change.encode_record(&bytes).unwrap();
        let path = root.path().join("symbols/resistor.pcrelease.json");
        fs::remove_file(plain).unwrap();
        fs::write(&path, &wrapped).unwrap();
        assert_eq!(
            Change { reason: Reason::Other, note: " ".into() }.encode_record(&bytes),
            Err("`change note` must be 1 to 1024 characters on one line".into())
        );
        let source = load(root.path()).unwrap();
        assert!(source.problems().is_empty());
        let item = &source.items()[0];
        assert_eq!(item.key.library, "local-demo");
        assert_eq!(item.change(), Some(&change));
        assert_eq!(fs::read_to_string(&path).unwrap(), wrapped);
    }

    /// Folder moves retain identities; bad files don't hide good ones, and no source file is written.
    #[test]
    fn folder_loading_is_read_only_and_independent_of_location() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("original");
        fs::create_dir(&original).unwrap();
        fixture(&original);
        fs::write(original.join("symbols/bad.json"), "bad").unwrap();
        fs::write(original.join("symbols/large.json"), vec![b' '; MAX_FILE_BYTES + 1]).unwrap();
        let loaded = load(&original).unwrap();
        assert_eq!(loaded.items().len(), 1);
        assert_eq!(loaded.problems().len(), 2);
        let bytes = fs::read(original.join("symbols/resistor.json")).unwrap();
        let moved = root.path().join("moved");
        fs::rename(&original, &moved).unwrap();
        let again = load(&moved).unwrap();
        assert_eq!(again.items()[0].key, loaded.items()[0].key);
        assert_eq!(bytes, fs::read(moved.join("symbols/resistor.json")).unwrap());
        assert!(load(&original).is_err());
    }

    /// A checker must never call a partially readable folder clean, and cancellation
    /// before filesystem access returns the cancellation rather than an I/O error.
    #[test]
    fn checker_folder_transport_refuses_partial_reads_and_cancellation() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let cancel = AtomicBool::new(false);
        assert_eq!(documents_for_check(root.path(), &cancel).unwrap().len(), 2);
        let invalid = root.path().join("symbols/not-native.txt");
        fs::write(&invalid, b"ignored by the source loader").unwrap();
        let error = documents_for_check(root.path(), &cancel).unwrap_err();
        assert!(error.contains("symbols/not-native.txt"));
        assert_eq!(load(root.path()).unwrap().items().len(), 1);
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(documents_for_check(&invalid, &cancel).unwrap_err(), "Library check canceled");
    }

    /// The folder adapter reads publisher assertions; invalid ones are diagnosed without hiding items or valid assertions.
    #[test]
    fn folder_loading_reads_lifecycle_assertions() {
        use pcbcraft_engine::library::{parts::Reference, sources::Catalog};
        use std::sync::Arc;
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        fs::create_dir(root.path().join("lifecycle-assertions")).unwrap();
        fs::write(
            root.path().join("lifecycle-assertions/resistor-review.json"),
            r#"{"format":"pcbcraft-lifecycle-assertion/1","address":{"library":"local-demo","id":"resistor-review","revision":1},
"target":{"library":"local-demo","kind":"symbol","id":"resistor","revision":3},"scheme":{"library":"pcbcraft","id":"lifecycle","revision":1},
"state":"released","reason":"Drawing review completed","provenance":{"publisher":"Local demo"}}"#,
        )
        .unwrap();
        fs::write(root.path().join("lifecycle-assertions/bad.json"), "bad").unwrap();
        let documents = documents_for_check(root.path(), &AtomicBool::new(false)).unwrap();
        assert!(documents.contains_key("lifecycle-assertions/resistor-review.json"));
        let loaded = load(root.path()).unwrap();
        assert_eq!(loaded.items().len(), 1);
        assert_eq!(loaded.problems().len(), 1, "{:?}", loaded.problems());
        assert!(loaded.problems()[0].starts_with("lifecycle-assertions/bad.json"));
        let mut catalog = Catalog::default();
        catalog.install("local", Arc::new(loaded)).unwrap();
        let address = Reference { library: "local-demo".into(), id: "resistor-review".into(), revision: 1 };
        assert_eq!(catalog.lifecycle_assertion(&address).unwrap().state, "released");
    }

    /// Model records load from `models/`; the hash-named geometry folder beside them is not a
    /// diagnostic for loading or checking, while any other stray entry in `models/` still is.
    #[test]
    fn model_records_load_and_the_geometry_folder_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let hash = "a".repeat(64);
        fs::create_dir_all(root.path().join("models/assets")).unwrap();
        fs::write(root.path().join(format!("models/assets/{hash}.step")), b"ISO-10303-21;").unwrap();
        let record = serde_json::json!({"format":"pcbcraft-model/1","library":"local-demo","id":"sot-23","revision":1,"name":"SOT-23 body",
            "license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},"redistribution":"allowed",
            "geometry":{"kind":"step","sha256":hash,"size_bytes":13}});
        fs::write(root.path().join("models/sot-23.r1.json"), record.to_string()).unwrap();
        let loaded = load(root.path()).unwrap();
        assert!(loaded.problems().is_empty(), "{:?}", loaded.problems());
        assert_eq!(loaded.items().len(), 2);
        assert!(loaded.items().iter().any(|item| item.model().is_some_and(|model| model.geometry.size_bytes == 13)));
        let cancel = AtomicBool::new(false);
        let docs = documents_for_check(root.path(), &cancel).unwrap();
        assert_eq!(docs.len(), 3);
        assert!(docs.contains_key("models/sot-23.r1.json"));
        fs::create_dir(root.path().join("models/extra")).unwrap();
        fs::write(root.path().join("models/readme.txt"), "notes").unwrap();
        let loaded = load(root.path()).unwrap();
        assert_eq!(loaded.items().len(), 2);
        assert_eq!(loaded.problems().len(), 2, "{:?}", loaded.problems());
        assert!(documents_for_check(root.path(), &cancel).unwrap_err().contains("models/extra"));
    }

    /// A symlink cannot make a source quietly ingest another folder's files.
    #[cfg(unix)]
    #[test]
    fn symlinks_are_diagnosed_without_hiding_regular_items() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        std::os::unix::fs::symlink(root.path().join("symbols/resistor.json"), root.path().join("symbols/linked.json")).unwrap();
        let loaded = load(root.path()).unwrap();
        assert_eq!(loaded.items().len(), 1);
        assert!(loaded.problems().iter().any(|problem| problem.contains("linked.json") && problem.contains("symlink")));
    }
}

/// Validate a bundle before reserving an unused destination, then write only bounded native
/// documents. Existing paths are never replaced; partial writes remove only our new folder.
/// Registration belongs to the host and happens only after this function succeeds.
pub fn install_bundle(bytes: &[u8], destination: &Path) -> Result<NativeSource, String> {
    install(bytes, destination, Destination::NewFolder)
}

/// Where [`install`] may write a validated bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Destination {
    /// Only a folder this call creates; any existing path is refused.
    NewFolder,
    /// A folder this call creates, or an existing empty real folder the person chose (#728).
    NewOrEmptyFolder,
}

/// Validate a bundle, reserve its destination and write its documents. The destination folder
/// is captured once as a directory handle, a folder this call creates or an existing empty real
/// folder the person chose, and every later write, sync and rollback goes through that handle
/// or handles of the subfolders under it, so a folder moved or swapped for a link meanwhile is
/// never written through (#728 review). Documents are created only as new files, so nothing
/// existing is replaced. Before success the destination path must still name the captured
/// folder, since the host registers that path. On any failure after the destination folder is
/// made, including failing to open or sync it, only the files and subfolders this call created
/// are removed, and a folder this call created goes too, so a retry starts clean. A folder
/// counts as created only when this call's own create succeeded; one that already existed or
/// that another process made meanwhile is never removed. A chosen folder's parent is not
/// opened on success: it gains no entry. A destination name that is not UTF-8 is refused
/// before anything is made.
pub(crate) fn install(bytes: &[u8], destination: &Path, allowed: Destination) -> Result<NativeSource, String> {
    let documents = NativeSource::bundle_documents(bytes)?;
    let source = NativeSource::load(&documents)?;
    // A folder to create needs a parent and a name. A root such as `\\server\share\` has
    // neither, but may still be chosen as an existing empty folder.
    let named = destination.parent().zip(destination.file_name().filter(|name| *name != "." && *name != ".."));
    let (destination, parent) = match named {
        Some((parent, name)) => {
            // Rollback removes a new folder by name through the held parent handle, which
            // takes UTF-8 names only, so a name it could not remove exactly is refused first.
            let name = name.to_str().ok_or("Choose a folder whose name is valid UTF-8. Nothing was written.")?;
            let parent = fs::canonicalize(parent).map_err(|e| e.to_string())?;
            let destination = parent.join(name);
            // The parent is opened before anything is made and held until the end, so syncing
            // it and removing a new folder need no further descriptor. A chosen empty folder
            // may sit in a parent that cannot be listed; nothing is made there.
            let held = match super::bound::Directory::open(&parent) {
                Ok(held) => Some(held),
                Err(_) if allowed == Destination::NewOrEmptyFolder && fs::symlink_metadata(&destination).is_ok() => None,
                Err(error) => return Err(format!("Could not open the folder that would hold the library: {error}")),
            };
            let created = match &held {
                None => false,
                // Made through the held parent, so a parent renamed and replaced meanwhile
                // cannot receive a folder that rollback would then look for elsewhere.
                Some(held) => match held.make_dir(name) {
                    Ok(true) => true,
                    Ok(false) if allowed == Destination::NewOrEmptyFolder => false,
                    Ok(false) => {
                        return Err(format!(
                            "Choose an unused destination; no existing folder is overwritten: {} already exists",
                            destination.display()
                        ));
                    }
                    Err(error) => return Err(format!("Could not create the library folder: {error}")),
                },
            };
            (destination, held.filter(|_| created))
        }
        None if allowed == Destination::NewOrEmptyFolder => (destination.to_owned(), None),
        None if destination.parent().is_none() => return Err("Installation requires a destination folder".into()),
        None => return Err("Choose a new folder name".into()),
    };
    // `parent` is held only for a folder this call made. From here every failure, including
    // failing to open that folder, rolls back. Its identity is read through the parent before
    // it is opened, so neither the write nor rollback can mistake a replacement for it; without
    // an identity nothing is written to it and it is never removed.
    let root_identity = parent.as_ref().and_then(|parent| super::bound::entry_identity(parent, &destination.file_name()?.to_string_lossy()).ok());
    let mut rollback = Rollback { entries: Vec::new(), root_identity };
    match populate(&documents, &destination, parent.as_ref(), &mut rollback) {
        Ok(()) => Ok(source),
        Err(error) => match rollback.undo(&destination, parent) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(format!("{error}; incomplete installation remains at {}: {cleanup}", destination.display())),
        },
    }
}

/// One file or folder [`install`] made, with the identity it had when made.
struct Created {
    /// Handle of the folder holding the entry.
    parent: super::bound::Directory,
    name: String,
    folder: bool,
    /// Device and inode (or volume and file index) when made; `None` if it could not be read.
    identity: Option<String>,
}

impl Created {
    /// Record an entry this call just made, reading its identity through `identity`. The
    /// record is kept even when that read fails, so rollback reports the entry instead of
    /// forgetting it; the read error is then returned to fail the installation.
    fn record(
        rollback: &mut Rollback,
        parent: &super::bound::Directory,
        name: &str,
        folder: bool,
        identity: std::io::Result<String>,
    ) -> Result<(), String> {
        let (identity, error) = match identity {
            Ok(identity) => (Some(identity), None),
            Err(error) => (None, Some(error.to_string())),
        };
        rollback.entries.push(Self { parent: parent.clone(), name: name.to_owned(), folder, identity });
        error.map_or(Ok(()), Err)
    }

    /// Remove the entry only while its name still holds the object this call made. An entry
    /// already gone counts as removed; one replaced since, or never identified, is left in
    /// place and reported. POSIX has no unlink conditioned on identity, so a replacement
    /// made between the check and the removal can still be removed; that needs another
    /// process to rename our entry and put its own in this folder within that moment.
    fn remove(self) -> std::io::Result<()> {
        let current = match super::bound::entry_identity(&self.parent, &self.name) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            current => current?,
        };
        if self.identity.as_deref() != Some(current.as_str()) {
            return Err(std::io::Error::other(format!("{} was replaced or could not be identified; it was left in place", self.name)));
        }
        if self.folder { self.parent.remove_dir(&self.name) } else { self.parent.remove_file(&self.name) }
    }
}

/// What [`install`] created and must remove on failure. Entries are recorded only for
/// directories and files this call itself made, never for ones another process made meanwhile.
struct Rollback {
    /// Entries this call made, oldest first.
    entries: Vec<Created>,
    /// The identity of a destination folder this call made, read right after making it.
    root_identity: Option<String>,
}

impl Rollback {
    /// Remove the recorded entries newest first, so files go before the subfolders that held
    /// them. Each record, and the handle it holds, is dropped before its parent folder is
    /// removed: Windows refuses to remove a folder while a handle to it is open. `created_in`
    /// is the held handle of the folder containing a destination folder this call made, so no
    /// descriptor is opened here even when the process has none left. That folder is removed
    /// last, and only while its name still holds the folder this call made; with no recorded identity it is left in place. Removal continues past a failure;
    /// the first error is returned. The same POSIX check-then-remove window as
    /// [`Created::remove`] applies.
    fn undo(self, destination: &Path, created_in: Option<super::bound::Directory>) -> std::io::Result<()> {
        let Self { mut entries, root_identity } = self;
        let mut first = Ok(());
        while let Some(entry) = entries.pop() {
            first = first.and(entry.remove());
        }
        if let (Some(parent), Some(name)) = (created_in, destination.file_name()) {
            // `install` refuses a name that is not UTF-8 before making the folder.
            let name = name.to_string_lossy();
            let removed = super::bound::entry_identity(&parent, &name).and_then(|current| {
                if root_identity.as_deref() != Some(current.as_str()) {
                    return Err(std::io::Error::other("The new library folder was replaced or could not be identified; it was left in place"));
                }
                parent.remove_dir(&name)
            });
            first = first.and(removed);
        }
        first
    }
}

/// A test hook run at each named step of [`install`]; an error fails that step.
#[cfg(test)]
type Checkpoint = Box<dyn FnMut(&str, &str) -> std::io::Result<()>>;

#[cfg(test)]
thread_local! {
    /// Test seam for [`install`]: tests may fail or interleave work at a named step. Steps are
    /// `open` (the destination, before capture), `make`/`sync`/`open` (a subfolder, by name),
    /// `create` (a document, by name) and `verify` (after every write, before the final checks).
    static CHECKPOINT: std::cell::RefCell<Option<Checkpoint>> = const { std::cell::RefCell::new(None) };
}

/// Run the test hook for `step` on `name`, if one is set; outside tests this does nothing.
fn checkpoint(step: &str, name: &str) -> Result<(), String> {
    #[cfg(test)]
    return CHECKPOINT.with(|hook| hook.borrow_mut().as_mut().map_or(Ok(()), |hook| hook(step, name))).map_err(|e| e.to_string());
    #[cfg(not(test))]
    {
        let _ = (step, name);
        Ok(())
    }
}

/// Whether a folder opened for writing is the one this call made: its identity recorded when
/// made must be known and equal to the opened folder's. An unknown identity on either side is
/// not a match, so a folder that cannot be identified is never written into.
fn is_the_folder_made(recorded: Option<&str>, opened: Option<&str>) -> bool {
    recorded.is_some() && recorded == opened
}

/// Capture the destination, check that a chosen folder is empty, then write every document
/// through that handle and its subfolders' handles. A folder this call made is opened through
/// `parent` and refused unless it still has the identity recorded when it was made. Newly
/// created subfolders must pass the same check before receiving documents. Success also
/// requires the destination and every subfolder written to still sit at their paths. Each
/// entry this call creates is recorded in `rollback` before the next fallible step, so the
/// caller can remove it on failure. All
/// handles opened here are closed on return, before the caller removes anything. `parent` is
/// the held handle of the folder containing the destination when this call made it, and is
/// synced last; it is `None` for a chosen existing folder.
fn populate(documents: &Documents, destination: &Path, parent: Option<&super::bound::Directory>, rollback: &mut Rollback) -> Result<(), String> {
    let created = parent.is_some();
    use std::io::Write;
    let not_a_folder = || "Choose a folder for the library; this path is a file or a link. Nothing was written.".to_owned();
    checkpoint("open", "")?;
    let root = match parent {
        // A folder this call made is opened through the parent that made it, without following
        // a link, and must still be the folder that was made, not one swapped in since.
        Some(parent) => {
            let name = destination.file_name().map(|name| name.to_string_lossy()).ok_or("The new library folder has no name")?;
            let root = parent
                .child(&name, false)
                .map_err(|error| format!("Could not open the new library folder: {error}"))?
                .ok_or("The new library folder disappeared before it was opened")?;
            if !is_the_folder_made(rollback.root_identity.as_deref(), root.identity().ok().as_deref()) {
                return Err(format!(
                    "{} was replaced, or could not be identified, before the library was written; nothing was written to it",
                    destination.display()
                ));
            }
            root
        }
        None => super::bound::Directory::open(destination).map_err(|_| not_a_folder())?,
    };
    if !created {
        // List the path, then confirm the listing came from the captured folder itself.
        let empty = fs::read_dir(destination).map_err(|e| e.to_string())?.next().is_none();
        if !root.matches_path(destination).map_err(|e| e.to_string())? {
            return Err(not_a_folder());
        }
        if !empty {
            return Err("Choose an empty folder for the library, or make a new one; this folder already contains files. Nothing was written.".into());
        }
    }
    let mut folders = std::collections::BTreeMap::<String, super::bound::Directory>::new();
    for (relative, text) in documents {
        let mut parts: Vec<&str> = relative.split('/').collect();
        let leaf = parts.pop().ok_or("A library document has no name")?;
        let mut folder = root.clone();
        let mut walked = String::new();
        for part in parts {
            walked = if walked.is_empty() { part.to_owned() } else { format!("{walked}/{part}") };
            folder = match folders.get(&walked) {
                Some(known) => known.clone(),
                None => {
                    checkpoint("make", part)?;
                    // Only a folder this call's own create made is ours to remove later.
                    let created_identity = if folder.make_dir(part).map_err(|e| e.to_string())? {
                        let identity = super::bound::entry_identity(&folder, part);
                        let created_identity = identity.as_ref().ok().cloned();
                        Created::record(rollback, &folder, part, true, identity)?;
                        checkpoint("sync", part)?;
                        folder.sync().map_err(|e| e.to_string())?;
                        created_identity
                    } else {
                        None
                    };
                    checkpoint("open", part)?;
                    let child = folder.child(part, false).map_err(|e| e.to_string())?.ok_or("A library subfolder disappeared")?;
                    if let Some(recorded) = created_identity.as_deref()
                        && !is_the_folder_made(Some(recorded), child.identity().ok().as_deref())
                    {
                        return Err(format!(
                            "Library subfolder {walked} was replaced or could not be identified before any documents were written into it"
                        ));
                    }
                    folders.insert(walked.clone(), child.clone());
                    child
                }
            };
        }
        checkpoint("create", leaf)?;
        let mut file = folder.create_document(leaf).map_err(|e| e.to_string())?;
        Created::record(rollback, &folder, leaf, false, super::bound::file_identity(&file))?;
        file.write_all(text.as_bytes()).and_then(|()| file.sync_all()).map_err(|e| e.to_string())?;
    }
    checkpoint("verify", "")?;
    for folder in folders.values() {
        folder.sync().map_err(|e| e.to_string())?;
    }
    root.sync().map_err(|e| e.to_string())?;
    if !root.matches_path(destination).map_err(|e| e.to_string())? {
        return Err(format!("{} moved or was replaced while the library was being created", destination.display()));
    }
    // Every subfolder written through a handle must still sit at its path, or a later load
    // would not find the documents written into it.
    for (relative, folder) in &folders {
        if !folder.matches_path(&destination.join(relative)).unwrap_or(false) {
            return Err(format!("{relative} in {} moved or was replaced while the library was being created", destination.display()));
        }
    }
    // Only a folder this call made is a new entry in the parent. A chosen empty folder's
    // parent is unchanged and may be writable without being readable.
    parent.map_or(Ok(()), |parent| parent.sync().map_err(|e| e.to_string()))
}

/// Check the regular root and its permission bits on the I/O worker. The destructive
/// operation rechecks permissions and lets the platform enforce ACLs when moving to trash.
pub fn writable(root: &Path) -> bool {
    fs::symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
}

/// Read the actual folder on a worker before offering destructive source management.
/// Symlinks, missing manifests and read-only roots are refused; count includes all revisions.
pub fn deletion_snapshot(root: &Path) -> Result<NativeSource, String> {
    let metadata = fs::symlink_metadata(root).map_err(|e| e.to_string())?;
    if !metadata.is_dir() || metadata.permissions().readonly() {
        return Err("Delete is available only for writable library folders".into());
    }
    load(root)
}

/// Move a confirmed library folder to the platform's trash. A failed or unavailable trash
/// service preserves the registration and reports an error; there is no permanent-delete fallback.
pub fn trash_library(root: &Path) -> Result<(), String> {
    deletion_snapshot(root)?;
    crate::trash::directory(root)
}

#[cfg(test)]
mod installation_tests {
    use super::*;
    use pcbcraft_engine::library::sources::{Catalog, Documents};
    use std::sync::Arc;
    /// Original native fixtures exercise validation and no-clobber publication through real I/O.
    fn bundle() -> Vec<u8> {
        let documents = Documents::from([
            (
                "library.json".into(),
                r#"{"format":"pcbcraft-library/1","id":"install-demo","name":"Install demo","license":"MIT OR Apache-2.0"}"#.into(),
            ),
            ("symbols/resistor.json".into(), include_str!("../../../libraries/basic-components/symbols/resistor.json").into()),
        ]);
        serde_json::to_vec(&serde_json::json!({"format":"pcbcraft-library-bundle/1","documents":documents})).unwrap()
    }
    /// A completed installation round-trips through the folder loader and detects redundant content.
    #[test]
    fn install_validates_before_writing_and_never_overwrites() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        let bytes = bundle();
        let source = install_bundle(&bytes, &destination).unwrap();
        assert_eq!(source.items().len(), 1);
        let original = fs::read(destination.join("symbols/resistor.json")).unwrap();
        let mut catalog = Catalog::default();
        catalog.install("installed", Arc::new(source)).unwrap();
        assert!(catalog.contains_source(&NativeSource::from_bundle(&bytes).unwrap()));
        assert!(install_bundle(&bytes, &destination).is_err());
        assert_eq!(fs::read(destination.join("symbols/resistor.json")).unwrap(), original);
        assert_eq!(load(&destination).unwrap().items()[0].inspect(), catalog.source_items("installed")[0].inspect());
        let bad = root.path().join("bad");
        assert!(install_bundle(b"bad", &bad).is_err());
        assert!(!bad.exists());
        let mut traversal: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        traversal["documents"]["../escape.json"] = serde_json::json!("{}");
        assert!(install_bundle(&serde_json::to_vec(&traversal).unwrap(), &bad).is_err());
        assert!(!bad.exists());
    }
    /// A destination symlink is an existing path and cannot be followed or replaced.
    #[cfg(unix)]
    #[test]
    fn installation_refuses_symlink_and_readonly_delete() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("link");
        std::os::unix::fs::symlink(root.path(), &destination).unwrap();
        assert!(install_bundle(&bundle(), &destination).is_err());
        assert!(!root.path().join("library.json").exists());
        assert!(deletion_snapshot(&destination).is_err());
        let actual = root.path().join("library");
        install_bundle(&bundle(), &actual).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&actual, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(deletion_snapshot(&actual).is_err());
        fs::set_permissions(&actual, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Installs a [`CHECKPOINT`] hook for one test and removes it when dropped.
    struct Hook;
    impl Hook {
        fn set(hook: impl FnMut(&str, &str) -> std::io::Result<()> + 'static) -> Self {
            CHECKPOINT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
            Hook
        }
    }
    impl Drop for Hook {
        fn drop(&mut self) {
            CHECKPOINT.with(|slot| *slot.borrow_mut() = None);
        }
    }
    /// A hook that fails once at `step` on `name` and lets every other step through.
    fn fail_at(step: &'static str, name: &'static str) -> Hook {
        Hook::set(move |at, on| if (at, on) == (step, name) { Err(std::io::Error::other(format!("injected {step} {name}"))) } else { Ok(()) })
    }
    /// The names directly inside `path`, sorted.
    fn entries(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(path).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// Failing to open or sync a folder this call just made, or failing after documents
    /// were written, removes everything it made; the same destination then installs (#819).
    #[test]
    fn failed_open_or_sync_leaves_nothing_and_retry_succeeds() {
        for (step, name) in [("open", ""), ("sync", "symbols"), ("open", "symbols"), ("create", "resistor.json"), ("verify", "")] {
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join("library");
            let error = {
                let _hook = fail_at(step, name);
                install_bundle(&bundle(), &destination).unwrap_err()
            };
            assert!(error.contains("injected") && !error.contains("remains"), "{step} {name}: {error}");
            assert!(entries(root.path()).is_empty(), "{step} {name}: {:?}", entries(root.path()));
            install_bundle(&bundle(), &destination).unwrap();
            assert_eq!(entries(&destination), ["library.json", "symbols"]);
            // A chosen empty folder stays, emptied, and can be used again.
            let chosen = root.path().join("chosen");
            fs::create_dir(&chosen).unwrap();
            {
                let _hook = fail_at(step, name);
                assert!(install(&bundle(), &chosen, Destination::NewOrEmptyFolder).unwrap_err().contains("injected"));
            }
            assert!(entries(&chosen).is_empty(), "{step} {name}: {:?}", entries(&chosen));
            install(&bundle(), &chosen, Destination::NewOrEmptyFolder).unwrap();
            assert_eq!(entries(&chosen), ["library.json", "symbols"]);
        }
    }

    /// A subfolder another process makes just before ours is not recorded as ours: rollback
    /// keeps it and reports the leftover instead of removing someone else's folder (#819).
    #[test]
    fn a_subfolder_made_by_another_process_is_never_removed() {
        let root = tempfile::tempdir().unwrap();
        let chosen = root.path().join("chosen");
        fs::create_dir(&chosen).unwrap();
        let raced = chosen.join("symbols");
        {
            let other = raced.clone();
            let _hook = Hook::set(move |step, name| match (step, name) {
                ("make", "symbols") => fs::create_dir(&other),
                ("create", "resistor.json") => Err(std::io::Error::other("injected create")),
                _ => Ok(()),
            });
            assert!(install(&bundle(), &chosen, Destination::NewOrEmptyFolder).unwrap_err().contains("injected"));
        }
        assert_eq!(entries(&chosen), ["symbols"]);
        assert!(entries(&raced).is_empty());
        // The same race under a folder this call made: the new folder cannot be removed
        // while the other process's subfolder is in it, and the error says so.
        let destination = root.path().join("library");
        {
            let other = destination.join("symbols");
            let _hook = Hook::set(move |step, name| match (step, name) {
                ("make", "symbols") => fs::create_dir(&other),
                ("verify", "") => Err(std::io::Error::other("injected verify")),
                _ => Ok(()),
            });
            assert!(install_bundle(&bundle(), &destination).unwrap_err().contains("incomplete installation remains"));
        }
        assert_eq!(entries(&destination), ["symbols"]);
    }

    /// A file another process puts at the name of one of ours, after moving ours away, is
    /// kept by rollback, and the error reports the incomplete cleanup (#819 review).
    #[test]
    fn rollback_keeps_a_file_replaced_at_a_recorded_name() {
        let root = tempfile::tempdir().unwrap();
        let chosen = root.path().join("chosen");
        fs::create_dir(&chosen).unwrap();
        {
            let (folder, aside) = (chosen.clone(), root.path().join("ours.json"));
            let _hook = Hook::set(move |step, _| {
                if step == "verify" {
                    fs::rename(folder.join("library.json"), &aside)?;
                    fs::write(folder.join("library.json"), "theirs")?;
                    return Err(std::io::Error::other("injected verify"));
                }
                Ok(())
            });
            let error = install(&bundle(), &chosen, Destination::NewOrEmptyFolder).unwrap_err();
            assert!(error.contains("incomplete installation remains") && error.contains("library.json was replaced"), "{error}");
        }
        assert_eq!(entries(&chosen), ["library.json"]);
        assert_eq!(fs::read_to_string(chosen.join("library.json")).unwrap(), "theirs");
    }

    /// A destination folder replaced between this call making it and opening it is kept:
    /// its identity was read before the open, so rollback can tell the two apart (#819 review).
    #[test]
    fn rollback_keeps_a_destination_replaced_before_it_was_opened() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        let moved = root.path().join("moved");
        {
            let (from, to) = (destination.clone(), moved.clone());
            let _hook = Hook::set(move |step, name| {
                if (step, name) == ("open", "") {
                    fs::rename(&from, &to)?;
                    fs::create_dir(&from)?;
                    return Err(std::io::Error::other("injected open"));
                }
                Ok(())
            });
            let error = install_bundle(&bundle(), &destination).unwrap_err();
            assert!(error.contains("incomplete installation remains") && error.contains("was replaced"), "{error}");
        }
        assert!(entries(&destination).is_empty());
        assert!(entries(&moved).is_empty());
    }

    /// Rollback of a new folder needs no new descriptor: with every directory open refused,
    /// as when the process has run out of descriptors, the new folder is still removed
    /// through the parent handle held since it was made (#819 review). The refusal is a test
    /// seam in `Directory::open`, since exhausting real descriptors would disturb other tests.
    #[test]
    fn rollback_removes_a_new_folder_without_opening_anything() {
        struct Allow;
        impl Drop for Allow {
            fn drop(&mut self) {
                crate::bound::DENY_OPEN.with(|deny| deny.set(false));
            }
        }
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        let _allow = Allow;
        {
            let _hook = Hook::set(|step, _| {
                if step == "verify" {
                    crate::bound::DENY_OPEN.with(|deny| deny.set(true));
                    return Err(std::io::Error::other("injected verify"));
                }
                Ok(())
            });
            let error = install_bundle(&bundle(), &destination).unwrap_err();
            assert!(error.contains("injected") && !error.contains("remains"), "{error}");
        }
        crate::bound::DENY_OPEN.with(|deny| deny.set(false));
        assert!(entries(root.path()).is_empty(), "{:?}", entries(root.path()));
        install_bundle(&bundle(), &destination).unwrap();
    }

    /// A destination folder replaced after this call made it but before it was opened is not
    /// written into: the identity recorded at creation no longer matches, so the replacement
    /// stays empty and is kept (#826 review).
    #[test]
    fn a_destination_replaced_before_it_was_opened_is_not_written() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        let moved = root.path().join("moved");
        {
            let (from, to) = (destination.clone(), moved.clone());
            let _hook = Hook::set(move |step, name| {
                if (step, name) == ("open", "") {
                    fs::rename(&from, &to)?;
                    fs::create_dir(&from)?;
                }
                Ok(())
            });
            let error = install_bundle(&bundle(), &destination).unwrap_err();
            assert!(error.contains("was replaced"), "{error}");
        }
        assert!(entries(&destination).is_empty());
        assert!(entries(&moved).is_empty());
    }

    /// A made folder is written into only when both identities are known and equal; two failed
    /// identity reads are not a match (#826 review).
    #[test]
    fn a_made_folder_needs_a_known_matching_identity() {
        assert!(is_the_folder_made(Some("1:2"), Some("1:2")));
        for (recorded, opened) in [(None, None), (Some("1:2"), None), (None, Some("1:2")), (Some("1:2"), Some("1:3"))] {
            assert!(!is_the_folder_made(recorded, opened), "{recorded:?} {opened:?}");
        }
    }

    /// When a newly created folder's opened identity cannot be read, no documents are
    /// written into it, and rollback leaves the destination available for a retry.
    #[test]
    fn an_unidentifiable_new_folder_gets_no_documents() {
        struct Allow;
        impl Drop for Allow {
            fn drop(&mut self) {
                crate::bound::DENY_IDENTITY.with(|deny| deny.set(false));
            }
        }
        for (folder, document) in [("", "library.json"), ("symbols", "resistor.json")] {
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join("library");
            let allow = Allow;
            let created = std::rc::Rc::new(std::cell::Cell::new(false));
            let seen = std::rc::Rc::clone(&created);
            let hook = Hook::set(move |step, name| {
                if (step, name) == ("open", folder) {
                    crate::bound::DENY_IDENTITY.with(|deny| deny.set(true));
                }
                if (step, name) == ("create", document) {
                    seen.set(true);
                }
                Ok(())
            });
            let error = install_bundle(&bundle(), &destination).unwrap_err();
            assert!(error.contains("could not be identified") && !error.contains("remains"), "{error}");
            assert!(!created.get(), "creation of {document} was attempted");
            assert!(entries(root.path()).is_empty(), "{:?}", entries(root.path()));
            drop(hook);
            drop(allow);
            install_bundle(&bundle(), &destination).unwrap();
        }
    }

    /// A subfolder moved out of the library after documents were written into it fails the
    /// installation instead of reporting a library whose documents are elsewhere, and rollback
    /// removes what this call wrote (#826 review). Unix only: Windows refuses the rename while
    /// the subfolder's handle is open.
    #[cfg(unix)]
    #[test]
    fn a_subfolder_moved_away_during_creation_fails_and_rolls_back() {
        for chosen in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join("library");
            if chosen {
                fs::create_dir(&destination).unwrap();
            }
            let away = root.path().join("away");
            {
                let (from, to) = (destination.join("symbols"), away.clone());
                let _hook = Hook::set(move |step, _| if step == "verify" { fs::rename(&from, &to) } else { Ok(()) });
                let allowed = if chosen { Destination::NewOrEmptyFolder } else { Destination::NewFolder };
                let error = install(&bundle(), &destination, allowed).unwrap_err();
                assert!(error.contains("symbols") && error.contains("moved"), "{error}");
                assert!(!error.contains("remains"), "{error}");
            }
            assert!(entries(&away).is_empty(), "rollback removes the document written into the moved folder");
            assert_eq!(entries(root.path()), if chosen { vec!["away", "library"] } else { vec!["away"] });
            if chosen {
                assert!(entries(&destination).is_empty());
            }
        }
    }

    /// A destination name that is not UTF-8 is refused before anything is made, since rollback
    /// could not remove that folder by its exact name (#826 review). Unix only: other platforms
    /// have no such names.
    #[cfg(unix)]
    #[test]
    fn a_non_utf8_destination_name_is_refused_before_anything_is_made() {
        use std::os::unix::ffi::OsStrExt;
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join(std::ffi::OsStr::from_bytes(b"lib\xff"));
        for allowed in [Destination::NewFolder, Destination::NewOrEmptyFolder] {
            let error = install(&bundle(), &destination, allowed).unwrap_err();
            assert!(error.contains("UTF-8"), "{error}");
            assert!(entries(root.path()).is_empty());
        }
    }

    /// A destination folder replaced after capture, by another folder or by a symlink to one,
    /// is left in place by rollback and never written through (#819). Unix only: Windows
    /// refuses the rename while the captured handle is open.
    #[cfg(unix)]
    #[test]
    fn rollback_keeps_a_replaced_destination_folder() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("library");
        let moved = root.path().join("moved");
        {
            let (from, to) = (destination.clone(), moved.clone());
            let _hook = Hook::set(move |step, _| {
                if step == "verify" {
                    fs::rename(&from, &to)?;
                    fs::create_dir(&from)?;
                    return Err(std::io::Error::other("injected verify"));
                }
                Ok(())
            });
            assert!(install_bundle(&bundle(), &destination).unwrap_err().contains("was replaced"));
        }
        assert!(entries(&destination).is_empty());
        assert!(entries(&moved).is_empty());

        // Swapping the folder for a symlink partway through never writes through the link:
        // the rest goes to the captured folder, the final check fails, and rollback removes
        // our files from the captured folder while leaving the link and its target alone.
        for chosen in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join("library");
            let moved = root.path().join("moved");
            let target = root.path().join("target");
            fs::create_dir(&target).unwrap();
            if chosen {
                fs::create_dir(&destination).unwrap();
            }
            {
                let (from, to, link) = (destination.clone(), moved.clone(), target.clone());
                let _hook = Hook::set(move |step, name| {
                    if (step, name) == ("create", "resistor.json") {
                        fs::rename(&from, &to)?;
                        std::os::unix::fs::symlink(&link, &from)?;
                    }
                    Ok(())
                });
                let error = if chosen {
                    install(&bundle(), &destination, Destination::NewOrEmptyFolder).unwrap_err()
                } else {
                    install_bundle(&bundle(), &destination).unwrap_err()
                };
                // A folder this call made cannot be removed through the link, so that is reported.
                assert_eq!(error.contains("incomplete installation remains"), !chosen, "{error}");
            }
            assert!(entries(&target).is_empty(), "{:?}", entries(&target));
            assert_eq!(fs::read_link(&destination).unwrap(), target);
            assert!(entries(&moved).is_empty(), "{:?}", entries(&moved));
        }
    }

    /// Delete library on Windows (#630): through a UNC path with no Recycle Bin the folder is
    /// kept with a clear error; through the local path it goes to the real Recycle Bin. Run on
    /// demand: `cargo test -p pcbcraft-storage -- --ignored trash_library_recycle`.
    #[cfg(windows)]
    #[test]
    #[ignore = r"uses the real Recycle Bin and the administrative share \\localhost\C$"]
    fn trash_library_recycle_bin_or_kept() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library-recycle-test");
        let manifest = pcbcraft_engine::authoring::publishing::new_library("recycle-test", "Recycle test", "MIT OR Apache-2.0").unwrap();
        publishing::create(&root, &manifest).unwrap();
        let before = read_documents(&root).unwrap().0;
        let local = root.to_str().unwrap();
        let unc = std::path::PathBuf::from(format!(r"\\localhost\{}${}", &local[..1], &local[2..]));
        let reason = trash_library(&unc).unwrap_err();
        assert!(reason.contains("Recycle Bin"), "{reason}");
        assert_eq!(read_documents(&root).unwrap().0, before);
        trash_library(&root).unwrap();
        assert!(!root.exists());
    }
}
