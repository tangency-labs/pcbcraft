//! Exercise the transport against actual Git refs, with no network or global Git identity.
use super::*;
use pcbcraft_storage::library::git::{Selection, fetch};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
};

/// Run fixture Git with inherited `GIT_*` variables removed and system, global and
/// ignore files isolated from the user. Feed stdin and return trimmed UTF-8 stdout;
/// command or I/O failures fail the test.
pub(in crate::native_sources) fn git(root: &Path, args: &[&str], input: &str) -> String {
    let empty_config = root.parent().unwrap_or(root).join("empty.gitconfig");
    if !empty_config.exists() {
        fs::write(&empty_config, "").unwrap();
    }
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let mut child = command
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", &empty_config)
        .env("GIT_CONFIG_GLOBAL", &empty_config)
        .arg("-c")
        .arg(format!("core.excludesFile={}", empty_config.display()))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Stage the native fixture, point `stable` at a commit with the given optional
/// parent and return its ID so tests can distinguish a saved pin from a later tip.
pub(in crate::native_sources) fn revision(root: &Path, parent: Option<&str>) -> String {
    git(root, &["add", "native"], "");
    commit_index(root, parent)
}

fn commit_index(root: &Path, parent: Option<&str>) -> String {
    let tree = git(root, &["write-tree"], "");
    let parent = parent.map(|id| format!("parent {id}\n")).unwrap_or_default();
    let fixture = "Fixture <fixture@example.invalid> 1700000000 +0000";
    let commit = git(
        root,
        &["hash-object", "-w", "-t", "commit", "--stdin"],
        &format!("tree {tree}\n{parent}author {fixture}\ncommitter {fixture}\n\nNative revision\n"),
    );
    git(root, &["update-ref", "refs/heads/stable", &commit], "");
    commit
}

#[test]
fn git_catalog_placement_refresh_failures_and_offline_pins() {
    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "--quiet", "--template="], "");
    for (path, text) in [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
    ] {
        let path = remote.join("native").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let assessment = remote.join("native/lifecycle-assertions/assessment.json");
    fs::create_dir_all(assessment.parent().unwrap()).unwrap();
    let mut assertion = json!({
        "format":"pcbcraft-lifecycle-assertion/1", "address":{"library":"parts-demo","id":"assessment","revision":1},
        "target":{"library":"parts-demo","kind":"symbol","id":"resistor","revision":1},
        "scheme":{"library":"parts-demo","id":"review","revision":1},
        "state":"draft","reason":"Awaiting review","provenance":{"publisher":"Demo"}
    });
    fs::write(&assessment, assertion.to_string()).unwrap();
    // macOS refuses this filename on disk. Git's quoted index format stores the raw
    // byte in the remote tree, so the reader still has to ignore the non-UTF-8 note.
    git(&remote, &["add", "native"], "");
    let note = git(&remote, &["hash-object", "-w", "--stdin"], "ignored");
    git(&remote, &["update-index", "--index-info"], &format!("100644 {note}\t\"native/notes-\\377.txt\"\n"));
    let one = commit_index(&remote, None);
    git(&remote, &["update-ref", "refs/tags/release", &one], "");
    let selection = Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let tag = Selection { reference: "refs/tags/release".into(), ..selection.clone() };
    let cancel = AtomicBool::new(false);
    let acquire = |s: Selection, last| fetch(&cache, s, last, &cancel, |_| {});
    let (first, initial) = acquire(selection.clone(), None).unwrap();
    let (_, release) = acquire(tag.clone(), None).unwrap();
    assert_eq!(initial.commit, one);
    let mut app = PcbApp::default();
    app.parts.set_repeat(false);
    app.run("project.new", &json!({"create_board":true}));
    app.session.install_library_source("git-demo", Arc::new(first)).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400., 1000.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.key_press(egui::Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");
    h.get_by_role_and_label(egui::Role::ComboBox, "Package").click();
    h.run();
    click(&mut h, "Unassigned");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    h.state_mut().begin_native_part_properties(component);
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Package").click();
    h.run();
    click(&mut h, "0603");
    click(&mut h, "Apply");
    let session = &mut h.state_mut().session;
    let pinned = session.snapshot().unwrap();
    let saved = encode_documents(pinned.clone()).unwrap();
    let local: serde_json::Value = serde_json::from_slice(&saved["library/project-items.json"]).unwrap();
    let pins = local["git_pins"].as_array().unwrap();
    assert_eq!(pins.len(), 4, "{pins:?}");
    for pin in pins {
        assert_eq!(pin["repository"]["commit"], one);
        assert_eq!(pin["repository"]["origin"], selection.origin);
        assert_eq!(pin["repository"]["folder"], "native");
        assert!(pin["path"].as_str().unwrap().ends_with(".json"));
        assert_eq!(pin["definition_sha256"].as_str().unwrap().len(), 64);
    }
    for (field, value) in [
        ("/repository/origin", "https://user@example.invalid/demo"),
        ("/repository/commit", "HEAD"),
        ("/repository/folder", "../native"),
        ("/repository/snapshot_sha256", "invalid"),
        ("/definition_sha256", &"0".repeat(64)[..]),
        ("/path", "symbols/unrelated.json"),
        ("/key/id", "unrelated"),
    ] {
        let mut altered = local.clone();
        *altered["git_pins"][0].pointer_mut(field).unwrap() = json!(value);
        let mut bad = saved.clone();
        bad.insert("library/project-items.json".into(), serde_json::to_vec(&altered).unwrap());
        assert!(decode_documents(&bad).is_err(), "accepted {field}");
    }
    let mut duplicate = local.clone();
    duplicate["git_pins"].as_array_mut().unwrap().push(pins[0].clone());
    let mut bad = saved.clone();
    bad.insert("library/project-items.json".into(), serde_json::to_vec(&duplicate).unwrap());
    assert!(decode_documents(&bad).is_err());
    let part = remote.join("native/parts/resistor.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&part).unwrap()).unwrap();
    record["name"] = json!("Second resistor");
    fs::write(&part, record.to_string()).unwrap();
    let conflict = revision(&remote, Some(&one));
    assert!(acquire(selection.clone(), Some(&initial)).unwrap_err().contains("Conflicting"));
    record["revision"] = json!(2);
    fs::write(&part, record.to_string()).unwrap();
    fs::remove_file(&assessment).unwrap();
    let two = revision(&remote, Some(&conflict));
    git(&remote, &["update-ref", "refs/tags/release", &two], "");
    assert!(acquire(tag, Some(&release)).unwrap_err().contains("tag moved"));
    let writer = crate::native_sources::git::CacheLease::open(cache.clone()).unwrap();
    let peer = crate::native_sources::git::CacheLease::open(cache.clone()).unwrap();
    let (second, current) = acquire(selection.clone(), Some(&initial)).unwrap();
    // A stale peer tries to collect between persistence and adoption.
    peer.prune(std::slice::from_ref(&initial), &cancel);
    current.reopen(&cache).unwrap();
    drop((peer, writer));
    assert_eq!(current.commit, two);
    session.install_library_source("git-demo", Arc::new(second)).unwrap();
    assert_eq!(session.libraries().search("Second resistor", Some(Kind::Part)).len(), 1);
    // Simulate restart from the personal locator alone. Revision one was omitted from two.
    let restored = serde_json::from_str(&serde_json::to_string(&current).unwrap()).unwrap();
    assertion["reason"] = json!("Changed without a new revision");
    fs::write(&assessment, assertion.to_string()).unwrap();
    revision(&remote, Some(&two));
    assert!(acquire(selection.clone(), Some(&restored)).unwrap_err().contains("Conflicting Git lifecycle assertion"));
    fs::remove_file(&assessment).unwrap();
    record["revision"] = json!(1);
    fs::write(&part, record.to_string()).unwrap();
    revision(&remote, Some(&two));
    assert!(acquire(selection.clone(), Some(&restored)).unwrap_err().contains("Conflicting"));
    record["revision"] = json!(3);
    record["packages"]["0603"]["mapping"]["1"] = json!(["missing"]);
    fs::write(&part, record.to_string()).unwrap();
    revision(&remote, Some(&two));
    let rejected = acquire(selection.clone(), Some(&current))
        .and_then(|(bad, _)| session.install_library_source("git-demo", Arc::new(bad)).map_err(|e| e.to_string()));
    assert!(rejected.is_err());
    git(&remote, &["update-ref", "refs/heads/stable", &one], "");
    assert!(acquire(selection.clone(), Some(&current)).is_err());
    let stop = AtomicBool::new(false);
    assert!(
        fetch(&cache, selection.clone(), Some(&current), &stop, |stage| if stage.starts_with("Fetching") {
            stop.store(true, std::sync::atomic::Ordering::Relaxed)
        })
        .unwrap_err()
        .contains("cancelled")
    );
    fs::remove_dir_all(&remote).unwrap();
    assert!(acquire(selection.clone(), Some(&current)).is_err());
    assert_eq!(current.reopen(&cache).unwrap().items().len(), 4);
    assert!(Arc::ptr_eq(&pinned, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    assert_eq!(session.libraries().search("Second resistor", Some(Kind::Part)).len(), 1);
    {
        use crate::native_sources::git::{CacheLease, PREFIX};
        let lease = CacheLease::open(cache.clone()).unwrap();
        let locator = |s| format!("{PREFIX}{}", serde_json::to_string(s).unwrap());
        let durable = json!([{"source":"git-demo", "path":locator(&initial)}]).to_string();
        let mut manager = Sources::restore(Some(durable));
        manager.registered[0].path = locator(&current);
        manager.saving_git_sources();
        manager.saving_git_sources(); // Neither write is known to have reached disk.
        lease.prune(&manager.cleanup_roots(None).unwrap(), &cancel);
        initial.reopen(&cache).unwrap();
        current.reopen(&cache).unwrap();

        let stale = Sources::restore(Some("[]".into()));
        let other = CacheLease::open(cache.clone()).unwrap();
        let roots = stale.cleanup_roots(None).unwrap();
        other.prune(&roots, &cancel);
        current.reopen(&cache).unwrap();
        drop(lease);
        other.prune(&roots, &cancel); // The first instance may have saved before it exited.
        current.reopen(&cache).unwrap();
    }
    let exclusive = crate::native_sources::git::CacheLease::open(cache.clone()).unwrap();
    exclusive.prune(&[release.clone(), current.clone()], &cancel);
    initial.reopen(&cache).unwrap(); // The tag still shares this digest.
    exclusive.prune(std::slice::from_ref(&current), &cancel);
    assert!(initial.reopen(&cache).is_err());
    current.reopen(&cache).unwrap();
    let edited = cache.join(serde_json::to_value(&current).unwrap()["digest"].as_str().unwrap());
    fs::write(&edited, "local edit").unwrap();
    assert!(acquire(selection.clone(), Some(&current)).unwrap_err().contains("local edits"));
    assert_eq!(fs::read_to_string(edited).unwrap(), "local edit");
    assert!(Selection { origin: "https://user@example.invalid/repo".into(), ..selection.clone() }.validate().is_err());
    assert!(Selection { reference: "HEAD".into(), ..selection }.validate().is_err());
}

#[test]
fn moved_git_records_keep_their_identity_across_folders_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "--quiet", "--template="], "");
    for folder in ["a", "b"] {
        let path = remote.join("native").join(folder);
        fs::create_dir_all(path.join("symbols")).unwrap();
        fs::create_dir_all(path.join("lifecycle-assertions")).unwrap();
        fs::write(path.join("library.json"), include_str!("../../../../../examples/native-parts/library.json")).unwrap();
    }
    let symbol = include_str!("../../../../../examples/native-parts/symbols/resistor.json");
    let assertion = json!({
        "format":"pcbcraft-lifecycle-assertion/1", "address":{"library":"parts-demo","id":"assessment","revision":1},
        "target":{"library":"parts-demo","kind":"symbol","id":"resistor","revision":1},
        "scheme":{"library":"parts-demo","id":"review","revision":1},
        "state":"draft","reason":"Awaiting review","provenance":{"publisher":"Demo"}
    })
    .to_string();
    let a = remote.join("native/a");
    let b = remote.join("native/b");
    let item = "symbols/resistor.json";
    let assessment = "lifecycle-assertions/assessment.json";
    fs::write(a.join(item), symbol).unwrap();
    fs::write(a.join(assessment), &assertion).unwrap();
    let one = revision(&remote, None);
    let acquire = |folder: &str, last| {
        let selection =
            Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: format!("native/{folder}") };
        fetch(&cache, selection, last, &AtomicBool::new(false), |_| {}).unwrap()
    };
    let (first, original) = acquire("a", None);
    let (empty, prior) = acquire("b", None);
    let mut live = PcbApp::default();
    live.session.install_library_source("a", Arc::new(first)).unwrap();
    live.session.install_library_source("b", Arc::new(empty)).unwrap();
    fs::remove_file(a.join(item)).unwrap();
    fs::remove_file(a.join(assessment)).unwrap();
    fs::write(b.join(item), symbol.replace("Resistor", "Changed resistor")).unwrap();
    fs::write(b.join(assessment), &assertion).unwrap();
    let two = revision(&remote, Some(&one));
    let (removed, refreshed) = acquire("a", Some(&original));
    live.session.install_library_source("a", Arc::new(removed)).unwrap();
    let changed_item = acquire("b", Some(&prior));
    fs::write(b.join(item), symbol).unwrap();
    fs::write(b.join(assessment), assertion.replace("Awaiting review", "Changed reason")).unwrap();
    let three = revision(&remote, Some(&two));
    let changed_assertion = acquire("b", Some(&prior));
    fs::write(b.join(assessment), assertion).unwrap();
    revision(&remote, Some(&three));
    let unchanged = acquire("b", Some(&prior));
    fs::remove_dir_all(&remote).unwrap();
    let mut offline = PcbApp::default();
    offline.session.install_library_source("a", Arc::new(refreshed.reopen(&cache).unwrap())).unwrap();
    offline.session.install_library_source("b", Arc::new(prior.reopen(&cache).unwrap())).unwrap();
    let ctx = egui::Context::default();
    for app in [&mut live, &mut offline] {
        assert_eq!(app.session.libraries().highest_revision("parts-demo", Kind::Symbol, "resistor"), 1);
        let manager = &mut app.library_sources;
        manager.registered.push(Registration {
            source: "b".into(),
            path: format!("git-snapshot:{}", serde_json::to_string(&prior).unwrap()),
            name: "Demo".into(),
            writable: false,
        });
        let before = manager.storage_text();
        let generation = app.session.libraries().generation();
        for (source, snapshot) in [&changed_item, &changed_assertion, &unchanged] {
            let (send, receive) = mpsc::channel();
            manager.git.active = Some(Arc::default());
            manager.statuses.insert("b".into(), "Fetching".into());
            manager.job = Some(Job {
                generation,
                installing: false,
                source: "b".into(),
                previous_status: Some("Available".into()),
                receive,
                picked: None,
                empty: None,
                startup: false,
                git_locator: None,
            });
            let path = format!("git-snapshot:{}", serde_json::to_string(snapshot).unwrap());
            send.send(Ok(Some((Arc::new(source.clone()), Some(path.clone()), false)))).unwrap();
            manager.poll(&mut app.session, &ctx);
            let found = app.session.libraries().latest_symbol("parts-demo", "resistor");
            if snapshot.commit == unchanged.1.commit {
                assert!(found.is_some());
                assert_eq!(manager.registered[0].path, path);
            } else {
                assert!(manager.statuses["b"].contains("Conflicting Git revision history"));
                assert!(found.is_none());
                assert_eq!(app.session.libraries().generation(), generation);
                assert_eq!(manager.storage_text(), before);
            }
        }
    }
}

/// A deferred tie picks the earlier ID. Removing it frees the other snapshot on the next poll.
#[test]
fn offline_restore_retries_after_removing_the_winner() {
    let mut manager = Sources::default();
    let mut session = Session::default();
    let ctx = egui::Context::default();
    for id in ["first", "second"] {
        let mut docs = documents();
        let symbol = docs.get_mut("symbols/resistor.json").unwrap();
        *symbol = symbol.replace("Workshop resistor", id);
        let mut source = NativeSource::load(&docs).unwrap();
        source.set_git_origin(sources::GitOrigin {
            origin: "https://example.invalid/workshop.git".into(),
            commit: "a".repeat(40),
            folder: id.into(),
            snapshot_sha256: "b".repeat(64),
        });
        source.extend_git_history(Default::default()).unwrap();
        manager.deferred.insert(id.into(), Arc::new(source));
    }
    manager.poll(&mut session, &ctx);
    assert_eq!(manager.deferred.len(), 1);
    assert_eq!(manager.statuses["first"], "Available");
    assert!(manager.statuses["second"].contains("Conflicting"));
    assert_eq!(session.libraries().search("first", Some(Kind::Symbol)).len(), 1);
    manager.remove("first", &mut session);
    manager.poll(&mut session, &ctx);
    assert!(manager.deferred.is_empty());
    assert_eq!(manager.statuses["second"], "Available");
    assert_eq!(session.libraries().search("second", Some(Kind::Symbol)).len(), 1);
}

/// I5 Joint load: a cached dependent that did not load on its own restores once its cached
/// provider loads, both when the provider is installed later and when the app reopens offline
/// with both registered, and the placed part still resolves to the same definition.
#[test]
fn offline_restore_resolves_mutually_dependent_registrations() {
    check_provider_refresh(false);
}

#[test]
fn git_refresh_preserves_folder_consumers_live_and_offline() {
    check_provider_refresh(true);
}

fn check_provider_refresh(folder_consumer: bool) {
    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "--quiet", "--template="], "");
    for (path, text) in [
        ("provider/library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("provider/symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("dependent/library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("dependent/footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("dependent/categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("dependent/parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
    ] {
        let path = remote.join("native").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let one = revision(&remote, None);
    let acquire = |name: &str, last| {
        let selection =
            Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: format!("native/{name}") };
        fetch(&cache, selection, last, &AtomicBool::new(false), |_| {}).unwrap().1
    };
    let provider = acquire("provider", None);
    let (dependent, locator) = if folder_consumer {
        let folder = root.path().join("dependent");
        fs::rename(remote.join("native/dependent"), &folder).unwrap();
        (pcbcraft_storage::library::load(&folder).unwrap(), folder.to_str().unwrap().to_owned())
    } else {
        let snapshot = acquire("dependent", None);
        (snapshot.reopen(&cache).unwrap(), format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap()))
    };
    let mut live = PcbApp::default();
    live.session.install_library_source("provider", Arc::new(provider.reopen(&cache).unwrap())).unwrap();
    live.session.install_library_source("dependent", Arc::new(dependent)).unwrap();
    let mut part: serde_json::Value = serde_json::from_str(include_str!("../../../../../examples/native-parts/parts/resistor.json")).unwrap();
    part["id"] = json!("additional");
    part["name"] = json!("Additional resistor");
    let parts = remote.join("native/provider/parts");
    fs::create_dir_all(&parts).unwrap();
    fs::write(parts.join("additional.json"), part.to_string()).unwrap();
    let two = revision(&remote, Some(&one));
    let refreshed = acquire("provider", Some(&provider));
    live.session.install_library_source("provider", Arc::new(refreshed.reopen(&cache).unwrap())).unwrap();
    let mut manager = Sources::default();
    let provider_path = format!("git-snapshot:{}", serde_json::to_string(&refreshed).unwrap());
    for (name, path) in [("dependent", locator), ("provider", provider_path)] {
        manager.registered.push(Registration { source: name.into(), path, name: name.into(), writable: false });
    }
    live.run("project.new", &json!({"create_board":true}));
    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let resolved = live.session.execute("library.resolve_part", &reference).unwrap();
    live.session
        .apply(
            "schematic.place_part",
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":resolved["digest"],
                "x_nm":0,"y_nm":0,"expected_revision":live.session.revision()}),
        )
        .unwrap();
    let saved = encode_documents(live.session.snapshot().unwrap()).unwrap();
    let local: serde_json::Value = serde_json::from_slice(&saved["library/project-items.json"]).unwrap();
    let pins = local["git_pins"].as_array().unwrap();
    if folder_consumer {
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0]["repository"]["commit"], two);
    } else {
        assert!(pins.len() >= 3);
    }
    let before = manager.storage_text();
    let generation = live.session.libraries().generation();
    // A manifest alone is valid, but publishing it would strand the dependent part.
    fs::remove_file(parts.join("additional.json")).unwrap();
    fs::remove_file(remote.join("native/provider/symbols/resistor.json")).unwrap();
    revision(&remote, Some(&two));
    let removed = acquire("provider", Some(&refreshed));
    let path = format!("git-snapshot:{}", serde_json::to_string(&removed).unwrap());
    let (send, receive) = mpsc::channel();
    manager.git.active = Some(Arc::default());
    manager.statuses.insert("provider".into(), "Fetching".into());
    manager.job = Some(Job {
        generation,
        installing: false,
        source: "provider".into(),
        previous_status: Some("Available".into()),
        receive,
        picked: None,
        empty: None,
        startup: false,
        git_locator: None,
    });
    send.send(Ok(Some((Arc::new(removed.reopen(&cache).unwrap()), Some(path), false)))).unwrap();
    let ctx = egui::Context::default();
    manager.poll(&mut live.session, &ctx);
    assert!(manager.can_add());
    assert_ne!(manager.statuses["provider"], "Available");
    assert_eq!(manager.storage_text(), before);
    assert_eq!(live.session.libraries().generation(), generation);
    assert_eq!(live.session.execute("library.resolve_part", &reference).unwrap(), resolved);
    let after = encode_documents(live.session.snapshot().unwrap()).unwrap();
    assert_eq!(after["library/project-items.json"], saved["library/project-items.json"]);
    fs::remove_dir_all(remote).unwrap();
    if !folder_consumer {
        let mut late = Sources::restore(Some(manager.storage_text()));
        late.git.test_cache = Some(cache.clone());
        late.pending.retain(|r| r.source == "dependent");
        let mut offline = PcbApp::default();
        let start = std::time::Instant::now();
        while late.job.is_some() || !late.pending.is_empty() {
            assert!(start.elapsed().as_secs() < 10);
            late.poll(&mut offline.session, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(late.deferred.contains_key("dependent"));
        offline.session.install_library_source("provider", Arc::new(provider.reopen(&cache).unwrap())).unwrap();
        late.poll(&mut offline.session, &ctx);
        assert!(late.deferred.is_empty());
        assert_eq!(late.statuses["dependent"], "Available");
        assert_eq!(offline.session.execute("library.resolve_part", &reference).unwrap(), resolved);
    }
    let mut manager = Sources::restore(Some(manager.storage_text()));
    manager.git.test_cache = Some(cache);
    let mut app = PcbApp::default();
    let start = std::time::Instant::now();
    while manager.job.is_some() || !manager.pending.is_empty() {
        assert!(start.elapsed().as_secs() < 10);
        manager.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(manager.statuses["dependent"], "Available");
    assert_eq!(manager.statuses["provider"], "Available");
    assert_eq!(app.session.execute("library.resolve_part", &reference).unwrap(), resolved);
    assert_eq!(app.session.libraries().search("Additional resistor", Some(Kind::Part)).len(), 1);
    assert_eq!(app.session.libraries().search("Generic resistor", Some(Kind::Part)).len(), 1);
}

#[test]
fn standalone_git_symbol_keeps_its_category_across_refresh_and_offline_reopen() {
    for split in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let remote = root.path().join("upstream");
        let cache = root.path().join("snapshots");
        fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "--quiet", "--template="], "");
        let symbols = if split { "symbols" } else { "provider" };
        for (folder, path, text) in [
            (symbols, "library.json", include_str!("../../../../../examples/native-parts/library.json")),
            (symbols, "symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
            ("provider", "library.json", include_str!("../../../../../examples/native-parts/library.json")),
            ("provider", "categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ] {
            let path = remote.join("native").join(folder).join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let one = revision(&remote, None);
        let acquire = |name: &str, last| {
            let selection =
                Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: format!("native/{name}") };
            fetch(&cache, selection, last, &AtomicBool::new(false), |_| {}).unwrap()
        };
        let mut app = PcbApp::default();
        let mut manager = Sources::default();
        let mut install = |name: &str| {
            let (source, snapshot) = acquire(name, None);
            app.session.install_library_source(name, Arc::new(source)).unwrap();
            let path = format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap());
            manager.registered.push(Registration { source: name.into(), path, name: name.into(), writable: false });
            snapshot
        };
        if split {
            install(symbols);
        }
        let provider = install("provider");
        app.run("project.new", &json!({}));
        let symbol = app.session.libraries().symbol("parts-demo", "resistor", 1).unwrap();
        let digest = sources::symbol_digest(&symbol).unwrap();
        if split {
            let mut mixed = PcbApp::default();
            mixed.run("project.new", &json!({}));
            mixed.session.install_library_source("symbols", Arc::new(acquire(symbols, None).0)).unwrap();
            let folder = pcbcraft_storage::library::load(&remote.join("native/provider")).unwrap();
            mixed.session.install_library_source("folder", Arc::new(folder)).unwrap();
            mixed
                .session
                .apply(
                    "schematic.place_symbol",
                    &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
                "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":mixed.session.revision()}),
                )
                .unwrap();
            let docs = encode_documents(mixed.session.snapshot().unwrap()).unwrap();
            let local: serde_json::Value = serde_json::from_slice(&docs["library/project-items.json"]).unwrap();
            assert_eq!(local["git_pins"].as_array().unwrap().len(), 1);
            assert_eq!(local["symbol_categories"].as_array().unwrap().len(), 1);
            assert_eq!(encode_documents(decode_documents(&docs).unwrap()).unwrap(), docs);
        }
        app.session
            .apply(
                "schematic.place_symbol",
                &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
            "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        let saved = encode_documents(app.session.snapshot().unwrap()).unwrap();
        let mut local: serde_json::Value = serde_json::from_slice(&saved["library/project-items.json"]).unwrap();
        let pins = local["git_pins"].as_array().unwrap();
        assert_eq!(pins.len(), 2);
        for (path, folder) in [("symbols/resistor.json", symbols), ("categories/resistor.json", "provider")] {
            let pin = pins.iter().find(|pin| pin["path"] == path).unwrap();
            assert_eq!(pin["repository"]["folder"], format!("native/{folder}"));
            assert_eq!(pin["repository"]["origin"], remote.to_str().unwrap());
            assert_eq!(pin["repository"]["commit"], one);
        }
        local["symbol_categories"][0]["name"] = json!("Altered");
        let mut bad = saved.clone();
        bad.insert("library/project-items.json".into(), serde_json::to_vec(&local).unwrap());
        assert!(decode_documents(&bad).is_err());
        let before = manager.storage_text();
        let generation = app.session.libraries().generation();
        fs::remove_file(remote.join("native/provider/categories/resistor.json")).unwrap();
        revision(&remote, Some(&one));
        let (removed, snapshot) = acquire("provider", Some(&provider));
        let path = format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap());
        let (send, receive) = mpsc::channel();
        manager.git.active = Some(Arc::default());
        manager.job = Some(Job {
            generation,
            installing: false,
            source: "provider".into(),
            previous_status: Some("Available".into()),
            receive,
            picked: None,
            empty: None,
            startup: false,
            git_locator: None,
        });
        send.send(Ok(Some((Arc::new(removed), Some(path), false)))).unwrap();
        let ctx = egui::Context::default();
        manager.poll(&mut app.session, &ctx);
        assert!(manager.can_add());
        assert_eq!(manager.storage_text(), before);
        assert_eq!(app.session.libraries().generation(), generation);
        let binding = symbol.category.as_ref().unwrap();
        let category = app.session.libraries().category(&binding.definition).unwrap();
        binding.validate_category(&category).unwrap();
        fs::remove_dir_all(remote).unwrap();
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        let mut manager = Sources::restore(Some(before));
        manager.git.test_cache = Some(cache);
        let mut offline = PcbApp::default();
        let start = std::time::Instant::now();
        while manager.job.is_some() || !manager.pending.is_empty() {
            assert!(start.elapsed().as_secs() < 10);
            manager.poll(&mut offline.session, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(offline.session.libraries().category(&binding.definition).unwrap(), category);
        assert_eq!(offline.session.libraries().symbol("parts-demo", "resistor", 1).unwrap(), symbol);
    }
}

#[test]
fn git_inspection_retains_only_latest_unregistered_failure() {
    let mut app = PcbApp::default();
    let manager = &mut app.library_sources;
    let ctx = egui::Context::default();
    manager.registered.push(Registration { source: "saved".into(), path: "git-snapshot:old".into(), name: "Demo".into(), writable: false });
    manager.statuses.insert("saved".into(), "Available".into());
    manager.statuses.insert("folder".into(), "Unrelated".into());
    for n in 0..64 {
        let source = manager.next_source(&app.session);
        let (send, receive) = mpsc::channel();
        manager.git.active = Some(Arc::default());
        manager.statuses.insert(source.clone(), "Fetching".into());
        manager.job = Some(Job {
            generation: app.session.libraries().generation(),
            installing: false,
            source: source.clone(),
            previous_status: None,
            receive,
            picked: None,
            empty: None,
            startup: false,
            git_locator: None,
        });
        if n % 2 == 0 {
            send.send(Err("x".repeat(2048))).unwrap();
        }
        drop(send);
        manager.poll(&mut app.session, &ctx);
        let inspection = manager.git_status();
        assert_eq!(inspection["sources"].as_object().unwrap().len(), 2);
        assert_eq!(inspection["sources"]["saved"], "Available");
        assert!(inspection["sources"][&source].as_str().unwrap().len() <= 512);
        assert_eq!(manager.statuses.len(), 3);
    }
}

/// The last good catalog survives a transport error and cancellation after the
/// worker has sent a replacement but before the UI has polled the result.
#[test]
fn git_worker_preserves_registration_on_auth_error_and_late_cancel() {
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    let original = Arc::new(NativeSource::load(&documents()).unwrap());
    app.session.install_library_source("git-demo", original.clone()).unwrap();
    app.library_sources.registered.push(Registration {
        source: "git-demo".into(),
        path: "git-snapshot:old".into(),
        name: "Workshop".into(),
        writable: false,
    });
    let before = app.library_sources.storage_text();
    let generation = app.session.libraries().generation();
    for late_cancel in [false, true] {
        let (send, receive) = mpsc::channel();
        let manager = &mut app.library_sources;
        manager.git.active = Some(Arc::default());
        manager.statuses.insert("git-demo".into(), "Fetching".into());
        manager.job = Some(Job {
            generation,
            installing: false,
            source: "git-demo".into(),
            previous_status: Some("Available".into()),
            receive,
            picked: None,
            empty: None,
            startup: false,
            git_locator: None,
        });
        if late_cancel {
            send.send(Ok(Some((original.clone(), Some("git-snapshot:new".into()), false)))).unwrap();
            manager.cancel_git().unwrap();
        } else {
            send.send(Err("Git authentication failed".into())).unwrap();
        }
        manager.poll(&mut app.session, &ctx);
        assert_eq!(manager.storage_text(), before);
        assert_eq!(app.session.libraries().generation(), generation);
        assert_eq!(app.session.libraries().search("Workshop", Some(Kind::Symbol)).len(), 1);
        assert!(manager.can_add());
    }
}

/// A staged Git connection preview is protected from cache pruning while open, released when the
/// preview ends or is orphaned, and re-verified on disk before Save so a deleted or locally edited
/// cache file is refused without changing the catalog or saved registrations.
#[test]
fn staged_git_preview_survives_prune_and_verifies_cache_before_save() {
    use crate::native_sources::connection::{Flow, PreviewOutcome, Provider, Staged};
    use crate::native_sources::git::{CacheLease, snapshot_details};

    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "--quiet", "--template="], "");
    for (path, text) in [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
    ] {
        let path = remote.join("native").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    revision(&remote, None);

    let selection = Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let lease = CacheLease::open(cache.clone()).unwrap();
    let ctx = egui::Context::default();
    let cancel = AtomicBool::new(false);

    let mut app = PcbApp::default();
    app.set_git_cache_lease(Some(lease.clone()));

    // 1. A ready preview populates staged_preview and keeps its cache file protected from prune().
    let generation = app.session.libraries().generation();
    let source_id = app.library_sources.next_source(&app.session);
    app.library_sources.start_git_preview(&ctx, generation, source_id, selection.clone()).unwrap();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10, "timed out waiting for Git preview");
        app.library_sources.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let PreviewOutcome::Ready(preview) = app.library_sources.git.preview_outcome.take().expect("preview outcome") else {
        panic!("expected Ready preview");
    };
    let snapshot = app.library_sources.git.staged_preview.clone().expect("staged preview snapshot");
    let digest = serde_json::to_value(&snapshot).unwrap()["digest"].as_str().unwrap().to_owned();
    let cache_file = cache.join(&digest);
    assert!(cache_file.is_file());
    let roots = app.library_sources.cleanup_roots(None).unwrap();
    assert!(roots.iter().any(|entry| entry.same_file(&snapshot)));
    lease.prune(&roots, &cancel);
    snapshot.reopen(&cache).unwrap();

    // 2. Delivering a preview into Dialog::AddConnection keeps it protected across poll_library_sources;
    //    closing the dialog clears staged_preview so prune() reclaims the unreferenced cache file.
    app.dialog = Dialog::AddConnection(Box::new(Flow::for_provider(Provider::Git)));
    let generation = app.session.libraries().generation();
    let source_id = app.library_sources.next_source(&app.session);
    app.library_sources.start_git_preview(&ctx, generation, source_id, selection.clone()).unwrap();
    assert!(app.library_sources.git.staged_preview.is_none(), "starting a new preview must clear prior staged_preview");
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10, "timed out waiting for dialog Git preview");
        app.poll_library_sources(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(matches!(&app.dialog, Dialog::AddConnection(flow) if flow.has_staged_preview()));
    assert!(app.library_sources.git.staged_preview.is_some());
    lease.prune(&app.library_sources.cleanup_roots(None).unwrap(), &cancel);
    snapshot.reopen(&cache).unwrap();

    app.dialog = Dialog::None;
    app.poll_library_sources(&ctx);
    assert!(app.library_sources.git.staged_preview.is_none());
    lease.prune(&app.library_sources.cleanup_roots(None).unwrap(), &cancel);
    assert!(!cache_file.exists(), "pruning after preview closes must reclaim unreferenced snapshot");

    // 3. An orphaned preview outcome (dialog closed before worker finishes) clears staged_preview.
    let generation = app.session.libraries().generation();
    let source_id = app.library_sources.next_source(&app.session);
    app.library_sources.start_git_preview(&ctx, generation, source_id, selection).unwrap();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10, "timed out waiting for orphaned Git preview");
        app.poll_library_sources(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.library_sources.git.staged_preview.is_none(), "orphaned preview must not stay pinned");
    assert!(cache_file.is_file());

    // 4. An orphaned background Save (with no open AddConnection preview dialog) leaves
    //    registrations, catalog generation and staged_preview untouched.
    let before_generation = app.session.libraries().generation();
    let Staged::Git(staged) = &preview.staged;
    app.start_git_save(&ctx, staged).unwrap();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10, "timed out waiting for orphaned Git save");
        app.poll_library_sources(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.poll_library_sources(&ctx);
    assert!(app.library_sources.registered.is_empty());
    assert_eq!(app.session.libraries().generation(), before_generation);
    assert!(app.library_sources.git.staged_preview.is_none());

    // 5. Background Save refuses when the staged cache file has local edits or is missing on disk,
    //    and cancellation preserves existing registrations, catalog generation and the edited file.
    let saved_bytes = fs::read(&cache_file).unwrap();
    let run_background_save = |app: &mut PcbApp, cancel_immediately: bool| {
        if let Dialog::AddConnection(flow) = &mut app.dialog {
            flow.begin_save_for_test();
        }
        app.start_git_save(&ctx, staged).unwrap();
        assert!(app.library_sources.busy(), "Save verification must run on a background worker");
        if cancel_immediately {
            app.library_sources.cancel_git().unwrap();
        }
        let start = std::time::Instant::now();
        while app.library_sources.busy() {
            assert!(start.elapsed().as_secs() < 10, "timed out waiting for background Git save");
            app.poll_library_sources(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.poll_library_sources(&ctx);
    };

    // Re-stage a live preview dialog so poll_library_sources delivers background Save outcomes to it.
    app.dialog = Dialog::AddConnection(Box::new(Flow::for_provider(Provider::Git)));
    let generation = app.session.libraries().generation();
    let source_id = app.library_sources.next_source(&app.session);
    app.library_sources.start_git_preview(&ctx, generation, source_id, snapshot.selection.clone()).unwrap();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10, "timed out waiting for preview before save checks");
        app.poll_library_sources(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(matches!(&app.dialog, Dialog::AddConnection(flow) if flow.has_staged_preview()));

    fs::write(&cache_file, "local edit").unwrap();
    run_background_save(&mut app, false);
    let Dialog::AddConnection(flow) = &app.dialog else { panic!("dialog must stay open on edited cache error") };
    let edited_err = flow.save_error().expect("expected edited cache save error");
    assert!(edited_err.contains("local edits"), "unexpected edit error: {edited_err}");
    assert!(app.library_sources.registered.is_empty());
    assert_eq!(app.session.libraries().generation(), before_generation);
    assert_eq!(fs::read_to_string(&cache_file).unwrap(), "local edit");

    fs::remove_file(&cache_file).unwrap();
    run_background_save(&mut app, false);
    let Dialog::AddConnection(flow) = &app.dialog else { panic!("dialog must stay open on missing cache error") };
    let missing_err = flow.save_error().expect("expected missing cache save error");
    assert!(missing_err.contains("unavailable"), "unexpected missing error: {missing_err}");
    assert!(app.library_sources.registered.is_empty());
    assert_eq!(app.session.libraries().generation(), before_generation);

    // Cancelling an in-flight background Save leaves registrations and catalog unchanged.
    fs::write(&cache_file, &saved_bytes).unwrap();
    run_background_save(&mut app, true);
    let Dialog::AddConnection(flow) = &app.dialog else { panic!("dialog must stay open on cancelled save") };
    assert!(flow.save_error().is_some_and(|e| e.contains("cancelled")));
    assert!(app.library_sources.registered.is_empty());
    assert_eq!(app.session.libraries().generation(), before_generation);
    assert!(app.library_sources.git.staged_preview.is_some());

    // 6. With the intact cache file restored, background Save succeeds, closes the dialog, clears
    //    staged_preview (now protected via registered), survives pruning and reopens offline.
    run_background_save(&mut app, false);
    assert!(matches!(app.dialog, Dialog::None));
    assert!(app.library_sources.git.staged_preview.is_none());
    assert_eq!(app.library_sources.registered.len(), 1);
    let saved_snapshot = snapshot_details(&app.library_sources.registered[0].path).unwrap();
    lease.prune(&app.library_sources.cleanup_roots(None).unwrap(), &cancel);
    assert_eq!(saved_snapshot.reopen(&cache).unwrap().items().len(), 4);
}

/// A verified startup Git cache snapshot survives an unrelated catalog generation change while in
/// flight (for example toggling a built-in library preference) without needing a remote Git fetch,
/// and never overwrites a live source later installed under the same ID.
#[test]
fn startup_git_cache_revalidates_across_unrelated_generation_change_and_respects_live_occupant() {
    use crate::native_sources::git::{CacheLease, PREFIX};

    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "--quiet", "--template="], "");
    for (rel, text) in [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
    ] {
        let path = remote.join("native").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    revision(&remote, None);
    let selection = Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let cancel = AtomicBool::new(false);
    let (_, snapshot) = fetch(&cache, selection, None, &cancel, |_| {}).unwrap();
    // Remote becomes unavailable offline.
    fs::remove_dir_all(&remote).unwrap();

    let locator = format!("{PREFIX}{}", serde_json::to_string(&snapshot).unwrap());
    let saved = json!([{"source": "git-startup", "path": locator, "name": "Native Parts Demo"}]).to_string();

    // 1. Unrelated built-in preference change bumps catalog generation while the startup cache read
    //    is in flight; the verified snapshot still installs against the current catalog.
    let mut app = PcbApp { library_sources: Sources::restore(Some(saved.clone())), ..Default::default() };
    app.library_sources.git.test_cache = Some(cache.clone());
    app.set_git_cache_lease(Some(CacheLease::open(cache.clone()).unwrap()));
    let ctx = egui::Context::default();
    app.library_sources.poll(&mut app.session, &ctx);
    assert!(app.library_sources.job.is_some(), "startup cache read should be in flight");
    // Unrelated catalog change increments generation while the startup read is still in flight.
    app.session.set_builtin_library_enabled("basic-components", false).unwrap();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10);
        app.library_sources.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(app.library_sources.statuses.get("git-startup").map(String::as_str), Some("Available"));
    assert!(!app.session.libraries().source_items("git-startup").is_empty());

    // 2. If a live engine load installs a different source under the same ID while startup cache
    //    read is in flight, the stale startup snapshot must not overwrite the live occupant, and
    //    stays deferred so removing the temporary live occupant restores the Git snapshot offline.
    let mut app = PcbApp { library_sources: Sources::restore(Some(saved.clone())), ..Default::default() };
    app.library_sources.git.test_cache = Some(cache.clone());
    app.set_git_cache_lease(Some(CacheLease::open(cache.clone()).unwrap()));
    app.library_sources.poll(&mut app.session, &ctx);
    assert!(app.library_sources.job.is_some());
    let live_docs = documents();
    app.session.execute(sources::LOAD, &json!({"source": "git-startup", "documents": live_docs})).unwrap();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10);
        app.library_sources.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.library_sources.poll(&mut app.session, &ctx);
    let loaded = app.session.libraries().inspect();
    let row = loaded.as_array().unwrap().iter().find(|s| s["source"] == "git-startup").unwrap();
    assert_eq!(row["library"], "workshop", "live engine source must not be overwritten by startup Git cache");
    assert_eq!(row["available"], true);
    assert!(app.library_sources.deferred.contains_key("git-startup"));

    // Engine-only removal of the temporary live occupant lets the saved Git connection restore
    // offline on the next poll without contacting the deleted remote.
    app.session.execute(sources::REMOVE, &json!({"source": "git-startup"})).unwrap();
    app.library_sources.poll(&mut app.session, &ctx);
    let loaded = app.session.libraries().inspect();
    let row = loaded.as_array().unwrap().iter().find(|s| s["source"] == "git-startup").unwrap();
    assert_eq!(row["library"], "parts-demo");
    assert_eq!(row["available"], true);
    assert!(row["git"].is_object());
    assert_eq!(app.library_sources.statuses.get("git-startup").map(String::as_str), Some("Available"));
    assert!(app.library_sources.deferred.is_empty());

    // 3. If a live engine source already occupies the saved ID before startup pops `pending`, a
    //    missing cache file does not mark the live source unavailable or bump its generation; once
    //    the live occupant is removed, the queued startup read runs normally.
    let cache_file = fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_str().is_some_and(|name| name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())))
        .unwrap()
        .path();
    let saved_cache_bytes = fs::read(&cache_file).unwrap();
    fs::remove_file(&cache_file).unwrap();
    let mut app = PcbApp { library_sources: Sources::restore(Some(saved)), ..Default::default() };
    app.library_sources.git.test_cache = Some(cache.clone());
    app.set_git_cache_lease(Some(CacheLease::open(cache.clone()).unwrap()));
    app.session.execute(sources::LOAD, &json!({"source": "git-startup", "documents": documents()})).unwrap();
    let live_gen = app.session.libraries().generation();
    app.library_sources.poll(&mut app.session, &ctx);
    assert!(app.library_sources.job.is_none(), "pending startup read should skip an ID occupied by a live source");
    assert!(app.session.libraries().has_available_source("git-startup"));
    assert_eq!(app.session.libraries().generation(), live_gen);

    // Even if a startup Git cache read is already in flight with a missing cache file when a live
    // source occupies the same ID, the Err arm must not mark the live source unavailable.
    app.library_sources.load_path("git-startup".into(), locator, &ctx, live_gen).unwrap();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10);
        app.library_sources.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.session.libraries().has_available_source("git-startup"));
    assert_eq!(app.session.libraries().generation(), live_gen);

    // Restoring the cache file and removing the temporary live occupant lets the pending startup
    // registration load offline.
    fs::write(&cache_file, &saved_cache_bytes).unwrap();
    app.session.execute(sources::REMOVE, &json!({"source": "git-startup"})).unwrap();
    app.library_sources.poll(&mut app.session, &ctx);
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10);
        app.library_sources.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let loaded = app.session.libraries().inspect();
    let row = loaded.as_array().unwrap().iter().find(|s| s["source"] == "git-startup").unwrap();
    assert_eq!(row["library"], "parts-demo");
    assert_eq!(row["available"], true);
}

/// Refresh records the cache verification outcome for the checked locator even when an unrelated
/// catalog generation change discards the stale refresh result, and never applies that outcome to
/// a removed or replaced locator.
#[test]
fn git_refresh_records_cache_verification_across_unrelated_generation_change() {
    use crate::native_sources::git::{CacheLease, PREFIX};

    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "--quiet", "--template="], "");
    for (rel, text) in [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
    ] {
        let path = remote.join("native").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    revision(&remote, None);
    let selection = Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let cancel = AtomicBool::new(false);
    let (source, snapshot) = fetch(&cache, selection, None, &cancel, |_| {}).unwrap();
    let snapshot_json = serde_json::to_string(&snapshot).unwrap();
    let locator = format!("{PREFIX}{snapshot_json}");
    let cache_file = fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_str().is_some_and(|name| name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())))
        .unwrap()
        .path();
    let original_cache = fs::read(&cache_file).unwrap();

    let mut app = PcbApp::default();
    app.library_sources.git.test_cache = Some(cache.clone());
    app.set_git_cache_lease(Some(CacheLease::open(cache).unwrap()));
    app.session.install_library_source("git-refresh", Arc::new(source)).unwrap();
    app.library_sources.registered.push(Registration {
        source: "git-refresh".into(),
        path: locator,
        name: "Native Parts Demo".into(),
        writable: false,
    });
    app.library_sources.statuses.insert("git-refresh".into(), "Available".into());
    let ctx = egui::Context::default();

    // 1. Local cache edit detected during Refresh + unrelated built-in toggle before polling:
    //    stale refresh result is discarded, but cache_unverified is recorded for the matching locator.
    fs::write(&cache_file, "edited locally").unwrap();
    let before_gen = app.session.libraries().generation();
    app.library_sources.refresh_git(&ctx, before_gen, "git-refresh".into(), &snapshot_json).unwrap();
    app.session.set_builtin_library_enabled("basic-components", false).unwrap();
    let toggled_gen = app.session.libraries().generation();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10);
        app.library_sources.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(app.session.libraries().generation(), toggled_gen);
    assert!(app.library_sources.is_git_cache_unverified("git-refresh"));

    // 2. Restoring the cache and refreshing across another unrelated generation change clears
    //    cache_unverified while still discarding stale fetched data.
    fs::write(&cache_file, &original_cache).unwrap();
    app.library_sources.refresh_git(&ctx, toggled_gen, "git-refresh".into(), &snapshot_json).unwrap();
    app.session.set_builtin_library_enabled("basic-components", true).unwrap();
    let restored_gen = app.session.libraries().generation();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10);
        app.library_sources.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(app.session.libraries().generation(), restored_gen);
    assert!(!app.library_sources.is_git_cache_unverified("git-refresh"));

    // 3. If the registration was replaced with a different locator before polling, the stale
    //    worker's cache failure must NOT mark the replacement locator unverified.
    fs::write(&cache_file, "edited again").unwrap();
    app.library_sources.refresh_git(&ctx, restored_gen, "git-refresh".into(), &snapshot_json).unwrap();
    app.library_sources.registered[0].path = format!("{PREFIX}{{\"replaced\":true}}");
    app.session.set_builtin_library_enabled("basic-components", false).unwrap();
    let start = std::time::Instant::now();
    while app.library_sources.busy() {
        assert!(start.elapsed().as_secs() < 10);
        app.library_sources.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!app.library_sources.is_git_cache_unverified("git-refresh"));
}
