//! Versions of real projects in real repositories.
use super::*;
use pcbcraft_engine::{PLACE_RESISTOR, Session, persistence::encode_documents};
use serde_json::json;

/// Run Git in `folder` as a fixed author, whatever the machine's settings are. A repository
/// named by the environment, as in a Git hook, is never touched.
fn git(folder: &Path, arguments: &[&str]) -> String {
    let mut command = Command::new("git");
    for name in REDIRECTING_ENVIRONMENT {
        command.env_remove(name);
    }
    let output = command
        .current_dir(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"])
        .args(["-c", "core.hooksPath=", "-c", "core.autocrlf=false"])
        // Keep post-commit maintenance locks out of the byte-for-byte repository snapshots.
        .args(["-c", "maintenance.auto=false"])
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

fn commit(folder: &Path, message: &str) -> String {
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "--allow-empty-message", "--date=2026-01-31T12:00:00+01:00", "-m", message]);
    git(folder, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Save the session's project over `saved`, as the editor does, and return its documents.
fn save(session: &Session, root: &Path, saved: Option<&pcbcraft_engine::persistence::Documents>) -> pcbcraft_engine::persistence::Documents {
    let project = crate::layout::prepare(session.snapshot().unwrap(), Some(root), saved).unwrap();
    let documents = encode_documents(project).unwrap();
    crate::save(root, saved, &documents, &mut |_| Ok(())).unwrap();
    documents
}

fn place(session: &mut Session, x_nm: i64) {
    session.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
}

/// Every file below `root` with its bytes, the repository's own included.
fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { files.extend(tree(&path)) } else { drop(files.insert(path.clone(), fs::read(path).unwrap())) }
    }
    files
}

/// Commits and tags that changed the project are listed, others are not, and each version opens
/// as it was committed. The repository and the working files stay byte for byte as they were.
#[test]
fn committed_versions_are_listed_and_read() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    let root = dir.path().join("boards").join("main board");
    fs::create_dir_all(dir.path().join("boards")).unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Main board","create_board":true})).unwrap();
    place(&mut session, 0);
    let first = save(&session, &root, None);
    assert_eq!(History::open(&root).unwrap().versions(10).unwrap().versions, [], "nothing is committed yet");
    let one = commit(dir.path(), "First layout");
    git(dir.path(), &["tag", "v1"]);
    git(dir.path(), &["tag", "-a", "release/1", "-m", "Sent out"]);

    fs::write(root.join("notes.txt"), "not part of the project").unwrap();
    fs::write(dir.path().join("README.md"), "other work").unwrap();
    commit(dir.path(), "Notes");

    place(&mut session, 10_160_000);
    let second = save(&session, &root, Some(&first));
    let two = commit(dir.path(), "");
    place(&mut session, 20_320_000);
    save(&session, &root, Some(&second));

    let before = tree(dir.path());
    let history = History::open(&root.join(ENTRY_POINT)).unwrap();
    assert_eq!(history, History::open(&root).unwrap());
    let listed = history.versions(10).unwrap();
    let names: Vec<_> = listed.versions.iter().map(|version| (version.commit.as_str(), version.message.as_str())).collect();
    assert_eq!(names, [(two.as_str(), ""), (one.as_str(), "First layout")]);
    assert_eq!(listed.versions[1].author, "Ada");
    assert_eq!(listed.versions[1].date, "2026-01-31T12:00:00+01:00");
    let mut tags = listed.versions[1].tags.clone();
    tags.sort();
    assert_eq!(tags, ["release/1", "v1"]);
    assert!(!listed.truncated);
    let short = history.versions(1).unwrap();
    assert_eq!((short.versions.len(), short.truncated), (1, true));

    for (id, documents) in [(&one, &first), (&two, &second)] {
        assert_eq!(&encode_documents(history.read(id).unwrap()).unwrap(), documents);
    }
    assert_eq!(tree(dir.path()), before);
}

/// A folder committed with the old entry file is listed and read, also after a save replaced that
/// file and the project is still named by it. A commit with both entry files is refused.
#[test]
fn versions_with_the_old_entry_file_are_read() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    let root = dir.path().join("board");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Old"})).unwrap();
    let saved = save(&session, &root, None);
    let old = root.join("project.pc");
    fs::rename(root.join(ENTRY_POINT), &old).unwrap();
    let one = commit(dir.path(), "Old entry");
    let history = History::open(&old).unwrap();
    assert!(history.read(&one).unwrap().same_document(session.project().unwrap()));

    fs::copy(&old, root.join(ENTRY_POINT)).unwrap();
    let both = commit(dir.path(), "Both entries");
    assert!(history.read(&both).unwrap_err().contains("both project.json and project.pc"));

    fs::remove_file(&old).unwrap();
    place(&mut session, 0);
    save(&session, &root, Some(&saved));
    let two = commit(dir.path(), "New entry");
    let history = History::open(&old).unwrap();
    assert_eq!(history, History::open(&root).unwrap());
    let listed = history.versions(10).unwrap().versions;
    assert_eq!(listed.iter().map(|version| version.commit.as_str()).collect::<Vec<_>>(), [two.as_str(), &both, &one]);
    assert!(history.read(&two).unwrap().same_document(session.project().unwrap()));
}

/// An archive has versions too, next to other projects in the same folder.
#[test]
fn an_archive_has_its_own_versions() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Packed"})).unwrap();
    let path = dir.path().join("a[1].pc");
    crate::conversion::create(session.snapshot().unwrap(), &path, Encoding::Zip).unwrap();
    let one = commit(dir.path(), "Packed");
    crate::conversion::create(session.snapshot().unwrap(), &dir.path().join("a1.pc"), Encoding::Zip).unwrap();
    commit(dir.path(), "Another project");
    let history = History::open(&path).unwrap();
    let listed = history.versions(10).unwrap().versions;
    assert_eq!(listed.iter().map(|version| version.commit.as_str()).collect::<Vec<_>>(), [one.as_str()]);
    assert!(history.read(&one).unwrap().same_document(session.project().unwrap()));
}

/// What is missing is named: the repository, the version, or the project in that version.
#[test]
fn missing_repositories_and_versions_are_explained() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("board");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Board"})).unwrap();
    let documents = save(&session, &root, None);
    // The temporary folder must not lie in a repository of its own.
    assert_eq!(History::open(&root).unwrap_err(), "This project is not in a Git repository.");
    assert!(History::open(&dir.path().join("gone")).is_err());

    git(dir.path(), &["init", "-q"]);
    fs::write(dir.path().join("README.md"), "first").unwrap();
    git(dir.path(), &["add", "README.md"]);
    git(dir.path(), &["commit", "-q", "-m", "Before the board"]);
    let empty = git(dir.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    let history = History::open(&root).unwrap();
    assert_eq!(history.read(&empty).unwrap_err(), "The project is not in this version.");
    assert!(history.read(&"0".repeat(40)).unwrap_err().contains("Git could not read"));
    for name in ["HEAD", "--help", "v1", ""] {
        assert!(history.read(name).unwrap_err().contains("full commit ID"), "{name}");
    }

    let sheet = documents.keys().find(|path| path.starts_with("sheets/")).unwrap();
    fs::write(root.join(sheet), "damaged").unwrap();
    let damaged = commit(dir.path(), "Damaged");
    assert!(history.read(&damaged).unwrap_err().contains("Could not open this version"));
}

/// Only a branch without commits has no versions. A branch whose commit is missing from the
/// repository is an error, not an empty list.
#[test]
fn a_damaged_branch_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    let root = dir.path().join("board");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Board"})).unwrap();
    save(&session, &root, None);
    let history = History::open(&root).unwrap();
    assert_eq!(history.versions(10).unwrap(), Versions { versions: Vec::new(), truncated: false });

    let head = commit(dir.path(), "First");
    fs::remove_file(dir.path().join(".git").join("objects").join(&head[..2]).join(&head[2..])).unwrap();
    let error = history.versions(10).unwrap_err();
    assert!(error.contains("Git could not read"), "{error}");
}

/// A command still running at its time limit is stopped and waited for, and the read fails with
/// the reason; so does one whose reader gives up early. One that ends in time keeps its output
/// and exit status.
#[cfg(unix)]
#[test]
fn commands_are_stopped_at_their_time_limit() {
    use std::time::Instant;
    let run = |script: &str, limit: Duration, give_up: bool| {
        let (mut child, _errors) = start(Command::new("sh").args(["-c", script]).stdout(Stdio::piped())).unwrap();
        let output = child.stdout.take().unwrap();
        let began = Instant::now();
        let result = supervise(child, limit, |_| {
            if give_up {
                return Err("given up".to_owned());
            }
            let mut read = Vec::new();
            output.take(64).read_to_end(&mut read).map_err(|error| error.to_string())?;
            Ok(read)
        });
        (result, began.elapsed())
    };

    let (result, took) = run("exec sleep 30", Duration::from_millis(200), false);
    assert!(result.unwrap_err().contains("did not answer within"));
    assert!(took < Duration::from_secs(10), "{took:?}");

    let (result, took) = run("exec sleep 30", Duration::from_secs(30), true);
    assert_eq!(result.unwrap_err(), "given up");
    assert!(took < Duration::from_secs(10), "{took:?}");

    let (result, _) = run("printf answer; exit 3", Duration::from_secs(30), false);
    let (read, status) = result.unwrap();
    assert_eq!((read.as_slice(), status.code()), (b"answer".as_slice(), Some(3)));
}

/// Every commit that changed the project is listed, also one on a merged branch whose change the
/// merge did not keep. A commit that changed only other files in the project's folders is not,
/// so it never takes a place within the limit. Only commits of the branch's history are read.
#[test]
fn listed_versions_follow_the_whole_history() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    let root = dir.path().join("board");
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Board"})).unwrap();
    let first = save(&session, &root, None);
    let one = commit(dir.path(), "First");

    git(dir.path(), &["checkout", "-q", "-b", "side"]);
    place(&mut session, 0);
    save(&session, &root, Some(&first));
    let side = commit(dir.path(), "Side");
    git(dir.path(), &["checkout", "-q", "-"]);
    fs::create_dir_all(root.join("variants")).unwrap();
    fs::write(root.join("variants").join("README.md"), "notes of the person").unwrap();
    commit(dir.path(), "Notes");
    git(dir.path(), &["merge", "-q", "-s", "ours", "--no-edit", "side"]);

    let history = History::open(&root).unwrap();
    let listed = history.versions(10).unwrap();
    let mut ids: Vec<_> = listed.versions.iter().map(|version| version.commit.clone()).collect();
    ids.sort();
    let mut expected = vec![one.clone(), side.clone()];
    expected.sort();
    assert_eq!((ids, listed.truncated), (expected, false));
    let short = history.versions(1).unwrap();
    assert!(short.truncated && [&one, &side].contains(&&short.versions[0].commit), "{short:?}");

    assert!(history.read(&side).unwrap().same_document(session.project().unwrap()));
    let tree = git(dir.path(), &["rev-parse", "HEAD^{tree}"]).trim().to_owned();
    assert_eq!(history.read(&tree).unwrap_err(), "This ID does not name a commit.");
    let elsewhere = git(dir.path(), &["commit-tree", &tree, "-m", "Elsewhere"]).trim().to_owned();
    assert_eq!(history.read(&elsewhere).unwrap_err(), "This commit is not in the history of the checked-out branch.");
}
