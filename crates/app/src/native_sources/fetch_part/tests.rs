use super::*;
use crate::{
    native_sources::tests::git::{git, revision},
    tests::click,
};
use egui_kittest::Harness;
use pcbcraft_engine::persistence::{decode_documents, encode_documents};
use pcbcraft_storage::library::git::{Selection, fetch};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

fn register(manager: &mut Sources, root: &Path, id: &str, symbol: bool, part: bool) -> String {
    let repo = root.join(id);
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "--quiet", "--template="], "");
    let write = |file: &str, text: &str| {
        let path = repo.join("native").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("library.json", include_str!("../../../../../examples/native-parts/library.json"));
    if symbol {
        write("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json"));
    }
    if part {
        write("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json"));
        let footprint = include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json");
        write("footprints/resistor-0603.json", footprint);
        write("footprints/alternate.json", &footprint.replace("resistor-0603", "alternate"));
        let mut record: serde_json::Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/parts/resistor.json")).unwrap();
        let mut second = record["packages"]["0603"].clone();
        second["name"] = json!("Alternate");
        second["footprint"]["id"] = json!("alternate");
        record["packages"]["alternate"] = second;
        write("parts/resistor.json", &record.to_string());
    }
    let commit = revision(&repo, None);
    let selection = Selection { origin: repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let (_, snapshot) = fetch(&root.join("cache"), selection, None, &AtomicBool::new(false), |_| {}).unwrap();
    let path = format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap());
    manager.registered.push(Registration { source: id.into(), path, name: id.into(), writable: false });
    manager.fetch.chosen.insert(id.into());
    // A branch advance makes the library invalid; only the old commit is useful.
    write("library.json", "not a manifest");
    revision(&repo, Some(&commit));
    commit
}

fn run_fetch(manager: &mut Sources, session: &Session, cancel: bool) {
    let ctx = egui::Context::default();
    manager.start_part_fetch(session, &ctx).unwrap();
    if cancel {
        assert!(!manager.can_add());
        manager.cancel_git().unwrap();
    }
    let start = Instant::now();
    while manager.fetch.running() {
        assert!(start.elapsed() < Duration::from_secs(30));
        manager.poll_part_fetch(&ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn same_repository_part_fetch() {
    round_trip(false);
}

#[test]
fn split_repository_part_fetch() {
    round_trip(true);
}

fn round_trip(split: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut app = PcbApp::default();
    app.parts.set_repeat(false);
    app.run("project.new", &json!({"create_board":true}));
    let manager = &mut app.library_sources;
    manager.git.test_cache = Some(root.join("cache"));
    let part = register(manager, root, "parts", !split, true);
    let symbol = if split { register(manager, root, "symbols", true, false) } else { part.clone() };
    fs::remove_dir_all(root.join("cache")).unwrap();
    manager.git.lease = Some(git::CacheLease::open(root.join("cache")).unwrap());
    let original = app.session.snapshot().unwrap();
    if split {
        manager.fetch.chosen.remove("symbols");
        run_fetch(manager, &app.session, false);
        assert!(manager.fetch.message.contains("Symbol parts-demo/resistor"), "{}", manager.fetch.message);
        manager.fetch.chosen.insert("symbols".into());
        fs::rename(root.join("symbols"), root.join("offline")).unwrap();
        run_fetch(manager, &app.session, false);
        assert!(manager.fetch.message.contains("symbols @"));
        fs::rename(root.join("offline"), root.join("symbols")).unwrap();
    }
    run_fetch(manager, &app.session, true);
    assert!(manager.fetch.message.contains("cancelled"));
    assert!(!app.session.libraries().has_available_source("parts"));
    run_fetch(manager, &app.session, false);
    assert!(manager.fetch.preview.is_some(), "{}", manager.fetch.message);
    app.session.install_library_source("other", Arc::new(NativeSource::load(&crate::native_sources::tests::documents()).unwrap())).unwrap();
    assert!(manager.accept_part(&mut app.session).unwrap_err().contains("changed"));
    assert!(!app.session.libraries().has_available_source("parts"));
    run_fetch(manager, &app.session, false);
    manager.accept_part(&mut app.session).unwrap();
    assert!(Arc::ptr_eq(&original, &app.session.snapshot().unwrap()));
    let params = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let resolved = app.session.execute("library.resolve_part", &params).unwrap();
    assert_eq!(resolved["footprints"].as_object().unwrap().len(), 2);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 1000.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.key_press(egui::Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    let app = h.state_mut();
    let saved = encode_documents(app.session.snapshot().unwrap()).unwrap();
    let local: serde_json::Value = serde_json::from_slice(&saved["library/project-items.json"]).unwrap();
    let pins = local["git_pins"].as_array().unwrap();
    assert_eq!(pins.len(), 5);
    for pin in pins {
        let expected = if pin["key"]["kind"] == "symbol" { &symbol } else { &part };
        assert_eq!(pin["repository"]["commit"].as_str(), Some(expected.as_str()));
    }
    run_fetch(&mut app.library_sources, &app.session, false);
    app.library_sources.accept_part(&mut app.session).unwrap();
    assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), saved);
    assert_eq!(app.session.execute("library.resolve_part", &params).unwrap(), resolved);
    drop(h);
    dir.close().unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
}

#[test]
fn missing_or_unsupported_unselected_footprint_and_conflicting_sources_do_not_publish() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let before = app.session.snapshot().unwrap();
    let manager = &mut app.library_sources;
    manager.git.lease = Some(git::CacheLease::open(root.join("cache")).unwrap());
    register(manager, root, "parts", true, true);
    let repo = root.join("parts");
    let saved = manager.registered[0].path.clone();
    let selection = git::snapshot_details(&saved).unwrap().selection;
    let acquire = || fetch(&root.join("cache"), selection.clone(), None, &AtomicBool::new(false), |_| {});
    fs::write(repo.join("native/library.json"), include_str!("../../../../../examples/native-parts/library.json")).unwrap();
    let alternate = repo.join("native/footprints/alternate.json");
    let text = fs::read_to_string(&alternate).unwrap();
    fs::write(&alternate, text.replace("rounded_rectangle", "unsupported_geometry")).unwrap();
    revision(&repo, None);
    assert!(acquire().is_err());
    fs::remove_file(&alternate).unwrap();
    revision(&repo, None);
    let (_, snapshot) = acquire().unwrap();
    manager.registered[0].path = format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap());
    run_fetch(manager, &app.session, false);
    assert!(manager.fetch.message.contains("alternate"), "{}", manager.fetch.message);
    manager.registered[0].path = saved;
    fs::write(&alternate, text).unwrap();
    let mut symbol: serde_json::Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/symbols/resistor.json")).unwrap();
    symbol["name"] = json!("Changed symbol");
    fs::write(repo.join("native/symbols/resistor.json"), symbol.to_string()).unwrap();
    revision(&repo, None);
    let (_, changed) = acquire().unwrap();
    let path = format!("git-snapshot:{}", serde_json::to_string(&changed).unwrap());
    manager.registered.push(Registration { source: "peer".into(), path, name: "Peer".into(), writable: false });
    manager.fetch.chosen.insert("peer".into());
    run_fetch(manager, &app.session, false);
    assert!(manager.fetch.message.contains("Conflicting"), "{}", manager.fetch.message);
    assert!(manager.fetch.preview.is_none());
    assert!(!app.session.libraries().has_available_source("parts"));
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}

#[test]
fn ambiguous_part_fetch_requires_one_provider_and_rejects_changed_registration() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = Sources::default();
    let mut session = Session::default();
    manager.git.lease = Some(git::CacheLease::open(dir.path().join("cache")).unwrap());
    register(&mut manager, dir.path(), "first", true, true);
    register(&mut manager, dir.path(), "second", true, false);
    run_fetch(&mut manager, &session, false);
    assert!(manager.accept_part(&mut session).unwrap_err().contains("Ambiguous"));
    manager.fetch.chosen.remove("second");
    run_fetch(&mut manager, &session, false);
    manager.registered.clear();
    assert!(manager.accept_part(&mut session).unwrap_err().contains("changed"));
    assert!(!session.libraries().has_available_source("first"));
    assert!(manager.start_part_fetch(&session, &egui::Context::default()).unwrap_err().contains("Missing Git connection"));
}
