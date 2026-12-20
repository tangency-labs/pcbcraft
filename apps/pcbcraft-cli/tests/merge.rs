//! `pcbcraft-cli merge` through the built executable, alone and as a Git merge driver.
#![allow(clippy::unwrap_used)]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use pcbcraft_engine::{PLACE_SYMBOL, SET_SYMBOL_FIELDS, Session, persistence::encode_packed};
use serde_json::json;

/// A project with one resistor, R1.
fn base() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    add(&mut session, 0);
    session
}

fn add(session: &mut Session, column: i64) {
    let revision = session.revision();
    session.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": column * 12_700_000, "y_nm": 0, "expected_revision": revision})).unwrap();
}

/// Give the part at `index` a reference and value.
fn set(session: &mut Session, index: usize, reference: &str, value: &str) {
    let symbol = session.project().unwrap().symbols()[index].id();
    let revision = session.revision();
    session.apply(SET_SYMBOL_FIELDS, &json!({"symbol": symbol, "reference": reference, "value": value, "expected_revision": revision})).unwrap();
}

/// `session` with one more resistor called `reference`.
fn with_part(session: &Session, column: i64, reference: &str) -> Session {
    let mut copy = open(session);
    add(&mut copy, column);
    set(&mut copy, 1, reference, "10k");
    copy
}

fn open(session: &Session) -> Session {
    let mut copy = Session::default();
    copy.open_snapshot(session.snapshot().unwrap());
    copy
}

fn save(session: &Session, path: &Path) -> Vec<u8> {
    let bytes = encode_packed(session.snapshot().unwrap()).unwrap();
    fs::write(path, &bytes).unwrap();
    bytes
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// The references and values in the project at `path`.
fn parts(path: &Path) -> Vec<(String, String)> {
    let project = pcbcraft_storage::preview(path).unwrap();
    project.components().map(|part| (part.reference().to_owned(), part.value().to_owned())).collect()
}

/// Two copies that each added a part merge into a new package, and into a new folder from folders.
/// The inputs keep their bytes, and an existing output is refused.
#[test]
fn added_parts_merge_into_a_new_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    let copies = [("base.pc", open(&base)), ("ours.pc", with_part(&base, 1, "R10")), ("theirs.pc", with_part(&base, 2, "R20"))];
    let saved: Vec<_> = copies.iter().map(|(name, session)| (*name, save(session, &path(name)))).collect();
    let output = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("new internal numbers") && output.stdout.is_empty());
    let references: Vec<_> = parts(&path("merged.pc")).into_iter().map(|(reference, _)| reference).collect();
    assert_eq!(references, ["R1", "R10", "R20"]);
    for (name, bytes) in &saved {
        assert_eq!(&fs::read(path(name)).unwrap(), bytes, "{name}");
    }
    let merged = fs::read(path("merged.pc")).unwrap();
    let again = run(dir.path(), &["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"]);
    assert_eq!(again.status.code(), Some(1));
    assert!(text(&again.stderr).contains("already exists"), "{}", text(&again.stderr));
    assert_eq!(fs::read(path("merged.pc")).unwrap(), merged);

    for (name, session) in copies {
        let folder = path(name.trim_end_matches(".pc"));
        pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &folder, pcbcraft_engine::persistence::Encoding::Json).unwrap();
    }
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "merged"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(parts(&path("merged")), parts(&path("merged.pc")));
    // The folder was written under a hidden name and renamed into place; nothing else is left.
    let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|name| name.contains(".merge-")), "{names:?}");
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "ours"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("needs an unused output folder"), "{}", text(&output.stderr));
}

/// One value changed on both sides exits with 3, names the part and writes nothing. Either option
/// settles it for its side and says so.
#[test]
fn a_conflict_is_reported_until_a_side_is_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let base = base();
    save(&base, &dir.path().join("base.pc"));
    for (name, value) in [("ours.pc", "1k"), ("theirs.pc", "2k")] {
        let mut copy = open(&base);
        set(&mut copy, 0, "R1", value);
        save(&copy, &dir.path().join(name));
    }
    let arguments = ["merge", "base.pc", "ours.pc", "theirs.pc", "merged.pc"];
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("R1 (") && text(&output.stderr).contains("changed on both sides: value"), "{}", text(&output.stderr));
    assert!(!dir.path().join("merged.pc").exists());
    for (side, value) in [("--ours", "1k"), ("--theirs", "2k")] {
        let output = run(dir.path(), &[&arguments[..], &[side]].concat());
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert!(text(&output.stderr).contains(&format!("settled for {}: R1 (", &side[2..])), "{}", text(&output.stderr));
        assert_eq!(parts(&dir.path().join("merged.pc")), [("R1".to_owned(), value.to_owned())]);
        fs::remove_file(dir.path().join("merged.pc")).unwrap();
    }
    assert_eq!(run(dir.path(), &[&arguments[..], &["--both"]].concat()).status.code(), Some(2));
    assert_eq!(run(dir.path(), &["merge", "base.pc", "ours.pc"]).status.code(), Some(2));
    fs::write(dir.path().join("theirs.pc"), b"PK\x03\x04 damaged").unwrap();
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("could not open theirs.pc"), "{}", text(&output.stderr));
}

/// Git calls the command for `.pc` files: separate edits merge by themselves with nothing left
/// behind, and a conflict stays a Git conflict with our version in the working tree.
#[test]
fn git_merges_packages_with_the_driver() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(dir.path())
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output();
        output.map(|output| (output.status.code(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))))
    };
    if git(&["--version"]).is_err() {
        return;
    }
    let git = |args: &[&str]| git(args).unwrap();
    let package = dir.path().join("board.pc");
    let commit = |session: &Session, message: &str| {
        let bytes = save(session, &package);
        assert_eq!(git(&["commit", "-qam", message]).0, Some(0));
        bytes
    };
    let base = base();
    git(&["init", "-q", "-b", "main"]);
    let driver = format!("'{}' merge %O %A %B %A", env!("CARGO_BIN_EXE_pcbcraft-cli").replace('\\', "/"));
    git(&["config", "merge.pcbcraft.driver", &driver]);
    fs::write(dir.path().join(".gitattributes"), "*.pc merge=pcbcraft\n").unwrap();
    // The writer lock that replacing a package takes stays beside it, as after the editor's Save.
    fs::write(dir.path().join(".gitignore"), ".*.pcbcraft-lock\n").unwrap();
    save(&base, &package);
    git(&["add", "."]);
    commit(&base, "base");
    git(&["branch", "theirs"]);
    git(&["branch", "other"]);

    let ours = with_part(&base, 1, "R10");
    commit(&ours, "ours");
    git(&["checkout", "-q", "theirs"]);
    commit(&with_part(&base, 2, "R20"), "theirs");
    git(&["checkout", "-q", "main"]);
    let (status, message) = git(&["merge", "-q", "--no-edit", "theirs"]);
    assert_eq!(status, Some(0), "{message}");
    assert_eq!(parts(&package).len(), 3);
    assert_eq!(git(&["status", "--porcelain"]).1, "", "nothing is left behind");

    let mut renamed = open(&base);
    set(&mut renamed, 0, "R1", "1k");
    git(&["checkout", "-q", "other"]);
    commit(&renamed, "other");
    git(&["checkout", "-q", "main"]);
    let mut session = Session::default();
    session.open_snapshot(pcbcraft_storage::preview(&package).unwrap());
    set(&mut session, 0, "R1", "2k");
    let ours = commit(&session, "ours again");
    let (status, message) = git(&["merge", "--no-edit", "other"]);
    assert_eq!(status, Some(1), "{message}");
    assert!(message.contains("changed on both sides: value"), "{message}");
    assert_eq!(fs::read(&package).unwrap(), ours);
    assert!(git(&["status", "--porcelain"]).1.starts_with("UU board.pc"));
}

/// Replacing OURS takes the package's writer lock as the editor's Save does: while another program
/// holds it, the merge is refused and the package keeps its bytes. Once free, the package is
/// replaced and keeps its permissions.
#[test]
fn a_replaced_package_respects_its_writer_lock_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    save(&base, &path("base.pc"));
    let ours = save(&with_part(&base, 1, "R10"), &path("ours.pc"));
    save(&with_part(&base, 2, "R20"), &path("theirs.pc"));
    let arguments = ["merge", "base.pc", "ours.pc", "theirs.pc", "ours.pc"];
    let lock = pcbcraft_storage::open_archive_save_lock(&fs::canonicalize(path("ours.pc")).unwrap()).unwrap();
    lock.try_lock().unwrap();
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("Could not lock project for saving"), "{}", text(&output.stderr));
    assert_eq!(fs::read(path("ours.pc")).unwrap(), ours);
    drop(lock);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path("ours.pc"), fs::Permissions::from_mode(0o600)).unwrap();
    }
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(parts(&path("ours.pc")).len(), 3);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(path("ours.pc")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

/// When THEIRS changed nothing, replacing OURS keeps its bytes but still checks the package under
/// its writer lock: while another program holds the lock the merge is refused, as a merge with
/// changes is, and once the lock is free it succeeds without rewriting the file.
#[test]
fn an_unchanged_package_is_still_checked_under_its_writer_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    save(&base, &path("base.pc"));
    save(&base, &path("theirs.pc"));
    let ours = save(&with_part(&base, 1, "R10"), &path("ours.pc"));
    let arguments = ["merge", "base.pc", "ours.pc", "theirs.pc", "ours.pc"];
    let lock = pcbcraft_storage::open_archive_save_lock(&fs::canonicalize(path("ours.pc")).unwrap()).unwrap();
    lock.try_lock().unwrap();
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("Could not lock project for saving"), "{}", text(&output.stderr));
    drop(lock);
    let output = run(dir.path(), &arguments);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(fs::read(path("ours.pc")).unwrap(), ours);
}

/// A new output inside an input project folder is refused before anything is written, directly,
/// below a folder that does not exist yet, and through a symbolic link, because that project
/// would no longer open. A sibling output is still written.
#[test]
fn an_output_inside_an_input_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let base = base();
    for (name, session) in [("base", open(&base)), ("ours", with_part(&base, 1, "R10")), ("theirs", with_part(&base, 2, "R20"))] {
        pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &path(name), pcbcraft_engine::persistence::Encoding::Json).unwrap();
    }
    let listing = |name: &str| {
        let mut names: Vec<_> = fs::read_dir(path(name)).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before: Vec<_> = ["base", "ours", "theirs"].map(listing).into();
    #[allow(unused_mut)]
    let mut outputs = vec!["ours/merged.pc", "theirs/new/merged", "base/merged"];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(path("ours"), path("link")).unwrap();
        outputs.push("link/merged.pc");
    }
    for output in outputs {
        let result = run(dir.path(), &["merge", "base", "ours", "theirs", output]);
        assert_eq!(result.status.code(), Some(1), "{output}: {}", text(&result.stderr));
        assert!(text(&result.stderr).contains("is inside the input project"), "{output}: {}", text(&result.stderr));
    }
    // An entry file names the same project folder as the folder itself.
    for (index, output) in ["base/project.pc", "ours/project.pc", "theirs/project.pc"].into_iter().enumerate() {
        let mut args = ["merge", "base", "ours", "theirs", output];
        let entry = format!("{}/project.json", args[index + 1]);
        args[index + 1] = &entry;
        let result = run(dir.path(), &args);
        assert_eq!(result.status.code(), Some(1), "{entry}: {}", text(&result.stderr));
        assert!(text(&result.stderr).contains("is inside the input project"), "{entry}: {}", text(&result.stderr));
    }
    assert_eq!(before, Vec::from(["base", "ours", "theirs"].map(listing)));
    for name in ["base", "ours", "theirs"] {
        pcbcraft_storage::open(&path(name)).unwrap();
    }
    // Beside the folder is fine, also with entry files as inputs.
    let output = run(dir.path(), &["merge", "base/project.json", "ours/project.json", "theirs/project.json", "beside.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let output = run(dir.path(), &["merge", "base", "ours", "theirs", "merged.pc"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}
