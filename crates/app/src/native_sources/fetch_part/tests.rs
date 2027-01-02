use super::*;
use crate::{
    native_sources::tests::git::{git, revision},
    tests::click,
};
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::persistence::{decode_documents, encode_documents};
use pcbcraft_storage::library::git::{Selection, fetch};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

/// Create and select a local Git provider with the requested symbol, two-package
/// part or both. Return the registered commit after breaking the branch's manifest
/// so a fetch that follows the tip cannot pass.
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

/// Start a fetch and drain its result without accepting it. For cancellation cases,
/// check that the worker excludes other reads before requesting cancellation.
fn run_fetch(manager: &mut Sources, session: &Session, cancel: bool) {
    let ctx = egui::Context::default();
    manager.start_part_fetch(session, &ctx).unwrap();
    if cancel {
        assert!(!manager.can_add());
        manager.cancel_git().unwrap();
    }
    finish_fetch(manager, &ctx);
}

/// Poll until the worker releases its slot, failing the test if still busy at 30 seconds.
fn finish_fetch(manager: &mut Sources, ctx: &egui::Context) {
    let start = Instant::now();
    while manager.fetch.running() {
        assert!(start.elapsed() < Duration::from_secs(30));
        manager.poll_part_fetch(ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Scrolling a short pane must expose the accept action and its result without
/// recomputing the worker's dependency rows during repaints.
#[test]
fn part_fetch_review_scrolls_to_accept_in_a_short_split_pane() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.place_library_workspace(&egui::Context::default(), pcbcraft_chrome::workspace::Placement::Beside).unwrap();
    let manager = &mut app.library_sources;
    manager.git.test_cache = Some(root.join("cache"));
    register(manager, root, "parts", false, true);
    register(manager, root, "symbols", true, false);
    // Fill the connection list with unselected registrations as well as the selected pair.
    for i in 0..8 {
        let mut other = manager.registered[0].clone();
        other.source = format!("other-{i}");
        manager.registered.push(other);
    }
    manager.git.lease = Some(git::CacheLease::open(root.join("cache")).unwrap());
    run_fetch(manager, &app.session, false);
    assert!(manager.fetch.preview.is_some(), "{}", manager.fetch.message);
    // A fresh call to PartPreview::records would not produce this display-only marker.
    let marker = "Cached dependency row";
    manager.fetch.preview.as_mut().unwrap().records.as_mut().unwrap()[0] = marker.into();

    let mut h = Harness::builder().with_size(egui::vec2(1400., 420.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    click(&mut h, "Fetch part with dependencies");
    let views = &h.state().views;
    let pane = views.hosts[&views.host].rects.iter().find(|(id, _)| *id == views.active.id()).unwrap().1;
    let accept = "Use connections in Parts Catalog";
    assert!(h.get_by_label(accept).rect().bottom() > pane.bottom());
    // The worker already validated the displayed rows. Repainting and scrolling
    // the review must not rebuild the selected part's closure on the UI thread.
    assert_eq!(h.state().library_sources.fetch.preview.as_ref().unwrap().evaluations, 1);
    h.get_by_label(accept).scroll_to_me();
    h.run();
    for _ in 0..3 {
        h.step();
        h.get_by_label(marker);
        assert_eq!(h.state().library_sources.fetch.preview.as_ref().unwrap().evaluations, 1);
    }
    assert!(pane.contains_rect(h.get_by_label(accept).rect()));
    h.get_by_label(accept).click();
    h.run();
    assert!(h.state().library_sources.fetch.preview.is_none());
    assert!(h.state().session.libraries().has_available_source("parts"));
    assert!(h.state().session.libraries().has_available_source("symbols"));
    let message = "parts-demo/resistor r1 available in Parts Catalog";
    h.get_by_label(message).scroll_to_me();
    h.run();
    assert!(pane.contains_rect(h.get_by_label(message).rect()));
}

/// Rebuild a single provider's snapshot with retained history and reopen the placed part offline.
#[test]
fn same_repository_part_fetch() {
    round_trip(false);
}

/// Recover from a missing symbol provider and preserve both repositories' pins offline.
#[test]
fn split_repository_part_fetch() {
    round_trip(true);
}

/// Register commit B after it drops A's old footprint, store the removed history
/// outside the cache, then break the manifest at C. Return B for pin checks.
fn refresh_removing_record(manager: &mut Sources, root: &Path) -> String {
    let repo = root.join("parts");
    let cache = root.join("cache");
    let selection = git::snapshot_details(&manager.registered[0].path).unwrap().selection;
    let manifest = repo.join("native/library.json");
    fs::write(&manifest, include_str!("../../../../../examples/native-parts/library.json")).unwrap();
    let old = repo.join("native/footprints/old.json");
    fs::write(&old, include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json").replace("resistor-0603", "old")).unwrap();
    let a = revision(&repo, None);
    let cancel = AtomicBool::new(false);
    let (_, first) = fetch(&cache, selection.clone(), None, &cancel, |_| {}).unwrap();
    fs::remove_file(old).unwrap();
    let b = revision(&repo, Some(&a));
    let (_, mut pin) = fetch(&cache, selection, Some(&first), &cancel, |_| {}).unwrap();
    pin.store_retained(&root.join("history")).unwrap();
    manager.registered[0].path = format!("git-snapshot:{}", serde_json::to_string(&pin).unwrap());
    fs::write(manifest, "invalid").unwrap();
    revision(&repo, Some(&b));
    b
}

/// Place the generic resistor through Parts Catalog and return the UI for snapshot checks.
fn place_resistor(app: PcbApp) -> Harness<'static, PcbApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400., 1000.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.key_press(egui::Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    h
}

/// Delete the cache after advancing one repository or a separate symbol provider.
/// Retry missing history or provider failures, cancellation and a stale catalog;
/// verify placement pins the saved commits and reopens identically without the repos.
fn round_trip(split: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut app = PcbApp::default();
    app.parts.set_repeat(false);
    app.run("project.new", &json!({"create_board":true}));
    let manager = &mut app.library_sources;
    manager.git.test_cache = Some(root.join("cache"));
    let part = register(manager, root, "parts", !split, true);
    let part = if split { part } else { refresh_removing_record(manager, root) };
    let symbol = if split { register(manager, root, "symbols", true, false) } else { part.clone() };
    fs::remove_dir_all(root.join("cache")).unwrap();
    manager.git.lease = Some(git::CacheLease::open(root.join("cache")).unwrap());
    let original = app.session.snapshot().unwrap();
    if !split {
        run_fetch(manager, &app.session, false);
        assert!(manager.fetch.message.contains("revision history"), "{}", manager.fetch.message);
        assert!(!app.session.libraries().has_available_source("parts"));
        manager.git.lease.as_mut().unwrap().history = Some(root.join("history"));
    }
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
    let mut h = place_resistor(app);
    let app = h.state_mut();
    let saved = encode_documents(app.session.snapshot().unwrap()).unwrap();
    let local: serde_json::Value = serde_json::from_slice(&saved["library/project-items.json"]).unwrap();
    let pins = local["git_pins"].as_array().unwrap();
    assert_eq!(pins.len(), 5);
    assert!(local.get("symbol_categories").is_none());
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

/// Preserve completed cache checks across later failures, without treating cancellation
/// as corruption or applying a stale failure to a replacement registration.
#[test]
fn loaded_provider_cache_outcomes_follow_checked_locators_even_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("cache");
    let mut manager = Sources::default();
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    manager.git.lease = Some(git::CacheLease::open(cache.clone()).unwrap());
    register(&mut manager, root, "parts", false, true);
    register(&mut manager, root, "symbols", true, false);
    run_fetch(&mut manager, &session, false);
    manager.accept_part(&mut session).unwrap();
    let project = session.snapshot().unwrap();
    let generation = session.libraries().generation();
    run_fetch(&mut manager, &session, true);
    assert!(manager.fetch.message.contains("cancelled"));
    assert!(manager.git.cache_unverified.is_empty());
    let file = |registration: &Registration| {
        let snapshot = git::snapshot_details(&registration.path).unwrap();
        cache.join(json!(snapshot)["digest"].as_str().unwrap())
    };
    let parts = file(&manager.registered[0]);
    let symbols = file(&manager.registered[1]);
    fs::write(&parts, "local edit").unwrap();
    fs::write(&symbols, "not checked yet").unwrap();
    run_fetch(&mut manager, &session, false);
    assert!(manager.fetch.message.contains("local edits"));
    assert!(manager.is_git_cache_unverified("parts"));
    assert!(!manager.is_git_cache_unverified("symbols"));

    // The first snapshot is rebuilt from its saved commit before the second fails.
    fs::remove_file(&parts).unwrap();
    run_fetch(&mut manager, &session, false);
    assert!(manager.fetch.message.contains("symbols @"));
    assert!(!manager.is_git_cache_unverified("parts"));
    assert!(manager.is_git_cache_unverified("symbols"));
    fs::remove_file(&symbols).unwrap();
    manager.fetch.chosen.remove("parts");
    run_fetch(&mut manager, &session, false);
    assert!(manager.fetch.message.contains("containing a native part"));
    assert!(!manager.is_git_cache_unverified("symbols"));

    // A stale failure cannot mark a replacement registration with the same ID.
    fs::write(&symbols, "edited again").unwrap();
    let ctx = egui::Context::default();
    manager.start_part_fetch(&session, &ctx).unwrap();
    manager.registered[1].path = manager.registered[0].path.clone();
    finish_fetch(&mut manager, &ctx);
    assert!(manager.fetch.message.contains("Connections changed"));
    assert!(!manager.is_git_cache_unverified("symbols"));
    assert_eq!(session.libraries().generation(), generation);
    assert!(Arc::ptr_eq(&project, &session.snapshot().unwrap()));
}

/// Cache the missing-symbol diagnostic until the selection changes. Reject the
/// footprint-only revision but allow the second revision with a schematic symbol.
#[test]
fn footprint_only_revision_cannot_be_offered_for_schematic_placement() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut manager = Sources::default();
    let mut session = Session::default();
    let cache = root.join("cache");
    manager.git.lease = Some(git::CacheLease::open(cache.clone()).unwrap());
    register(&mut manager, root, "parts", true, true);
    let repo = root.join("parts");
    fs::write(repo.join("native/library.json"), include_str!("../../../../../examples/native-parts/library.json")).unwrap();
    let mut part: serde_json::Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/parts/resistor.json")).unwrap();
    part["revision"] = json!(2);
    fs::write(repo.join("native/parts/resistor-v2.json"), part.to_string()).unwrap();
    part["revision"] = json!(1);
    part["format"] = json!("pcbcraft-part/7");
    part.as_object_mut().unwrap().remove("symbol");
    part.as_object_mut().unwrap().remove("category");
    part["packages"]["0603"]["mapping"] = json!({});
    part["packages"]["0603"]["model"] = json!({"kind":"no_body"});
    fs::write(repo.join("native/parts/resistor.json"), part.to_string()).unwrap();
    revision(&repo, None);
    let selection = git::snapshot_details(&manager.registered[0].path).unwrap().selection;
    let (_, snapshot) = fetch(&cache, selection, None, &AtomicBool::new(false), |_| {}).unwrap();
    manager.registered[0].path = format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap());
    run_fetch(&mut manager, &session, false);
    let review = manager.fetch.preview.as_mut().unwrap();
    let key = review.preview.parts()[0].clone();
    assert_eq!(key.revision, 1);
    let error = review.records.as_ref().unwrap_err().clone();
    assert!(error.contains("no symbol"));
    review.select(0);
    assert_eq!(review.evaluations, 1);
    review.select(1);
    review.select(1);
    assert!(review.records.is_ok());
    assert_eq!(review.evaluations, 2);
    review.select(0);
    assert_eq!(review.records.as_ref().unwrap_err(), &error);
    assert_eq!(review.evaluations, 3);
    assert_eq!(manager.accept_part(&mut session).unwrap_err(), error);
    assert!(!manager.fetch.message.contains("available"));
    assert!(!session.libraries().has_available_source("parts"));
    run_fetch(&mut manager, &session, false);
    let review = manager.fetch.preview.as_mut().unwrap();
    assert_eq!(review.evaluations, 1);
    review.select(1);
    manager.accept_part(&mut session).unwrap();
    assert!(manager.fetch.message.contains("r2 available"));
    assert!(session.libraries().item(&key).unwrap().part().unwrap().symbol.is_none());
    let candidates = session.libraries().placement_parts("parts-demo");
    assert_eq!(candidates.iter().map(|part| part.revision).collect::<Vec<_>>(), [2]);
}

/// With a newer revision using another footprint, selecting the reviewed older row
/// must match MCP's project library and resolve to the same part and footprint offline.
#[test]
fn reviewed_historical_revision_places_the_same_part_and_pins_as_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = root.join("parts");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "--quiet", "--template="], "");
    let write = |file: &str, text: &str| {
        let path = repo.join("native").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("library.json", include_str!("../../../../../examples/native-parts/library.json"));
    write("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json"));
    write("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json"));
    let footprint = include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json");
    write("footprints/resistor-0603.json", footprint);
    write("footprints/alternate.json", &footprint.replace("resistor-0603", "alternate"));
    let first = include_str!("../../../../../examples/native-parts/parts/resistor.json");
    write("parts/resistor.json", first);
    let mut second: serde_json::Value = serde_json::from_str(first).unwrap();
    second["revision"] = json!(2);
    second["packages"]["0603"]["footprint"]["id"] = json!("alternate");
    write("parts/resistor-v2.json", &second.to_string());
    let commit = revision(&repo, None);
    let cache = root.join("cache");
    let selection = Selection { origin: repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let (source, pin) = fetch(&cache, selection, None, &AtomicBool::new(false), |_| {}).unwrap();
    let mut app = PcbApp::default();
    app.parts.set_repeat(false);
    app.run("project.new", &json!({"create_board":true}));
    app.session.install_library_source("parts", Arc::new(source)).unwrap();
    let ordinary = app.session.libraries().placement_parts("parts-demo");
    assert_eq!(ordinary.iter().map(|part| part.revision).collect::<Vec<_>>(), [2]);
    let manager = &mut app.library_sources;
    manager.git.test_cache = Some(cache.clone());
    manager.git.lease = Some(git::CacheLease::open(cache).unwrap());
    let path = format!("git-snapshot:{}", serde_json::to_string(&pin).unwrap());
    manager.registered.push(Registration { source: "parts".into(), path, name: "parts".into(), writable: false });
    manager.fetch.chosen.insert("parts".into());

    let mut mcp = Session::default();
    mcp.apply("project.new", &json!({"create_board":true})).unwrap();
    for session in [&mut app.session, &mut mcp] {
        run_fetch(manager, session, false);
        let review = manager.fetch.preview.as_ref().unwrap();
        assert_eq!(review.preview.parts().iter().map(|key| key.revision).collect::<Vec<_>>(), [1, 2]);
        manager.accept_part(session).unwrap();
        let latest = session.libraries().search("parts-demo", Some(sources::Kind::Part));
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].1.key.revision, 2);
    }
    let params = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let resolved = mcp.execute("library.resolve_part", &params).unwrap();
    assert_eq!(resolved["footprints"]["0603"]["id"], "resistor-0603");
    mcp.apply(
        "schematic.place_part",
        &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
            "definition_digest":resolved["digest"],"x_nm":0,"y_nm":0,"expected_revision":mcp.revision()}),
    )
    .unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400., 1000.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.key_press(egui::Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    h.get_by_label("r2 · Generic resistor · parts-demo/resistor");
    click(&mut h, "r1 · Generic resistor · parts-demo/resistor");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let expected = encode_documents(mcp.snapshot().unwrap()).unwrap();
    assert_eq!(saved["library/project-items.json"], expected["library/project-items.json"]);
    let local: serde_json::Value = serde_json::from_slice(&saved["library/project-items.json"]).unwrap();
    let pins = local["git_pins"].as_array().unwrap();
    assert_eq!(pins.len(), 4);
    for pin in pins {
        assert_eq!(pin["repository"]["commit"], commit);
        assert_eq!(pin["key"]["revision"], 1);
        assert_ne!(pin["key"]["id"], "alternate");
    }
    drop(h);
    dir.close().unwrap();
    let project = decode_documents(&saved).unwrap();
    let inventory = sources::inventory::Inventory::for_browser(&project).unwrap();
    let reference = pcbcraft_engine::library::parts::Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let offline = inventory.resolve_part(&reference).unwrap().inspect();
    assert_eq!(offline["part"], resolved["part"]);
    assert_eq!(offline["footprints"], resolved["footprints"]);
}

/// Reject unsupported geometry or a missing alternate footprint even when unused,
/// and reject a conflicting symbol provider without publishing or editing the project.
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

/// Require the symbol's separate category provider, reject removal or substitution,
/// then restore it and verify both category definitions and commits offline.
#[test]
fn symbol_category_needs_its_own_selected_provider() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut app = PcbApp::default();
    app.parts.set_repeat(false);
    app.run("project.new", &json!({"create_board":true}));
    let manager = &mut app.library_sources;
    let session = &mut app.session;
    manager.git.test_cache = Some(root.join("cache"));
    manager.git.lease = Some(git::CacheLease::open(root.join("cache")).unwrap());
    let part_commit = register(manager, root, "parts", false, true);
    let mut symbol: serde_json::Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/symbols/resistor.json")).unwrap();
    symbol["category"]["definition"]["id"] = json!("drawing");
    let resistor = include_str!("../../../../../examples/native-parts/categories/resistor.json");
    let category = resistor.replace("resistor", "drawing");
    let drawing = pcbcraft_engine::library::parts::Category::read(&category).unwrap();
    let resistor = pcbcraft_engine::library::parts::Category::read(resistor).unwrap();
    for (id, path, text) in [("symbols", "symbols/resistor.json", symbol.to_string()), ("categories", "categories/drawing.json", category.clone())] {
        let repo = root.join(id);
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--quiet", "--template="], "");
        let file = repo.join("native").join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(repo.join("native/library.json"), include_str!("../../../../../examples/native-parts/library.json")).unwrap();
        fs::write(file, text).unwrap();
        revision(&repo, None);
        let selection = Selection { origin: repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
        let (_, pin) = fetch(&root.join("cache"), selection, None, &AtomicBool::new(false), |_| {}).unwrap();
        let path = format!("git-snapshot:{}", serde_json::to_string(&pin).unwrap());
        manager.registered.push(Registration { source: id.into(), path, name: id.into(), writable: false });
        manager.fetch.chosen.insert(id.into());
        run_fetch(manager, session, false);
        if id == "symbols" {
            assert!(manager.accept_part(session).unwrap_err().contains("drawing"));
            assert!(!session.libraries().has_available_source("parts"));
        }
    }
    let rows = manager.fetch.preview.as_ref().unwrap().records.as_ref().unwrap();
    assert!(rows.iter().any(|row| row.contains("drawing") && row.contains("categories @")));
    let drawing_commit = git::snapshot_details(&manager.registered[2].path).unwrap().commit;
    manager.accept_part(session).unwrap();
    check_existing_drawing(manager, session, root, &drawing_commit);
    let params = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let resolved = session.execute("library.resolve_part", &params).unwrap();
    let before_rev = session.revision();
    let before_saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let parts_pin = git::snapshot_details(&manager.registered[0].path).unwrap();
    session.execute("library.remove_source", &json!({"source":"parts"})).unwrap();
    session.install_library_source("parts", Arc::new(parts_pin.reopen(&root.join("cache")).unwrap())).unwrap();
    session.execute("library.remove_source", &json!({"source":"categories"})).unwrap();
    let resolve_err = session.execute("library.resolve_part", &params).unwrap_err().to_string();
    assert!(resolve_err.contains("drawing"), "{resolve_err}");
    let place_err = session
        .apply(
            "schematic.place_part",
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                "definition_digest":resolved["digest"],"x_nm":0,"y_nm":0,"expected_revision":before_rev}),
        )
        .unwrap_err()
        .to_string();
    assert!(place_err.contains("drawing"), "{place_err}");
    assert_eq!(session.revision(), before_rev);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_saved);
    let mut replacement: serde_json::Value = serde_json::from_str(&category).unwrap();
    replacement["name"] = json!("Replaced drawing");
    let replacement_source = NativeSource::load(&std::collections::BTreeMap::from([
        ("library.json".into(), include_str!("../../../../../examples/native-parts/library.json").into()),
        ("categories/drawing.json".into(), replacement.to_string()),
    ]))
    .unwrap();
    session.install_library_source("replacement", Arc::new(replacement_source)).unwrap();
    let replace_resolve_err = session.execute("library.resolve_part", &params).unwrap_err().to_string();
    assert!(replace_resolve_err.contains("drawing"), "{replace_resolve_err}");
    let replace_place_err = session
        .apply(
            "schematic.place_part",
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                "definition_digest":resolved["digest"],"x_nm":0,"y_nm":0,"expected_revision":before_rev}),
        )
        .unwrap_err()
        .to_string();
    assert!(replace_place_err.contains("drawing"), "{replace_place_err}");
    assert_eq!(session.revision(), before_rev);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_saved);
    session.execute("library.remove_source", &json!({"source":"replacement"})).unwrap();
    run_fetch(manager, session, false);
    manager.accept_part(session).unwrap();
    let mut h = place_resistor(app);
    let saved = encode_documents(h.state_mut().session.snapshot().unwrap()).unwrap();
    drop(h);
    dir.close().unwrap();
    let project = decode_documents(&saved).unwrap();
    let inventory = sources::inventory::Inventory::for_browser(&project).unwrap();
    let offline = encode_documents(project).unwrap();
    assert_eq!(offline, saved);
    let local: serde_json::Value = serde_json::from_slice(&offline["library/project-items.json"]).unwrap();
    let pins = local["git_pins"].as_array().unwrap();
    assert_eq!(pins.len(), 6);
    for (expected, commit) in [(drawing, drawing_commit), (resistor, part_commit)] {
        let key =
            sources::Key { library: expected.library.clone(), kind: sources::Kind::Category, id: expected.id.clone(), revision: expected.revision };
        assert_eq!(inventory.item(&key).unwrap().category().as_deref(), Some(&expected));
        let pin = pins.iter().find(|pin| pin["key"] == json!(key)).unwrap();
        assert_eq!(pin["repository"]["commit"], commit);
    }
}

/// Place a standalone symbol first. A later part must reject a changed drawing schema
/// at the same revision and keep the original pin when only the commit changed.
fn check_existing_drawing(manager: &mut Sources, original: &Session, root: &Path, commit: &str) {
    let mut standalone = Session::default();
    standalone.open_snapshot(original.snapshot().unwrap());
    run_fetch(manager, &standalone, false);
    manager.accept_part(&mut standalone).unwrap();
    let symbol = standalone.libraries().symbol("parts-demo", "resistor", 1).unwrap();
    let digest = sources::symbol_digest(&symbol).unwrap();
    standalone
        .apply(
            "schematic.place_symbol",
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":standalone.revision()}),
        )
        .unwrap();
    let saved = encode_documents(standalone.snapshot().unwrap()).unwrap();
    let repo = root.join("categories");
    let file = repo.join("native/categories/drawing.json");
    let text = fs::read_to_string(&file).unwrap();
    let path = manager.registered[2].path.clone();
    let selection = git::snapshot_details(&path).unwrap().selection;
    for conflict in [true, false] {
        let mut session = Session::default();
        session.open_snapshot(decode_documents(&saved).unwrap());
        fs::write(&file, if conflict { text.replace("Resistor", "Different drawing") } else { text.clone() }).unwrap();
        let new_commit = revision(&repo, Some(commit));
        assert_ne!(new_commit, commit);
        let (_, pin) = fetch(&root.join("cache"), selection.clone(), None, &AtomicBool::new(false), |_| {}).unwrap();
        manager.registered[2].path = format!("git-snapshot:{}", serde_json::to_string(&pin).unwrap());
        run_fetch(manager, &session, false);
        manager.accept_part(&mut session).unwrap();
        let params = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
        let resolved = session.execute("library.resolve_part", &params).unwrap();
        let before = session.revision();
        let result = session.apply(
            "schematic.place_part",
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                "definition_digest":resolved["digest"],"x_nm":25000000,"y_nm":0,"expected_revision":before}),
        );
        if conflict {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("Category parts-demo/drawing r1"), "{error}");
            assert_eq!(session.revision(), before);
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
        } else {
            result.unwrap();
            let placed = encode_documents(session.snapshot().unwrap()).unwrap();
            let local: serde_json::Value = serde_json::from_slice(&placed["library/project-items.json"]).unwrap();
            let pins = local["git_pins"].as_array().unwrap();
            let drawing = pins.iter().find(|pin| pin["key"]["id"] == "drawing").unwrap();
            assert_eq!(drawing["repository"]["commit"], commit);
            assert_eq!(encode_documents(decode_documents(&placed).unwrap()).unwrap(), placed);
        }
    }
    manager.registered[2].path = path;
}

/// Reject duplicate symbol providers, then invalidate the single-provider preview
/// when its registration disappears before acceptance.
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

/// Retained history belongs under the app's absolute storage directory when available,
/// not under the disposable cache. Check the acquired lease when one can be opened.
#[test]
fn cache_lease_uses_app_storage_dir_for_git_history() {
    assert_eq!(crate::STORAGE_NAME, "PCBCraft");
    let expected = eframe::storage_dir(crate::STORAGE_NAME).filter(|path| path.is_absolute()).map(|path| path.join("git-history"));
    assert_eq!(git::CacheLease::history_dir(), expected);
    if let Some(lease) = git::CacheLease::acquire() {
        assert_eq!(lease.history, expected);
    }
}

/// Even with a project copy, a conflicting catalog category or field type must block
/// resolution and placement without advancing the project revision.
#[test]
fn placement_rejects_conflicting_catalog_symbol_category() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"create_board": true}));
    let manager = &mut app.library_sources;
    let session = &mut app.session;
    manager.git.test_cache = Some(root.join("cache"));
    manager.git.lease = Some(git::CacheLease::open(root.join("cache")).unwrap());
    register(manager, root, "parts", false, true);

    let mut symbol: serde_json::Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/symbols/resistor.json")).unwrap();
    symbol["category"]["definition"]["id"] = json!("drawing");
    let mut drawing: serde_json::Value =
        serde_json::from_str(&include_str!("../../../../../examples/native-parts/categories/resistor.json").replace("resistor", "drawing")).unwrap();
    drawing["fields"]["parts-demo:drawing-note"] = json!({"name": "Drawing note", "value_type": {"type": "text"}});
    let drawing_text = drawing.to_string();

    for (id, path, text) in [("symbols", "symbols/resistor.json", symbol.to_string()), ("categories", "categories/drawing.json", drawing_text)] {
        let repo = root.join(id);
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--quiet", "--template="], "");
        let file = repo.join("native").join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(repo.join("native/library.json"), include_str!("../../../../../examples/native-parts/library.json")).unwrap();
        fs::write(file, text).unwrap();
        revision(&repo, None);
        let selection = Selection { origin: repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
        let (_, pin) = fetch(&root.join("cache"), selection, None, &AtomicBool::new(false), |_| {}).unwrap();
        let path = format!("git-snapshot:{}", serde_json::to_string(&pin).unwrap());
        manager.registered.push(Registration { source: id.into(), path, name: id.into(), writable: false });
        manager.fetch.chosen.insert(id.into());
    }
    run_fetch(manager, session, false);
    manager.accept_part(session).unwrap();

    // Seed a standalone symbol so the project already holds drawing r1; a conflicting catalog must
    // still reject new placement rather than silently reusing the project copy.
    let sym = session.libraries().symbol("parts-demo", "resistor", 1).unwrap();
    let sym_digest = sources::symbol_digest(&sym).unwrap();
    session
        .apply(
            "schematic.place_symbol",
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                "definition_digest":sym_digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let seeded = encode_documents(session.snapshot().unwrap()).unwrap();

    let mut conflicting_drawing = drawing.clone();
    conflicting_drawing["name"] = json!("Conflicting drawing");
    let mut other_cat = drawing;
    other_cat["id"] = json!("other");
    other_cat["name"] = json!("Other");
    other_cat["fields"] = json!({"parts-demo:drawing-note": {"name": "Drawing note", "value_type": {"type": "boolean"}}});

    let cases = [
        ("conflict-category", "categories/drawing.json", conflicting_drawing, "Conflicting Category parts-demo/drawing r1"),
        ("conflict-field", "categories/other.json", other_cat, "Conflicting type definitions for category field parts-demo:drawing-note"),
    ];
    let params = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    for (source_id, rel_path, record, expected_err) in cases {
        let mut s = Session::default();
        s.open_snapshot(decode_documents(&seeded).unwrap());
        run_fetch(manager, &s, false);
        manager.accept_part(&mut s).unwrap();
        let conflict_source = NativeSource::load(&std::collections::BTreeMap::from([
            ("library.json".into(), include_str!("../../../../../examples/native-parts/library.json").into()),
            (rel_path.into(), record.to_string()),
        ]))
        .unwrap();
        let resolved = s.execute("library.resolve_part", &params).unwrap();
        s.install_library_source(source_id, Arc::new(conflict_source)).unwrap();
        let resolve_err = s.execute("library.resolve_part", &params).unwrap_err().to_string();
        assert!(resolve_err.contains(expected_err), "{resolve_err}");
        let before = s.revision();
        let err = s
            .apply(
                "schematic.place_part",
                &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                    "definition_digest":resolved["digest"],"x_nm":25000000,"y_nm":0,"expected_revision":before}),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains(expected_err), "{err}");
        assert_eq!(s.revision(), before);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), seeded);
    }
}

/// A shadowed part or missing alternate model blocks live placement of the default
/// package. Restoring the providers must also pin the alternate model for offline drafts.
#[test]
fn alternate_package_model_provider_removal_refuses_until_restored() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"create_board": true}));
    let manager = &mut app.library_sources;
    let session = &mut app.session;
    manager.git.test_cache = Some(root.join("cache"));
    manager.git.lease = Some(git::CacheLease::open(root.join("cache")).unwrap());

    let model_record = json!({
        "format": "pcbcraft-model/1",
        "library": "parts-demo",
        "id": "alternate-body",
        "revision": 1,
        "name": "Alternate body",
        "license": "CC0-1.0",
        "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
        "redistribution": "allowed",
        "geometry": {"kind": "step", "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "size_bytes": 42}
    });
    let expected_model: pcbcraft_engine::library::parts::ModelRecord = serde_json::from_value(model_record.clone()).unwrap();

    let parts_repo = root.join("parts");
    fs::create_dir(&parts_repo).unwrap();
    git(&parts_repo, &["init", "--quiet", "--template="], "");
    let write_parts = |file: &str, text: &str| {
        let path = parts_repo.join("native").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write_parts("library.json", include_str!("../../../../../examples/native-parts/library.json"));
    write_parts("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json"));
    write_parts("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json"));
    let footprint = include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json");
    write_parts("footprints/resistor-0603.json", footprint);
    write_parts("footprints/alternate.json", &footprint.replace("resistor-0603", "alternate"));
    let mut part: serde_json::Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/parts/resistor.json")).unwrap();
    part["format"] = json!(pcbcraft_engine::library::parts::BOUND_PART_FORMAT);
    let mut second = part["packages"]["0603"].clone();
    second["name"] = json!("Alternate");
    second["footprint"]["id"] = json!("alternate");
    second["model"] = json!({
        "kind": "library",
        "definition": {"library": "parts-demo", "id": "alternate-body", "revision": 1},
        "alignment": {"rotation_mdeg": {"x": 0, "y": 0, "z": 90000}}
    });
    part["packages"]["alternate"] = second;
    write_parts("parts/resistor.json", &part.to_string());
    let parts_commit = revision(&parts_repo, None);
    let parts_sel = Selection { origin: parts_repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let (_, parts_pin) = fetch(&root.join("cache"), parts_sel, None, &AtomicBool::new(false), |_| {}).unwrap();
    let parts_path = format!("git-snapshot:{}", serde_json::to_string(&parts_pin).unwrap());
    manager.registered.push(Registration { source: "parts".into(), path: parts_path, name: "parts".into(), writable: false });
    manager.fetch.chosen.insert("parts".into());

    let models_repo = root.join("models");
    fs::create_dir(&models_repo).unwrap();
    git(&models_repo, &["init", "--quiet", "--template="], "");
    fs::create_dir_all(models_repo.join("native/models")).unwrap();
    fs::write(models_repo.join("native/library.json"), include_str!("../../../../../examples/native-parts/library.json")).unwrap();
    fs::write(models_repo.join("native/models/alternate-body.json"), model_record.to_string()).unwrap();
    let models_commit = revision(&models_repo, None);
    let models_sel = Selection { origin: models_repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let (_, models_pin) = fetch(&root.join("cache"), models_sel, None, &AtomicBool::new(false), |_| {}).unwrap();
    let models_path = format!("git-snapshot:{}", serde_json::to_string(&models_pin).unwrap());
    manager.registered.push(Registration { source: "models".into(), path: models_path, name: "models".into(), writable: false });
    manager.fetch.chosen.insert("models".into());

    run_fetch(manager, session, false);
    manager.accept_part(session).unwrap();

    let params = json!({"library": "parts-demo", "definition": "resistor", "definition_revision": 1});
    let resolved = session.execute("library.resolve_part", &params).unwrap();
    assert_eq!(resolved["models"].as_array().unwrap().len(), 1);
    let before_rev = session.revision();
    let before_saved = encode_documents(session.snapshot().unwrap()).unwrap();

    let assert_refused = |session: &mut Session, reason: &str| {
        let resolve_err = session.execute("library.resolve_part", &params).unwrap_err().to_string();
        assert!(resolve_err.contains(reason), "{resolve_err}");
        assert!(session.libraries().placement_parts("parts-demo").is_empty());
        let place_err = session
            .apply(
                "schematic.place_part",
                &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                    "package":"0603","definition_digest":resolved["digest"],"x_nm":0,"y_nm":0,"expected_revision":before_rev}),
            )
            .unwrap_err()
            .to_string();
        assert!(place_err.contains(reason), "{place_err}");
        assert_eq!(session.revision(), before_rev);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_saved);
    };
    // Identical content does not conflict, but the folder sorts ahead of the reviewed Git root.
    let folder = Arc::new(
        NativeSource::load(&BTreeMap::from([
            ("library.json".into(), include_str!("../../../../../examples/native-parts/library.json").into()),
            ("parts/resistor.json".into(), part.to_string()),
        ]))
        .unwrap(),
    );
    session.install_library_source("aaa", folder.clone()).unwrap();
    assert_refused(session, "reviewed Git source parts");
    session.execute("library.remove_source", &json!({"source": "models"})).unwrap();
    assert_refused(session, "alternate-body");
    session.execute("library.remove_source", &json!({"source": "aaa"})).unwrap();
    assert_refused(session, "alternate-body");

    run_fetch(manager, session, false);
    manager.accept_part(session).unwrap();
    let restored = session.execute("library.resolve_part", &params).unwrap();
    assert_eq!(restored["models"].as_array().unwrap().len(), 1);
    session
        .apply(
            "schematic.place_part",
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                "package":"0603","definition_digest":restored["digest"],"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    dir.close().unwrap();

    let project = decode_documents(&saved).unwrap();
    let inventory = sources::inventory::Inventory::for_browser(&project).unwrap();
    let offline = encode_documents(project).unwrap();
    assert_eq!(offline, saved);
    let model_key = sources::Key { library: "parts-demo".into(), kind: sources::Kind::Model, id: "alternate-body".into(), revision: 1 };
    assert_eq!(inventory.item(&model_key).unwrap().model().as_deref(), Some(&expected_model));
    // A project-only draft can still use its saved closure while live placement is blocked.
    session.install_library_source("aaa", folder).unwrap();
    session.execute("library.remove_source", &json!({"source": "models"})).unwrap();
    let reference = pcbcraft_engine::library::parts::Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    assert!(session.libraries().resolve_part(&reference).is_err());
    let draft = inventory.draft_catalog(session.libraries());
    assert_eq!(draft.resolve_part(&reference).unwrap().models.len(), 1);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    let local: serde_json::Value = serde_json::from_slice(&offline["library/project-items.json"]).unwrap();
    let pins = local["git_pins"].as_array().unwrap();
    assert_eq!(pins.len(), 6);
    for pin in pins {
        let expected = if pin["key"]["kind"] == "model" { &models_commit } else { &parts_commit };
        assert_eq!(pin["repository"]["commit"].as_str(), Some(expected.as_str()));
    }
}

/// Adding an unrelated footprint to the shared repository invalidates the old review.
#[test]
fn same_repository_fast_forward_refresh_requires_re_review() {
    fast_forward_refresh(false);
}

/// Advancing only the symbol repository still invalidates the part's review.
#[test]
fn split_provider_fast_forward_refresh_requires_re_review() {
    fast_forward_refresh(true);
}

/// Fast-forward the shared or symbol-only provider. Block stale placement until
/// re-review refreshes the open catalog, then check that an existing project keeps
/// its pins while a fresh project takes the reviewed commit.
fn fast_forward_refresh(split: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("cache");
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"create_board": true}));
    let manager = &mut app.library_sources;
    let session = &mut app.session;
    manager.git.test_cache = Some(cache.clone());
    manager.git.lease = Some(git::CacheLease::open(cache.clone()).unwrap());

    let create_repo = |id: &str, symbol: bool, part: bool| -> (String, pcbcraft_storage::library::git::Snapshot) {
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
            let mut record: serde_json::Value =
                serde_json::from_str(include_str!("../../../../../examples/native-parts/parts/resistor.json")).unwrap();
            let mut second = record["packages"]["0603"].clone();
            second["name"] = json!("Alternate");
            second["footprint"]["id"] = json!("alternate");
            record["packages"]["alternate"] = second;
            write("parts/resistor.json", &record.to_string());
        }
        let commit = revision(&repo, None);
        let selection = Selection { origin: repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
        let (_, snapshot) = fetch(&cache, selection, None, &AtomicBool::new(false), |_| {}).unwrap();
        (commit, snapshot)
    };

    let (parts_commit, parts_pin) = create_repo("parts", !split, true);
    manager.registered.push(Registration {
        source: "parts".into(),
        path: format!("git-snapshot:{}", serde_json::to_string(&parts_pin).unwrap()),
        name: "parts".into(),
        writable: false,
    });
    manager.fetch.chosen.insert("parts".into());
    let symbols_init = split.then(|| {
        let (commit, pin) = create_repo("symbols", true, false);
        manager.registered.push(Registration {
            source: "symbols".into(),
            path: format!("git-snapshot:{}", serde_json::to_string(&pin).unwrap()),
            name: "symbols".into(),
            writable: false,
        });
        manager.fetch.chosen.insert("symbols".into());
        (commit, pin)
    });

    run_fetch(manager, session, false);
    manager.accept_part(session).unwrap();

    let params = json!({"library": "parts-demo", "definition": "resistor", "definition_revision": 1});
    let resolved1 = session.execute("library.resolve_part", &params).unwrap();
    session
        .apply(
            "schematic.place_part",
            &json!({"library": "parts-demo", "definition": "resistor", "definition_revision": 1,
                "package": "0603", "definition_digest": resolved1["digest"], "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}),
        )
        .unwrap();
    let placed_rev = session.revision();
    let placed_saved = encode_documents(session.snapshot().unwrap()).unwrap();

    // Fast-forward adding an unrelated record must succeed as a Git refresh while invalidating
    // stale placement until explicit re-review, without altering existing project pins.
    let (target_id, target_idx, old_commit, old_pin) = if let Some((sym_commit, sym_pin)) = &symbols_init {
        let extra =
            include_str!("../../../../../examples/native-parts/symbols/resistor.json").replacen("\"id\": \"resistor\"", "\"id\": \"extra\"", 1);
        fs::write(root.join("symbols/native/symbols/extra.json"), extra).unwrap();
        ("symbols", 1usize, sym_commit.clone(), sym_pin.clone())
    } else {
        let extra = include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json").replace("resistor-0603", "extra");
        fs::write(root.join("parts/native/footprints/extra.json"), extra).unwrap();
        ("parts", 0usize, parts_commit.clone(), parts_pin.clone())
    };
    let new_commit = revision(&root.join(target_id), Some(&old_commit));
    assert_ne!(new_commit, old_commit);
    let (refreshed_source, refreshed_pin) = fetch(&cache, old_pin.selection.clone(), Some(&old_pin), &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(refreshed_pin.commit, new_commit);
    session.install_library_source(target_id, Arc::new(refreshed_source)).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), placed_saved);

    let resolve_err = session.execute("library.resolve_part", &params).unwrap_err().to_string();
    assert!(resolve_err.contains("fetch the part again"), "{resolve_err}");
    let inspect_stale = session.libraries().inspect();
    let parts_problems = inspect_stale.as_array().unwrap().iter().find(|row| row["source"] == "parts").unwrap()["problems"].as_array().unwrap();
    assert!(parts_problems.iter().any(|p| p.as_str().is_some_and(|s| s.contains("fetch the part again"))), "{inspect_stale}");
    let place_err = session
        .apply(
            "schematic.place_part",
            &json!({"library": "parts-demo", "definition": "resistor", "definition_revision": 1,
                "package": "0603", "definition_digest": resolved1["digest"], "x_nm": 25000000, "y_nm": 0, "expected_revision": placed_rev}),
        )
        .unwrap_err()
        .to_string();
    assert!(place_err.contains("fetch the part again"), "{place_err}");
    assert_eq!(session.revision(), placed_rev);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), placed_saved);

    // Render the Parts Catalog while unreviewed: the part must be absent.
    app.parts.set_repeat(false);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 1000.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.key_press(egui::Key::A);
    h.run();
    assert!(h.query_by_label("Generic resistor").is_none(), "Unreviewed refreshed part must not appear in Parts Catalog");

    // Re-fetch and accept the new commit; catalog identity, generation, inspect(), and the open
    // PartsBrowser must all refresh so placement through the same Parts Catalog succeeds.
    let before_identity = h.state().session.libraries().cache_identity();
    let before_generation = h.state().session.libraries().generation();
    {
        let app = h.state_mut();
        app.library_sources.registered[target_idx].path = format!("git-snapshot:{}", serde_json::to_string(&refreshed_pin).unwrap());
        run_fetch(&mut app.library_sources, &app.session, false);
        app.library_sources.accept_part(&mut app.session).unwrap();
    }
    assert!(!Arc::ptr_eq(&before_identity, &h.state().session.libraries().cache_identity()));
    assert_ne!(h.state().session.libraries().generation(), before_generation);
    let inspect_clean = h.state().session.libraries().inspect();
    for source_id in ["parts", target_id] {
        let problems = inspect_clean.as_array().unwrap().iter().find(|row| row["source"] == source_id).unwrap()["problems"].as_array().unwrap();
        assert!(problems.is_empty(), "{source_id} still has problems: {problems:?}");
    }
    let resolved2 = h.state_mut().session.execute("library.resolve_part", &params).unwrap();
    assert_ne!(resolved2["digest"], resolved1["digest"]);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    assert!(h.state().session.revision() > placed_rev);
    assert_eq!(h.state().session.snapshot().unwrap().components().count(), 2);

    let existing_saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let existing_local: serde_json::Value = serde_json::from_slice(&existing_saved["library/project-items.json"]).unwrap();
    for pin in existing_local["git_pins"].as_array().unwrap() {
        let expected = if pin["key"]["kind"] == "symbol"
            && let Some((sym_commit, _)) = &symbols_init
        {
            sym_commit.as_str()
        } else {
            parts_commit.as_str()
        };
        assert_eq!(pin["repository"]["commit"].as_str(), Some(expected));
    }

    let mut fresh = Session::default();
    fresh.apply("project.new", &json!({"create_board": true})).unwrap();
    run_fetch(&mut h.state_mut().library_sources, &fresh, false);
    h.state_mut().library_sources.accept_part(&mut fresh).unwrap();
    let fresh_resolved = fresh.execute("library.resolve_part", &params).unwrap();
    fresh
        .apply(
            "schematic.place_part",
            &json!({"library": "parts-demo", "definition": "resistor", "definition_revision": 1,
                "package": "0603", "definition_digest": fresh_resolved["digest"], "x_nm": 0, "y_nm": 0, "expected_revision": fresh.revision()}),
        )
        .unwrap();
    let fresh_saved = encode_documents(fresh.snapshot().unwrap()).unwrap();
    let fresh_local: serde_json::Value = serde_json::from_slice(&fresh_saved["library/project-items.json"]).unwrap();
    for pin in fresh_local["git_pins"].as_array().unwrap() {
        let expected =
            if split { if pin["key"]["kind"] == "symbol" { new_commit.as_str() } else { parts_commit.as_str() } } else { new_commit.as_str() };
        assert_eq!(pin["repository"]["commit"].as_str(), Some(expected));
    }
}

/// Accepting already loaded sources must refresh the open catalog's selection so
/// placement uses the reviewed digest and pins the correct provider for each record.
#[test]
fn accepting_already_loaded_providers_refreshes_open_parts_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("cache");
    let mut app = PcbApp::default();
    app.parts.set_repeat(false);
    app.run("project.new", &json!({"create_board": true}));
    app.library_sources.git.test_cache = Some(cache.clone());
    app.library_sources.git.lease = Some(git::CacheLease::open(cache.clone()).unwrap());

    let create_and_load = |app: &mut PcbApp, id: &str, symbol: bool, part: bool| -> String {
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
            let mut record: serde_json::Value =
                serde_json::from_str(include_str!("../../../../../examples/native-parts/parts/resistor.json")).unwrap();
            let mut second = record["packages"]["0603"].clone();
            second["name"] = json!("Alternate");
            second["footprint"]["id"] = json!("alternate");
            record["packages"]["alternate"] = second;
            write("parts/resistor.json", &record.to_string());
        }
        let commit = revision(&repo, None);
        let selection = Selection { origin: repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
        let (source, snapshot) = fetch(&cache, selection, None, &AtomicBool::new(false), |_| {}).unwrap();
        app.session.install_library_source(id, Arc::new(source)).unwrap();
        app.library_sources.registered.push(Registration {
            source: id.into(),
            path: format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap()),
            name: id.into(),
            writable: false,
        });
        app.library_sources.fetch.chosen.insert(id.into());
        commit
    };

    let symbols_commit = create_and_load(&mut app, "symbols", true, false);
    let parts_commit = create_and_load(&mut app, "parts", false, true);

    // Open the Parts Catalog while both providers are already loaded (reviewed_digest = None).
    let mut h = Harness::builder().with_size(egui::vec2(1400., 1000.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.key_press(egui::Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");

    // Fetch and accept with both providers already loaded in the catalog.
    let before_identity = h.state().session.libraries().cache_identity();
    let before_generation = h.state().session.libraries().generation();
    {
        let app = h.state_mut();
        run_fetch(&mut app.library_sources, &app.session, false);
        // Accepting a verified snapshot ends an earlier failed read, as other successful loads do.
        let installed = app.session.libraries().source_generation("parts").unwrap();
        app.library_sources.kept.insert("parts".into(), installed);
        app.library_sources.statuses.insert("parts".into(), format!("Read failed{KEPT_LAST_LOADED}"));
        app.library_sources.accept_part(&mut app.session).unwrap();
        assert!(!app.library_sources.kept_last_loaded(app.session.libraries(), "parts"));
        assert_eq!(app.library_sources.statuses["parts"], "Available");
    }
    assert!(!Arc::ptr_eq(&before_identity, &h.state().session.libraries().cache_identity()));
    assert_ne!(h.state().session.libraries().generation(), before_generation);

    // Place through the same open PartsBrowser; it must use the updated reviewed digest.
    h.run();
    click(&mut h, "Generic resistor");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    assert_eq!(h.state().session.snapshot().unwrap().components().count(), 1);
    let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let local: serde_json::Value = serde_json::from_slice(&saved["library/project-items.json"]).unwrap();
    for pin in local["git_pins"].as_array().unwrap() {
        let expected = if pin["key"]["kind"] == "symbol" { symbols_commit.as_str() } else { parts_commit.as_str() };
        assert_eq!(pin["repository"]["commit"].as_str(), Some(expected));
    }
}

/// Reapplying the same reviewed substitute after reopen must leave the revision and
/// saved bytes unchanged even though review digests are session-only.
#[test]
fn variant_substitution_with_fetched_part_is_noop_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache = root.join("cache");
    let repo = root.join("parts");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "--quiet", "--template="], "");
    let write = |file: &str, text: &str| {
        let path = repo.join("native").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("library.json", include_str!("../../../../../examples/native-parts/library.json"));
    write("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json"));
    write("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json"));
    write("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json"));
    let base_part = include_str!("../../../../../examples/native-parts/parts/resistor.json");
    write("parts/resistor.json", base_part);
    let mut alt_part: serde_json::Value = serde_json::from_str(base_part).unwrap();
    alt_part["id"] = json!("resistor-alt");
    alt_part["name"] = json!("Alternate resistor");
    write("parts/resistor-alt.json", &alt_part.to_string());
    let _commit = revision(&repo, None);
    let selection = Selection { origin: repo.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let (_, snapshot) = fetch(&cache, selection, None, &AtomicBool::new(false), |_| {}).unwrap();

    let mut manager = Sources::default();
    manager.git.test_cache = Some(cache.clone());
    manager.git.lease = Some(git::CacheLease::open(cache).unwrap());
    manager.registered.push(Registration {
        source: "parts".into(),
        path: format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap()),
        name: "parts".into(),
        writable: false,
    });
    manager.fetch.chosen.insert("parts".into());

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    run_fetch(&mut manager, &session, false);
    manager.accept_part(&mut session).unwrap();
    run_fetch(&mut manager, &session, false);
    manager.fetch.preview.as_mut().unwrap().select(1);
    manager.accept_part(&mut session).unwrap();

    let base_resolved =
        session.execute("library.resolve_part", &json!({"library": "parts-demo", "definition": "resistor", "definition_revision": 1})).unwrap();
    session
        .apply(
            "schematic.place_part",
            &json!({"library": "parts-demo", "definition": "resistor", "definition_revision": 1,
                "package": "0603", "definition_digest": base_resolved["digest"], "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}),
        )
        .unwrap();
    let component = session.snapshot().unwrap().components().next().unwrap().id();
    session
        .apply("pcb.place_assigned_footprint", &json!({"component": component, "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}))
        .unwrap();
    let lite = "11111111-1111-4111-8111-111111111111";
    session.apply("project.create_variant", &json!({"variant": lite, "name": "Lite", "expected_revision": session.revision()})).unwrap();

    let alt_resolved =
        session.execute("library.resolve_part", &json!({"library": "parts-demo", "definition": "resistor-alt", "definition_revision": 1})).unwrap();
    let sub_params =
        json!({"library": "parts-demo", "definition": "resistor-alt", "definition_revision": 1, "definition_digest": alt_resolved["digest"]});
    let before_sub_rev = session.revision();
    session
        .apply(
            "project.set_variant_substitution",
            &json!({"variant": lite, "component": component, "substitute": sub_params, "expected_revision": before_sub_rev}),
        )
        .unwrap();
    assert_eq!(session.revision(), before_sub_rev + 1);

    // Save, reopen, and load the same reviewed Git catalog; setting the identical substitute again
    // must be a no-op (no new revision or undo step) even though reviewed_digest is not persisted.
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    run_fetch(&mut manager, &reopened, false);
    manager.fetch.preview.as_mut().unwrap().select(1);
    manager.accept_part(&mut reopened).unwrap();
    let reopened_alt =
        reopened.execute("library.resolve_part", &json!({"library": "parts-demo", "definition": "resistor-alt", "definition_revision": 1})).unwrap();
    let reopened_sub =
        json!({"library": "parts-demo", "definition": "resistor-alt", "definition_revision": 1, "definition_digest": reopened_alt["digest"]});
    let rev_before = reopened.revision();
    let saved_before = encode_documents(reopened.snapshot().unwrap()).unwrap();
    reopened
        .apply(
            "project.set_variant_substitution",
            &json!({"variant": lite, "component": component, "substitute": reopened_sub, "expected_revision": rev_before}),
        )
        .unwrap();
    assert_eq!(reopened.revision(), rev_before);
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved_before);
}
