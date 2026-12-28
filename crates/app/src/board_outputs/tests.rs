use super::*;
use std::fs;

/// Build an immutable export capture, returning any archive error to the test.
fn capture(text: &str) -> Result<Archive, String> {
    Archive::new(&[pcbcraft_engine::board::fabrication::Output { name: "board.gbr".into(), contents: text.into() }])
}

/// A save aimed inside the open folder project writes nothing, and the project still opens.
#[test]
fn a_destination_inside_the_project_folder_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Project");
    let mut session = pcbcraft_engine::Session::default();
    session.apply("project.new", &serde_json::json!({})).unwrap();
    let documents = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    pcbcraft_storage::save(&root, None, &documents, &mut |_| Ok(())).unwrap();
    for name in ["out.epru", "sheets/out.epru"] {
        let path = root.join(name);
        assert!(publish_outside(&path, b"rows", Some(&root), None).is_err(), "{name}");
        // A project opened after the save started is protected too.
        let current = std::sync::RwLock::new(Some(root.clone()));
        assert!(publish_outside(&path, b"rows", None, Some(&current)).is_err(), "{name}");
        assert!(!path.exists(), "{name}");
    }
    pcbcraft_storage::preview(&root).unwrap();
    let outside = dir.path().join("out.epru");
    publish_outside(&outside, b"rows", Some(&root), None).unwrap();
    assert_eq!(fs::read(outside).unwrap(), b"rows");
}

/// Compare after rename: a case alias still names the new file, a separate hard link does not.
#[test]
fn destination_identity_follows_the_published_entry() {
    let dir = tempfile::tempdir().unwrap();
    let latest = dir.path().join("Board.zip");
    let other = dir.path().join("board.zip");
    fs::write(&latest, b"first").unwrap();
    let aliases = other.exists();
    let link = dir.path().join("link.zip");
    fs::hard_link(&latest, &link).unwrap();
    publish_archive_with_sync(&other, b"second", sync_directory).unwrap();
    let mut reported = other.clone();
    match_destination(&mut reported, latest.clone());
    assert_eq!(reported, if aliases { latest } else { other.clone() });
    match_destination(&mut reported, link.clone());
    assert_ne!(reported, link);
    fs::create_dir(dir.path().join("sub")).unwrap();
    let mut alternate = dir.path().join("sub/../board.zip");
    match_destination(&mut alternate, other.clone());
    assert_eq!(alternate, other);
}

/// Ordinary re-export replaces the same selected ZIP with the complete new capture and leaves
/// no companion or staging file. An old sidecar neither blocks the replacement nor changes.
#[test]
fn publish_one_zip_and_reexport_at_the_same_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chosen.zip");
    let first = capture("first\n").unwrap();
    let replacement = capture("replacement\n").unwrap();
    assert_ne!(first.bytes(), replacement.bytes());
    for archive in [&first, &replacement] {
        publish_archive_with_sync(&path, archive.bytes(), sync_directory).unwrap();
        assert_eq!(fs::read(&path).unwrap(), archive.bytes());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    let legacy = dir.path().join("chosen.zip.manifest.json");
    fs::write(&legacy, b"old companion").unwrap();
    publish_archive_with_sync(&path, first.bytes(), sync_directory).unwrap();
    assert_eq!(fs::read(&path).unwrap(), first.bytes());
    assert_eq!(fs::read(&legacy).unwrap(), b"old companion");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

/// The browser request passes the entire capture once, with its suggested name and ZIP MIME
/// type. Bridge errors are reported, not promoted to success; no browser runs in this test.
#[test]
fn browser_requests_one_zip_and_propagates_failure() {
    let archive = capture("one download\n").unwrap();
    for response in [Ok(()), Err("bridge refused")] {
        let mut calls = 0;
        let result = request_file_download("board.zip", archive.bytes(), |bytes, name, media_type| {
            calls += 1;
            assert_eq!(bytes, archive.bytes());
            assert_eq!(name, "board.zip");
            assert_eq!(media_type, "application/zip");
            response
        });
        assert_eq!(calls, 1);
        if response.is_ok() {
            assert!(matches!(result, Ok(Outcome::DownloadRequested)));
        } else {
            assert!(result.unwrap_err().contains("bridge refused"));
        }
    }
}

/// Captured tests use the real one-slot completion queue, including cancellation, failure and
/// disconnection. Every completed outcome releases the slot for another export.
#[test]
fn completion_releases_the_export_slot_on_every_outcome() {
    let ctx = egui::Context::default();
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({"name":"Outputs","create_board":true})).unwrap();
    let source =
        Source { board: session.project().unwrap().board_target().unwrap(), opening: session.history_root_revision(), kind: Kind::Fabrication };
    let destination = Path::new("board.zip");
    let mut exports = Exports::default();
    for result in [Ok(Outcome::Saved(destination.to_owned())), Ok(Outcome::DownloadRequested), Ok(Outcome::Cancelled), Err("save failed".into())] {
        exports.start(&ctx, source, "board.zip".into(), capture("archive").unwrap(), None, false).unwrap();
        assert!(exports.busy());
        assert!(exports.poll().is_none());
        assert_eq!(
            exports.start(&ctx, source, "overlap.zip".into(), capture("").unwrap(), None, false).unwrap_err(),
            "Finish the current fabrication export first."
        );
        let saved = matches!(&result, Ok(Outcome::Saved(_)));
        let cancelled = matches!(&result, Ok(Outcome::Cancelled));
        let requested = matches!(&result, Ok(Outcome::DownloadRequested));
        exports.complete_captured(result).unwrap();
        let completed = exports.poll().unwrap();
        assert_eq!(completed.kind, Kind::Fabrication);
        assert!(exports.take_auto_open(&session, false).is_none());
        assert_eq!(matches!(&completed.result, Ok(Outcome::Saved(_))), saved);
        assert_eq!(matches!(&completed.result, Ok(Outcome::Cancelled)), cancelled);
        assert_eq!(matches!(&completed.result, Ok(Outcome::DownloadRequested)), requested);
        assert_eq!(exports.latest(&session), Some(destination));
        if !saved && !cancelled && !requested {
            assert_eq!(completed.result.unwrap_err(), "save failed");
        }
        assert!(!exports.busy());
        assert!(exports.poll().is_none());
    }
    exports.start(&ctx, source, "board.zip".into(), capture("").unwrap(), None, false).unwrap();
    drop(exports.completion.take());
    assert_eq!(exports.poll().unwrap().result.unwrap_err(), "The fabrication export stopped before reporting its result.");
    assert!(!exports.busy());
    assert_eq!(exports.latest(&session), Some(destination));
    session.open_snapshot(session.snapshot().unwrap());
    assert_eq!(exports.latest(&session), None);
}

/// A BOM and placement save shares the one slot but is named as such, and never becomes the
/// fabrication destination that Manufacturing reviews.
#[test]
fn assembly_exports_share_the_slot_without_becoming_the_latest_fabrication() {
    let ctx = egui::Context::default();
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({"name":"Outputs","create_board":true})).unwrap();
    let source = Source { board: session.project().unwrap().board_target().unwrap(), opening: session.history_root_revision(), kind: Kind::Assembly };
    let mut exports = Exports::default();
    exports.start(&ctx, source, "board-assembly.zip".into(), capture("").unwrap(), None, true).unwrap();
    assert_eq!(
        exports.start(&ctx, source, "again.zip".into(), capture("").unwrap(), None, false).unwrap_err(),
        "Finish the current BOM and placement export first."
    );
    exports.complete_captured(Ok(Outcome::Saved("board-assembly.zip".into()))).unwrap();
    let completed = exports.poll().unwrap();
    assert!(matches!(completed, Completed { kind: Kind::Assembly, result: Ok(Outcome::Saved(_)) }));
    assert!(exports.take_auto_open(&session, false).is_none());
    assert_eq!(exports.latest(&session), None);
    exports.start(&ctx, source, "board-assembly.zip".into(), capture("").unwrap(), None, false).unwrap();
    drop(exports.completion.take());
    assert_eq!(exports.poll().unwrap().result.unwrap_err(), "The BOM and placement export stopped before reporting its result.");

    // A BOM ZIP saved elsewhere keeps the fabrication destination; saved over it, it clears it.
    let fabrication = Source { kind: Kind::Fabrication, ..source };
    exports.start(&ctx, fabrication, "board.zip".into(), capture("").unwrap(), None, true).unwrap();
    exports.complete_captured(Ok(Outcome::Saved("board.zip".into()))).unwrap();
    let completed = exports.poll().unwrap();
    assert!(completed.result.is_ok());
    assert!(exports.take_auto_open(&session, true).is_none());
    for (path, latest) in [("board-assembly.zip", Some(Path::new("board.zip"))), ("board.zip", None)] {
        exports.start(&ctx, source, path.into(), capture("").unwrap(), None, false).unwrap();
        exports.complete_captured(Ok(Outcome::Saved(path.into()))).unwrap();
        assert!(exports.poll().unwrap().result.is_ok());
        assert_eq!(exports.latest(&session), latest, "{path}");
        assert!(exports.take_auto_open(&session, true).is_none());
    }
    assert!(exports.take_auto_open(&session, false).is_none(), "overwriting the ZIP also drops the request");
}

/// Only the latest saved fabrication can open, even when a newer run opted out.
#[test]
fn a_new_fabrication_save_supersedes_the_deferred_open() {
    let ctx = egui::Context::default();
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({"name":"Outputs","create_board":true})).unwrap();
    let source =
        Source { board: session.project().unwrap().board_target().unwrap(), opening: session.history_root_revision(), kind: Kind::Fabrication };
    let mut exports = Exports::default();
    for enabled in [true, false] {
        for (name, open) in [("first.zip", true), ("second.zip", enabled)] {
            exports.start(&ctx, source, name.into(), capture("").unwrap(), None, open).unwrap();
            exports.complete_captured(Ok(Outcome::Saved(name.into()))).unwrap();
            exports.poll().unwrap().result.unwrap();
            assert!(exports.take_auto_open(&session, true).is_none());
        }
        assert_eq!(exports.take_auto_open(&session, false).map(|(path, _)| path), enabled.then(|| "second.zip".into()));
        assert!(exports.take_auto_open(&session, false).is_none());
        assert_eq!(exports.latest(&session), Some(Path::new("second.zip")));
    }
}

/// A BOM file needs no board: it shares the one slot under its own name, is never the
/// fabrication destination, and asks the browser for the MIME type of its extension.
#[test]
fn bom_files_share_the_slot_and_name_their_media_type() {
    let ctx = egui::Context::default();
    let mut exports = Exports::default();
    exports.start_file(&ctx, Kind::Bom, "Sensor-BOM.csv".into(), b"a,b\r\n".to_vec(), None).unwrap();
    assert_eq!(exports.start_file(&ctx, Kind::Bom, "x.csv".into(), Vec::new(), None).unwrap_err(), "Finish the current BOM export first.");
    assert_eq!(exports.captured_file, Some(("Sensor-BOM.csv".to_owned(), b"a,b\r\n".to_vec())));
    exports.complete_captured(Ok(Outcome::Saved("Sensor-BOM.csv".into()))).unwrap();
    assert!(matches!(exports.poll(), Some(Completed { kind: Kind::Bom, result: Ok(Outcome::Saved(_)) })));
    assert!(exports.take_auto_open(&Session::default(), false).is_none());
    assert!(!exports.busy());
    assert_eq!(exports.latest(&Session::default()), None);
    for (name, media) in [
        ("a.csv", "text/csv"),
        ("a.tsv", "text/tab-separated-values"),
        ("a.html", "text/html"),
        ("a.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        ("a.pdf", "application/pdf"),
        ("a.zip", "application/zip"),
    ] {
        assert_eq!(media_type(name), media);
    }
}

/// A directory-sync failure occurs after a complete replacement, is reported to the owner, and
/// leaves no temporary files behind. A refused non-file destination is untouched.
#[test]
fn publish_reports_post_rename_sync_errors_and_preserves_invalid_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.zip");
    fs::write(&path, b"old").unwrap();
    let ctx = egui::Context::default();
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({"name":"Outputs","create_board":true})).unwrap();
    let source =
        Source { board: session.project().unwrap().board_target().unwrap(), opening: session.history_root_revision(), kind: Kind::Fabrication };
    let mut exports = Exports::default();
    exports.start(&ctx, source, "board.zip".into(), capture("").unwrap(), None, true).unwrap();
    exports.complete_captured(Ok(Outcome::Saved(path.clone()))).unwrap();
    exports.poll().unwrap().result.unwrap();
    assert!(exports.take_auto_open(&session, true).is_none());
    assert_eq!(exports.latest(&session), Some(path.as_path()));
    let binding = std::sync::Arc::downgrade(&exports.latest.as_ref().unwrap().binding);
    exports.start(&ctx, source, "board.zip".into(), capture("").unwrap(), None, false).unwrap();
    let error = publish_archive_with_sync(&path, b"complete replacement", |parent| {
        assert_eq!(parent, dir.path());
        assert_eq!(fs::read(&path).unwrap(), b"complete replacement");
        Err(std::io::Error::other("injected directory sync failure"))
    })
    .unwrap_err();
    exports.completion.take().unwrap().send(Err(error)).unwrap();
    let error = exports.poll().unwrap().result.unwrap_err();
    assert!(error.contains("Archive published") && error.contains("injected directory sync failure"));
    assert!(!exports.busy());
    assert!(binding.upgrade().is_none());
    assert!(exports.take_auto_open(&session, false).is_none());
    assert_eq!(exports.latest(&session), None);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let folder = dir.path().join("folder.zip");
    fs::create_dir(&folder).unwrap();
    let refused = publish_archive_with_sync(&folder, b"refused", sync_directory).unwrap_err();
    assert!(refused.message.contains("not a regular file"));
    assert!(refused.replaced.is_none());
    assert!(folder.is_dir());
    assert_eq!(fs::read(&path).unwrap(), b"complete replacement");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

/// Each child has its own umask, avoiding unsafe or process-global permission changes in the
/// concurrent test runner. New archives match ordinary creation; overwrites retain prior modes.
#[cfg(unix)]
#[test]
fn archive_permissions_follow_umask_and_preserve_overwrites() {
    for mask in ["027", "077"] {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sh")
            .args(["-c", "umask \"$1\"; shift; exec \"$@\"", "archive-permissions", mask])
            .arg(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "board_outputs::tests::archive_permission_probe", "--nocapture"])
            .env("PCBCRAFT_ARCHIVE_PERMISSIONS_ROOT", dir.path())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if child.try_wait().unwrap().is_none() {
            child.kill().unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{mask}: {} {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    }
}

/// Child entry point for a shell-scoped umask; it never changes the test runner's own umask.
#[cfg(unix)]
#[test]
#[ignore = "helper for archive_permissions_follow_umask_and_preserve_overwrites"]
fn archive_permission_probe() {
    use std::os::unix::fs::PermissionsExt;
    let Some(root) = std::env::var_os("PCBCRAFT_ARCHIVE_PERMISSIONS_ROOT") else { return };
    let root = std::path::PathBuf::from(root);
    let ordinary = root.join("ordinary.zip");
    fs::write(&ordinary, b"ordinary").unwrap();
    let archive = root.join("fabrication.zip");
    publish_archive_with_sync(&archive, b"new archive", sync_directory).unwrap();
    assert_eq!(fs::metadata(&archive).unwrap().permissions().mode() & 0o777, fs::metadata(&ordinary).unwrap().permissions().mode() & 0o777);
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o664)).unwrap();
    publish_archive_with_sync(&archive, b"replacement", sync_directory).unwrap();
    assert_eq!(fs::metadata(&archive).unwrap().permissions().mode() & 0o777, 0o664);
    assert_eq!(fs::read(&archive).unwrap(), b"replacement");
}

/// Package folder publication shares the single fabrication export slot: while one publish is
/// running, a second Create, Replace or ZIP export is refused with the same busy message, and
/// every completed outcome releases the slot without disturbing the last saved fabrication ZIP.
#[test]
fn package_publish_busy_slot_refuses_second_publish_and_reports_outcomes() {
    let ctx = egui::Context::default();
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({"name":"Outputs","create_board":true})).unwrap();
    session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let target = session.project().unwrap().board_target().unwrap();
    let layers = session.project().unwrap().board_view(target).unwrap().layers();
    let top = layers.iter().find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).unwrap().id;
    let recipe = uuid::Uuid::from_u128(0x42);
    session
        .apply(
            pcbcraft_engine::SET_OUTPUT_RECIPE,
            &serde_json::json!({
                "recipe": recipe,
                "expected_revision": session.revision(),
                "content": {
                    "name": "Fabrication",
                    "board": target.board,
                    "units": "mm",
                    "file_stem": "pkg",
                    "gerber_layers": [top],
                    "drill": false
                }
            }),
        )
        .unwrap();
    let run = session.export_fabrication_recipe(&serde_json::json!({"board": target.board, "recipe": recipe})).unwrap();
    let source = Source { board: target, opening: session.history_root_revision(), kind: Kind::Fabrication };
    let zip_path = Path::new("board.zip");
    let mut exports = Exports::default();
    exports.start(&ctx, source, "board.zip".into(), capture("zip").unwrap(), None, false).unwrap();
    exports.complete_captured(Ok(Outcome::Saved(zip_path.to_owned()))).unwrap();
    assert!(matches!(exports.poll(), Some(Completed { kind: Kind::Fabrication, result: Ok(Outcome::Saved(_)) })));
    assert_eq!(exports.latest(&session), Some(zip_path));

    let view = crate::editor_view::ViewId(1);
    let opening = session.history_root_revision();
    let folder = PathBuf::from("pkg");
    for outcome in [
        Ok(Outcome::Saved(folder.clone())),
        Ok(Outcome::SavedWithWarning("syncing failed".into())),
        Ok(Outcome::Cancelled),
        Err("publish failed".into()),
    ] {
        exports.start_package(&ctx, view, opening, "pkg".into(), run.clone(), None).unwrap();
        assert!(exports.busy());
        let (stem, captured_run, mode) = exports.captured_package.as_ref().expect("package publish captured");
        assert_eq!(stem, "pkg");
        assert_eq!(captured_run.record().recipe, recipe);
        assert_eq!(*mode, package::PackageMode::Create);
        assert_eq!(
            exports.start_package(&ctx, view, opening, "pkg".into(), run.clone(), None).unwrap_err(),
            "Finish the current fabrication export first."
        );
        assert_eq!(
            exports
                .start_package_replace(&ctx, view, opening, folder.clone(), package::PackageGeneration::dummy_for_test(), run.clone(), None)
                .unwrap_err(),
            "Finish the current fabrication export first."
        );
        assert_eq!(
            exports.start(&ctx, source, "overlap.zip".into(), capture("overlap").unwrap(), None, false).unwrap_err(),
            "Finish the current fabrication export first."
        );
        exports.complete_captured(outcome).unwrap();
        let Completed { kind, result } = exports.poll().unwrap();
        assert_eq!(kind, Kind::FabricationPackage);
        assert!(result.is_ok() || result.unwrap_err() == "publish failed");
        assert!(!exports.busy());
        assert_eq!(exports.latest(&session), Some(zip_path), "folder publishes leave the last saved fabrication ZIP intact");
    }
}

#[cfg(target_os = "linux")]
#[test]
/// Reject the working folder, its descendants and aliases; allow a sibling or an unset root.
fn package_destinations_exclude_the_working_folder_and_aliases() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("working");
    let sheets = root.join("sheets");
    fs::create_dir_all(&sheets).unwrap();
    let alias = parent.path().join("alias");
    std::os::unix::fs::symlink(&sheets, &alias).unwrap();
    for path in [&root, &root.join("pkg"), &sheets.join("pkg"), &alias, &alias.join("pkg")] {
        assert!(check_package_destination(path, Some(&root)).unwrap_err().contains("outside the open project"));
    }
    check_package_destination(&parent.path().join("working-sibling"), Some(&root)).unwrap();
    check_package_destination(&sheets.join("pkg"), None).unwrap();
}

/// The folder picker avoids defaulting to the project's parent when `<parent>/<stem>`
/// would target the open project directory itself, while keeping other sibling stems convenient.
#[test]
fn package_picker_initial_directory_avoids_targeting_project_root() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("controller");
    fs::create_dir(&root).unwrap();
    assert_eq!(package_picker_initial_directory(None, "controller"), None);
    assert_eq!(package_picker_initial_directory(Some(&root), "controller"), None);
    assert_eq!(package_picker_initial_directory(Some(&root), "controller-fab"), Some(parent.path().to_owned()));
}

/// Updating the coordinated working folder after export setup prevents publication from
/// landing inside the newly adopted project directory.
#[cfg(target_os = "linux")]
#[test]
fn coordinated_working_folder_blocks_publish_into_newly_adopted_project() {
    use std::os::unix::fs::PermissionsExt;
    let parent = tempfile::Builder::new().permissions(fs::Permissions::from_mode(0o700)).tempdir().unwrap();
    fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let adopted_root = parent.path().join("adopted-project");
    let sheets = adopted_root.join("sheets");
    fs::create_dir_all(&sheets).unwrap();
    fs::set_permissions(&adopted_root, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&sheets, fs::Permissions::from_mode(0o700)).unwrap();

    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({"name":"Outputs","create_board":true})).unwrap();
    session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let target = session.project().unwrap().board_target().unwrap();
    let layers = session.project().unwrap().board_view(target).unwrap().layers();
    let top = layers.iter().find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).unwrap().id;
    let recipe = uuid::Uuid::from_u128(0x43);
    session
        .apply(
            pcbcraft_engine::SET_OUTPUT_RECIPE,
            &serde_json::json!({
                "recipe": recipe,
                "expected_revision": session.revision(),
                "content": {
                    "name": "Fabrication",
                    "board": target.board,
                    "units": "mm",
                    "file_stem": "pkg",
                    "gerber_layers": [top],
                    "drill": false
                }
            }),
        )
        .unwrap();
    let run = session.export_fabrication_recipe(&serde_json::json!({"board": target.board, "recipe": recipe})).unwrap();

    // Initially untitled (no working folder), then a folder save adopts `adopted_root`.
    let working_folder = std::sync::RwLock::new(None);
    *working_folder.write().unwrap() = Some(adopted_root.clone());
    let view = crate::editor_view::ViewId(1);
    let opening = session.history_root_revision();
    let err = publish_package_at(view, opening, sheets.join("pkg"), run, package::PackageMode::Create, None, &working_folder).unwrap_err();
    assert!(err.contains("outside the open project"), "{err}");
    assert!(!sheets.join("pkg").exists());
    assert_eq!(fs::read_dir(&sheets).unwrap().count(), 0);
}

/// Output Setup's folder-publish availability disables with the platform stub reason on non-Linux
/// native targets and asks the user to save first for unsaved or modified recipes on Linux.
#[test]
fn folder_publish_state_enforces_platform_and_saved_recipe_rules() {
    use crate::output_setup::folder_publish_state;

    assert_eq!(folder_publish_state(false, true, true, false, true), (false, Some(package::UNSUPPORTED_PLATFORM_REASON)));
    assert_eq!(folder_publish_state(false, true, true, false, false), (false, Some(package::UNSUPPORTED_PLATFORM_REASON)));
    assert_eq!(folder_publish_state(true, true, true, false, false), (false, Some("Save the recipe first.")));
    assert_eq!(folder_publish_state(true, true, true, false, true), (true, None));
    assert_eq!(folder_publish_state(true, true, true, true, true), (false, None));
    assert_eq!(folder_publish_state(true, false, true, false, true), (false, None));
    assert_eq!(folder_publish_state(true, true, false, false, true), (false, None));
}
