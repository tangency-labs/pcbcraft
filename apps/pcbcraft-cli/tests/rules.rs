//! `pcbcraft-cli rules` through the built executable: export, preview and import between projects.
#![allow(clippy::unwrap_used)]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use pcbcraft_engine::{
    Session,
    persistence::{decode_packed, encode_packed},
};
use serde_json::{Value, json};

/// A new project with a board. `clearance_nm` gives the board saved rules.
fn project(clearance_nm: Option<i64>) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    if let Some(clearance_nm) = clearance_nm {
        let mut values = session.inspect()["project"]["boards"][0]["rules"]["effective"]["values"].clone();
        values["clearance_nm"] = json!(clearance_nm);
        let board = session.project().unwrap().board_target().unwrap().board;
        let params = json!({"board":board,"rules":values,"expected_revision":session.revision()});
        session.apply("pcb.set_rules", &params).unwrap();
    }
    session
}

fn class(session: &mut Session, name: &str) {
    let params = json!({"name":name,"rules":{"clearance_nm":300_000},"expected_revision":session.revision()});
    session.apply("net_classes.create", &params).unwrap();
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

/// Rules written from one project and imported into another give that project the same rules, as a
/// package and as a folder. The inputs stay as they were.
#[test]
fn rules_move_to_another_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let mut source = project(Some(250_000));
    class(&mut source, "Power");
    save(&source, &path("source.pc"));
    let target = save(&project(None), &path("target.pc"));

    let export = run(dir.path(), &["rules", "export", "source.pc", "rules.json"]);
    assert!(export.status.success(), "{}", text(&export.stderr));
    let again = run(dir.path(), &["rules", "export", "source.pc", "rules.json"]);
    assert!(!again.status.success() && text(&again.stderr).contains("already exists"), "{}", text(&again.stderr));

    let preview = run(dir.path(), &["rules", "preview", "target.pc", "rules.json"]);
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    let listed = text(&preview.stdout);
    assert!(listed.contains("added: net class \"Power\"\n  rules.clearance_nm: 300000\n"), "{listed}");
    assert!(
        listed.contains("added: board (The board used the built-in defaults.)\n") && listed.contains("  values.clearance_nm: 250000\n"),
        "{listed}"
    );
    assert!(!listed.contains("Looser"), "{listed}");

    for output in ["ruled.pc", "ruled"] {
        let import = run(dir.path(), &["rules", "import", "target.pc", "rules.json", output]);
        assert!(import.status.success(), "{}", text(&import.stderr));
        let copy = format!("{output}.json");
        let export = run(dir.path(), &["rules", "export", output, &copy]);
        assert!(export.status.success(), "{}", text(&export.stderr));
        let read = |name: &str| serde_json::from_slice::<Value>(&fs::read(path(name)).unwrap()).unwrap();
        let (from, to) = (read("rules.json"), read(&copy));
        assert_eq!((&from["board"], &from["net_classes"]), (&to["board"], &to["net_classes"]));
    }
    assert_eq!(fs::read(path("target.pc")).unwrap(), target, "the input is never changed");
}

/// A looser limit is kept and listed, unless `--looser` is given.
#[test]
fn a_looser_limit_needs_the_option() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    save(&project(Some(160_000)), &path("loose.pc"));
    save(&project(Some(250_000)), &path("strict.pc"));
    assert!(run(dir.path(), &["rules", "export", "loose.pc", "rules.json"]).status.success());
    for (options, output, clearance_nm) in [(&[][..], "kept.pc", 250_000), (&["--looser"][..], "loosened.pc", 160_000)] {
        let args = [&["rules", "import", "strict.pc", "rules.json", output], options].concat();
        let import = run(dir.path(), &args);
        assert!(import.status.success(), "{}", text(&import.stderr));
        assert_eq!(text(&import.stdout).contains("kept: board, clearance_nm stays 250000"), options.is_empty(), "{}", text(&import.stdout));
        let saved = decode_packed(&fs::read(path(output)).unwrap()).unwrap().project;
        let board = saved.board_view(saved.board_target().unwrap()).unwrap();
        assert_eq!(board.effective_rules().values.clearance_nm, clearance_nm);
    }
}

/// When the file switches one check of a design rule off and the other on, both are on afterwards,
/// and the preview says so on both lines.
#[test]
fn a_kept_check_is_shown_with_the_one_the_file_adds() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = project(None);
    let definition = json!({"name":"Gap","kind":"clearance_nm","scope":{},"value_nm":300_000,"priority":1,"enabled":{"live":false,"full":true}});
    session.apply("rules.create", &json!({"definition":definition,"expected_revision":session.revision()})).unwrap();
    save(&session, &dir.path().join("target.pc"));
    assert!(run(dir.path(), &["rules", "export", "target.pc", "rules.json"]).status.success());
    let mut set: Value = serde_json::from_slice(&fs::read(dir.path().join("rules.json")).unwrap()).unwrap();
    set["scoped_rules"][0]["enabled"] = json!({"live":true,"full":false});
    fs::write(dir.path().join("rules.json"), set.to_string()).unwrap();
    let preview = run(dir.path(), &["rules", "preview", "target.pc", "rules.json"]);
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    let change = r#"design rule "Gap", enabled: {"full":true,"live":false} -> {"full":true,"live":true}"#;
    let expected = format!("changed: {change}\nkept: {change} (The file switches off a check of this rule.)\n");
    assert_eq!(text(&preview.stdout), expected);
}

/// A board on the built-in defaults takes the file's limits, and the looser ones are called out.
#[test]
fn limits_looser_than_the_defaults_are_listed() {
    let dir = tempfile::tempdir().unwrap();
    save(&project(Some(150_000)), &dir.path().join("source.pc"));
    save(&project(None), &dir.path().join("target.pc"));
    assert!(run(dir.path(), &["rules", "export", "source.pc", "rules.json"]).status.success());
    let preview = run(dir.path(), &["rules", "preview", "target.pc", "rules.json"]);
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    let looser: Vec<_> = text(&preview.stdout).lines().filter(|line| line.contains("Looser")).collect();
    assert_eq!(looser, ["changed: board, clearance_nm: 200000 -> 150000 (Looser than the built-in default.)"]);
}

/// The preview names the records that have another ID in the project than in the file.
#[test]
fn records_matched_under_another_id_are_listed() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    for name in ["source.pc", "target.pc"] {
        let mut session = project(None);
        class(&mut session, "Power");
        save(&session, &path(name));
    }
    let mut ids = Vec::new();
    for (input, output) in [("source.pc", "rules.json"), ("target.pc", "target.json")] {
        assert!(run(dir.path(), &["rules", "export", input, output]).status.success());
        let set: Value = serde_json::from_slice(&fs::read(path(output)).unwrap()).unwrap();
        ids.push([&set["source_board"], &set["net_classes"][0]["id"]].map(|id| id.as_str().unwrap().to_owned()));
    }
    let preview = run(dir.path(), &["rules", "preview", "target.pc", "rules.json"]);
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    let matched: Vec<_> = text(&preview.stdout).lines().filter(|line| line.starts_with("matched: ")).collect();
    let expected =
        [format!("matched: board, {} -> {}", ids[0][0], ids[1][0]), format!("matched: net class \"Power\" by name, {} -> {}", ids[0][1], ids[1][1])];
    assert_eq!(matched, expected);
    let own = run(dir.path(), &["rules", "preview", "source.pc", "rules.json"]);
    assert_eq!(text(&own.stdout), "No differences.\n");
}

/// Text quoted from a bad file can't control the terminal.
#[test]
fn a_bad_file_is_quoted_safely() {
    let dir = tempfile::tempdir().unwrap();
    save(&project(None), &dir.path().join("target.pc"));
    let document = json!({"format":"\u{1b}[2Jother","name":"Rules","source_board":"00000000-0000-0000-0000-000000000001"});
    fs::write(dir.path().join("rules.json"), document.to_string()).unwrap();
    let preview = run(dir.path(), &["rules", "preview", "target.pc", "rules.json"]);
    assert_eq!(preview.status.code(), Some(1));
    let message = text(&preview.stderr);
    assert!(message.contains("\\u{1b}[2Jother") && !message.contains('\u{1b}'), "{message}");
}

/// A refused import lists why, writes nothing and exits with 3. A bad file and unknown options
/// write nothing either.
#[test]
fn a_refused_import_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let mut source = project(None);
    class(&mut source, "Power");
    save(&source, &path("source.pc"));
    let mut target = project(None);
    class(&mut target, "Power");
    class(&mut target, "Power");
    save(&target, &path("target.pc"));
    assert!(run(dir.path(), &["rules", "export", "source.pc", "rules.json"]).status.success());

    let import = run(dir.path(), &["rules", "import", "target.pc", "rules.json", "out.pc"]);
    assert_eq!(import.status.code(), Some(3), "{}", text(&import.stderr));
    assert!(text(&import.stdout).contains("refused: Net class \"Power\" can't be matched by name"), "{}", text(&import.stdout));
    assert_eq!(run(dir.path(), &["rules", "preview", "target.pc", "rules.json"]).status.code(), Some(3));

    fs::write(path("bad.json"), "{}").unwrap();
    assert_eq!(run(dir.path(), &["rules", "import", "target.pc", "bad.json", "out.pc"]).status.code(), Some(1));
    for bad in [&["--looser", "--looser"][..], &["--force"][..]] {
        let args = [&["rules", "import", "target.pc", "rules.json", "out.pc"], bad].concat();
        assert_eq!(run(dir.path(), &args).status.code(), Some(2));
    }
    assert!(!path("out.pc").exists());
}
