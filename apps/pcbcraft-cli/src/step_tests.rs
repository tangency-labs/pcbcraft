//! `pcb.export_step` in a headless MCP session.

use super::*;

/// The bundled dual-LED example with the finished thickness it leaves undeclared, as an
/// edit-scope snapshot.
fn example() -> Arc<Project> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc");
    let mut session = pcbcraft_engine::Session::default();
    session.open_snapshot(pcbcraft_storage::preview(&path).unwrap());
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    session.apply(pcbcraft_engine::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": session.revision()})).unwrap();
    session.snapshot().unwrap()
}

fn cli(scope: SessionScope) -> CliHeadless {
    CliHeadless::new(Headless::with_scope(scope, Some(example())))
}

fn export(cli: &mut CliHeadless, params: Value) -> Value {
    pcbcraft_mcp::call_tool(cli, "execute", &json!({"command": EXPORT_STEP_COMMAND, "params": params}), None)
}

fn reply(result: &Value) -> Value {
    assert_ne!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn code(result: &Value) -> &str {
    assert_eq!(result["isError"], true, "{result}");
    result["structuredContent"]["error"]["code"].as_str().unwrap()
}

fn occurrences(bytes: &[u8]) -> usize {
    String::from_utf8_lossy(bytes).matches("NEXT_ASSEMBLY_USAGE_OCCURRENCE(").count()
}

/// The command is listed, writes the assembly with one occurrence per placed part named by
/// reference, and writes the same bytes again to a second file.
#[test]
fn export_step_writes_the_assembly_through_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let mut cli = cli(SessionScope::Edit);
    let listed = pcbcraft_mcp::call_tool(&mut cli, "list_commands", &json!({"filter": "pcb.export_step"}), None);
    assert!(listed["content"][0]["text"].as_str().unwrap().contains(EXPORT_STEP_COMMAND), "{listed}");

    let first = root.join("board.step");
    let written = reply(&export(&mut cli, json!({"path": first})));
    assert_eq!(written["path"], first.display().to_string());
    assert_eq!(written["components"].as_array().unwrap().len(), 14, "{written}");
    assert_eq!(written["unbound"], json!([]), "{written}");
    let bytes = std::fs::read(&first).unwrap();
    assert_eq!(written["bytes"], json!(bytes.len()));
    assert!(bytes.starts_with(b"ISO-10303-21;"));
    assert_eq!(occurrences(&bytes), 15);
    let text = String::from_utf8_lossy(&bytes);
    for part in written["components"].as_array().unwrap() {
        let reference = part["reference"].as_str().unwrap();
        assert!(text.contains(&format!("NEXT_ASSEMBLY_USAGE_OCCURRENCE('{reference}','{reference}'")), "{reference}");
    }

    let second = root.join("again.step");
    reply(&export(&mut cli, json!({"path": second})));
    assert_eq!(std::fs::read(&second).unwrap(), bytes, "the same project gives the same bytes");

    let board = root.join("board-only.step");
    let written = reply(&export(&mut cli, json!({"path": board, "include_components": false, "include_copper": true})));
    assert_eq!(written["components"], json!([]));
    assert_eq!(written["copper_layers"].as_array().unwrap().len(), 2, "{written}");
    assert_eq!(occurrences(&std::fs::read(&board).unwrap()), 3);
}

#[test]
fn export_step_through_mcp_follows_variant_population() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lite.step");
    let mut session = pcbcraft_engine::Session::default();
    session.open_snapshot(example());
    let id = "11110000-0000-4000-8000-000000000001";
    session.apply("project.create_variant", &json!({"variant": id, "name": "Lite", "expected_revision": session.revision()})).unwrap();
    session
        .apply(
            "project.set_variant_population",
            &json!({"variant": id, "population": {"component-8": false}, "expected_revision": session.revision()}),
        )
        .unwrap();
    let mut cli = CliHeadless::new(Headless::with_scope(SessionScope::Edit, session.snapshot()));
    let report = reply(&export(&mut cli, json!({"path": path, "variant": "Lite"})));
    assert_eq!(report["components"].as_array().unwrap().len(), 13);
    assert_eq!(report["excluded"][0]["reference"], "R1");
    assert_eq!(occurrences(&std::fs::read(path).unwrap()), 14);
}

/// Discovery marks `pcb.export_step` `"allowed": false` exactly where `execute` refuses it with
/// `out_of_scope`: in a read-only session, in the detailed list and in `describe_command`, and
/// `allowed_only` leaves it out there. An edit session lists it unmarked.
#[test]
fn discovery_marks_export_step_refused_in_a_read_only_session() {
    for scope in [SessionScope::ReadOnly, SessionScope::Edit] {
        let refused = scope == SessionScope::ReadOnly;
        let not_allowed = json!(false);
        let mark = refused.then_some(&not_allowed);
        let mut cli = cli(scope);
        let listed = pcbcraft_mcp::call_tool(&mut cli, "list_commands", &json!({"detail": true}), None);
        let commands = listed["structuredContent"]["commands"].as_array().unwrap();
        let step = commands.iter().find(|command| command["id"] == EXPORT_STEP_COMMAND).unwrap();
        assert_eq!(step.get("allowed"), mark, "{scope:?}: {step}");
        let allowed = pcbcraft_mcp::call_tool(&mut cli, "list_commands", &json!({"detail": true, "allowed_only": true}), None);
        let allowed = allowed["structuredContent"]["commands"].as_array().unwrap();
        assert_eq!(allowed.iter().any(|command| command["id"] == EXPORT_STEP_COMMAND), !refused, "{scope:?}");
        let described = pcbcraft_mcp::call_tool(&mut cli, "describe_command", &json!({"command": EXPORT_STEP_COMMAND}), None);
        assert_eq!(described["structuredContent"]["command"].get("allowed"), mark, "{scope:?}: {described}");
        for picture in [RENDER_SNAPSHOT_COMMAND, RENDER_SHEET_COMMAND, RENDER_LAYOUT_COMMAND] {
            assert!(commands.iter().find(|command| command["id"] == picture).unwrap().get("allowed").is_none(), "{picture}");
        }
    }
}

/// Refusals are coded and write nothing: a read-only session, bad parameters, an existing file
/// and a destination inside the opened project folder.
#[test]
fn export_step_refusals_are_coded() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let taken = root.join("taken.step");
    std::fs::write(&taken, "keep").unwrap();
    let source = root.join("source");
    std::fs::create_dir(&source).unwrap();

    assert_eq!(code(&export(&mut cli(SessionScope::ReadOnly), json!({"path": root.join("a.step")}))), "out_of_scope");
    let mut edit = cli(SessionScope::Edit).with_protected_folder(Some(source.clone()));
    assert_eq!(code(&export(&mut edit, json!({"path": "relative.step"}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({"path": root.join("b.step"), "include_copper": "yes"}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({"path": root.join("c.step"), "colour": true}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({"path": taken}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({"path": root.join("bad.step"), "variant": false}))), "invalid_params");
    let unknown = export(&mut edit, json!({"path": root.join("missing.step"), "variant": "Winter", "include_components": false}));
    assert_eq!(code(&unknown), "unavailable");
    assert!(unknown.to_string().contains("Winter"));
    assert_eq!(code(&export(&mut edit, json!({"path": source.join("nested").join("d.step")}))), "invalid_params");
    assert_eq!(std::fs::read(&taken).unwrap(), b"keep");
    let mut left: Vec<_> = std::fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    left.sort();
    assert_eq!(left, ["source", "taken.step"]);
    assert_eq!(std::fs::read_dir(&source).unwrap().count(), 0);
}

/// A board without an outline is refused with the reason, and no file is created.
#[test]
fn export_step_refuses_a_board_without_an_outline() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = pcbcraft_engine::Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
    let mut cli = CliHeadless::new(Headless::with_scope(SessionScope::Edit, session.snapshot()));
    let path = dir.path().join("empty.step");
    let result = export(&mut cli, json!({"path": path}));
    assert_eq!(code(&result), "unavailable");
    assert!(result.to_string().contains("draw a closed Board Outline"), "{result}");
    assert!(!path.exists());
}

#[test]
fn export_step_flags_parse_once_each() {
    let options = |flags: &[&str]| step_options(&flags.iter().map(OsString::from).collect::<Vec<_>>());
    assert_eq!(options(&[]), Some(StepOptions::default()));
    assert_eq!(
        options(&["--copper", "--no-components", "--exclude-dnp"]),
        Some(StepOptions { include_components: false, include_copper: true, exclude_dnp: true, variant: None })
    );
    assert_eq!(options(&["--variant", "Lite build", "--copper"]).unwrap().variant.as_deref(), Some("Lite build"));
    for bad in [&["--copper", "--copper"][..], &["--dnp"], &["--size", "2x2"], &["--variant"], &["--variant", "A", "--variant", "B"]] {
        assert_eq!(options(bad), None, "{bad:?}");
    }
}
