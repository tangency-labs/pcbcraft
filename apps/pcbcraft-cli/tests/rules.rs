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

/// A template is a separate, read-only export. It cannot be treated as a bound rule set.
#[test]
fn rules_export_template_uses_slots_and_preserves_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let mut source = project(Some(250_000));
    class(&mut source, "Private power");
    let original = save(&source, &path("source.pc"));
    let args = ["rules", "export", "source.pc", "template.json", "--template"];
    let result = run(dir.path(), &args);
    assert!(result.status.success(), "{}", text(&result.stderr));
    let bytes = fs::read(path("template.json")).unwrap();
    assert!(!text(&bytes).contains("Private power"));
    let template: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(template, source.execute("rules.export_template", &json!({})).unwrap()["template"]);
    assert_eq!(template["net_classes"], json!([{"rules":{"clearance_nm":300_000}}]));
    assert_eq!(template["board"]["values"]["clearance_nm"], 250_000);
    assert!(!run(dir.path(), &args).status.success());
    assert_eq!(fs::read(path("template.json")).unwrap(), bytes);
    let import = run(dir.path(), &["rules", "import", "source.pc", "template.json", "out.pc"]);
    assert_eq!(import.status.code(), Some(1));
    assert!(!path("out.pc").exists());
    let duplicate = run(dir.path(), &["rules", "export", "source.pc", "bad.json", "--template", "--template"]);
    assert_eq!(duplicate.status.code(), Some(2));
    assert!(!path("bad.json").exists());
    assert_eq!(fs::read(path("source.pc")).unwrap(), original);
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

/// A net-aware `/3` rule set refuses missing or inactive destination nets with exit code 3 and
/// writes nothing, distinguishes unsupported selectors and mismatched versions with exit code 1,
/// and imports cleanly after the net reference is explicitly corrected to an active net.
#[test]
fn net_scoped_rule_set_refuses_unknown_or_inactive_net_until_corrected() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);

    let add_net = |session: &mut Session, name: &str, x_nm: i64| -> (String, String) {
        let params = json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()});
        session.apply("schematic.place_net_label", &params).unwrap();
        let label_id = session.project().unwrap().net_labels().last().unwrap().object_id();
        let registry = session.project().unwrap().inspect_net_registry().unwrap();
        let net = registry["nets"].as_array().unwrap().iter().find(|net| net["name"] == name).unwrap();
        (label_id, net["id"].as_str().unwrap().to_owned())
    };

    let mut source = project(None);
    let (_, source_net) = add_net(&mut source, "CLK", 0);
    let source_board = source.project().unwrap().board_target().unwrap().board;
    let definition = json!({
        "name":"Clock gap","kind":"clearance_nm","value_nm":300_000,
        "scope":{"boards":[source_board],"nets":[source_net]},
        "priority":3,"enabled":{"live":true,"full":true}
    });
    source.apply("rules.create", &json!({"definition":definition,"expected_revision":source.revision()})).unwrap();
    save(&source, &path("source.pc"));

    let mut target = project(None);
    let (_, target_net) = add_net(&mut target, "CLK", 0);
    let (retired_label, retired_net) = add_net(&mut target, "OLD_CLK", 25_400_000);
    target.apply("schematic.delete_net_label", &json!({"id":retired_label,"expected_revision":target.revision()})).unwrap();
    let target_bytes = save(&target, &path("target.pc"));

    let export = run(dir.path(), &["rules", "export", "source.pc", "rules.json"]);
    assert!(export.status.success(), "{}", text(&export.stderr));
    let original: Value = serde_json::from_slice(&fs::read(path("rules.json")).unwrap()).unwrap();
    assert_eq!(original["format"], "pcbcraft-rule-set/3");

    // Unsupported selector and mismatched version label fail at decode time (exit code 1).
    let mut unsupported = original.clone();
    unsupported["scoped_rules"][0]["scope"]["layers"] = json!(["F.Cu"]);
    fs::write(path("unsupported.json"), unsupported.to_string()).unwrap();
    let bad_selector = run(dir.path(), &["rules", "import", "target.pc", "unsupported.json", "out.pc"]);
    assert_eq!(bad_selector.status.code(), Some(1), "{}", text(&bad_selector.stderr));
    assert!(text(&bad_selector.stderr).contains("layers"), "{}", text(&bad_selector.stderr));

    let mut mislabeled = original.clone();
    mislabeled["format"] = json!("pcbcraft-rule-set/1");
    fs::write(path("mislabeled.json"), mislabeled.to_string()).unwrap();
    let bad_version = run(dir.path(), &["rules", "import", "target.pc", "mislabeled.json", "out.pc"]);
    assert_eq!(bad_version.status.code(), Some(1), "{}", text(&bad_version.stderr));
    assert!(text(&bad_version.stderr).contains("pcbcraft-rule-set/3"), "{}", text(&bad_version.stderr));

    // Missing source net (even with same label "CLK") and inactive retired net are refused with
    // exit code 3, printing the specific net ID and writing no output file.
    let mut inactive = original.clone();
    inactive["scoped_rules"][0]["scope"]["nets"] = json!([retired_net]);
    fs::write(path("inactive.json"), inactive.to_string()).unwrap();
    for (file, missing_id) in [("rules.json", source_net.as_str()), ("inactive.json", retired_net.as_str())] {
        let preview = run(dir.path(), &["rules", "preview", "target.pc", file]);
        assert_eq!(preview.status.code(), Some(3), "{}", text(&preview.stderr));
        let expected_reason = format!("refused: Design rule \"Clock gap\" needs net {missing_id}, which is missing or inactive in this project.");
        assert!(text(&preview.stdout).contains(&expected_reason), "{}", text(&preview.stdout));
        let import = run(dir.path(), &["rules", "import", "target.pc", file, "out.pc"]);
        assert_eq!(import.status.code(), Some(3), "{}", text(&import.stderr));
        assert!(text(&import.stdout).contains(&expected_reason), "{}", text(&import.stdout));
    }
    assert!(!path("out.pc").exists());
    assert_eq!(fs::read(path("target.pc")).unwrap(), target_bytes);

    // Explicitly correct the reference to the active destination net; preview and import succeed.
    let mut corrected = original.clone();
    corrected["scoped_rules"][0]["scope"]["nets"] = json!([target_net]);
    fs::write(path("corrected.json"), corrected.to_string()).unwrap();
    let preview = run(dir.path(), &["rules", "preview", "target.pc", "corrected.json"]);
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    let import = run(dir.path(), &["rules", "import", "target.pc", "corrected.json", "out.pc"]);
    assert!(import.status.success(), "{}", text(&import.stderr));
    assert_eq!(fs::read(path("target.pc")).unwrap(), target_bytes);

    let reexport = run(dir.path(), &["rules", "export", "out.pc", "after.json"]);
    assert!(reexport.status.success(), "{}", text(&reexport.stderr));
    let after: Value = serde_json::from_slice(&fs::read(path("after.json")).unwrap()).unwrap();
    assert_eq!(after["format"], "pcbcraft-rule-set/3");
    assert_eq!(after["scoped_rules"][0]["scope"]["nets"], json!([target_net]));
    assert_eq!(after["scoped_rules"][0]["name"], "Clock gap");
    assert_eq!(after["scoped_rules"][0]["value_nm"], 300_000);
}

/// `pcbcraft-cli rules diff` compares two rule set files, lists each changed rule once in text or
/// JSON, leaves both files untouched, and refuses invalid files.
#[test]
fn rules_diff_lists_each_changed_rule_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);

    let mut first = project(Some(200_000));
    class(&mut first, "Power");
    let def = json!({"name":"Wide","kind":"min_track_width_nm","scope":{},"value_nm":300_000,"priority":1,"enabled":{"live":true,"full":true}});
    first.apply("rules.create", &json!({"definition":def,"expected_revision":first.revision()})).unwrap();
    save(&first, &path("first.pc"));

    assert!(run(dir.path(), &["rules", "export", "first.pc", "before.json"]).status.success());
    let before_bytes = fs::read(path("before.json")).unwrap();

    // Diff against itself reports no differences.
    let same = run(dir.path(), &["rules", "diff", "before.json", "before.json"]);
    assert!(same.status.success(), "{}", text(&same.stderr));
    assert_eq!(text(&same.stdout), "No differences.\n");

    // Mutate multiple fields on board, class, and scoped rule in `after.json`.
    let mut after: Value = serde_json::from_slice(&before_bytes).unwrap();
    after["board"]["values"]["clearance_nm"] = json!(250_000);
    after["board"]["values"]["min_track_width_nm"] = json!(150_000);
    after["net_classes"][0]["rules"]["clearance_nm"] = json!(400_000);
    after["scoped_rules"][0]["value_nm"] = json!(350_000);
    after["scoped_rules"][0]["priority"] = json!(3);
    let after_bytes = serde_json::to_vec_pretty(&after).unwrap();
    fs::write(path("after.json"), &after_bytes).unwrap();

    let text_diff = run(dir.path(), &["rules", "diff", "before.json", "after.json"]);
    assert!(text_diff.status.success(), "{}", text(&text_diff.stderr));
    let out = text(&text_diff.stdout);
    assert_eq!(out.matches("changed: board").count(), 1, "{out}");
    assert_eq!(out.matches("changed: net class \"Power\"").count(), 1, "{out}");
    assert_eq!(out.matches("changed: design rule \"Wide\"").count(), 1, "{out}");
    assert!(out.contains("  clearance_nm: 200000 -> 250000\n"), "{out}");
    assert!(out.contains("  value_nm: 300000 -> 350000\n"), "{out}");

    let json_diff = run(dir.path(), &["rules", "diff", "before.json", "after.json", "--json"]);
    assert!(json_diff.status.success(), "{}", text(&json_diff.stderr));
    let parsed: Value = serde_json::from_slice(&json_diff.stdout).unwrap();
    assert_eq!(parsed["entries"].as_array().unwrap().len(), 3, "{parsed}");
    assert_eq!(parsed["summary"], json!({"added":0,"changed":3,"removed":0}));

    // Neither input file was modified.
    assert_eq!(fs::read(path("before.json")).unwrap(), before_bytes);
    assert_eq!(fs::read(path("after.json")).unwrap(), after_bytes);

    // Invalid file fails with non-zero status.
    fs::write(path("bad.json"), "{\"format\":\"unknown\"}").unwrap();
    let bad = run(dir.path(), &["rules", "diff", "before.json", "bad.json"]);
    assert!(!bad.status.success());
    assert!(text(&bad.stderr).contains("bad.json"), "{}", text(&bad.stderr));
}

/// `pcbcraft-cli rules export|preview|import --csv` round-trips board rules, classes, scoped rules
/// and active class memberships, refuses invalid files and unresolved nets without touching inputs,
/// and rejects conflicting export flags.
#[test]
fn rules_csv_export_preview_and_import_round_trip_with_memberships() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);

    let add_net = |session: &mut Session, name: &str, x_nm: i64| -> String {
        let params = json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()});
        session.apply("schematic.place_net_label", &params).unwrap();
        let registry = session.project().unwrap().inspect_net_registry().unwrap();
        registry["nets"].as_array().unwrap().iter().find(|net| net["name"] == name).unwrap()["id"].as_str().unwrap().to_owned()
    };

    let mut source = project(Some(250_000));
    class(&mut source, "Power");
    let power_id = source.project().unwrap().net_classes().definitions[0].id.to_string();
    let source_net = add_net(&mut source, "VCC", 0);
    let target_obj = json!({
        "kind":"persistent",
        "project":source.project().unwrap().id(),
        "scope":source.project().unwrap().net_scope(),
        "net":source_net
    });
    source.apply("nets.set_classes", &json!({"target":target_obj,"classes":[power_id],"expected_revision":source.revision()})).unwrap();
    save(&source, &path("source.pc"));

    let mut target = project(None);
    let target_net = add_net(&mut target, "VCC", 0);
    let target_bytes = save(&target, &path("target.pc"));

    // Conflicting or duplicate flags fail with usage exit code 2.
    let conflict = run(dir.path(), &["rules", "export", "source.pc", "bad.csv", "--template", "--csv"]);
    assert_eq!(conflict.status.code(), Some(2));
    assert!(!path("bad.csv").exists());

    // Export CSV.
    let export = run(dir.path(), &["rules", "export", "source.pc", "rules.csv", "--csv"]);
    assert!(export.status.success(), "{}", text(&export.stderr));
    let csv = fs::read_to_string(path("rules.csv")).unwrap();
    assert!(csv.contains("pcbcraft-rules-csv/1"), "{csv}");
    assert!(csv.contains(&format!("class_membership,{source_net},,,{power_id}")), "{csv}");

    // Importing directly into target (whose net UUID differs) is refused with exit code 3.
    let preview_refused = run(dir.path(), &["rules", "preview", "target.pc", "rules.csv", "--csv"]);
    assert_eq!(preview_refused.status.code(), Some(3), "{}", text(&preview_refused.stderr));
    assert!(text(&preview_refused.stdout).contains(&source_net), "{}", text(&preview_refused.stdout));
    let import_refused = run(dir.path(), &["rules", "import", "target.pc", "rules.csv", "out.pc", "--csv"]);
    assert_eq!(import_refused.status.code(), Some(3), "{}", text(&import_refused.stderr));
    assert!(!path("out.pc").exists());
    assert_eq!(fs::read(path("target.pc")).unwrap(), target_bytes);

    // Membership-only CSV referencing an active destination net and a missing class is refused
    // with a diagnostic naming both the net and the missing class (not board rules).
    let target_board = target.project().unwrap().board_target().unwrap().board;
    let missing_class = "00000000-0000-0000-0000-000000008888";
    let missing_class_csv = format!(
        "record_type,id,name,field,value,length_nm,priority,enabled_live,enabled_full,scope_boards,scope_net_classes,scope_nets\r\n\
         meta,{target_board},Memberships,format,pcbcraft-rules-csv/1,,,,,,,\r\n\
         meta,,,sections,class_memberships,,,,,,,\r\n\
         class_membership,{target_net},,,{missing_class},,,,,,,\r\n"
    );
    fs::write(path("missing-class.csv"), &missing_class_csv).unwrap();
    let missing_class_preview = run(dir.path(), &["rules", "preview", "target.pc", "missing-class.csv", "--csv"]);
    assert_eq!(missing_class_preview.status.code(), Some(3), "{}", text(&missing_class_preview.stderr));
    let missing_class_out = text(&missing_class_preview.stdout);
    assert!(missing_class_out.contains(&format!("Class membership for net {target_net} names net class {missing_class}")), "{missing_class_out}");
    assert!(!missing_class_out.to_lowercase().contains("board"), "{missing_class_out}");

    // Invalid CSV fails with exit code 1 and leaves target untouched.
    fs::write(path("bad.csv"), "not,a,valid,csv\r\n").unwrap();
    let bad = run(dir.path(), &["rules", "import", "target.pc", "bad.csv", "out.pc", "--csv"]);
    assert_eq!(bad.status.code(), Some(1), "{}", text(&bad.stderr));
    assert!(!path("out.pc").exists());

    // Retarget the membership net UUID to the active destination net; preview & import succeed.
    let retargeted = csv.replace(&source_net, &target_net);
    fs::write(path("retargeted.csv"), &retargeted).unwrap();
    let preview = run(dir.path(), &["rules", "preview", "target.pc", "retargeted.csv", "--csv"]);
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    assert!(text(&preview.stdout).contains(&format!("added: net {target_net}, class {power_id}")), "{}", text(&preview.stdout));

    let import = run(dir.path(), &["rules", "import", "target.pc", "retargeted.csv", "out.pc", "--csv"]);
    assert!(import.status.success(), "{}", text(&import.stderr));
    assert_eq!(fs::read(path("target.pc")).unwrap(), target_bytes);

    // Re-exporting from `out.pc` reproduces board clearance, Power class, and net membership.
    let reexport = run(dir.path(), &["rules", "export", "out.pc", "after.csv", "--csv"]);
    assert!(reexport.status.success(), "{}", text(&reexport.stderr));
    let after = fs::read_to_string(path("after.csv")).unwrap();
    assert!(after.contains("board_value,,,clearance_nm,250000,"), "{after}");
    assert!(after.contains(&format!("net_class,{power_id},Power,")), "{after}");
    assert!(after.contains(&format!("class_membership,{target_net},,,{power_id}")), "{after}");
}

/// `pcbcraft-cli rules preview|import --template [--bindings FILE]` applies a slot-based template
/// strictly by explicit destination reference, refuses unbound or invalid inputs without writing
/// output or modifying the source project, and validates flag combinations.
#[test]
fn rules_template_preview_and_import_apply_by_reference() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);

    let mut source = project(Some(250_000));
    class(&mut source, "PrivatePower");
    let src_class = source.project().unwrap().net_classes().definitions[0].id;
    let src_rule = json!({
        "name": "PrivateRule",
        "kind": "min_track_width_nm",
        "scope": { "net_classes": [src_class] },
        "value_nm": 400_000,
        "priority": 1,
        "enabled": { "live": true, "full": true }
    });
    source.apply("rules.create", &json!({"definition":src_rule,"expected_revision":source.revision()})).unwrap();
    save(&source, &path("source.pc"));

    let mut target = project(None);
    class(&mut target, "TargetSupply");
    let dst_class = target.project().unwrap().net_classes().definitions[0].id;
    let target_bytes = save(&target, &path("target.pc"));

    // Export template (contains no names or UUIDs).
    let export = run(dir.path(), &["rules", "export", "source.pc", "template.json", "--template"]);
    assert!(export.status.success(), "{}", text(&export.stderr));

    // Invalid flag combinations exit with usage code 2.
    assert_eq!(run(dir.path(), &["rules", "preview", "target.pc", "template.json", "--bindings", "b.json"]).status.code(), Some(2));
    assert_eq!(run(dir.path(), &["rules", "preview", "target.pc", "template.json", "--template", "--csv"]).status.code(), Some(2));
    assert_eq!(run(dir.path(), &["rules", "preview", "target.pc", "template.json", "--template", "--bindings"]).status.code(), Some(2));

    // Without bindings, slots are unresolved -> exit code 3, no output written.
    let unbound = run(dir.path(), &["rules", "preview", "target.pc", "template.json", "--template"]);
    assert_eq!(unbound.status.code(), Some(3), "{}", text(&unbound.stderr));
    assert!(text(&unbound.stdout).contains("refused:"), "{}", text(&unbound.stdout));
    let unbound_import = run(dir.path(), &["rules", "import", "target.pc", "template.json", "out.pc", "--template"]);
    assert_eq!(unbound_import.status.code(), Some(3), "{}", text(&unbound_import.stderr));
    assert!(!path("out.pc").exists());
    assert_eq!(fs::read(path("target.pc")).unwrap(), target_bytes);

    // Explicit bindings map slot 0 -> existing TargetSupply class and create a new scoped rule.
    let bindings = json!({
        "net_classes": { "0": dst_class },
        "scoped_rules": { "0": { "create": "TargetWidthRule" } }
    });
    fs::write(path("bindings.json"), serde_json::to_vec_pretty(&bindings).unwrap()).unwrap();

    let preview = run(dir.path(), &["rules", "preview", "target.pc", "template.json", "--template", "--bindings", "bindings.json"]);
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    let preview_out = text(&preview.stdout);
    assert!(preview_out.contains("bound: net class slot 0 -> \"TargetSupply\""), "{preview_out}");
    assert!(preview_out.contains("bound: design rule slot 0 -> create \"TargetWidthRule\""), "{preview_out}");
    assert!(preview_out.contains("summary: 2 added, 0 changed, 0 removed"), "{preview_out}");
    assert_eq!(fs::read(path("target.pc")).unwrap(), target_bytes);

    let import = run(dir.path(), &["rules", "import", "target.pc", "template.json", "out.pc", "--template", "--bindings", "bindings.json"]);
    assert!(import.status.success(), "{}", text(&import.stderr));
    assert_eq!(fs::read(path("target.pc")).unwrap(), target_bytes);

    // Verify applied project kept TargetSupply's name, applied board clearance, and created TargetWidthRule.
    let saved_out = decode_packed(&fs::read(path("out.pc")).unwrap()).unwrap().project;
    let out_board = saved_out.board_view(saved_out.board_target().unwrap()).unwrap();
    assert_eq!(out_board.effective_rules().values.clearance_nm, 250_000);
    assert_eq!(saved_out.net_classes().get(dst_class).unwrap().name, "TargetSupply");
    assert_eq!(saved_out.design_rules().len(), 1);
    assert_eq!(saved_out.design_rules()[0].name, "TargetWidthRule");
    assert_eq!(saved_out.design_rules()[0].scope.net_classes.as_deref(), Some(&[dst_class][..]));
}

/// Template preview identifies each changed, added, or removed net class and design rule by its
/// template slot and/or destination UUID so same-named records remain unambiguous.
#[test]
fn rules_template_preview_identifies_same_named_rules_by_slot_and_uuid() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);

    let mut target = project(None);
    let create_rule = |session: &mut Session, value_nm: i64| -> String {
        let before: std::collections::BTreeSet<_> = session.project().unwrap().design_rules().iter().map(|r| r.id).collect();
        let def = json!({
            "name": "SharedWidth",
            "kind": "min_track_width_nm",
            "scope": {},
            "value_nm": value_nm,
            "priority": 1,
            "enabled": { "live": true, "full": true }
        });
        session.apply("rules.create", &json!({"definition":def,"expected_revision":session.revision()})).unwrap();
        session.project().unwrap().design_rules().iter().find(|r| !before.contains(&r.id)).unwrap().id.to_string()
    };
    let rule_a = create_rule(&mut target, 200_000);
    let rule_b = create_rule(&mut target, 200_000);
    let rule_c = create_rule(&mut target, 180_000);
    save(&target, &path("target.pc"));

    // Template binds slot 0 -> rule_a (unchanged) and slot 1 -> rule_b (value tightened), while
    // leaving same-named rule_c unbound so `--remove-missing --looser` removes it without a slot.
    let template = json!({
        "format": "pcbcraft-rule-template/1",
        "net_classes": [],
        "scoped_rules": [
            {
                "kind": "min_track_width_nm",
                "scope": {},
                "value_nm": 200_000,
                "priority": 1,
                "enabled": { "live": true, "full": true }
            },
            {
                "kind": "min_track_width_nm",
                "scope": {},
                "value_nm": 350_000,
                "priority": 1,
                "enabled": { "live": true, "full": true }
            }
        ]
    });
    let bindings = json!({
        "scoped_rules": {
            "0": rule_a,
            "1": rule_b
        }
    });
    fs::write(path("template.json"), serde_json::to_vec_pretty(&template).unwrap()).unwrap();
    fs::write(path("bindings.json"), serde_json::to_vec_pretty(&bindings).unwrap()).unwrap();

    let preview = run(
        dir.path(),
        &["rules", "preview", "target.pc", "template.json", "--template", "--bindings", "bindings.json", "--remove-missing", "--looser"],
    );
    assert!(preview.status.success(), "{}", text(&preview.stderr));
    let out = text(&preview.stdout);
    let expected_changed = format!("changed: design rule \"SharedWidth\" [slot 1, {rule_b}], value_nm: 200000 -> 350000");
    let expected_removed = format!("removed: design rule \"SharedWidth\" [{rule_c}]");
    assert!(out.contains(&expected_changed), "{out}");
    assert!(out.contains(&expected_removed), "{out}");
    assert!(!out.lines().any(|line| line.starts_with("changed:") && line.contains(&rule_a)), "{out}");
}
