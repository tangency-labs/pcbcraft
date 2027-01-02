use super::*;
use crate::Dialog;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod git;
use crate::tests::click;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pcbcraft_engine::library::sources::Kind;
use pcbcraft_engine::{
    Session,
    persistence::{decode_documents, encode_documents},
};

/// Original native symbol data uses a distinct manifest identity and human-readable search name.
pub(super) fn documents() -> sources::Documents {
    let mut symbol: serde_json::Value =
        serde_json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/symbols/resistor-v2.json")))
            .unwrap();
    symbol["name"] = json!("Workshop resistor");
    sources::Documents::from([
        ("library.json".into(), json!({"format":"pcbcraft-library/1","id":"workshop","name":"Workshop","license":"MIT OR Apache-2.0"}).to_string()),
        ("symbols/resistor.json".into(), symbol.to_string()),
    ])
}

/// Source management opens the workspace and removing a registration preserves pinned data.
#[test]
fn source_workspace_preserves_project_and_uses_real_catalog() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.session.execute(sources::LOAD, &json!({"source":"workshop-source","documents":documents()})).unwrap();
    let before = app.session.inspect();
    let snapshot = app.session.snapshot().unwrap();
    app.open_library_workspace(&egui::Context::default());
    let mut h = Harness::builder().with_size(egui::vec2(1600., 1000.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    click(&mut h, "Workshop");
    h.get_by_label("Symbol workshop/resistor r2");
    assert_eq!(h.state().workspace_key(), "library");
    assert_eq!(h.state().session.inspect(), before);
    let app = h.state_mut();
    app.library_sources.remove("workshop-source", &mut app.session);
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(
        encode_documents(snapshot.clone()).unwrap(),
        encode_documents(decode_documents(&encode_documents(snapshot).unwrap()).unwrap()).unwrap()
    );
}

/// Removing a source during a blocked read retains the worker slot and discards its late result.
/// A disconnected refresh removes stale catalog data but preserves the authored project snapshot.
#[test]
fn removed_and_disconnected_loads_cannot_restore_stale_catalog_entries() {
    let source = Arc::new(NativeSource::load(&documents()).unwrap());
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let before = session.snapshot().unwrap();
    let mut manager = Sources::default();
    let (send, receive) = mpsc::channel();
    manager.statuses.insert("loading".into(), "Loading…".into());
    manager.job = Some(Job {
        installing: false,
        picked: None,
        empty: None,
        source: "loading".into(),
        previous_status: None,
        receive,
        generation: session.libraries().generation(),
        #[cfg(not(target_arch = "wasm32"))]
        startup: false,
        #[cfg(not(target_arch = "wasm32"))]
        git_locator: None,
    });
    manager.remove("loading", &mut session);
    assert!(manager.job.is_some());
    send.send(Ok(Some((source.clone(), None, false)))).unwrap();
    manager.poll(&mut session, &egui::Context::default());
    assert!(manager.job.is_none());
    assert!(session.libraries().search("Workshop", None).is_empty());
    session.install_library_source("loading", source).unwrap();
    let (send, receive) = mpsc::channel();
    drop(send);
    manager.statuses.insert("loading".into(), "Loading…".into());
    manager.job = Some(Job {
        installing: false,
        picked: None,
        empty: None,
        source: "loading".into(),
        previous_status: None,
        receive,
        generation: session.libraries().generation(),
        #[cfg(not(target_arch = "wasm32"))]
        startup: false,
        #[cfg(not(target_arch = "wasm32"))]
        git_locator: None,
    });
    manager.poll(&mut session, &egui::Context::default());
    assert!(session.libraries().search("Workshop", None).is_empty());
    assert!(manager.statuses["loading"].contains("disconnected"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A valid folder result that exceeds the revision history limit preserves availability.
#[test]
fn revision_history_limit_preserves_source_availability_on_refresh() {
    let mut session = Session::default();
    let mut files = documents();
    let mut model = json!({
        "format": "pcbcraft-model/1", "library": "workshop", "id": "body", "revision": 1,
        "name": "Workshop body", "license": "CC0-1.0", "redistribution": "unknown",
        "source": {"kind":"original","reference":"pcbcraft","locator":"tests"},
        "geometry": {"kind":"step","sha256":"a".repeat(64),"size_bytes":1}
    });
    let model_path = |revision| format!("models/body.r{revision}.json");
    for revision in 1..sources::MAX_FILES - 1 {
        model["revision"] = json!(revision);
        files.insert(model_path(revision), model.to_string());
    }
    session.install_library_source("folder", Arc::new(NativeSource::load(&files).unwrap())).unwrap();

    files.retain(|path, _| !path.starts_with("models/"));
    model["revision"] = json!(sources::MAX_FILES - 1);
    files.insert(model_path(sources::MAX_FILES - 1), model.to_string());
    session.install_library_source("folder", Arc::new(NativeSource::load(&files).unwrap())).unwrap();

    model["revision"] = json!(sources::MAX_FILES);
    files.insert(model_path(sources::MAX_FILES), model.to_string());
    let refresh = Arc::new(NativeSource::load(&files).unwrap());
    assert!(refresh.problems().is_empty());
    let mut manager = Sources::default();
    for available in [true, false] {
        if !available {
            session.mark_library_unavailable("folder");
        }
        let previous = session.libraries().inspect();
        let generation = session.libraries().generation();
        let (send, receive) = mpsc::channel();
        let previous_status = manager.statuses.insert("folder".into(), "Loading…".into());
        manager.job = Some(Job {
            installing: false,
            picked: None,
            empty: None,
            source: "folder".into(),
            previous_status,
            generation,
            receive,
            #[cfg(not(target_arch = "wasm32"))]
            startup: false,
            #[cfg(not(target_arch = "wasm32"))]
            git_locator: None,
        });
        send.send(Ok(Some((refresh.clone(), None, false)))).unwrap();
        manager.poll(&mut session, &egui::Context::default());

        assert!(manager.statuses["folder"].contains("distinct revisions"));
        assert_eq!(session.libraries().inspect(), previous);
        assert_eq!(session.libraries().generation(), generation);
        assert_eq!(session.libraries().search("Workshop resistor", Some(Kind::Symbol)).len(), usize::from(available));
        assert_eq!(
            session.libraries().search("Workshop body", Some(Kind::Model)).first().map(|(_, item)| item.key.revision),
            available.then_some((sources::MAX_FILES - 1) as u32)
        );
    }
}

/// A delayed filesystem result cannot overwrite a newer catalog change made through MCP.
#[test]
fn newer_source_command_invalidates_an_inflight_folder_result() {
    let mut session = Session::default();
    let default_sources = session.libraries().inspect().as_array().unwrap().len();
    let mut manager = Sources::default();
    let (send, receive) = mpsc::channel();
    manager.statuses.insert("loading".into(), "Loading…".into());
    manager.job = Some(Job {
        installing: false,
        picked: None,
        empty: None,
        source: "loading".into(),
        previous_status: None,
        generation: session.libraries().generation(),
        receive,
        #[cfg(not(target_arch = "wasm32"))]
        startup: false,
        #[cfg(not(target_arch = "wasm32"))]
        git_locator: None,
    });
    session.execute(sources::LOAD, &json!({"source":"mcp","documents":documents()})).unwrap();
    send.send(Ok(Some((Arc::new(NativeSource::load(&documents()).unwrap()), None, false)))).unwrap();
    manager.poll(&mut session, &egui::Context::default());
    assert!(manager.statuses["loading"].contains("changed during loading"));
    assert_eq!(session.libraries().inspect().as_array().unwrap().len(), default_sources + 1);
    assert_eq!(session.libraries().search("Workshop", None)[0].0, "mcp");
}

/// Cancelling Add/Relocate restores the prior diagnostic without changing availability,
/// personal locators, project snapshots or history, including after a failed refresh.
#[test]
fn cancelled_picker_restores_the_previous_source_status() {
    for previous in [None, Some("Available"), Some("Library folder is missing")] {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let mut manager = Sources::default();
        if let Some(status) = previous {
            session.install_library_source("folder", Arc::new(NativeSource::load(&documents()).unwrap())).unwrap();
            manager.registered.push(Registration { source: "folder".into(), path: "/missing/workshop".into(), name: String::new(), writable: true });
            manager.statuses.insert("folder".into(), status.into());
            if status != "Available" {
                session.mark_library_unavailable("folder");
            }
        }
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let catalog = session.libraries().inspect();
        let generation = session.libraries().generation();
        let registrations = manager.storage_text();
        let (send, receive) = mpsc::channel();
        let previous_status = manager.statuses.insert("folder".into(), "Loading…".into());
        manager.job = Some(Job {
            installing: false,
            picked: None,
            empty: None,
            source: "folder".into(),
            previous_status,
            receive,
            generation,
            #[cfg(not(target_arch = "wasm32"))]
            startup: false,
            #[cfg(not(target_arch = "wasm32"))]
            git_locator: None,
        });
        send.send(Ok(None)).unwrap();
        manager.poll(&mut session, &egui::Context::default());
        assert!(manager.job.is_none());
        assert_eq!(manager.statuses.get("folder").map(String::as_str), previous);
        assert_eq!(manager.storage_text(), registrations);
        assert_eq!(session.libraries().inspect(), catalog);
        assert_eq!(session.libraries().generation(), generation);
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// The live editor adapter loads/searches the same catalog that Parts reads, without changing
/// the open project's snapshot, revision, dirty state or undo availability.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_source_commands_share_parts_catalog_without_project_edits() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let before = app.session.inspect();
    let dirty = app.files.dirty(&app.session);
    let ctx = egui::Context::default();
    let request = json!({"method":"engine.execute","params":{"command":sources::LOAD,"params":{"source":"live","documents":documents()}}});
    pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }, &request).unwrap();
    let request = json!({"method":"engine.execute","params":{"command":sources::SEARCH,"params":{"query":"Workshop","kind":"symbol"}}});
    let found = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }, &request).unwrap();
    assert_eq!(found[0]["source"], "live");
    assert_eq!(app.session.libraries().search("Workshop", Some(Kind::Symbol)).len(), 1);
    assert_eq!(app.session.inspect(), before);
    assert_eq!(app.files.dirty(&app.session), dirty);
}

/// Restored registrations perform bounded reads off-thread. Relocating a folder preserves item
/// identity, and a failed read reports its error while the library last loaded stays in use.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn personal_folder_registration_restores_and_reports_missing_sources() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("symbols")).unwrap();
    for (path, text) in documents() {
        std::fs::write(root.path().join(path), text).unwrap();
    }
    let registered = vec![Registration { source: "folder".into(), path: root.path().to_str().unwrap().into(), name: String::new(), writable: true }];
    let mut manager = Sources::restore(Some(serde_json::to_string(&registered).unwrap()));
    let mut session = Session::default();
    let pump = |manager: &mut Sources, session: &mut Session| {
        let start = std::time::Instant::now();
        loop {
            manager.poll(session, &egui::Context::default());
            if manager.job.is_none() && manager.pending.is_empty() {
                break;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    pump(&mut manager, &mut session);
    assert_eq!(session.libraries().search("Workshop", Some(Kind::Symbol)).len(), 1);
    let text = manager.storage_text();
    assert!(text.contains("folder"));
    assert!(!text.contains("Workshop resistor"));
    let missing = root.path().join("missing").to_str().unwrap().to_owned();
    manager.load_path("folder".into(), missing, &egui::Context::default(), session.libraries().generation()).unwrap();
    pump(&mut manager, &mut session);
    assert_eq!(session.libraries().search("Workshop", Some(Kind::Symbol)).len(), 1);
    assert!(manager.statuses["folder"].ends_with(KEPT_LAST_LOADED));
}

/// A registered folder that goes away keeps serving the library it last loaded. The failed
/// Refresh reports the error and leaves the project, its Undo history and the saved registration
/// alone; the next Refresh reads the folder again once it is back.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_folder_refresh_keeps_the_last_loaded_library_until_the_folder_returns() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("shared-parts");
    std::fs::create_dir_all(folder.join("symbols")).unwrap();
    for (path, text) in documents() {
        std::fs::write(folder.join(path), text).unwrap();
    }
    let path = folder.to_str().unwrap().to_owned();
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let mut manager = Sources::default();
    let refresh = |manager: &mut Sources, session: &mut Session| {
        manager.load_path("folder".into(), path.clone(), &egui::Context::default(), session.libraries().generation()).unwrap();
        let start = std::time::Instant::now();
        while manager.job.is_some() {
            manager.poll(session, &egui::Context::default());
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    refresh(&mut manager, &mut session);
    assert_eq!(manager.statuses["folder"], "Available");
    assert_eq!(session.libraries().search("Workshop resistor", Some(Kind::Symbol)).len(), 1);
    let project = session.snapshot().unwrap();
    let revision = session.revision();
    let catalog = session.libraries().inspect();
    let registrations = manager.storage_text();

    // The folder becomes unreachable; a second Refresh while it is still away changes nothing more.
    let away = root.path().join("away");
    std::fs::rename(&folder, &away).unwrap();
    for _ in 0..2 {
        refresh(&mut manager, &mut session);
        let status = &manager.statuses["folder"];
        assert!(status.ends_with(KEPT_LAST_LOADED), "{status}");
        assert_ne!(status, KEPT_LAST_LOADED, "the read error is reported too");
        assert_eq!(session.libraries().search("Workshop resistor", Some(Kind::Symbol)).len(), 1);
        assert_eq!(session.libraries().inspect(), catalog);
        assert!(Arc::ptr_eq(&project, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!(manager.storage_text(), registrations);
    }

    // The folder returns with one more symbol: Refresh loads it and clears the error.
    let mut added: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(away.join("symbols/resistor.json")).unwrap()).unwrap();
    added["id"] = json!("returned");
    added["name"] = json!("Returned resistor");
    std::fs::write(away.join("symbols/returned.json"), added.to_string()).unwrap();
    std::fs::rename(&away, &folder).unwrap();
    refresh(&mut manager, &mut session);
    assert_eq!(manager.statuses["folder"], "Available");
    assert_eq!(session.libraries().search("Returned resistor", Some(Kind::Symbol)).len(), 1);
    assert!(Arc::ptr_eq(&project, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(manager.storage_text(), registrations);
    session.execute("edit.undo", &serde_json::Value::Null).unwrap();
}

/// A failed read stays recorded while later retries are discarded or refused, so the workspace
/// keeps Delete library disabled until the source is available again or removed.
#[test]
fn a_failed_read_stays_recorded_until_the_source_is_available_again() {
    let mut session = Session::default();
    let loaded = Arc::new(NativeSource::load(&documents()).unwrap());
    session.install_library_source("folder", loaded.clone()).unwrap();
    let mut manager = Sources::default();
    let registration = Registration { source: "folder".into(), path: "/libraries/folder".into(), name: "Workshop".into(), writable: true };
    manager.registered.push(registration);
    manager.statuses.insert("folder".into(), "Available".into());
    // Finish one read of the folder. `overtaken` loads another source while the read is pending;
    // no `result` drops the reader.
    let finish = |manager: &mut Sources, session: &mut Session, overtaken: bool, result: Option<LoadResult>| {
        let (send, receive) = mpsc::channel();
        let previous_status = manager.statuses.insert("folder".into(), "Loading…".into());
        manager.job = Some(Job {
            installing: false,
            picked: None,
            empty: None,
            source: "folder".into(),
            previous_status,
            generation: session.libraries().generation(),
            receive,
            #[cfg(not(target_arch = "wasm32"))]
            startup: false,
            #[cfg(not(target_arch = "wasm32"))]
            git_locator: None,
        });
        if overtaken {
            session.execute(sources::LOAD, &json!({"source":"other","documents":documents()})).unwrap();
        }
        match result {
            Some(result) => send.send(result).unwrap(),
            None => drop(send),
        }
        manager.poll(session, &egui::Context::default());
        assert!(manager.job.is_none());
    };
    let offline = || Some(Err("Folder is offline".to_owned()));

    // A first failed read is recorded even when another catalog change sets its result aside.
    finish(&mut manager, &mut session, true, offline());
    assert!(manager.statuses["folder"].contains("changed during loading"));
    assert!(manager.kept_last_loaded(session.libraries(), "folder"), "the read failed although its result was set aside");
    assert!(manager.statuses["folder"].ends_with(KEPT_LAST_LOADED), "the row still says what its items are");

    finish(&mut manager, &mut session, false, offline());
    assert!(manager.statuses["folder"].ends_with(KEPT_LAST_LOADED));
    assert!(manager.kept_last_loaded(session.libraries(), "folder"));

    // A retry overtaken by another catalog change is discarded, with or without a reader result.
    for result in [offline(), None] {
        finish(&mut manager, &mut session, true, result);
        assert!(manager.statuses["folder"].contains("changed during loading"));
        assert!(session.libraries().has_available_source("folder"));
        assert!(manager.kept_last_loaded(session.libraries(), "folder"), "a discarded retry is not a successful read");
        assert!(manager.statuses["folder"].ends_with(KEPT_LAST_LOADED));
    }

    // A retry whose reader goes away reads nothing either: the library last loaded stays in use.
    finish(&mut manager, &mut session, false, None);
    assert_eq!(manager.statuses["folder"], format!("Library reader disconnected{KEPT_LAST_LOADED}"));
    assert!(session.libraries().has_available_source("folder"));
    assert!(manager.kept_last_loaded(session.libraries(), "folder"));

    // A retry whose registration no longer fits the saved list is refused before installing.
    let filler = format!("/libraries/{}", "x".repeat(240));
    for index in 0.. {
        let registration = Registration { source: format!("filler-{index}"), path: filler.clone(), name: format!("Library {index}"), writable: true };
        if !manager.fits(&registration) {
            break;
        }
        manager.registered.push(registration);
    }
    finish(&mut manager, &mut session, false, Some(Ok(Some((loaded.clone(), Some(format!("/libraries/{}", "y".repeat(1000))), true)))));
    assert_eq!(manager.statuses["folder"], format!("{LIST_FULL_MESSAGE}{KEPT_LAST_LOADED}"));
    assert!(session.libraries().has_available_source("folder"));
    assert!(manager.kept_last_loaded(session.libraries(), "folder"), "a refused retry is not a successful read");

    // A read that installs clears the record.
    manager.registered.retain(|registration| registration.source == "folder");
    finish(&mut manager, &mut session, false, Some(Ok(Some((loaded, Some("/libraries/folder".into()), true)))));
    assert_eq!(manager.statuses["folder"], "Available");
    assert!(!manager.kept_last_loaded(session.libraries(), "folder"));

    // So does removing the source.
    finish(&mut manager, &mut session, false, offline());
    assert!(manager.kept_last_loaded(session.libraries(), "folder"));
    manager.remove("folder", &mut session);
    assert!(!manager.kept_last_loaded(session.libraries(), "folder"));
}

/// `inspect_editor.library_sources` shows at most 512 characters of a status. A status saying the
/// library is shown as last loaded keeps that note whole and loses the end of its error instead.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn inspected_folder_status_keeps_the_last_loaded_note_within_its_bound() {
    let mut manager = Sources::default();
    manager.registered.push(Registration { source: "folder".into(), path: "/libraries/folder".into(), name: "Workshop".into(), writable: true });
    let status = |manager: &Sources| manager.folder_status(&sources::Catalog::default())["sources"]["folder"].as_str().unwrap().to_owned();
    let error = "é".repeat(600);
    manager.statuses.insert("folder".into(), format!("{error}{KEPT_LAST_LOADED}"));
    let shown = status(&manager);
    assert_eq!(shown.chars().count(), 512);
    assert!(shown.starts_with("ééé") && shown.ends_with(KEPT_LAST_LOADED), "{shown}");
    // A short status, and a long one without the note, are cut as before.
    manager.statuses.insert("folder".into(), format!("Folder is offline{KEPT_LAST_LOADED}"));
    assert_eq!(status(&manager), format!("Folder is offline{KEPT_LAST_LOADED}"));
    manager.statuses.insert("folder".into(), error);
    assert_eq!(status(&manager), "é".repeat(512));
}

/// A folder whose content stops loading as a library is handled like one that cannot be read:
/// the library last loaded stays in use until a Refresh loads the folder again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_folder_that_stops_loading_as_a_library_keeps_the_last_loaded_library() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("symbols")).unwrap();
    for (path, text) in documents() {
        std::fs::write(root.path().join(path), text).unwrap();
    }
    let path = root.path().to_str().unwrap().to_owned();
    let mut session = Session::default();
    let mut manager = Sources::default();
    let refresh = |manager: &mut Sources, session: &mut Session| {
        manager.load_path("folder".into(), path.clone(), &egui::Context::default(), session.libraries().generation()).unwrap();
        let start = std::time::Instant::now();
        while manager.job.is_some() {
            manager.poll(session, &egui::Context::default());
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    refresh(&mut manager, &mut session);
    assert_eq!(manager.statuses["folder"], "Available");
    let catalog = session.libraries().inspect();

    let manifest = root.path().join("library.json");
    let valid = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, "{").unwrap();
    refresh(&mut manager, &mut session);
    let status = &manager.statuses["folder"];
    assert!(status.ends_with(KEPT_LAST_LOADED), "{status}");
    assert_ne!(status, KEPT_LAST_LOADED, "the load error is reported too");
    assert!(manager.kept_last_loaded(session.libraries(), "folder"));
    assert_eq!(session.libraries().inspect(), catalog);
    assert_eq!(session.libraries().search("Workshop resistor", Some(Kind::Symbol)).len(), 1);

    std::fs::write(&manifest, valid).unwrap();
    refresh(&mut manager, &mut session);
    assert_eq!(manager.statuses["folder"], "Available");
    assert!(!manager.kept_last_loaded(session.libraries(), "folder"));
}

/// Load an actual desktop folder worker and drive the app until its bounded result is adopted.
fn load_desktop_source(h: &mut Harness<'_, PcbApp>, path: &std::path::Path) {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.library_sources.load_path("desktop-parts".into(), path.to_str().unwrap().into(), &ctx, app.session.libraries().generation()).unwrap();
    let start = std::time::Instant::now();
    loop {
        h.run();
        if h.state().library_sources.job.is_none() {
            break;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Desktop folder relocation, either package workflow and a source-free handoff use real GUI/worker/storage paths.
#[test]
fn desktop_native_part_relocation_and_offline_handoff() {
    use pcbcraft_engine::persistence::{ENTRY_POINT, encode_packed};
    for package_before_placement in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("original-library");
        let files = [
            ("library.json", include_str!("../../../../examples/native-parts/library.json")),
            ("symbols/resistor.json", include_str!("../../../../examples/native-parts/symbols/resistor.json")),
            ("footprints/resistor-0603.json", include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")),
            ("categories/resistor.json", include_str!("../../../../examples/native-parts/categories/resistor.json")),
            ("parts/resistor.json", include_str!("../../../../examples/native-parts/parts/resistor.json")),
            ("manufacturer-parts/test.json", include_str!("../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
        ];
        for (path, text) in files {
            let path = original.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut app = PcbApp::default();
        app.parts.set_repeat(false);
        app.run("project.new", &json!({"create_board":true}));
        let mut h =
            Harness::builder().with_size(egui::vec2(1400., 1000.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        load_desktop_source(&mut h, &original);
        h.key_press(egui::Key::A);
        h.run();
        click(&mut h, "Native Parts Demo");
        click(&mut h, "Generic resistor");
        if package_before_placement {
            h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").click();
            h.run();
            click(&mut h, "Illustrative Manufacturer · TEST-R100M-0603");
        } else {
            h.get_by_role_and_label(egui::Role::ComboBox, "Package").click();
            h.run();
            click(&mut h, "Unassigned");
        }
        click(&mut h, "Place");
        click(&mut h, "Schematic canvas");
        let component = h.state().session.project().unwrap().components().next().unwrap().id();
        if !package_before_placement {
            assert!(h.state().session.project().unwrap().footprint_assignments().is_empty());
            h.state_mut().begin_native_part_properties(component.clone());
            h.run();
            h.get_by_role_and_label(egui::Role::ComboBox, "Package").click();
            h.run();
            click(&mut h, "0603");
            click(&mut h, "Apply");
            assert!(matches!(h.state().dialog, Dialog::None));
        }
        let snapshot = h.state().session.snapshot().unwrap();
        let board = snapshot.board_target().unwrap();
        let docs = encode_documents(snapshot.clone()).unwrap();
        let folder = root.path().join("handoff");
        pcbcraft_storage::save(&folder, None, &docs, &mut |_| Ok(())).unwrap();
        let archive = root.path().join("handoff.pc");
        std::fs::write(&archive, encode_packed(snapshot.clone()).unwrap()).unwrap();
        let moved = root.path().join("relocated-library");
        std::fs::rename(&original, &moved).unwrap();
        load_desktop_source(&mut h, &original);
        assert_eq!(h.state().session.libraries().search("parts-demo", Some(Kind::Part)).len(), 1);
        assert!(h.state().library_sources.kept_last_loaded(h.state().session.libraries(), "desktop-parts"));
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        load_desktop_source(&mut h, &moved);
        assert_eq!(h.state().session.libraries().search("parts-demo", Some(Kind::Part)).len(), 1);
        // Compare the parsed path: the JSON text escapes the backslashes of a Windows path.
        let registered: serde_json::Value = serde_json::from_str(&h.state().library_sources.storage_text()).unwrap();
        assert!(
            registered.as_array().unwrap().iter().any(|registration| registration["path"] == moved.to_str().unwrap()),
            "the relocated folder is registered: {registered}"
        );
        let app = h.state_mut();
        app.library_sources.remove("desktop-parts", &mut app.session);
        std::fs::remove_dir_all(&moved).unwrap();
        for path in [&folder, &folder.join(ENTRY_POINT), &archive] {
            let reopened = pcbcraft_storage::open(path).unwrap();
            assert_eq!(reopened.board_target(), Some(board));
            assert_eq!(encode_documents(reopened.clone()).unwrap(), docs);
            let mut clean = Session::default();
            assert!(clean.libraries().search("parts-demo", Some(Kind::Part)).is_empty());
            clean.open_snapshot(reopened);
            let selected = clean.project().unwrap().components().next().unwrap().part.as_ref().unwrap();
            assert_eq!(selected.package.as_deref(), Some("0603"));
            assert_eq!(selected.manufacturer.is_some(), package_before_placement);
            clean
                .apply(
                    pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT,
                    &json!({"component":component,"board":board.board,"x_nm":0,"y_nm":0,"expected_revision":clean.revision()}),
                )
                .unwrap();
            let placed = encode_documents(clean.snapshot().unwrap()).unwrap();
            assert_eq!(encode_documents(decode_documents(&placed).unwrap()).unwrap(), placed);
        }
    }
}

/// Saved built-in exclusions must be applied before the first restored external read captures authority.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn restored_sources_capture_applied_builtin_preferences() {
    let root = tempfile::tempdir().unwrap();
    for (name, text) in documents() {
        let path = root.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.library_preferences.basic_components = false;
    app.library_sources = Sources::restore(Some(json!([{"source":"restored","path":root.path().to_str().unwrap(),"name":"Workshop"}]).to_string()));
    let project = app.session.snapshot().unwrap();
    let revision = app.session.revision();
    let ctx = egui::Context::default();
    ctx.run_ui(
        egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000., 800.))), ..Default::default() },
        |ui| app.frame(ui),
    )
    .drop_without_applying_deltas();
    assert!(!app.session.libraries().builtin_enabled("basic-components"));
    if let Some(job) = app.library_sources.job.as_mut() {
        assert_eq!(job.generation, app.session.libraries().generation());
        let result = job.receive.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        let (send, receive) = mpsc::channel();
        send.send(result).unwrap();
        job.receive = receive;
        app.poll_library_sources(&ctx);
    }
    assert!(!app.session.libraries().search("Workshop", Some(Kind::Symbol)).is_empty());
    assert_eq!(app.library_sources.statuses["restored"], "Available");
    assert!(Arc::ptr_eq(&project, &app.session.snapshot().unwrap()));
    assert_eq!(app.session.revision(), revision);
}

/// Unsupported assertion filenames (dotfiles, nested paths, backslashes, control chars, or
/// overlong names) are diagnosed as adapter problems before loading the document map so valid
/// symbols and lifecycle assertions in the same folder still load cleanly.
#[test]
fn folder_documents_diagnose_unsupported_assertion_filenames_before_loading() {
    use pcbcraft_engine::library::{parts::Reference, sources::Catalog};

    let mut docs = documents();
    let valid_assertion = r#"{"format":"pcbcraft-lifecycle-assertion/1","address":{"library":"workshop","id":"resistor-review","revision":1},
"target":{"library":"workshop","kind":"symbol","id":"resistor","revision":2},"scheme":{"library":"pcbcraft","id":"lifecycle","revision":1},
"state":"released","reason":"Drawing review completed","provenance":{"publisher":"Workshop"}}"#;
    docs.insert("lifecycle-assertions/resistor-review.json".into(), valid_assertion.into());
    let overlong = format!("lifecycle-assertions/{}.json", "a".repeat(124));
    let unsupported = [
        "lifecycle-assertions/.review.json",
        "lifecycle-assertions/nested/review.json",
        "lifecycle-assertions/bad\\review.json",
        "lifecycle-assertions/bad\x07.json",
        overlong.as_str(),
    ];
    for path in unsupported {
        docs.insert(path.into(), valid_assertion.into());
    }
    assert!(NativeSource::load(&docs).is_err(), "raw NativeSource::load must reject unsupported paths");

    let preexisting = "lifecycle-assertions/notes.txt: unsupported native item path";
    let loaded = load_folder_documents(docs, vec![preexisting.into()]).unwrap();
    assert_eq!(loaded.items().len(), 1);
    assert!(loaded.problems().iter().any(|problem| problem == preexisting), "{:?}", loaded.problems());
    for path in unsupported {
        let expected = format!("{path}: unsupported native item path");
        assert!(loaded.problems().iter().any(|problem| problem == &expected), "missing {expected} in {:?}", loaded.problems());
    }
    let mut catalog = Catalog::default();
    catalog.install("workshop-folder", Arc::new(loaded)).unwrap();
    let address = Reference { library: "workshop".into(), id: "resistor-review".into(), revision: 1 };
    assert_eq!(catalog.lifecycle_assertion(&address).unwrap().state, "released");
}

/// A folder picked for Add library that fails to load keeps the folder's name in the source
/// list instead of the internal `native-<n>` ID; removing the entry forgets the name (#615).
#[test]
fn failed_pick_keeps_the_folder_name_until_removed() {
    let mut session = Session::default();
    let mut manager = Sources::default();
    let (send, receive) = mpsc::channel();
    let picked = Arc::new(std::sync::OnceLock::new());
    picked.set("my-parts".to_owned()).unwrap();
    manager.statuses.insert("native-1".into(), "Loading…".into());
    manager.job = Some(Job {
        installing: false,
        picked: Some(picked),
        empty: None,
        source: "native-1".into(),
        previous_status: None,
        receive,
        generation: session.libraries().generation(),
        #[cfg(not(target_arch = "wasm32"))]
        startup: false,
        #[cfg(not(target_arch = "wasm32"))]
        git_locator: None,
    });
    send.send(Err(pcbcraft_storage::library::NOT_A_LIBRARY.into())).unwrap();
    manager.poll(&mut session, &egui::Context::default());
    assert_eq!(manager.statuses["native-1"], pcbcraft_storage::library::NOT_A_LIBRARY);
    assert_eq!(manager.failed_names["native-1"], "my-parts");
    assert_eq!(manager.display_name("native-1", None), "my-parts");
    manager.remove("native-1", &mut session);
    assert!(manager.failed_names.is_empty());
    assert_eq!(manager.display_name("native-1", None), "native-1");
}

/// Add library on an empty folder offers **Create a library here**: the picker completion opens
/// New library aimed at that folder, registers nothing and leaves the folder empty (#728).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn add_library_empty_folder_offers_create_here_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("bench-parts");
    std::fs::create_dir(&folder).unwrap();
    let locator = folder.to_str().unwrap().to_owned();
    let (picked, empty) = (std::sync::OnceLock::new(), std::sync::OnceLock::new());
    let result = read_picked(&folder, true, &picked, &empty);
    assert!(matches!(result, Ok(None)));
    assert_eq!(empty.get(), Some(&locator));
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    let catalog = app.session.libraries().inspect();
    let (send, receive) = mpsc::channel();
    app.library_sources.statuses.insert("native-1".into(), "Loading…".into());
    app.library_sources.job = Some(Job {
        installing: false,
        picked: Some(Arc::new(picked)),
        empty: Some(Arc::new(empty)),
        source: "native-1".into(),
        previous_status: None,
        receive,
        generation: app.session.libraries().generation(),
        #[cfg(not(target_arch = "wasm32"))]
        startup: false,
        #[cfg(not(target_arch = "wasm32"))]
        git_locator: None,
    });
    send.send(result).unwrap();
    app.poll_library_sources(&egui::Context::default());
    let Dialog::NewLibrary(draft) = &app.dialog else { panic!("Create a library here was not offered") };
    assert_eq!(draft.folder.as_deref(), Some(locator.as_str()));
    assert!(app.library_sources.job.is_none());
    assert!(app.library_sources.create_here.is_none());
    assert!(!app.library_sources.statuses.contains_key("native-1"));
    assert!(!app.library_sources.registered.iter().any(|r| r.path == locator));
    assert_eq!(app.session.libraries().inspect(), catalog);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
}

/// A folder with other files but no `library.json` keeps the ordinary load error, and Relocate
/// does not offer creation for an empty folder; neither folder is changed (#728).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn add_library_non_library_folder_and_relocate_keep_the_load_error() {
    let temp = tempfile::tempdir().unwrap();
    let occupied = temp.path().join("notes");
    std::fs::create_dir(&occupied).unwrap();
    std::fs::write(occupied.join("readme.txt"), "not a library").unwrap();
    let vacant = temp.path().join("vacant");
    std::fs::create_dir(&vacant).unwrap();
    for (folder, offer_create, files) in [(&occupied, true, 1), (&vacant, false, 0)] {
        let (picked, empty) = (std::sync::OnceLock::new(), std::sync::OnceLock::new());
        assert!(read_picked(folder, offer_create, &picked, &empty).is_err());
        assert!(empty.get().is_none());
        assert_eq!(picked.get().map(String::as_str), folder.file_name().and_then(|name| name.to_str()));
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), files);
    }
}

/// With no count cap, the saved registration list is bounded by the bytes `restore` accepts:
/// a registration that would push it past that bound is refused and the saved list stays loadable.
#[test]
fn registrations_stop_at_the_saved_list_byte_bound() {
    let mut manager = Sources::default();
    let path = format!("/libraries/{}", "x".repeat(240));
    let entry =
        |index: usize| Registration { source: format!("folder-{index}"), path: path.clone(), name: format!("Library {index}"), writable: true };
    let mut index = 0;
    while manager.fits(&entry(index)) {
        manager.registered.push(entry(index));
        index += 1;
    }
    assert!(index > 32, "{index}");
    assert!(manager.fits(&entry(0)), "replacing a registration keeps the list size");
    let restored = Sources::restore(Some(manager.storage_text()));
    assert_eq!(restored.registered.len(), index);
}

/// A refresh or relocation of a registered source whose new registration would not fit the
/// saved list is refused before installing: the loaded catalog, its history and the saved
/// registration all stay as they were.
#[test]
fn a_refresh_that_would_overflow_the_saved_list_is_refused_before_installing() {
    let mut session = Session::default();
    session.install_library_source("folder", Arc::new(NativeSource::load(&documents()).unwrap())).unwrap();
    let mut manager = Sources::default();
    manager.registered.push(Registration { source: "folder".into(), path: "/libraries/folder".into(), name: "Workshop".into(), writable: true });
    let filler = format!("/libraries/{}", "x".repeat(240));
    for index in 0.. {
        let registration = Registration { source: format!("filler-{index}"), path: filler.clone(), name: format!("Library {index}"), writable: true };
        if !manager.fits(&registration) {
            break;
        }
        manager.registered.push(registration);
    }
    let generation = session.libraries().generation();
    let (send, receive) = mpsc::channel();
    let previous_status = manager.statuses.insert("folder".into(), "Loading…".into());
    manager.job = Some(Job {
        installing: false,
        picked: None,
        empty: None,
        source: "folder".into(),
        previous_status,
        generation,
        receive,
        #[cfg(not(target_arch = "wasm32"))]
        startup: false,
        #[cfg(not(target_arch = "wasm32"))]
        git_locator: None,
    });
    let mut moved = documents();
    let mut symbol: serde_json::Value = serde_json::from_str(&moved["symbols/resistor.json"]).unwrap();
    symbol["name"] = json!("Moved resistor");
    moved.insert("symbols/resistor.json".into(), symbol.to_string());
    let refresh = Arc::new(NativeSource::load(&moved).unwrap());
    send.send(Ok(Some((refresh, Some(format!("/libraries/{}", "y".repeat(1000))), true)))).unwrap();
    manager.poll(&mut session, &egui::Context::default());

    assert_eq!(manager.statuses["folder"], LIST_FULL_MESSAGE);
    assert_eq!(session.libraries().search("Workshop resistor", Some(Kind::Symbol)).len(), 1);
    assert!(session.libraries().search("Moved resistor", Some(Kind::Symbol)).is_empty());
    assert_eq!(manager.registered.iter().find(|r| r.source == "folder").unwrap().path, "/libraries/folder");
    assert_eq!(Sources::restore(Some(manager.storage_text())).registered.len(), manager.registered.len());
}

/// A folder path longer than the 4096 bytes `Sources::restore` keeps is refused before it
/// registers, even when it has at most 4096 characters, so one entry cannot drop every saved
/// registration on the next start.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn folder_path_over_restore_byte_limit_is_refused_before_registration() {
    let session = Session::default();
    let mut manager = Sources::default();
    let folder = std::path::PathBuf::from(format!("/{}", "庫".repeat(1500)));
    assert!(folder.to_str().unwrap().chars().count() <= 4096 && folder.to_str().unwrap().len() > 4096);
    manager.pick_folder("native-1".into(), &egui::Context::default(), session.libraries().generation(), false, Some(folder)).unwrap();
    let result = manager.job.as_ref().unwrap().receive.recv().unwrap();
    assert_eq!(result.err().as_deref(), Some(PATH_LIMIT_MESSAGE));
}

/// Identical documents loaded under the same ID still replace the entry that failed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_refresh_does_not_protect_a_live_replacement() {
    for during_read in [false, true] {
        let mut app = PcbApp::default();
        let ctx = egui::Context::default();
        let load = |app: &mut PcbApp| {
            app.session.execute(sources::LOAD, &json!({"source":"folder","documents":documents()})).unwrap();
        };
        load(&mut app);
        let manager = &mut app.library_sources;
        manager.registered.push(Registration { source: "folder".into(), path: "/libraries/folder".into(), name: "Workshop".into(), writable: true });
        let (send, receive) = mpsc::channel();
        let previous_status = manager.statuses.insert("folder".into(), "Loading…".into());
        manager.job = Some(Job {
            source: "folder".into(),
            previous_status,
            receive,
            generation: app.session.libraries().generation(),
            installing: false,
            picked: None,
            empty: None,
            startup: false,
            git_locator: None,
        });
        if during_read {
            load(&mut app);
        }
        send.send(Err("Folder is offline".into())).unwrap();
        app.poll_library_sources(&ctx);
        if !during_read {
            assert!(app.library_sources.kept_last_loaded(app.session.libraries(), "folder"));
            load(&mut app);
        }
        let status = crate::window_commands::inspect_editor(&app)["library_sources"]["sources"]["folder"].clone();
        assert!(!status.as_str().unwrap().contains("last loaded"), "{status}");
        assert!(!app.library_sources.kept_last_loaded(app.session.libraries(), "folder"));
        if !during_read {
            // Cancelling a picker before the next frame cannot restore the old warning.
            app.library_sources.hold_refresh_for_test("folder", app.session.libraries().generation())();
            app.poll_library_sources(&ctx);
            assert_eq!(app.library_sources.statuses["folder"], "Available");
        }
        drop(app.library_sources.hold_refresh_for_test("folder", app.session.libraries().generation()));
        app.poll_library_sources(&ctx);
        assert!(!app.session.libraries().has_available_source("folder"));
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl PcbApp {
    /// Read the first folder to completion. For an offline read, restore it without refreshing.
    pub(crate) fn refresh_test_folder(&mut self, ctx: &egui::Context, offline: bool) {
        let registration = self.library_sources.registered[0].clone();
        if offline {
            // Windows can keep the fixture directory open after a deletion preview.
            // Make only the refresh read a missing path, leaving the live folder intact.
            let missing = std::path::Path::new(&registration.path).join("missing-refresh-folder");
            assert!(!missing.try_exists().unwrap());
            self.library_sources.registered[0].path = missing.to_str().unwrap().to_owned();
        }
        self.library_workspace_command(ctx, "app.library_source", &json!({"action":"refresh","source":registration.source})).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while self.library_sources.busy() && std::time::Instant::now() < deadline {
            self.poll_library_sources(ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!self.library_sources.busy());
        if offline {
            self.library_sources.registered[0].path = registration.path;
        }
        assert_eq!(self.library_sources.kept_last_loaded(self.session.libraries(), &registration.source), offline);
    }
}
