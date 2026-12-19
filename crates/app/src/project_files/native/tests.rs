//! Native storage acceptance tests. The operating system picker is bypassed
//! by supplying its selected path to the same file worker code.

use std::sync::{Barrier, mpsc};

use pcbcraft_engine::{
    MOVE_SYMBOL, PLACE_FOOTPRINT, Session,
    persistence::{MAX_DOCUMENT_BYTES, decode, encode_packed},
    schematic::Point,
};
use serde_json::{Value, json};

use super::*;
use crate::project_files::{Job, ProjectFiles, Update};

const TWO_RESISTORS: &[u8] = include_bytes!("../../../tests/fixtures/two-resistors.pc");
const STEP: i64 = 1_270_000;
const R2_X: i64 = 25_400_000;

/// Prefer the local project directory, fall back to the last Open directory, and let the
/// platform choose when both are unavailable.
#[test]
fn open_picker_uses_the_first_available_directory() {
    let current = tempfile::tempdir().unwrap();
    let remembered = tempfile::tempdir().unwrap();
    let missing = current.path().join("missing");
    for (directories, expected) in [
        ([Some(current.path()), Some(remembered.path())], Some(current.path())),
        ([Some(missing.as_path()), Some(remembered.path())], Some(remembered.path())),
        ([None, Some(missing.as_path())], None),
    ] {
        let result = open(directories, |actual| {
            assert_eq!(actual, expected);
            None
        });
        assert!(matches!(result, Ok(Outcome::Cancelled)));
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    path: PathBuf,
    session: Session,
    files: ProjectFiles,
}

impl Fixture {
    /// Package the original fixture and reopen it through the native file completion path.
    fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two-resistors.pc");
        let original = pcbcraft_engine::persistence::prepare_opened(decode(TWO_RESISTORS).unwrap()).unwrap();
        save_new(original, None, SaveFormat::Archive, path.clone()).unwrap();
        let mut session = Session::default();
        let mut files = ProjectFiles::default();
        let result = load(&path).map(Outcome::Opened);
        assert!(matches!(complete(&mut files, &mut session, result), Some(Update::Opened)));
        Self { dir, path, session, files }
    }

    /// Save through the production archive path and call the supplied hook only after staging.
    fn save(&mut self, after_staging: impl FnOnce() -> Result<(), String>) -> Option<Update> {
        let snapshot = self.session.snapshot().unwrap();
        let saved = self.files.saved.as_ref().unwrap();
        let mut after_staging = Some(after_staging);
        let result = save_target(snapshot, Some(&saved.snapshot), saved.target.clone(), &mut |phase| {
            if phase == "staged" { after_staging.take().unwrap()() } else { Ok(()) }
        });
        complete(&mut self.files, &mut self.session, result)
    }
}

/// Deliver a completed worker result using the editor's normal adoption logic.
fn complete(files: &mut ProjectFiles, session: &mut Session, result: Result<Outcome, String>) -> Option<Update> {
    let (send, receiver) = mpsc::channel();
    files.job = Some(Job { receiver, revision: session.revision(), operation: "test", destination: None });
    send.send(result).unwrap();
    files.poll(session, &egui::Context::default())
}

fn move_symbol(session: &mut Session, id: &str, x_nm: i64, y_nm: i64) {
    session.apply(MOVE_SYMBOL, &json!({"symbol":id, "x_nm":x_nm, "y_nm":y_nm, "expected_revision":session.revision()})).unwrap();
}

/// An archive includes unsaved edits and is readable before any cleanup. A blocked cleanup
/// leaves a usable archive and the source, and subsequent desktop saves preserve compression.
#[test]
fn archive_folder_publishes_before_cleanup_and_preserves_deflate() {
    let temporary = tempfile::tempdir().unwrap();
    let source = temporary.path().join("working");
    let destination = temporary.path().join("archived.pc");
    let original = pcbcraft_engine::persistence::prepare_opened(decode(TWO_RESISTORS).unwrap()).unwrap();
    save_new(original, None, SaveFormat::Folder, source.clone()).unwrap();
    let mut session = Session::default();
    let mut files = ProjectFiles::default();
    assert!(matches!(complete(&mut files, &mut session, load(&source).map(Outcome::Opened)), Some(Update::Opened)));
    let old = files.previous(&session.snapshot().unwrap()).unwrap();
    let original_bytes = fs::read(source.join(ENTRY_POINT)).unwrap();
    move_symbol(&mut session, "symbol-3", R2_X + STEP, 0);

    let keep = SaveFormat::ArchiveFolder { trash_source: false };
    let retire = SaveFormat::ArchiveFolder { trash_source: true };
    let inside = save_new_with(session.snapshot().unwrap(), Some(&old), retire, source.join("inside.pc"), |_, _| {
        panic!("must refuse a destination inside the folder before cleanup")
    });
    assert!(inside.err().unwrap().contains("outside"));
    assert!(!source.join("inside.pc").exists());

    let kept_archive = temporary.path().join("kept.pc");
    let kept = save_new_with(session.snapshot().unwrap(), Some(&old), keep, kept_archive.clone(), |_, _| {
        panic!("must never attempt cleanup without opt-in")
    });
    assert!(matches!(complete(&mut files, &mut session, kept), Some(Update::Message(notice)) if notice == "Project saved"));
    let saved_target = files.previous(&session.snapshot().unwrap()).unwrap().1;
    // The temporary directory may use an alias that the file worker expands.
    assert_eq!(fs::canonicalize(saved_target.path()).unwrap(), fs::canonicalize(&kept_archive).unwrap());
    let kept_archive = decode_packed(&fs::read(kept_archive).unwrap()).unwrap();
    assert!(kept_archive.deflated);
    assert_eq!(positions(&kept_archive.project)[1].x_nm, R2_X + STEP);
    assert_eq!(fs::read(source.join(ENTRY_POINT)).unwrap(), original_bytes);

    let blocked = save_new_with(session.snapshot().unwrap(), Some(&old), retire, destination.clone(), |root, baseline| {
        assert_eq!(fs::canonicalize(root).unwrap(), fs::canonicalize(&source).unwrap());
        assert_eq!(baseline[ENTRY_POINT], original_bytes);
        let published = decode_packed(&fs::read(&destination).unwrap()).unwrap();
        assert!(published.deflated);
        assert_eq!(positions(&published.project)[1].x_nm, R2_X + STEP);
        Err("Test Trash service is unavailable.".to_owned())
    });
    assert!(matches!(complete(&mut files, &mut session, blocked), Some(Update::Message(notice)) if notice.contains("Original folder kept")));
    assert_eq!(fs::read(source.join(ENTRY_POINT)).unwrap(), original_bytes);
    assert!(files.archive_source(&session).is_none());
    let saved = load(&destination).unwrap();
    move_symbol(&mut session, "symbol-3", R2_X + 2 * STEP, 0);
    save_target(session.snapshot().unwrap(), Some(&saved.snapshot), saved.target, &mut |_| Ok(())).unwrap();
    let published = decode_packed(&fs::read(destination).unwrap()).unwrap();
    assert!(published.deflated);
    assert_eq!(positions(&published.project)[1].x_nm, R2_X + 2 * STEP);

    let retry = temporary.path().join("verified.pc");
    let recycled = temporary.path().join("recycled");
    let outcome = save_new_with(session.snapshot().unwrap(), Some(&old), retire, retry.clone(), |root, _| {
        assert!(decode_packed(&fs::read(&retry).unwrap()).unwrap().deflated);
        fs::rename(root, &recycled).map_err(|error| error.to_string())
    });
    assert!(matches!(complete(&mut files, &mut session, outcome), Some(Update::Message(notice)) if notice.contains("moved to Trash")));
    assert!(!source.exists());
    assert_eq!(fs::read(recycled.join(ENTRY_POINT)).unwrap(), original_bytes);
}

/// The File menu names the source and starts with Trash unchecked in both themes.
#[test]
fn archive_folder_menu_confirms_the_source_in_both_themes() {
    use crate::{Dialog, PcbApp, preferences::ThemeChoice};
    use egui_kittest::{Harness, kittest::Queryable};

    let temporary = tempfile::tempdir().unwrap();
    let source = temporary.path().join("working");
    let original = pcbcraft_engine::persistence::prepare_opened(decode(TWO_RESISTORS).unwrap()).unwrap();
    save_new(original, None, SaveFormat::Folder, source.clone()).unwrap();
    for theme in [ThemeChoice::Light, ThemeChoice::Dark] {
        let mut app = PcbApp::default();
        app.preferences.theme = theme;
        app.home = false;
        assert!(matches!(complete(&mut app.files, &mut app.session, load(&source).map(Outcome::Opened)), Some(Update::Opened)));
        app.views.sync(&app.session);
        let mut h = Harness::builder().with_size(egui::vec2(1100., 850.)).build_ui_state(|ui, app| app.frame(ui), app);
        h.get_by_label("File").click();
        h.run();
        h.get_by_label("Archive Project Folder…").click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::ArchiveFolder { trash_source: false }));
        let path = h.state().files.archive_source(&h.state().session).unwrap().display().to_string();
        h.get_by_label(&path);
        h.get_by_label("Move original folder to Trash").click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::ArchiveFolder { trash_source: true }));
        h.get_by_label("Cancel").click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(!h.state().files.busy());
        assert!(source.join(ENTRY_POINT).is_file());
        h.get_by_label("File").click();
        h.run();
        h.get_by_label("Archive Project Folder…").click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::ArchiveFolder { trash_source: false }));
    }
}

fn positions(project: &Project) -> Vec<Point> {
    project.symbols().iter().map(|symbol| symbol.position).collect()
}

fn inspect(project: Arc<Project>) -> Value {
    let mut session = Session::default();
    session.open_snapshot(project);
    session.inspect()["project"]["schematic"].clone()
}

/// Assert exact persisted connectivity, including isolated terminals and the wire ID. The drawn
/// `path` is derived from the symbols, not stored, so it is left out.
fn assert_connectivity(schematic: &Value) {
    let left = json!({"symbol":"symbol-2", "terminal":"2"});
    let right = json!({"symbol":"symbol-3", "terminal":"1"});
    let mut wires = schematic["wires"].clone();
    for wire in wires.as_array_mut().into_iter().flatten() {
        wire.as_object_mut().map(|wire| wire.remove("path"));
    }
    assert_eq!(wires, json!([{"id":"wire-4", "from":left, "to":right}]));
    assert_eq!(
        schematic["netlist"],
        json!({
            "nets":[{"name":"Net-0001","terminals":[left, right]}],
            "unconnected":[{"symbol":"symbol-2", "terminal":"1"}, {"symbol":"symbol-3", "terminal":"2"}]
        })
    );
}

/// A no-op archive save preserves all bytes, including a custom ZIP comment.
#[test]
fn two_resistors_round_trip_and_save_without_a_diff() {
    let mut fixture = Fixture::open();
    let loaded = fixture.session.snapshot().unwrap();
    assert!(loaded.same_document(&decode(TWO_RESISTORS).unwrap()));
    assert_eq!(positions(&loaded), [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: R2_X, y_nm: 0 }]);
    assert_connectivity(&inspect(loaded));
    let mut noncanonical = read(&fixture.path).unwrap();
    let comment = b"custom ZIP comment";
    let len = noncanonical.len();
    noncanonical[len - 2..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
    noncanonical.extend_from_slice(comment);
    fs::write(&fixture.path, &noncanonical).unwrap();
    let reopened = load(&fixture.path).map(Outcome::Opened);
    complete(&mut fixture.files, &mut fixture.session, reopened);
    assert!(matches!(fixture.save(|| Ok(())), Some(Update::Message(_))));
    assert_eq!(read(&fixture.path).unwrap(), noncanonical);
    assert!(!fixture.files.dirty(&fixture.session));
    assert!(save_new(fixture.session.snapshot().unwrap(), None, SaveFormat::Archive, fixture.path.clone()).is_err());
    assert_eq!(read(&fixture.path).unwrap(), noncanonical);
}

/// Invalid current packages reach their schema validators, while oversized inputs hit the
/// native read bound. Neither failure replaces the project or clears its unsaved edits.
#[test]
fn failed_opens_preserve_the_active_project_and_dirty_state() {
    let mut fixture = Fixture::open();
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();
    let invalid = fixture.dir.path().join("invalid.pc");
    let original = encode_documents(decode(TWO_RESISTORS).unwrap()).unwrap();
    let sheet = original.keys().find(|path| path.starts_with("sheets/")).unwrap().clone();
    let mut cases = Vec::new();
    for kind in ["format", "component", "unit", "pin"] {
        let mut documents = original.clone();
        let path = if kind == "format" { ENTRY_POINT } else { &sheet };
        let mut value: Value = serde_json::from_slice(&documents[path]).unwrap();
        match kind {
            "format" => value["format"] = json!("pcbcraft-project/999"),
            "component" => value["symbols"][0]["component"] = json!(999),
            "unit" => value["symbols"][0]["unit"] = json!("unknown"),
            "pin" => {
                assert!(value["wires"][0]["from"].get("pin").is_some());
                value["wires"][0]["from"]["pin"] = json!("9");
            }
            _ => continue,
        }
        documents.insert(path.to_owned(), serde_json::to_vec(&value).unwrap());
        cases.push((kind, encode_packed_documents(documents).unwrap()));
    }
    let size_error = format!("limit document_bytes ({MAX_DOCUMENT_BYTES}) exceeded: count {}", MAX_DOCUMENT_BYTES + 1);
    cases.push((size_error.as_str(), vec![b' '; MAX_DOCUMENT_BYTES + 1]));
    for (kind, payload) in cases {
        fs::write(&invalid, payload).unwrap();
        let error = load(&invalid).err().unwrap();
        assert!(!error.contains("Unsupported project layout"), "{kind}: {error}");
        assert!(error.to_ascii_lowercase().contains(kind), "{kind}: {error}");
        assert!(matches!(complete(&mut fixture.files, &mut fixture.session, Err(error)), Some(Update::Error(_))));
        assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
        assert_eq!(fixture.session.revision(), revision);
        assert!(fixture.files.dirty(&fixture.session));
    }
}

/// Opening a split entry directly names the rejected file without replacing the dirty project.
#[test]
fn oversized_split_entry_open_names_the_document_and_keeps_the_editor_state() {
    let mut fixture = Fixture::open();
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();
    let target = fixture.files.saved.as_ref().unwrap().target.path().to_owned();
    assert!(fixture.files.dirty(&fixture.session));

    for name in [ENTRY_POINT, "project.pc"] {
        let path = fixture.dir.path().join(name);
        // Larger than the observed prefix: report the first excess byte, not the file length.
        std::fs::File::create(&path).unwrap().set_len((MAX_DOCUMENT_BYTES + 4096) as u64).unwrap();
        let (_, chosen) = normalize(&path).unwrap();
        let expected = format!(
            "Could not read project {}: limit document_bytes ({MAX_DOCUMENT_BYTES}) exceeded: count {}",
            chosen.display(),
            MAX_DOCUMENT_BYTES + 1
        );
        assert!(matches!(
            complete(&mut fixture.files, &mut fixture.session, load(&path).map(Outcome::Opened)),
            Some(Update::Error(error)) if error == expected
        ));
        assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
        assert_eq!(fixture.session.revision(), revision);
        assert_eq!(fixture.files.saved.as_ref().unwrap().target.path(), target.as_path());
        assert!(fixture.files.dirty(&fixture.session));
    }
}

/// Old standalone documents, container-v1 packages and incomplete split folders fail consistently
/// through desktop and headless readers without rewriting their sources or the active session.
#[test]
fn legacy_layouts_are_refused_without_adoption_or_source_changes() {
    let mut fixture = Fixture::open();
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();
    let legacy_zip = pcbcraft_engine::persistence::encode_file(decode(TWO_RESISTORS).unwrap(), Encoding::Zip).unwrap();
    for (name, bytes) in [("legacy.pc", TWO_RESISTORS), ("renamed.pc", legacy_zip.as_slice())] {
        let path = fixture.dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        assert!(pcbcraft_storage::open(&path).is_err());
        let result = load(&path).map(Outcome::Opened);
        assert!(matches!(complete(&mut fixture.files, &mut fixture.session, result), Some(Update::Error(_))));
        assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
        assert_eq!(fixture.session.revision(), revision);
        assert!(fixture.files.dirty(&fixture.session));
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    let root = fixture.dir.path().join("old-folder");
    fs::create_dir(&root).unwrap();
    let documents = encode_documents(before.clone()).unwrap();
    let entry = root.join("project.pc");
    fs::write(&entry, &documents[ENTRY_POINT]).unwrap();
    for path in [&root, &entry] {
        assert!(load(path).is_err());
        assert!(pcbcraft_storage::open(path).is_err());
    }
    assert_eq!(fs::read(entry).unwrap(), documents[ENTRY_POINT]);
    assert!(!root.join(ENTRY_POINT).exists());
}

/// Failure after a complete stage leaves the previous file and the current edits intact.
#[test]
fn interrupted_publication_keeps_the_previous_file() {
    assert_interrupted_save();
}

/// Exercise interruption after staging a current archive.
fn assert_interrupted_save() {
    let mut fixture = Fixture::open();
    let original = read(&fixture.path).unwrap();
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);
    let before = fixture.session.snapshot().unwrap();
    let update = fixture.save(|| Err("simulated failure before publication".to_owned()));
    assert!(matches!(update, Some(Update::Error(message)) if message == "simulated failure before publication"));
    assert_eq!(read(&fixture.path).unwrap(), original);
    assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
    assert!(fixture.files.dirty(&fixture.session));
}

/// Editing a shared project preserves the destination's permission bits.
#[cfg(unix)]
#[test]
fn edited_save_preserves_project_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let mut fixture = Fixture::open();
    let mode = 0o640;
    fs::set_permissions(&fixture.path, fs::Permissions::from_mode(mode)).unwrap();
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);

    assert!(matches!(fixture.save(|| Ok(())), Some(Update::Message(_))));
    assert_eq!(fs::metadata(&fixture.path).unwrap().permissions().mode() & 0o777, mode);
    assert_eq!(positions(&load(&fixture.path).unwrap().snapshot)[0], Point { x_nm: 0, y_nm: STEP });
}

/// Save writes to the location that was opened, not to whatever the shown spelling names later.
/// A Windows drive letter can be remapped to another share while the project is open, and an
/// identical copy there passes the archive byte check. A directory symlink stands in for the
/// drive here; Linux never produces a drive spelling, so the test sets the one Windows shows.
#[cfg(unix)]
#[test]
fn save_after_a_drive_remap_updates_the_opened_share() {
    let mut fixture = Fixture::open();
    let (share_a, share_b) = (fixture.dir.path().join("share-a"), fixture.dir.path().join("share-b"));
    for share in [&share_a, &share_b] {
        fs::create_dir(share).unwrap();
        fs::copy(&fixture.path, share.join("board.pc")).unwrap();
    }
    let drive = fixture.dir.path().join("N");
    std::os::unix::fs::symlink(&share_a, &drive).unwrap();
    let mut saved = load(&drive.join("board.pc")).unwrap();
    assert_eq!(saved.target.path(), fs::canonicalize(&share_a).unwrap().join("board.pc"));
    saved.target.shown = drive.join("board.pc");
    assert!(matches!(complete(&mut fixture.files, &mut fixture.session, Ok(Outcome::Opened(saved))), Some(Update::Opened)));
    assert_eq!(fixture.files.recent.entries()[0].path, drive.join("board.pc"));

    // The letter now names another share holding a byte-identical copy.
    fs::remove_file(&drive).unwrap();
    std::os::unix::fs::symlink(&share_b, &drive).unwrap();
    let copy = read(share_b.join("board.pc")).unwrap();
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);
    assert!(matches!(fixture.save(|| Ok(())), Some(Update::Message(_))));

    assert_eq!(positions(&load(&share_a.join("board.pc")).unwrap().snapshot)[0], Point { x_nm: 0, y_nm: STEP });
    assert_eq!(read(share_b.join("board.pc")).unwrap(), copy);
    let saved = fixture.files.saved.as_ref().unwrap();
    assert_eq!(saved.target.path(), fs::canonicalize(&share_a).unwrap().join("board.pc"));
    assert_eq!(saved.target.shown_path(), drive.join("board.pc"));
    assert_eq!(fixture.files.recent.entries()[0].path, drive.join("board.pc"));
}

/// A startup open loads the share that `canonical_path` resolved, not whatever the shown drive
/// letter names by the time the loader runs. A directory symlink stands in for the drive.
#[cfg(unix)]
#[test]
fn startup_open_after_a_drive_remap_loads_the_resolved_share() {
    let fixture = Fixture::open();
    let (share_a, share_b) = (fixture.dir.path().join("share-a"), fixture.dir.path().join("share-b"));
    for share in [&share_a, &share_b] {
        fs::create_dir(share).unwrap();
        fs::copy(&fixture.path, share.join("board.pc")).unwrap();
    }
    let drive = fixture.dir.path().join("N");
    std::os::unix::fs::symlink(&share_a, &drive).unwrap();
    let (resolved, _) = pcbcraft_storage::canonical_path(&drive.join("board.pc")).unwrap();
    // Linux never produces a drive spelling, so the test uses the one Windows shows.
    let shown = drive.join("board.pc");

    fs::remove_file(&drive).unwrap();
    std::os::unix::fs::symlink(&share_b, &drive).unwrap();
    let saved = load_as(&resolved, &shown).unwrap();

    assert_eq!(saved.target.path(), fs::canonicalize(&share_a).unwrap().join("board.pc"));
    assert_eq!(saved.target.shown_path(), shown);
}

/// On Windows an archive's save lock is created hidden, like a folder's, through
/// `pcbcraft_storage::open_lock_file`.
#[cfg(windows)]
#[test]
fn windows_archive_save_lock_is_created_hidden() {
    use std::os::windows::fs::MetadataExt;
    // Windows' FILE_ATTRIBUTE_HIDDEN.
    const HIDDEN: u32 = 0x2;
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("board.pc");
    in_place::create(decode(TWO_RESISTORS).unwrap(), None, archive.clone(), Encoding::Zip, false).unwrap();
    let attributes = fs::metadata(dir.path().join(".board.pc.pcbcraft-lock")).unwrap().file_attributes();
    assert_ne!(attributes & HIDDEN, 0, "lock attributes {attributes:#x}");
    assert!(load(&archive).is_ok());
}

/// Competing writes from the same baseline leave only the winning session clean.
#[test]
fn one_writer_publishes_against_a_shared_baseline() {
    assert_one_writer();
}

/// Race two archive writers starting from the same bytes.
fn assert_one_writer() {
    let mut first = Fixture::open();
    let loaded = load(&first.path).unwrap();
    let mut second = Session::default();
    let mut second_files = ProjectFiles::default();
    assert!(matches!(complete(&mut second_files, &mut second, Ok(Outcome::Opened(loaded))), Some(Update::Opened)));
    move_symbol(&mut first.session, "symbol-2", 0, STEP);
    move_symbol(&mut second, "symbol-3", R2_X, STEP);
    let first_snapshot = first.session.snapshot().unwrap();
    let second_snapshot = second.snapshot().unwrap();
    let target = first.files.saved.as_ref().unwrap().target.clone();
    let original = first.files.saved.as_ref().unwrap().snapshot.clone();
    let barrier = Barrier::new(2);
    let run = |snapshot| {
        barrier.wait();
        save_target(snapshot, Some(&original), target.clone(), &mut |_| Ok(()))
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| run(first_snapshot.clone()));
        let b = scope.spawn(|| run(second_snapshot.clone()));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok());
    let first_won = a.is_ok();
    complete(&mut first.files, &mut first.session, a);
    complete(&mut second_files, &mut second, b);
    assert_eq!(first.files.dirty(&first.session), !first_won);
    assert_eq!(second_files.dirty(&second), first_won);
    let winner = if first_won { first_snapshot } else { second_snapshot };
    assert_eq!(read(&first.path).unwrap(), encode_packed(winner).unwrap());
}

/// Pause the real worker after staging R1, move and rename R2, then verify which snapshot reached disk.
#[test]
fn a_late_move_is_not_marked_saved() {
    assert_late_move();
}

/// Pause after staging an archive so a later edit stays dirty.
fn assert_late_move() {
    let mut fixture = Fixture::open();
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);
    let staged = fixture.session.snapshot().unwrap();
    let target = fixture.files.saved.as_ref().unwrap().target.clone();
    let original = fixture.files.saved.as_ref().unwrap().snapshot.clone();
    let (send, receiver) = mpsc::channel();
    fixture.files.job = Some(Job { receiver, revision: fixture.session.revision(), operation: "test", destination: None });

    std::thread::scope(|scope| {
        let (ready, wait_ready) = mpsc::sync_channel(0);
        let (release, wait_release) = mpsc::sync_channel(0);
        scope.spawn(move || {
            let result = save_target(staged, Some(&original), target, &mut |phase| {
                if phase != "staged" {
                    return Ok(());
                }
                ready.send(()).map_err(|error| error.to_string())?;
                wait_release.recv().map_err(|error| error.to_string())
            });
            send.send(result).unwrap();
        });
        wait_ready.recv().unwrap();
        move_symbol(&mut fixture.session, "symbol-3", R2_X, STEP);
        fixture
            .session
            .apply(
                pcbcraft_engine::SET_SYMBOL_FIELDS,
                &json!({
                    "symbol": "symbol-3", "reference": "R7", "value": "10k", "expected_revision": fixture.session.revision()
                }),
            )
            .unwrap();
        release.send(()).unwrap();
    });
    assert!(matches!(fixture.files.poll(&mut fixture.session, &egui::Context::default()), Some(Update::Message(_))));
    let reopened = load(&fixture.path).unwrap().snapshot;
    assert_eq!(positions(&reopened), [Point { x_nm: 0, y_nm: STEP }, Point { x_nm: R2_X, y_nm: 0 }]);
    assert_eq!(reopened.reference(&reopened.symbols()[1]), "R2");
    assert_connectivity(&inspect(reopened));
    let active = fixture.session.project().unwrap();
    assert_eq!(active.reference(&active.symbols()[1]), "R7");
    assert_eq!(positions(fixture.session.project().unwrap()), [Point { x_nm: 0, y_nm: STEP }, Point { x_nm: R2_X, y_nm: STEP }]);
    assert!(fixture.files.dirty(&fixture.session));
}

/// Folder/archive conversion retains pin mapping and stable identities; subsequent Save keeps
/// the packed form and updates its saved baseline after an authored move.
#[test]
fn convert_zip_round_trip_and_keep_the_existing_encoding() {
    let mut fixture = Fixture::open();
    fixture
        .session
        .apply(
            PLACE_FOOTPRINT,
            &json!({"symbol":"symbol-2", "definition":"generic-through-hole-2", "pin_1_pad":2,
        "x_nm":0,"y_nm":0,"expected_revision":fixture.session.revision()}),
        )
        .unwrap();
    let snapshot = fixture.session.snapshot().unwrap();
    let terminal = snapshot.symbols()[0].terminals()[0];
    let pad = snapshot.pad_for_terminal(terminal).unwrap();
    let root = fixture.dir.path().join("unpacked");
    save_new(snapshot.clone(), None, SaveFormat::Folder, root.clone()).unwrap();
    let folder = load(&root.join(ENTRY_POINT)).unwrap();
    assert_eq!(folder.target.project_directory(), Some(normalize(&root).unwrap().0.as_path()));
    assert_eq!(folder.snapshot.pad_for_terminal(terminal), Some(pad));
    let path = fixture.dir.path().join("converted.pc");
    let previous = (folder.snapshot, folder.target);
    save_new(snapshot, Some(&previous), SaveFormat::Archive, path.clone()).unwrap();
    let reopened = load(&path).unwrap();
    assert_eq!(reopened.target.encoding(), Encoding::Zip);
    assert_eq!(reopened.snapshot.terminal_for_pad(pad), Some(terminal));
    assert_connectivity(&inspect(reopened.snapshot.clone()));
    let before = reopened.snapshot.clone();
    fixture.session.open_snapshot(before.clone());
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);
    save_target(fixture.session.snapshot().unwrap(), Some(&before), reopened.target, &mut |_| Ok(())).unwrap();
    let edited = load(&path).unwrap();
    assert_eq!(edited.target.encoding(), Encoding::Zip);
    assert_eq!(positions(&edited.snapshot)[0], Point { x_nm: 0, y_nm: STEP });
    assert_connectivity(&inspect(edited.snapshot));
}

/// ZIP validation failures must not adopt an invalid snapshot or mark edits clean.
#[test]
fn failed_zip_opens_preserve_the_active_project_and_dirty_state() {
    let mut fixture = Fixture::open();
    let original = read(&fixture.path).unwrap();
    move_symbol(&mut fixture.session, "symbol-2", 0, STEP);
    let before = fixture.session.snapshot().unwrap();
    let revision = fixture.session.revision();
    let invalid = fixture.dir.path().join("invalid.pc");

    let rename = |name: &[u8], replacement: &[u8]| {
        let mut changed = original.clone();
        for index in (0..changed.len() - name.len()).rev() {
            if &changed[index..index + name.len()] == name {
                changed[index..index + name.len()].copy_from_slice(replacement);
            }
        }
        changed
    };
    for payload in [
        original[..original.len() - 5].to_vec(),
        rename(b"project.json", b"../evil.json"),
        rename(b"project.json", b"foreign.json"),
        rename(b"project.json", b"project.js0n"),
        rename(b"pcbcraft-container/3", b"pcbcraft-container/9"),
    ] {
        fs::write(&invalid, payload).unwrap();
        let result = load(&invalid).map(Outcome::Opened);
        assert!(matches!(complete(&mut fixture.files, &mut fixture.session, result), Some(Update::Error(_))));
        assert!(Arc::ptr_eq(&before, &fixture.session.snapshot().unwrap()));
        assert_eq!(fixture.session.revision(), revision);
        assert!(fixture.files.dirty(&fixture.session));
    }
}

/// Open and save targets keep the drive form people chose. Guards #154: Windows
/// `canonicalize` returns `\\?\C:\…`, which leaked into Recent projects and saved history.
#[test]
fn normalized_targets_keep_the_plain_drive_form() {
    let dir = tempfile::tempdir().unwrap();
    let (target, shown) = normalize(&dir.path().join("board.pc")).unwrap();
    assert_eq!(shown, target);
    assert!(target.is_absolute());
    assert!(!target.to_string_lossy().starts_with(r"\\?\"), "verbatim target: {}", target.display());
    assert_eq!(target.file_name(), Some(std::ffi::OsStr::new("board.pc")));
}

/// The plain spelling is used only when Windows reads it as the same file. Guards the #155
/// review: every Windows version drops a trailing dot or space from the plain form, so those
/// targets keep `\\?\`. Simplifying only the parent folder missed this.
#[cfg(windows)]
#[test]
fn targets_whose_plain_spelling_differs_keep_the_verbatim_form() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["board.pc.", "board.pc "] {
        let target = normalize(&dir.path().join(name)).unwrap().0;
        assert!(target.to_string_lossy().starts_with(r"\\?\"), "{name}: {}", target.display());
        assert_eq!(target.file_name(), Some(std::ffi::OsStr::new(name)));
    }
}

/// A device-named target such as `CON.pc` keeps `\\?\` exactly when this Windows reads
/// its plain spelling as the device. Windows 10 and earlier do; Windows 11 reads it as an
/// ordinary file, and then the plain spelling is the one people chose.
#[cfg(windows)]
#[test]
fn device_named_targets_follow_how_windows_reads_them() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["CON.pc", "NUL.pc", "COM1.pc"] {
        let target = normalize(&dir.path().join(name)).unwrap().0;
        let text = target.to_string_lossy();
        let plain = std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text));
        let device = std::path::absolute(&plain).unwrap() != plain;
        assert_eq!(target.to_string_lossy().starts_with(r"\\?\"), device, "{name}: {}", target.display());
        assert_eq!(target.file_name(), Some(std::ffi::OsStr::new(name)));
    }
}

/// A completed open captures the opened project's duplicate-reference groups on `file.last`,
/// so repairing the open project or closing it via `release_project` leaves the completed open
/// result intact while `project.duplicate_references` reflects live state.
#[test]
fn completed_open_retains_captured_duplicate_references_across_repair_and_close() {
    let mut base = Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let sheet = base.project().unwrap().sheet_target().id();
    for (x_nm, reference) in [(0, "R5"), (STEP * 10, "R6")] {
        let rev = base.revision();
        base.apply(
            pcbcraft_engine::PLACE_SYMBOL,
            &json!({"sheet": sheet, "definition": "resistor", "x_nm": x_nm, "y_nm": 0, "expected_revision": rev}),
        )
        .unwrap();
        let symbol = base.project().unwrap().symbols().last().unwrap().id();
        let rev = base.revision();
        base.apply(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"sheet": sheet, "symbol": symbol, "reference": reference, "expected_revision": rev}))
            .unwrap();
    }
    let mut docs = pcbcraft_engine::persistence::encode_documents(base.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[pcbcraft_engine::persistence::ENTRY_POINT]).unwrap();
    entry["components"][1]["reference"] = json!("R5");
    docs.insert(pcbcraft_engine::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    let loaded = pcbcraft_engine::persistence::decode_documents(&docs).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("duplicate.pc");
    save_new(loaded, None, SaveFormat::Archive, path.clone()).unwrap();

    let mut session = Session::default();
    let mut files = ProjectFiles::default();
    let (send, receiver) = mpsc::channel();
    files.job = Some(Job { receiver, revision: session.revision(), operation: "open", destination: Some(path.display().to_string()) });
    send.send(load(&path).map(Outcome::Opened)).unwrap();
    assert!(matches!(files.poll(&mut session, &egui::Context::default()), Some(Update::Opened)));

    let opened = files.inspect(&session);
    let expected = session.inspect()["project"]["duplicate_references"].clone();
    assert_eq!(expected.as_array().map(Vec::len), Some(1));
    assert_eq!(expected[0]["reference"], "R5");
    assert_eq!(opened["last"]["id"], 1);
    assert_eq!(opened["last"]["operation"], "open");
    assert_eq!(opened["last"]["status"], "succeeded");
    assert_eq!(opened["last"]["duplicate_references"], expected);

    // Repairing duplicates clears live project.duplicate_references without mutating file.last.
    let preview = session
        .execute(pcbcraft_engine::annotation::PREVIEW, &json!({"expected_revision": session.revision(), "options": {"reset_duplicates": true}}))
        .unwrap();
    session.apply(pcbcraft_engine::annotation::APPLY, &json!({"token": preview["token"]})).unwrap();
    assert!(session.inspect()["project"].get("duplicate_references").is_none());
    let after_repair = files.inspect(&session);
    assert_eq!(after_repair["last"]["id"], 1);
    assert_eq!(after_repair["last"]["duplicate_references"], expected);

    // Closing the project via release_project retains the completed open's path and duplicates.
    files.release_project();
    session = Session::default();
    let after_close = files.inspect(&session);
    assert_eq!(after_close["last"]["id"], 1);
    assert_eq!(after_close["last"]["path"], opened["last"]["path"]);
    assert_eq!(after_close["last"]["duplicate_references"], expected);
}
