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

fn git(root: &Path, args: &[&str], input: &str) -> String {
    let mut child = Command::new("git").current_dir(root).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn revision(root: &Path, parent: Option<&str>) -> String {
    git(root, &["add", "native"], "");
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
    let one = revision(&remote, None);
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
    let two = revision(&remote, Some(&conflict));
    git(&remote, &["update-ref", "refs/tags/release", &two], "");
    assert!(acquire(tag, Some(&release)).unwrap_err().contains("tag moved"));
    let (second, current) = acquire(selection.clone(), Some(&initial)).unwrap();
    assert_eq!(current.commit, two);
    session.install_library_source("git-demo", Arc::new(second)).unwrap();
    assert_eq!(session.libraries().search("Second resistor", Some(Kind::Part)).len(), 1);
    // Simulate restart from the personal locator alone. Revision one was omitted from two.
    let restored = serde_json::from_str(&serde_json::to_string(&current).unwrap()).unwrap();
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
    let edited = cache.join(serde_json::to_value(&current).unwrap()["digest"].as_str().unwrap());
    fs::write(&edited, "local edit").unwrap();
    assert!(acquire(selection.clone(), Some(&current)).unwrap_err().contains("local edits"));
    assert_eq!(fs::read_to_string(edited).unwrap(), "local edit");
    assert!(Selection { origin: "https://user@example.invalid/repo".into(), ..selection.clone() }.validate().is_err());
    assert!(Selection { reference: "HEAD".into(), ..selection }.validate().is_err());
}

#[test]
fn offline_restore_retries_dependent_after_refreshed_symbol_provider() {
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
    revision(&remote, None);
    let acquire = |name: &str, last| {
        let selection =
            Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: format!("native/{name}") };
        fetch(&cache, selection, last, &AtomicBool::new(false), |_| {}).unwrap().1
    };
    let provider = acquire("provider", None);
    let dependent = acquire("dependent", None);
    let refreshed = acquire("provider", Some(&provider));
    fs::remove_dir_all(remote).unwrap();
    let mut manager = Sources::default();
    for (name, snapshot) in [("dependent", dependent), ("provider", refreshed)] {
        manager.registered.push(Registration {
            source: name.into(),
            path: format!("git-snapshot:{}", serde_json::to_string(&snapshot).unwrap()),
            name: name.into(),
            writable: false,
        });
    }
    let mut manager = Sources::restore(Some(manager.storage_text()));
    manager.git.test_cache = Some(cache);
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    let start = std::time::Instant::now();
    while manager.job.is_some() || !manager.pending.is_empty() {
        assert!(start.elapsed().as_secs() < 10);
        manager.poll(&mut app.session, &ctx);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(manager.statuses["dependent"], "Available");
    assert_eq!(app.session.libraries().search("Generic resistor", Some(Kind::Part)).len(), 1);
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
