//! Exercise read-only CLI startup on both native storage layouts, headless 3D snapshots and
//! headless MCP `pcb.render_snapshot`.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
};

/// Fingerprint the entire archive, including the files inside it and their metadata.
fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Build a 20 × 10 mm two-layer board project with nominal thickness for snapshot CLI/MCP tests.
fn synthetic_board_project() -> Result<std::sync::Arc<pcbcraft_engine::Project>, Box<dyn std::error::Error>> {
    board_with_drills(&[])
}

fn board_with_drills(drills: &[i64]) -> Result<std::sync::Arc<pcbcraft_engine::Project>, Box<dyn std::error::Error>> {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, board::drawing::ADD_DRAWING, board::setup::LayerPurpose};
    use serde_json::json;

    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &json!({"create_board": true}))?;
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": editor.revision()}))?;
    let project = editor.project().ok_or("missing synthetic project")?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing synthetic board")?;
    let layer = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).ok_or("missing outline layer")?.id;
    editor.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer, "closed": true, "stroke_nm": 250_000, "expected_revision": editor.revision(),
            "points": [
                {"x_nm": 0, "y_nm": 0}, {"x_nm": 20_000_000, "y_nm": 0},
                {"x_nm": 20_000_000, "y_nm": 10_000_000}, {"x_nm": 0, "y_nm": 10_000_000}
            ],
        }),
    )?;
    for x in drills {
        editor.apply(
            "pcb.add_via",
            &json!({"at":{"x_nm":x,"y_nm":5_000_000},"via_diameter_nm":1_600_000,"via_drill_nm":1_000_000,"expected_revision":editor.revision()}),
        )?;
    }
    Ok(editor.snapshot().ok_or("missing synthetic project")?)
}

#[test]
fn headless_mcp_measures_and_sections_without_editing() -> Result<(), Box<dyn std::error::Error>> {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir()?;
    let archive = dir.path().join("holes.pc");
    let bytes = pcbcraft_engine::persistence::encode_packed(board_with_drills(&[15_000_000, 5_000_000])?)?;
    fs::write(&archive, &bytes)?;
    let requests = dir.path().join("inspect.jsonl");
    let mut input = String::from(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
    );
    for (id, (command, params)) in [
        ("pcb.measure_drills", json!({})),
        ("pcb.measure_drills", json!({"indices":[0,1,0]})),
        ("pcb.section_board", json!({"axis":"z","offset_nm":-800_000,"keep":"negative"})),
        ("pcb.section_board", json!({"axis":"z","offset_nm":0,"keep":"positive","tilt_deg":90})),
        ("pcb.measure_drills", json!({"indices":[1,2]})),
    ]
    .into_iter()
    .enumerate()
    {
        let request =
            json!({"jsonrpc":"2.0","id":id+2,"method":"tools/call","params":{"name":"execute","arguments":{"command":command,"params":params}}});
        input.push_str(&format!("{request}\n"));
    }
    fs::write(&requests, input)?;
    let reply = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
        .args(["mcp", "--read-only", "--project"])
        .arg(&archive)
        .stdin(File::open(requests)?)
        .output()?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    let replies: Vec<Value> = std::str::from_utf8(&reply.stdout)?.lines().map(serde_json::from_str).collect::<Result<_, _>>()?;
    let body = |i: usize| -> Result<Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_str(replies[i]["result"]["content"][0]["text"].as_str().ok_or("missing text")?)?)
    };
    assert_eq!(body(1)?["centres_nm"], json!([[5_000_000, -5_000_000, 0], [15_000_000, -5_000_000, 0]]));
    assert_eq!(body(2)?["legs"][0]["nm"], 10_000_000.0);
    assert_eq!(body(2)?["total_label"], "20.000000 mm");
    let section = body(3)?;
    let cuts = section["bodies"][0]["segments_nm"].as_array().ok_or("missing board cut")?;
    assert!(!cuts.is_empty());
    assert!(cuts.iter().all(|segment| segment[0][2] == -800_000.0 && segment[1][2] == -800_000.0));
    assert_eq!(replies[4]["result"]["isError"], true);
    assert_eq!(replies[5]["result"]["isError"], true);
    assert_eq!(fs::read(archive)?, bytes);
    Ok(())
}

/// A real stdio request can inspect a saved project but a valid rename receives `out_of_scope`.
/// The archive remains byte-identical after both operations, not just equivalent on decode.
#[test]
fn read_only_cli_leaves_the_archive_unchanged() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("--review.pc");
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &Default::default())?;
    let bytes = pcbcraft_engine::persistence::encode_packed(editor.snapshot().ok_or("missing synthetic project")?)?;
    fs::write(&project, &bytes)?;

    let requests = dir.path().join("requests.jsonl");
    fs::write(
        &requests,
        concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"inspect_project\",\"arguments\":{}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"execute\",\"arguments\":{\"command\":\"project.rename\",\"params\":{\"name\":\"Must not appear in the project\"}}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"inspect_project\",\"arguments\":{}}}\n",
        ),
    )?;
    let editable = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir.path()).args(["mcp", "--project", "--review.pc"]).output()?;
    assert!(editable.status.success(), "{}", String::from_utf8_lossy(&editable.stderr));
    let reply = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
        .current_dir(dir.path())
        .args(["mcp", "--read-only", "--project", "--review.pc"])
        .stdin(File::open(requests)?)
        .output()?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    let stdout = String::from_utf8(reply.stdout)?;
    let [_, before, refusal, after] = stdout.lines().collect::<Vec<_>>()[..] else {
        return Err(format!("unexpected MCP replies: {stdout}").into());
    };
    assert!(before.contains(r#"\"scope\":\"read_only\""#) && before.contains(r#"\"name\":\"Untitled\""#), "{before}");
    assert!(refusal.contains(r#""code":"out_of_scope""#), "{refusal}");
    assert_eq!(before.replacen(r#""id":2"#, r#""id":4"#, 1), after);
    let readback = fs::read(project)?;
    assert_eq!(fingerprint(&readback), fingerprint(&bytes));
    assert_eq!(readback, bytes);
    Ok(())
}

/// A duplicate warning belongs on stderr. Even if its reader has disconnected, stdout
/// must still carry the MCP initialization reply with the duplicate and repair instructions.
#[test]
fn duplicate_warning_does_not_interrupt_mcp_startup() -> Result<(), Box<dyn std::error::Error>> {
    use std::process::Stdio;

    use pcbcraft_engine::persistence::{ENTRY_POINT, encode_documents};
    use serde_json::{Value, json};

    // Simulate a merge that gives both resistors the same displayed reference.
    let dir = tempfile::tempdir()?;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/app/tests/fixtures/split/two-resistors");
    let mut docs = encode_documents(pcbcraft_storage::preview(&fixture)?)?;
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT])?;
    entry["components"][1]["reference"] = json!("R1");
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry)?);
    pcbcraft_storage::save(&dir.path().join("merged"), None, &docs, &mut |_| Ok(()))?;

    let request = dir.path().join("initialize.jsonl");
    fs::write(&request, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n")?;
    let run = |stderr: Stdio| -> Result<String, Box<dyn std::error::Error>> {
        let reply = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
            .current_dir(dir.path())
            .args(["mcp", "--read-only", "--project", "merged"])
            .stdin(File::open(&request)?)
            .stderr(stderr)
            .output()?;
        assert!(reply.status.success(), "{}: {}", reply.status, String::from_utf8_lossy(&reply.stderr));
        let response: Value = serde_json::from_slice(&reply.stdout)?;
        assert_eq!(response["id"], 1);
        let instructions = response["result"]["instructions"].as_str().ok_or("missing MCP instructions")?;
        assert!(instructions.contains("duplicate references: R1 (") && instructions.contains("reset_duplicates"), "{instructions}");
        Ok(String::from_utf8(reply.stderr)?)
    };
    let warning = run(Stdio::piped())?;
    assert!(warning.starts_with("pcbcraft-cli: warning: merged has duplicate references: R1 ("), "{warning}");
    assert!(warning.contains("`annotate.preview` with `options.reset_duplicates: true` and `annotate.apply`"), "{warning}");
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    run(writer.into())?;
    Ok(())
}

/// Headless MCP exposes `pcb.render_snapshot` (including in `--read-only` mode) returning MCP
/// image content identical to the shared software rasterizer, while `ui.screenshot` remains
/// refused headlessly and the project archive stays byte-identical.
#[test]
fn headless_mcp_render_snapshot_returns_matching_png_without_mutating_archive() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_app::board_snapshot::{StandardView, render_board};
    use pcbcraft_engine::persistence;

    let dir = tempfile::tempdir()?;
    let project = synthetic_board_project()?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing synthetic board")?;
    let expected = render_board(board, StandardView::Iso, [64, 48])?;
    let expected_b64 = expected.image.to_png_base64()?;
    let archive = dir.path().join("board.pc");
    let archive_bytes = persistence::encode_packed(project)?;
    fs::write(&archive, &archive_bytes)?;

    let requests = dir.path().join("snapshot.jsonl");
    fs::write(
        &requests,
        concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"list_commands\",\"arguments\":{\"filter\":\"render_snapshot\",\"allowed_only\":true}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"execute\",\"arguments\":{\"command\":\"pcb.render_snapshot\",\"params\":{\"view\":\"iso\",\"width\":64,\"height\":48}}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"execute\",\"arguments\":{\"command\":\"ui.screenshot\",\"params\":{\"window\":0}}}}\n",
        ),
    )?;
    let reply = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
        .current_dir(dir.path())
        .args(["mcp", "--read-only", "--project"])
        .arg(&archive)
        .stdin(File::open(requests)?)
        .output()?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    let stdout = String::from_utf8(reply.stdout)?;
    let [_, listed, rendered, ui_refused] = stdout.lines().collect::<Vec<_>>()[..] else {
        return Err(format!("unexpected MCP replies: {stdout}").into());
    };
    let listed: serde_json::Value = serde_json::from_str(listed)?;
    let commands = listed["result"]["structuredContent"]["commands"].as_array().ok_or("missing commands list")?;
    assert!(commands.iter().any(|entry| entry["id"] == "pcb.render_snapshot" && entry.get("allowed").is_none()), "{listed}");

    let rendered: serde_json::Value = serde_json::from_str(rendered)?;
    assert_ne!(rendered["result"]["isError"], true, "{rendered}");
    let content = rendered["result"]["content"].as_array().ok_or("missing content array")?;
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["mimeType"], "image/png");
    assert_eq!(content[0]["data"].as_str(), Some(expected_b64.as_str()));
    let meta = &rendered["result"]["structuredContent"];
    assert_eq!(
        (&meta["view"], &meta["width"], &meta["height"], &meta["nominal_thickness"]),
        (&serde_json::json!("isometric"), &serde_json::json!(64), &serde_json::json!(48), &serde_json::json!(true))
    );
    assert_eq!(meta["copper_pours"], expected.pours.name());

    let ui_refused: serde_json::Value = serde_json::from_str(ui_refused)?;
    assert_eq!(ui_refused["result"]["isError"], true);
    assert_eq!(ui_refused["result"]["structuredContent"]["error"]["code"], "needs_live_editor");
    assert_eq!(fs::read(&archive)?, archive_bytes);
    Ok(())
}

/// Headless MCP returns `schematic.render_sheet` as image content in `--read-only` mode, with the
/// pixels the shared painters give. Bad parameters are refused, and the project file does not
/// change.
#[test]
fn headless_mcp_renders_a_sheet_without_changing_the_project() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_app::sheet_snapshot::render_sheet;
    use pcbcraft_engine::{persistence, schematic::Point};
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &json!({}))?;
    editor.apply("schematic.place_symbol", &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": editor.revision()}))?;
    let project = editor.snapshot().ok_or("missing project")?;
    let archive = dir.path().join("sheet.pc");
    let archive_bytes = persistence::encode_packed(project.clone())?;
    fs::write(&archive, &archive_bytes)?;
    let corners = [Point { x_nm: -10_000_000, y_nm: -10_000_000 }, Point { x_nm: 10_000_000, y_nm: 10_000_000 }];
    let expected = render_sheet(&project, Some(corners), [160, 120], true)?;

    let region = json!({"min": corners[0], "max": corners[1]});
    let call = |id: u32, name: &str, arguments: serde_json::Value| {
        format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}}))
    };
    let render = |id: u32, params: serde_json::Value| call(id, "execute", json!({"command": "schematic.render_sheet", "params": params}));
    let mut lines = vec![
        format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}})),
        format!("{}\n", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
        call(2, "list_commands", json!({"filter": "render_sheet", "allowed_only": true})),
        render(3, json!({"region": region, "width": 160, "height": 120, "theme": "dark"})),
        call(4, "execute", json!({"command": "schematic.render_sheet"})),
    ];
    let refused = [
        json!({"region": {"min": corners[1], "max": corners[0]}}),
        json!({"region": {"min": corners[0]}}),
        json!({"theme": "blue"}),
        json!({"width": 0}),
        json!({"layers": []}),
        json!({"sheet": "not a sheet"}),
    ];
    lines.extend(refused.iter().zip(5..).map(|(params, id)| render(id, params.clone())));
    let requests = dir.path().join("sheet.jsonl");
    fs::write(&requests, lines.concat())?;
    let reply = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
        .current_dir(dir.path())
        .args(["mcp", "--read-only", "--project"])
        .arg(&archive)
        .stdin(File::open(requests)?)
        .output()?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    let replies = String::from_utf8(reply.stdout)?.lines().map(serde_json::from_str).collect::<Result<Vec<serde_json::Value>, _>>()?;
    let [_, listed, rendered, whole, errors @ ..] = &replies[..] else { return Err("missing MCP replies".into()) };
    let commands = listed["result"]["structuredContent"]["commands"].as_array().ok_or("missing commands list")?;
    assert!(commands.iter().any(|entry| entry["id"] == "schematic.render_sheet" && entry.get("allowed").is_none()), "{listed}");

    let content = &rendered["result"]["content"][0];
    assert_eq!((&content["type"], &content["mimeType"]), (&json!("image"), &json!("image/png")), "{rendered}");
    assert_eq!(content["data"], expected.image.to_png_base64()?);
    let meta = &rendered["result"]["structuredContent"];
    assert_eq!((&meta["width"], &meta["theme"], &meta["component_text"]), (&json!(160), &json!("dark"), &json!(true)));
    assert_eq!(meta["region"], json!({"min": expected.region[0], "max": expected.region[1]}));
    assert_eq!(whole["result"]["structuredContent"]["width"], 1600, "{whole}");

    assert_eq!(errors.len(), refused.len());
    for (error, params) in errors.iter().zip(&refused) {
        assert_eq!(error["result"]["isError"], true, "{params}: {error}");
    }
    assert_eq!(fs::read(&archive)?, archive_bytes);
    Ok(())
}

/// Read-only headless MCP renders the 2D board layout as image content with the shown layers, and
/// refuses bad parameters.
#[test]
fn headless_mcp_renders_a_layout_without_changing_the_project() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_app::layout_snapshot::{LayoutView, render_layout};
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, persistence};
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &json!({"create_board": true}))?;
    editor.execute(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": editor.revision()}))?;
    let project = editor.snapshot().ok_or("missing project")?;
    let archive = dir.path().join("layout.pc");
    let archive_bytes = persistence::encode_packed(project.clone())?;
    fs::write(&archive, &archive_bytes)?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing board")?;
    let layer = board.layers().first().ok_or("missing layers")?.clone();
    let expected = render_layout(board, &LayoutView { layers: Some(vec![layer.id]), bottom: true, dark: true, region: None }, [160, 120])?;

    let refused =
        [json!({"side": "left"}), json!({"layers": ["copper"]}), json!({"layers": [project.id()]}), json!({"board": 1}), json!({"sheet": "x"})];
    let wanted = json!({"layers": [layer.id], "side": "bottom", "theme": "dark", "width": 160, "height": 120});
    let lines: String = std::iter::once(&wanted)
        .chain(&refused)
        .zip(2..)
        .map(|(params, id)| {
            let arguments = json!({"command": "pcb.render_layout", "params": params});
            format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "execute", "arguments": arguments}}))
        })
        .collect();
    let start = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}});
    let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let requests = dir.path().join("layout.jsonl");
    fs::write(&requests, format!("{start}\n{ready}\n{lines}"))?;
    let reply = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
        .current_dir(dir.path())
        .args(["mcp", "--read-only", "--project"])
        .arg(&archive)
        .stdin(File::open(requests)?)
        .output()?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    let replies = String::from_utf8(reply.stdout)?.lines().map(serde_json::from_str).collect::<Result<Vec<serde_json::Value>, _>>()?;
    let [_, rendered, errors @ ..] = &replies[..] else { return Err("missing MCP replies".into()) };
    let content = &rendered["result"]["content"][0];
    assert_eq!((&content["type"], &content["mimeType"]), (&json!("image"), &json!("image/png")), "{rendered}");
    assert_eq!(content["data"], expected.image.to_png_base64()?);
    let meta = &rendered["result"]["structuredContent"];
    assert_eq!(meta["layers"], json!([{"id": layer.id, "name": layer.name}]));
    assert_eq!((&meta["side"], &meta["copper_pours"]), (&json!("bottom"), &json!("none")));
    assert_eq!(meta["region"], json!({"min": expected.region[0], "max": expected.region[1]}));
    assert_eq!(errors.len(), refused.len());
    for (error, params) in errors.iter().zip(&refused) {
        assert_eq!(error["result"]["isError"], true, "{params}: {error}");
    }
    assert_eq!(fs::read(&archive)?, archive_bytes);
    Ok(())
}

/// Snapshot creates a new PNG with exact rendered pixels across views while leaving both native
/// storage layouts byte-identical.
#[test]
fn snapshot_cli_creates_a_new_png_without_replacing_project_files() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_app::board_snapshot::{BACKGROUND, Image, StandardView, render_board};
    use pcbcraft_engine::persistence;

    let dir = tempfile::tempdir()?;
    let project = synthetic_board_project()?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing synthetic board")?;
    let expected_top = render_board(board, StandardView::Top, [64, 48])?.image;
    let expected_iso = render_board(board, StandardView::Iso, [64, 48])?.image;
    let expected_front = render_board(board, StandardView::Front, [64, 48])?.image;
    assert_ne!(expected_top, expected_iso);
    assert_ne!(expected_iso, expected_front);
    assert_ne!(expected_top, expected_front);

    let archive = dir.path().join("project.pc");
    let archive_bytes = persistence::encode_packed(project.clone())?;
    fs::write(&archive, &archive_bytes)?;
    let folder = dir.path().join("split");
    for (name, bytes) in persistence::encode_documents(project)? {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().ok_or("missing document directory")?)?;
        fs::write(path, bytes)?;
    }
    let split_before = inventory(&folder)?;
    // Between selection and PNG creation, replacing the selected directory with an unrelated
    // empty directory must not grant permission to write there. Windows pins the name instead.
    let selected = dir.path().join("exports");
    let moved = dir.path().join("moved-exports");
    fs::create_dir(&selected)?;
    let (_, source) = pcbcraft_storage::preview_with_folder_root(&folder)?;
    let source = source.ok_or("split preview did not retain its folder")?;
    #[cfg(unix)]
    {
        let renamed = dir.path().join("renamed-project");
        fs::rename(&folder, &renamed)?;
        fs::create_dir(&folder)?;
        assert!(pcbcraft_storage::ExternalOutput::bind(&renamed.join("sheets/frame.png"), &source).is_err());
        assert_eq!(inventory(&renamed)?, split_before);
        fs::remove_dir(&folder)?;
        fs::rename(&renamed, &folder)?;
    }
    #[cfg(windows)]
    assert!(fs::rename(&folder, dir.path().join("renamed-project")).is_err());
    let bound = pcbcraft_storage::ExternalOutput::bind(&selected.join("frame.png"), &source)?;
    #[cfg(unix)]
    {
        fs::rename(&selected, &moved)?;
        fs::create_dir(&selected)?;
        assert!(bound.write_new(b"png").is_err());
        assert!(fs::read_dir(&moved)?.next().is_none());
        assert!(fs::read_dir(&selected)?.next().is_none());
    }
    #[cfg(windows)]
    {
        assert!(fs::rename(&selected, &moved).is_err());
        bound.write_new(b"png")?;
        assert!(selected.join("frame.png").is_file());
    }
    // The directory-binding check is complete. On Windows its preview pins every
    // ancestor, including the parent where the independent packed CLI publishes by rename.
    drop(source);
    assert_eq!(inventory(&folder)?, split_before);
    let run_view = |source: &Path, view: &str, destination: &Path, size: &str| {
        Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("snapshot").arg(source).arg(view).arg(destination).args(["--size", size]).output()
    };
    let run = |source: &Path, destination: &Path| run_view(source, "top", destination, "64x48");
    for input in [&archive, &folder] {
        for spelling in ["not-a-file.png/", "not-a-file.png/."] {
            let reply = run(input, &dir.path().join(spelling))?;
            assert!(!reply.status.success());
            assert!(String::from_utf8_lossy(&reply.stderr).contains("ordinary filename"));
            assert!(!dir.path().join("not-a-file.png").try_exists()?);
        }
    }
    let png_matches = |source: &Path, view: &str, output: &Path, expected: &Image| -> Result<Image, Box<dyn std::error::Error>> {
        let reply = run_view(source, view, output, "64x48")?;
        assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
        let bytes = fs::read(output)?;
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = Image::from_png(&bytes)?;
        assert_eq!(&decoded, expected);
        assert!(decoded.rgba().as_chunks::<4>().0.iter().any(|px| *px != BACKGROUND), "no solid pixels rendered for {view}");
        Ok(decoded)
    };
    let top = png_matches(&archive, "top", &dir.path().join("packed.png"), &expected_top)?;
    let _iso = png_matches(&archive, "iso", &dir.path().join("packed-iso.png"), &expected_iso)?;
    let _front = png_matches(&archive, "front", &dir.path().join("packed-front.png"), &expected_front)?;
    let reply = run(&archive, &archive)?;
    assert!(!reply.status.success());
    assert!(String::from_utf8_lossy(&reply.stderr).contains("snapshot output already exists"));
    assert_eq!(fs::read(&archive)?, archive_bytes);

    let sheets = folder.join("sheets");
    assert!(sheets.is_dir());
    let blocked = [folder.join(persistence::ENTRY_POINT), sheets.join("new.png"), sheets.join("..").join("relative.png")];
    #[cfg(unix)]
    let blocked = {
        let alias = dir.path().join("sheets-alias");
        std::os::unix::fs::symlink(&sheets, &alias)?;
        blocked.into_iter().chain([alias.join("new.png")]).collect::<Vec<_>>()
    };
    for (index, source) in [folder.clone(), folder.join(persistence::ENTRY_POINT), folder.join("project.pc")].iter().enumerate() {
        #[cfg(windows)]
        {
            let invalid = dir.path().join("snapshot.png:metadata");
            let reply = run(source, &invalid)?;
            assert!(!reply.status.success());
            assert!(String::from_utf8_lossy(&reply.stderr).contains("snapshot output must have an ordinary filename"));
        }
        for destination in &blocked {
            let reply = run(source, destination)?;
            assert!(!reply.status.success(), "unexpected output to {}", destination.display());
            assert!(String::from_utf8_lossy(&reply.stderr).contains("snapshot output must be outside the input project folder"));
        }
        assert_eq!(inventory(&folder)?, split_before);
        pcbcraft_storage::preview(source)?;
        let split = png_matches(source, "top", &dir.path().join(format!("split-{index}.png")), &expected_top)?;
        assert_eq!(split, top, "split and packed storage give the same top pixels");
        assert_eq!(inventory(&folder)?, split_before);
    }
    Ok(())
}

/// The CLI accepts the smallest sizes (`1 × 1` and subpixel `1 × 2`) through the shared software
/// rasterizer, and refuses a zero or 4097 side without creating the output.
#[test]
fn snapshot_cli_enforces_size_bounds_and_renders_1x1() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_app::board_snapshot::{BACKGROUND, Image, StandardView, render_board};
    use pcbcraft_engine::persistence;

    let dir = tempfile::tempdir()?;
    let project = synthetic_board_project()?;
    let archive = dir.path().join("project.pc");
    fs::write(&archive, persistence::encode_packed(project.clone())?)?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing synthetic board")?;
    // 1x1 and subpixel 1x2 must succeed, match the shared renderer, and render board material.
    for (label, size) in [("1x1", [1, 1]), ("1x2", [1, 2])] {
        let expected = render_board(board, StandardView::Top, size)?.image;
        let tiny_out = dir.path().join(format!("tiny-{label}.png"));
        let reply = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
            .arg("snapshot")
            .arg(&archive)
            .arg("top")
            .arg(&tiny_out)
            .args(["--size", label])
            .output()?;
        assert!(reply.status.success(), "{label}: {}", String::from_utf8_lossy(&reply.stderr));
        let decoded = Image::from_png(&fs::read(&tiny_out)?)?;
        assert_eq!([decoded.width(), decoded.height()], size);
        assert_eq!(decoded, expected);
        assert!(decoded.rgba().as_chunks::<4>().0.iter().any(|px| *px != BACKGROUND), "{label}: expected visible board pixel");
    }

    // Out-of-range dimensions must fail without creating output files.
    for bad in ["0x10", "10x0", "4097x10", "10x4097"] {
        let out = dir.path().join(format!("bad-{bad}.png"));
        let reply =
            Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("snapshot").arg(&archive).arg("top").arg(&out).args(["--size", bad]).output()?;
        assert!(!reply.status.success(), "expected failure for --size {bad}");
        assert!(
            String::from_utf8_lossy(&reply.stderr).contains("between 1 and 4096"),
            "unexpected stderr for {bad}: {}",
            String::from_utf8_lossy(&reply.stderr)
        );
        assert!(!out.exists(), "refused size {bad} created an output file");
    }
    Ok(())
}

/// Key entries by their full path within the tree, so renaming the root does not change the inventory.
/// Include empty directories, every file name, and the bytes of every file (including locks).
fn inventory(root: &Path) -> std::io::Result<BTreeMap<PathBuf, Option<Vec<u8>>>> {
    let mut entries = BTreeMap::new();
    let mut directories = vec![PathBuf::new()];
    while let Some(parent) = directories.pop() {
        for entry in fs::read_dir(root.join(&parent))? {
            let entry = entry?;
            let relative = parent.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                directories.push(relative.clone());
                entries.insert(relative, None);
            } else {
                entries.insert(relative, Some(fs::read(entry.path())?));
            }
        }
    }
    Ok(entries)
}

/// A lock-free split project stays lock-free, and startup refuses a real interrupted save
/// without changing its journal, staged documents, or any other file.
#[test]
fn read_only_cli_does_not_lock_or_recover_a_split_project() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_engine::persistence::encode_documents;

    let dir = tempfile::tempdir()?;
    let root = dir.path().join("split");
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &Default::default())?;
    let original = encode_documents(editor.snapshot().ok_or("missing synthetic project")?)?;
    for (name, bytes) in &original {
        let file = root.join(name);
        fs::create_dir_all(file.parent().ok_or("missing document directory")?)?;
        fs::write(file, bytes)?;
    }
    let run = |path: &Path| Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).args(["mcp", "--read-only", "--project"]).arg(path).output();
    let before = inventory(dir.path())?;
    assert!(!dir.path().join(".split.pcbcraft-lock").exists());
    let reply = run(&root.join("project.json"))?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    assert_eq!(inventory(dir.path())?, before);

    let changed = std::sync::Arc::new(editor.project().ok_or("missing synthetic project")?.renamed("After recovery")?);
    let changed = encode_documents(changed)?;
    let interrupted = pcbcraft_storage::save(&root, Some(&original), &changed, &mut |phase| {
        if phase == "journal" { Err("simulated interruption".to_owned()) } else { Ok(()) }
    });
    assert!(matches!(interrupted, Err(ref message) if message.contains("simulated interruption")), "{interrupted:?}");
    let pending = inventory(dir.path())?;
    for path in [&root, &root.join("project.json")] {
        let refusal = run(path)?;
        assert!(!refusal.status.success());
        assert!(String::from_utf8_lossy(&refusal.stderr).contains("needs recovery"));
        assert_eq!(inventory(dir.path())?, pending);
    }
    assert_eq!(pcbcraft_storage::load(&root)?, changed);
    Ok(())
}

/// Read-only headless MCP renders a symbol definition by library record, without a project, and by
/// placed symbol, with the pixels the shared painters give. Bad parameters are refused, and the
/// project file does not change.
#[test]
fn headless_mcp_renders_a_symbol_without_changing_the_project() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_app::sheet_snapshot::render_symbol;
    use pcbcraft_engine::persistence;
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &json!({}))?;
    editor.apply("schematic.place_symbol", &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": editor.revision()}))?;
    let project = editor.snapshot().ok_or("missing project")?;
    let archive = dir.path().join("symbol.pc");
    let archive_bytes = persistence::encode_packed(project.clone())?;
    fs::write(&archive, &archive_bytes)?;
    let placed = project.symbols().first().ok_or("missing symbol")?;
    let definition = &placed.definition;
    let expected = render_symbol(definition, definition.unit_id(), [160, 120], true)?;

    let render = |id: u32, params: &serde_json::Value| {
        let arguments = json!({"command": "library.render_symbol", "params": params});
        format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "execute", "arguments": arguments}}))
    };
    let record = json!({"library": definition.library, "definition": definition.id, "definition_revision": definition.revision(),
        "width": 160, "height": 120, "theme": "dark"});
    let refused = [
        json!({}),
        json!({"symbol": placed.id(), "library": "basic-components"}),
        json!({"symbol": 1}),
        json!({"symbol": placed.id(), "unit": 1}),
        json!({"symbol": "symbol-999"}),
        json!({"symbol": placed.id(), "unit": "no-such-unit"}),
        json!({"symbol": placed.id(), "region": {}}),
        json!({"symbol": placed.id(), "width": 0}),
    ];
    let run = |project: Option<&std::path::Path>| -> Result<Vec<serde_json::Value>, Box<dyn std::error::Error>> {
        let mut lines = vec![
            format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}})),
            format!("{}\n", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
            render(2, &record),
            render(3, &json!({"symbol": placed.id()})),
        ];
        lines.extend(refused.iter().zip(4..).map(|(params, id)| render(id, params)));
        let requests = dir.path().join("symbol.jsonl");
        fs::write(&requests, lines.concat())?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"));
        command.current_dir(dir.path()).args(["mcp", "--read-only"]);
        if let Some(project) = project {
            command.arg("--project").arg(project);
        }
        let reply = command.stdin(File::open(requests)?).output()?;
        assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
        Ok(String::from_utf8(reply.stdout)?.lines().map(serde_json::from_str).collect::<Result<_, _>>()?)
    };

    let replies = run(Some(&archive))?;
    let [_, by_record, by_placement, errors @ ..] = &replies[..] else { return Err("missing MCP replies".into()) };
    let content = &by_record["result"]["content"][0];
    assert_eq!((&content["type"], &content["mimeType"]), (&json!("image"), &json!("image/png")), "{by_record}");
    assert_eq!(content["data"], expected.image.to_png_base64()?);
    let meta = &by_record["result"]["structuredContent"];
    assert_eq!((&meta["definition"], &meta["unit"], &meta["theme"]), (&json!("resistor"), &json!(definition.unit_id()), &json!("dark")));
    assert_eq!((&meta["units"], &meta["symbol_text"]), (&json!([definition.unit_id()]), &json!(expected.symbol_text)));
    assert_eq!(meta["region"], json!({"min": expected.region[0], "max": expected.region[1]}));
    let meta = &by_placement["result"]["structuredContent"];
    assert_eq!((&meta["definition"], &meta["width"], &meta["theme"]), (&json!("resistor"), &json!(800), &json!("light")), "{by_placement}");
    assert_eq!(errors.len(), refused.len());
    for (error, params) in errors.iter().zip(&refused) {
        assert_eq!(error["result"]["isError"], true, "{params}: {error}");
    }
    assert_eq!(fs::read(&archive)?, archive_bytes);

    // A library record needs no project; a placed symbol does.
    let unopened = run(None)?;
    assert_eq!(unopened[1]["result"]["content"][0]["data"], content["data"]);
    assert_eq!(unopened[2]["result"]["isError"], true);
    Ok(())
}
