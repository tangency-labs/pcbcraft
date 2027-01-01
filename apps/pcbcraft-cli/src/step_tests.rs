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

    assert_eq!(written["origin_nm"], json!([0, 0, 0]));
    let shifted = root.join("shifted.step");
    let origin = [10_000_000, -6_000_000, 1_000_000];
    let report = reply(&export(&mut cli, json!({"path": shifted, "origin_nm": origin})));
    assert_eq!(report["origin_nm"], json!(origin));
    assert_ne!(std::fs::read(shifted).unwrap(), bytes);
    let board = root.join("board-only.step");
    let written = reply(&export(&mut cli, json!({"path": board, "include_components": false, "include_copper": true})));
    assert_eq!(written["components"], json!([]));
    assert_eq!(written["excluded"].as_array().unwrap().len(), 14);
    assert_eq!(written["excluded"][0]["reason"], "components_disabled");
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
    let mut edit = cli(SessionScope::Edit)
        .with_protected_folder(Ok(Some(pcbcraft_storage::PreviewFolder::for_project(&source).unwrap().into_session().unwrap())));
    assert_eq!(code(&export(&mut edit, json!({"path": "relative.step"}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({"path": root.join("b.step"), "include_copper": "yes"}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({"path": root.join("c.step"), "colour": true}))), "invalid_params");
    for origin in [json!([1, 2]), json!([1, 2, 3, 4]), json!([1, 2, 0.5])] {
        assert_eq!(code(&export(&mut edit, json!({"path":root.join("bad.step"),"origin_nm":origin}))), "invalid_params");
    }
    assert_eq!(code(&export(&mut edit, json!({"path": taken}))), "invalid_params");
    assert_eq!(code(&export(&mut edit, json!({"path": root.join("bad.step"), "variant": false}))), "invalid_params");
    let unknown = export(&mut edit, json!({"path": root.join("missing.step"), "variant": "Winter", "include_components": false}));
    assert_eq!(code(&unknown), "unavailable");
    assert!(unknown.to_string().contains("Winter"));
    assert_eq!(code(&export(&mut edit, json!({"path": source.join("d.step")}))), "invalid_params");
    assert_eq!(std::fs::read(&taken).unwrap(), b"keep");
    let mut left: Vec<_> = std::fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    left.sort();
    assert_eq!(left, ["source", "taken.step"]);
    assert_eq!(std::fs::read_dir(&source).unwrap().count(), 0);
}

/// Simulate an unsupported directory identity without requiring a particular Windows filesystem.
#[test]
fn split_edit_without_export_binding_can_save_but_not_export_step() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let source = root.join("source");
    pcbcraft_storage::conversion::create(example(), &source, Encoding::Json).unwrap();
    let entry = source.join(ENTRY_POINT);
    let opened = finish_edit_open(&entry, Err("Unsupported file index".to_owned())).unwrap();
    let mut edit = CliHeadless::from_opened(SessionScope::Edit, Some(&entry), Some(opened));
    let rename = json!({"command": "project.rename", "params": {"name": "Still editable"}, "inspect": false});
    let renamed = pcbcraft_mcp::call_tool(&mut edit, "execute", &rename, None);
    assert_ne!(renamed["isError"], true, "{renamed}");
    let save = json!({"command": "file.save", "params": {}});
    reply(&pcbcraft_mcp::call_tool(&mut edit, "execute", &save, None));
    assert_eq!(pcbcraft_storage::open(&source).unwrap().name, "Still editable");

    let described = pcbcraft_mcp::call_tool(&mut edit, "describe_command", &json!({"command": EXPORT_STEP_COMMAND}), None);
    assert_eq!(described["structuredContent"]["command"]["allowed"], false);
    let path = root.join("outside.step");
    let result = export(&mut edit, json!({"path": path}));
    assert_eq!(code(&result), "unavailable");
    assert!(result.to_string().contains("Unsupported file index"));
    assert!(!path.exists());
}

/// A replacement between the reader and backend startup must not inherit the original's protection.
#[cfg(any(unix, windows))]
#[test]
fn split_export_protects_the_directory_read_by_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let source = root.join("source");
    pcbcraft_storage::conversion::create(example(), &source, Encoding::Json).unwrap();
    let entry = source.join(ENTRY_POINT);
    let opened = load_project(&entry, SessionScope::Edit).unwrap();
    let moved = root.join("moved");
    std::fs::rename(&source, &moved).unwrap();
    std::fs::create_dir(&source).unwrap();
    let mut edit = CliHeadless::from_opened(SessionScope::Edit, Some(&entry), Some(opened));
    let path = moved.join("inside.step");
    assert_eq!(code(&export(&mut edit, json!({"path": path}))), "invalid_params");
    assert!(!path.exists());
}

/// A split export reports where the bytes went, even if the client supplied a directory alias.
#[cfg(unix)]
#[test]
fn split_export_reports_the_resolved_destination() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let source = root.join("source");
    std::fs::create_dir(&source).unwrap();
    let folder = pcbcraft_storage::PreviewFolder::for_project(&source).unwrap().into_session().unwrap();
    let mut edit = cli(SessionScope::Edit).with_protected_folder(Ok(Some(folder)));
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    let result = reply(&export(&mut edit, json!({"path": alias.join("board.step")})));
    std::fs::remove_file(&alias).unwrap();
    assert_eq!(result["path"], json!(root.join("board.step")));
    assert_eq!(occurrences(&std::fs::read(result["path"].as_str().unwrap()).unwrap()), 15);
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

/// Accept each export option once and reject repeated flags, except `--library`, which repeats.
#[test]
fn export_step_flags_parse_once_each() {
    let options = |flags: &[&str]| {
        let flags: Vec<_> = flags.iter().map(OsString::from).collect();
        step_options(&flags).map(|(options, libraries)| (options, libraries.into_iter().map(Path::to_owned).collect::<Vec<_>>()))
    };
    assert_eq!(options(&[]), Some((StepOptions::default(), vec![])));
    assert_eq!(
        options(&["--copper", "--origin-nm", "10", "-6", "1", "--no-components", "--exclude-dnp"]),
        Some((StepOptions { include_components: false, include_copper: true, exclude_dnp: true, variant: None, origin_nm: [10, -6, 1] }, vec![]))
    );
    // `--library` repeats, and takes the next argument whatever it looks like.
    assert_eq!(
        options(&["--library", "a", "--copper", "--library", "--copper"]),
        Some((StepOptions { include_copper: true, ..StepOptions::default() }, vec![PathBuf::from("a"), PathBuf::from("--copper")]))
    );
    assert_eq!(options(&["--variant", "Lite build", "--copper"]).unwrap().0.variant.as_deref(), Some("Lite build"));
    for bad in [
        &["--copper", "--copper"][..],
        &["--dnp"],
        &["--size", "2x2"],
        &["--library"],
        &["--variant"],
        &["--variant", "A", "--variant", "B"],
        &["--origin-nm", "0", "1"],
        &["--origin-nm", "1", "2", "3", "--origin-nm", "1", "2", "3"],
    ] {
        assert_eq!(options(bad), None, "{bad:?}");
    }
}
