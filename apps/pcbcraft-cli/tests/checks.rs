//! `pcbcraft-cli check` and `pcbcraft-cli export` through the built executable: exit statuses,
//! the report beside the same commands in a read-only session, and unchanged project files.
#![allow(clippy::unwrap_used)]

use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output},
};

use pcbcraft_engine::{
    ADD_TRACKS, CHECK_DESIGN, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_SYMBOL, Session, SessionScope,
    board::{drawing::ADD_DRAWING, fabrication::review::Package, output_recipe::SET_OUTPUT_RECIPE, setup::LayerPurpose, zones::ADD_ZONE},
    erc,
};
use serde_json::{Value, json};

const MM: i64 = 1_000_000;

/// A 20 × 10 mm two-layer board with no findings.
fn clean_board() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
    let outline = layer(&session, LayerPurpose::Outline);
    let points = [(0, 0), (20, 0), (20, 10), (0, 10)].map(|(x, y)| json!({"x_nm": x * MM, "y_nm": y * MM}));
    session
        .apply(
            ADD_DRAWING,
            &json!({"layer": outline, "closed": true, "stroke_nm": 250_000, "points": points, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
}

/// The ID of the first board layer with `purpose`.
fn layer(session: &Session, purpose: LayerPurpose) -> Value {
    let project = session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    json!(board.layers().iter().find(|layer| layer.purpose == purpose).unwrap().id)
}

/// Two 0.2 mm tracks, 0.1 mm apart.
fn add_close_tracks(session: &mut Session) {
    let front = layer(session, LayerPurpose::Copper);
    for y_nm in [5 * MM, 5 * MM + 300_000] {
        let points = [5 * MM, 15 * MM].map(|x_nm| json!({"x_nm": x_nm, "y_nm": y_nm}));
        session.apply(ADD_TRACKS, &json!({"layer": front, "width_nm": 200_000, "points": points, "expected_revision": session.revision()})).unwrap();
    }
}

/// Write the session's project as a package in `dir`.
fn save(session: &Session, dir: &Path) -> Vec<u8> {
    let bytes = pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
    fs::write(dir.join("board.pc"), &bytes).unwrap();
    bytes
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// A read-only session on the saved project, as `mcp --read-only` opens it.
fn reader(path: &Path) -> Session {
    let mut session = Session::with_scope(SessionScope::ReadOnly);
    session.open_snapshot(pcbcraft_storage::preview(path).unwrap());
    session
}

/// Every file below `folder` with its bytes.
fn contents(folder: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// #1407: a clean project exits with 0, one with a clearance error with 3, and a damaged file
/// with 1. The project file keeps its bytes.
#[test]
fn exit_status_tells_findings_from_a_failed_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = clean_board();
    let saved = save(&session, dir.path());
    let clean = run(dir.path(), &["check", "board.pc"]);
    assert_eq!(clean.status.code(), Some(0), "{} {}", text(&clean.stdout), text(&clean.stderr));
    assert_eq!(text(&clean.stdout), "ERC: 0 errors, 0 warnings\nDRC: 0 errors, 0 warnings\n");
    assert_eq!(fs::read(dir.path().join("board.pc")).unwrap(), saved);

    add_close_tracks(&mut session);
    let saved = save(&session, dir.path());
    let failing = run(dir.path(), &["check", "board.pc"]);
    assert_eq!(failing.status.code(), Some(3), "{}", text(&failing.stderr));
    assert!(text(&failing.stdout).contains("  error: clearance · "), "{}", text(&failing.stdout));
    assert_eq!(run(dir.path(), &["check", "board.pc", "--fail-on", "none"]).status.code(), Some(0));
    assert_eq!(run(dir.path(), &["check", "board.pc", "--erc"]).status.code(), Some(0), "the schematic has no findings");
    assert_eq!(fs::read(dir.path().join("board.pc")).unwrap(), saved);

    fs::write(dir.path().join("board.pc"), &saved[..saved.len() / 2]).unwrap();
    let damaged = run(dir.path(), &["check", "board.pc"]);
    assert_eq!(damaged.status.code(), Some(1));
    assert!(text(&damaged.stderr).contains("could not open board.pc") && damaged.stdout.is_empty(), "{}", text(&damaged.stderr));
    assert_eq!(run(dir.path(), &["check", "board.pc", "--fail-on", "info"]).status.code(), Some(2));
}

/// A report or summary that cannot be written is a failed run, not a panic and not a finding.
#[cfg(target_os = "linux")]
#[test]
fn output_that_cannot_be_written_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    save(&clean_board(), dir.path());
    for args in [&["check", "board.pc"][..], &["check", "board.pc", "--json", "-"]] {
        let full = fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir.path()).args(args).stdout(full).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(text(&output.stderr).contains("could not write the output"), "{args:?}: {}", text(&output.stderr));
    }
    // The message about the failure goes to stderr too, which may be what cannot be written.
    for (args, status) in [(["check", "board.pc", "--json", "-"], 1), (["check", "board.pc", "--fail-on", "info"], 2)] {
        let full = fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir.path()).args(args).stderr(full).output().unwrap();
        assert_eq!(output.status.code(), Some(status), "{args:?}");
    }
}

/// Verify `pcbcraft-cli check` exits 3 on a reversed polarized capacitor, prints both nets and
/// voltages, and matches read-only headless MCP `erc.run` and `erc.report` JSON.
#[test]
fn reversed_capacitor_matches_read_only_headless_mcp() {
    use pcbcraft_mcp::{Backend, Headless};
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":false})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"capacitor-polarized","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let pins = s.project().unwrap().symbols()[0].pins();
    for ((name, value), pin) in [("GND", "0"), ("VCC", "12")].into_iter().zip(pins) {
        let label = json!({"name":name,"style":"local","x_nm":pin.x_nm,"y_nm":pin.y_nm,"expected_revision":s.revision()});
        s.apply(pcbcraft_engine::net_labels::ADD, &label).unwrap();
        let project = s.project().unwrap();
        let registry = project.inspect_net_registry().unwrap();
        let net = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap();
        let address = json!({"project":project.id(),"scope":registry["scope"],"net":net["id"]});
        let voltage = json!({"magnitude":{"value":value,"unit":"V"},"reference":{"kind":"earth"},"basis":"dc"});
        let params =
            json!({"expected_revision":s.revision(),"version":1,"target":{"kind":"net","address":address},"intent":{"working_voltage":voltage}});
        s.apply("electrical_intent.set", &params).unwrap();
    }
    save(&s, dir.path());
    let output = run(dir.path(), &["check", "board.pc", "--json", "-"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("+ on GND (0 V), − on VCC (12 V)"));
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut mcp = Headless::with_scope(SessionScope::ReadOnly, reader(&dir.path().join("board.pc")).snapshot());
    for command in [erc::RUN, erc::REPORT] {
        let reply = mcp.call("engine.execute", json!({"command":command,"params":{},"inspect":false})).unwrap();
        assert_eq!(reply["erc_report"], cli["erc"]);
    }
}

/// Wire two open collectors together and check that their single warning is printed and trips the warning threshold.
#[test]
fn missing_pull_is_listed_in_the_erc_summary() {
    use pcbcraft_engine::library::sources;

    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let library = json!({"format":"pcbcraft-library/1","id":"erc-fixture","name":"ERC fixture","license":"MIT OR Apache-2.0"});
    let symbol = json!({
        "format":"pcbcraft-symbol/1","id":"collector","revision":1,"name":"Collector",
        "reference_prefix":"U","default_value":"Collector",
        "terminals":[{"id":"1","electrical_type":"open_collector"}],
        "units":[{"id":"main","drawing":[{"type":"circle","center_nm":[0,-1_905_000],"radius_nm":635_000}],
                 "pins":[{"terminal":"1","at_nm":[0,0]}]}]
    });
    let documents = json!({"library.json":library.to_string(),"symbols/collector.json":symbol.to_string()});
    session.execute(sources::LOAD, &json!({"source":"custom","documents":documents})).unwrap();
    let definition = session.libraries().latest_symbol("erc-fixture", "collector").unwrap();
    let digest = sources::symbol_digest(&definition).unwrap();
    for x_nm in [0, 12_700_000] {
        let params = json!({
            "library":"erc-fixture", "definition":"collector", "definition_revision":definition.revision(), "definition_digest":digest,
            "x_nm":x_nm, "y_nm":0, "expected_revision":session.revision()
        });
        session.apply(PLACE_SYMBOL, &params).unwrap();
    }
    let symbols = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect::<Vec<_>>();
    let wire = json!({
        "from":{"symbol":symbols[0],"terminal":"1"}, "to":{"symbol":symbols[1],"terminal":"1"}, "expected_revision":session.revision()
    });
    session.apply(CONNECT_PINS, &wire).unwrap();
    save(&session, dir.path());

    let output = run(dir.path(), &["check", "board.pc", "--erc", "--fail-on", "warning"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let summary = text(&output.stdout);
    assert!(summary.starts_with("ERC: 0 errors, 1 warning\n  warning: missing pull · net "), "{summary}");
    assert!(summary.contains(", 2 open-collector/emitter pins without a pull resistor, sheet "), "{summary}");
    assert!(!summary.contains("not listed in detail"), "{summary}");
}

/// Wire `SDA` to `I2C_DATA` and check that CLI text and JSON report one warning with both names,
/// both anchor positions, resolved display name `I2C_DATA`, and the resolution rule.
#[test]
fn multiple_net_names_reports_resolved_name_and_resolution_rule() {
    use pcbcraft_mcp::{Backend, Headless};

    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    for x_nm in [0, 20 * 1_270_000] {
        session.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": x_nm, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    }
    let symbols = session.project().unwrap().symbols();
    let (left, right) = (symbols[0].id(), symbols[1].id());
    let (left_at, right_at) = (symbols[0].pins()[1], symbols[1].pins()[0]);
    session
        .apply(
            CONNECT_PINS,
            &json!({"from": {"symbol": left, "terminal": "2"}, "to": {"symbol": right, "terminal": "1"}, "expected_revision": session.revision()}),
        )
        .unwrap();
    for (name, at) in [("SDA", left_at), ("I2C_DATA", right_at)] {
        session
            .apply(
                pcbcraft_engine::net_labels::ADD,
                &json!({"name": name, "style": "local", "x_nm": at.x_nm, "y_nm": at.y_nm, "expected_revision": session.revision()}),
            )
            .unwrap();
    }
    save(&session, dir.path());

    let output = run(dir.path(), &["check", "board.pc", "--erc", "--fail-on", "warning", "--json", "-"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let summary = text(&output.stderr);
    assert!(summary.contains("warning: multiple net names · net I2C_DATA (bytewise_smallest_name) carries I2C_DATA, SDA, sheet "), "{summary}");
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut mcp = Headless::with_scope(SessionScope::ReadOnly, reader(&dir.path().join("board.pc")).snapshot());
    for command in [erc::RUN, erc::REPORT] {
        let reply = mcp.call("engine.execute", json!({"command": command, "params": {}, "inspect": false})).unwrap();
        assert_eq!(reply["erc_report"], cli["erc"]);
    }
    let rule = cli["erc"]["rules"].as_array().unwrap().iter().find(|entry| entry["rule"] == "multiple_net_names").unwrap();
    let finding = &rule["result"]["multiple_net_names_check"]["findings"][0];
    assert_eq!(finding["severity"], "warning");
    assert_eq!(finding["net_name"], "I2C_DATA");
    assert_eq!(finding["resolution"], "bytewise_smallest_name");
    assert_eq!(finding["names"], json!(["I2C_DATA", "SDA"]));
    assert_eq!(finding["anchors"].as_array().unwrap().len(), 2);
}

/// Unconnected pins are warnings: they fail the check only with `--fail-on warning`. A project
/// without a board passes on its ERC alone, and `--drc` on it cannot run.
#[test]
fn warnings_fail_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    session.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    save(&session, dir.path());
    let lenient = run(dir.path(), &["check", "board.pc"]);
    assert_eq!(lenient.status.code(), Some(0), "{}", text(&lenient.stderr));
    let summary = text(&lenient.stdout);
    assert!(summary.starts_with("ERC: 0 errors, 2 warnings\n  warning: unconnected pin · "), "{summary}");
    assert!(summary.ends_with("DRC: not run; the project has no board\n"), "{summary}");
    assert_eq!(run(dir.path(), &["check", "board.pc", "--fail-on", "warning"]).status.code(), Some(3));
    assert_eq!(run(dir.path(), &["check", "board.pc", "--drc"]).status.code(), Some(1));

    // A waived finding no longer counts; the summary says that there is one.
    let pin = session.execute(erc::RUN, &json!({})).unwrap()["erc_report"]["rules"][0]["result"]["no_connect_check"]["findings"][0]["key"].take();
    let waiver = json!({"finding": {"key": pin}, "reason": "Spare part", "expected_revision": session.revision()});
    session.apply(erc::waivers::WAIVE, &waiver).unwrap();
    save(&session, dir.path());
    let summary = run(dir.path(), &["check", "board.pc"]).stdout;
    assert!(text(&summary).starts_with("ERC: 0 errors, 1 warning\n"), "{}", text(&summary));
    assert!(text(&summary).contains("\n  note: 1 finding waived\n"), "{}", text(&summary));
}

/// Label name conflicts (`case_only_names` and `local_global_same_name`) appear in the ERC text
/// summary as listed warnings rather than being miscounted as unlisted findings.
#[test]
fn erc_lists_label_name_conflicts_in_summary_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    session.apply(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name": "Second", "expected_revision": session.revision()})).unwrap();
    let sheets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    for (sheet, name, style, x_nm) in
        [(sheets[0], "CLK", "local", 0), (sheets[0], "clk", "local", 10 * MM), (sheets[0], "EN", "local", 20 * MM), (sheets[1], "EN", "global", 0)]
    {
        session
            .apply(
                pcbcraft_engine::net_labels::ADD,
                &json!({"sheet": sheet.id(), "name": name, "style": style, "x_nm": x_nm, "y_nm": 0, "expected_revision": session.revision()}),
            )
            .unwrap();
    }
    save(&session, dir.path());

    let output = run(dir.path(), &["check", "board.pc", "--erc", "--fail-on", "warning"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let summary = text(&output.stdout);
    assert!(summary.starts_with("ERC: 0 errors, 2 warnings\n"), "{summary}");
    assert!(summary.contains("  warning: case only names · CLK, clk, sheet "), "{summary}");
    assert!(summary.contains("  warning: local global same name · EN, sheet "), "{summary}");
    assert!(!summary.contains("not listed in detail, even with --json"), "{summary}");

    let json_run = run(dir.path(), &["check", "board.pc", "--erc", "--fail-on", "warning", "--json", "-"]);
    assert_eq!(json_run.status.code(), Some(3), "{}", text(&json_run.stderr));
    let report: Value = serde_json::from_slice(&json_run.stdout).unwrap();
    assert_eq!((&report["errors"], &report["warnings"]), (&json!(0), &json!(2)));
    assert_eq!(text(&json_run.stderr), summary);
}

/// An overloaded rail and inputs above their range are printed with their numbers, and what the two
/// supply rules could not check is noted.
#[test]
fn power_budget_and_supply_range_are_listed_in_the_erc_summary() {
    use pcbcraft_engine::{library::sources, net_labels, part_instances::PLACE_PART};

    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    let (rated, load) = ("pcbcraft:rated-output-current", "pcbcraft:load-current");
    let current = |name: &str| json!({"name":name,"value_type":{"type":"quantity","quantity":"current","unit":"A"}});
    let category = json!({"format":"pcbcraft-category/1","library":"supply","id":"supply","revision":1,"name":"Supply","license":"MIT",
        "fields":{(rated):current("Rated output current"),(load):current("Load current")}});
    let mut documents = json!({
        "library.json":json!({"format":"pcbcraft-library/1","id":"supply","name":"Supply","license":"MIT"}).to_string(),
        "categories/supply.json":category.to_string()
    });
    for (id, kind, field, amps) in [("source", "power_out", rated, "0.5"), ("load", "power_in", load, "0.3")] {
        let symbol = json!({"format":"pcbcraft-symbol/1","id":id,"revision":1,"name":id,"reference_prefix":"U","default_value":id,
            "terminals":[{"id":"1","electrical_type":kind}],
            "units":[{"id":"main","drawing":[{"type":"circle","center_nm":[0,-1_905_000],"radius_nm":635_000}],"pins":[{"terminal":"1","at_nm":[0,0]}]}]});
        let mut part = json!({"format":"pcbcraft-part/2","library":"supply","id":id,"revision":1,"name":id,"license":"MIT",
            "source":{"kind":"fixture","reference":"Supply test fixture","locator":"none"},
            "symbol":{"library":"supply","id":id,"revision":1},
            "category":{"definition":{"library":"supply","id":"supply","revision":1}},
            "fixed_parameters":{(field):{"type":"quantity","value":amps,"unit":"A"}},
            "packages":{"test":{"name":"Test","footprint":{"library":"basic-components","id":"capacitor-0603","revision":4},
                "mapping":{"1":["1"]},"unconnected_pads":["2"]}}});
        if id == "load" {
            part["format"] = json!("pcbcraft-part/4");
            part["terminal_ratings"] = json!({"1":{"supply_max":{"type":"quantity","value":"3.6","unit":"V"}}});
        }
        documents[format!("symbols/{id}.json")] = json!(symbol.to_string());
        documents[format!("parts/{id}.json")] = json!(part.to_string());
    }
    let loaded = session.execute(sources::LOAD, &json!({"source":"supply","documents":documents})).unwrap();
    let source = loaded.as_array().unwrap().iter().find(|source| source["source"] == "supply").unwrap();
    assert_eq!(source["problems"], json!([]));
    // The last load is alone on a rail without a source or a stated voltage.
    for (index, (id, net)) in [("source", "VDD"), ("load", "VDD"), ("load", "VDD"), ("load", "OTHER")].into_iter().enumerate() {
        let mut place = json!({"library":"supply","definition":id,"definition_revision":1});
        place["definition_digest"] = session.execute(sources::RESOLVE_PART, &place).unwrap()["digest"].take();
        (place["x_nm"], place["y_nm"]) = (json!(i64::try_from(index).unwrap() * 20 * 1_270_000), json!(0));
        place["expected_revision"] = json!(session.revision());
        session.apply(PLACE_PART, &place).unwrap();
        let at = session.project().unwrap().symbols().last().unwrap().pins()[0];
        let label = json!({"name":net,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()});
        session.apply(net_labels::ADD, &label).unwrap();
    }
    let project = session.project().unwrap();
    let registry = project.inspect_net_registry().unwrap();
    let net = registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == "VDD").unwrap();
    let address = json!({"project":project.id(),"scope":registry["scope"],"net":net["id"]});
    let voltage = json!({"magnitude":{"value":"5","unit":"V"},"reference":{"kind":"earth"},"basis":"dc"});
    let params =
        json!({"expected_revision":session.revision(),"version":1,"target":{"kind":"net","address":address},"intent":{"working_voltage":voltage}});
    session.apply("electrical_intent.set", &params).unwrap();
    save(&session, dir.path());

    let output = run(dir.path(), &["check", "board.pc", "--erc"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let summary = text(&output.stdout);
    assert!(summary.starts_with("ERC: 3 errors, "), "{summary}");
    let line = |start: &str| summary.lines().filter(|line| line.starts_with(start)).collect::<Vec<_>>();
    let budget = line("  error: power budget · ");
    assert!(budget.len() == 1 && budget[0].contains("(120%)") && budget[0].contains(", sheet "), "{summary}");
    let above = line("  error: supply above max · ");
    assert!(above.len() == 2 && above.iter().all(|line| line.contains("3.6 V") && line.contains("5 V")), "{summary}");
    assert!(summary.contains("\n  note: 1 item not checked for power budget\n"), "{summary}");
    assert!(summary.contains("\n  note: 1 item not checked for supply range\n"), "{summary}");
    assert!(!summary.contains("not listed in detail"), "{summary}");
}

/// A project without a board has nothing for DRC to check. Asking for DRC by name fails the run,
/// with or without `--erc` and in either order, and no report is written; only the default
/// passes on ERC alone.
#[test]
fn drc_named_on_a_project_without_a_board_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    save(&session, dir.path());
    for args in [&["--drc"][..], &["--erc", "--drc"], &["--drc", "--erc", "--json", "report.json"]] {
        let output = run(dir.path(), &[&["check", "board.pc"][..], args].concat());
        assert_eq!(output.status.code(), Some(1), "{args:?}: {}{}", text(&output.stdout), text(&output.stderr));
        assert!(output.stdout.is_empty(), "{args:?}: {}", text(&output.stdout));
    }
    assert!(!dir.path().join("report.json").exists());
    let default = run(dir.path(), &["check", "board.pc"]);
    assert_eq!(default.status.code(), Some(0), "{}", text(&default.stderr));
    assert!(text(&default.stdout).ends_with("DRC: not run; the project has no board\n"), "{}", text(&default.stdout));
}

/// The JSON report holds what the same commands return in a read-only session, and goes to a new
/// file or to stdout. A project folder is read without writing to it, and a report inside it is
/// refused.
#[test]
fn json_report_matches_the_session_commands() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = clean_board();
    add_close_tracks(&mut session);
    session.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    let folder = dir.path().join("board");
    pcbcraft_storage::conversion::create(session.snapshot().unwrap(), &folder, pcbcraft_storage::conversion::encoding_for(&folder)).unwrap();
    let before = contents(&folder);

    let written = run(dir.path(), &["check", "board", "--json", "report.json"]);
    assert_eq!(written.status.code(), Some(3), "{}", text(&written.stderr));
    let report: Value = serde_json::from_slice(&fs::read(dir.path().join("report.json")).unwrap()).unwrap();
    let mut reader = reader(&folder);
    assert_eq!(report["erc"], reader.execute(erc::RUN, &json!({})).unwrap()["erc_report"]);
    let drc = reader.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    for field in ["violations", "counts", "total", "rules", "fingerprint"] {
        assert_eq!(report["drc"][field], drc[field], "{field}");
    }
    assert_eq!((&report["format"], &report["failed"]), (&json!("pcbcraft-check/1"), &json!(true)));
    assert_eq!((&report["errors"], &report["warnings"]), (&drc["total"], &json!(2)));

    let printed = run(dir.path(), &["check", "board", "--json", "-"]);
    assert_eq!(serde_json::from_slice::<Value>(&printed.stdout).unwrap(), report);
    assert_eq!(printed.stderr, written.stdout, "the summary moves to stderr");

    for (path, reason) in [("report.json", "report output already exists"), ("board/report.json", "could not select")] {
        let refused = run(dir.path(), &["check", "board", "--json", path]);
        assert_eq!(refused.status.code(), Some(1), "{path}");
        assert!(text(&refused.stderr).contains(reason), "{}", text(&refused.stderr));
    }
    assert_eq!(contents(&folder), before);
}

/// The report lists every design-check finding, also past the first page of 1,000.
#[test]
fn json_report_lists_findings_past_the_first_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = clean_board();
    let front = layer(&session, LayerPurpose::Copper);
    // Every narrow segment of the zigzag is a track-width finding.
    for row in 0..5 {
        let points = (0..250)
            .map(|index| json!({"x_nm": 2 * MM + index * 60_000, "y_nm": (1 + 2 * row) * MM + if index % 2 == 0 { 0 } else { 400_000 }}))
            .collect::<Vec<_>>();
        session.apply(ADD_TRACKS, &json!({"layer": front, "width_nm": 20_000, "points": points, "expected_revision": session.revision()})).unwrap();
    }
    save(&session, dir.path());
    let output = run(dir.path(), &["check", "board.pc", "--drc", "--json", "-"]);
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let total = report["drc"]["total"].as_u64().unwrap();
    assert!(total > 1000, "{total}");
    let listed = report["drc"]["violations"].as_array().unwrap();
    assert_eq!(listed.len() as u64, total);
    assert_eq!(report["errors"], json!(total));
    assert!(report["drc"].get("next").is_none() && report["erc"].is_null());
    assert!(text(&output.stderr).ends_with(&format!("  {} more; use --json for the full report\n", total - 50)), "{}", text(&output.stderr));
}

/// A saved recipe, by name or ID, writes a new package with its zones poured. The project, which
/// never stores a pour, keeps its bytes.
#[test]
fn export_runs_a_saved_recipe_with_poured_zones() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = clean_board();
    let front = layer(&session, LayerPurpose::Copper);
    let points = [(1, 1), (19, 1), (19, 9), (1, 9)].map(|(x, y)| json!({"x_nm": x * MM, "y_nm": y * MM}));
    let (recipe, twin) = ("00000000-0000-4000-8000-000000001407", "00000000-0000-4000-8000-000000001408");
    let board = session.project().unwrap().board_target().unwrap().board;
    let outline = layer(&session, LayerPurpose::Outline);
    for (id, name) in [(recipe, "Fab"), (twin, "Twin")] {
        let content = json!({"board": board, "name": name, "units": "mm", "file_stem": "fab", "gerber_layers": [front, outline], "drill": false});
        session.apply(SET_OUTPUT_RECIPE, &json!({"recipe": id, "expected_revision": session.revision(), "content": content})).unwrap();
    }
    for x_nm in [0, 25_400_000] {
        session.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": x_nm, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    }
    let pins: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| json!({"symbol": symbol.id(), "terminal": "1"})).collect();
    assert_eq!(pins.len(), 2);
    session.apply(CONNECT_PINS, &json!({"from": pins[0], "to": pins[1], "expected_revision": session.revision()})).unwrap();
    let anchor = session.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let target = json!({"kind": "derived", "anchor": anchor});
    session.apply(ADD_ZONE, &json!({"layer": front, "target": target, "points": points, "expected_revision": session.revision()})).unwrap();
    let saved = save(&session, dir.path());

    for (wanted, file) in [("Fab", "by-name.zip"), (recipe, "by-id.zip")] {
        let output = run(dir.path(), &["export", "board.pc", wanted, file]);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        let package = Package::read(&fs::read(dir.path().join(file)).unwrap()).unwrap();
        assert_eq!(package.layers.len(), 2, "copper and outline");
    }
    assert_eq!(fs::read(dir.path().join("board.pc")).unwrap(), saved);

    let unknown = run(dir.path(), &["export", "board.pc", "Assembly", "none.zip"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(text(&unknown.stderr).contains(&format!("choose one of: Fab ({recipe}), Twin ({twin})")), "{}", text(&unknown.stderr));
    assert!(!dir.path().join("none.zip").exists());
    let taken = run(dir.path(), &["export", "board.pc", "Fab", "by-id.zip"]);
    assert!(text(&taken.stderr).contains("export output already exists"), "{}", text(&taken.stderr));
}
