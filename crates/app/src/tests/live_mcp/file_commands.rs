//! `file.save_as` and `file.open` give a live client Save As and Open without the native picker,
//! through the editor's own file workers, checks and completion path (#409).

use super::*;
use crate::tests::recent_projects::finish_file;
use pcbcraft_engine::{PLACE_SYMBOL, persistence::encode_documents};

/// A display-safe canonical temporary root, as native file jobs record their paths.
fn project_directory() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = pcbcraft_storage::plain_path_if_equivalent(dir.path().canonicalize().unwrap());
    (dir, root)
}

/// The authored documents of the open project, in their saved form.
fn authored(h: &Harness<'_, PcbApp>) -> pcbcraft_engine::persistence::Documents {
    encode_documents(h.state().session().snapshot().unwrap()).unwrap()
}

/// An Untitled design saved over MCP to a new folder and a `.pc` archive reopens from each with
/// identical authored content; inspection reports each destination and result.
#[test]
fn live_save_as_and_open_round_trip_folders_and_archives() {
    let (_dir, root) = project_directory();
    let mut h = harness();
    wiring_project(&mut h);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let folder = root.join("board");
    let archive = root.join("board-copy.pc");

    let started = window(&mut h, connection, "file.save_as", json!({"path": folder, "format": "folder"}));
    assert_eq!(started["file"]["operation"], json!({"id": 1, "kind": "save", "destination": folder.display().to_string()}));
    finish_file(&mut h);
    let inspected = payload(tool(&mut h, connection, "inspect_editor", json!({})));
    assert_eq!(inspected["file"]["last"]["id"], 1);
    assert_eq!(inspected["file"]["operation"], Value::Null);
    assert_eq!(inspected["unsaved"], false);
    assert_eq!(inspected["file"]["location"], json!({"path": folder.display().to_string(), "format": "folder"}));
    assert_eq!(inspected["file"]["last"]["status"], "succeeded");
    assert_eq!(h.state().session().project().unwrap().name, "board", "an Untitled project takes the folder's name");
    let saved = authored(&h);

    let started = window(&mut h, connection, "file.save_as", json!({"path": root.join("board-copy"), "format": "archive"}));
    assert_eq!(started["file"]["operation"]["destination"], archive.display().to_string(), "reports the .pc name it writes");
    finish_file(&mut h);
    let inspected = payload(tool(&mut h, connection, "inspect_editor", json!({})));
    assert_eq!(inspected["file"]["location"], json!({"path": archive.display().to_string(), "format": "archive"}));
    assert_eq!(inspected["unsaved"], false);

    for (path, format) in [(&folder, "folder"), (&archive, "archive")] {
        let before = h.state().session().snapshot().unwrap();
        let id = window(&mut h, connection, "file.open", json!({"path": path}))["file"]["operation"]["id"].clone();
        finish_file(&mut h);
        assert!(!Arc::ptr_eq(&before, &h.state().session().snapshot().unwrap()), "{format} was read back from disk");
        let inspected = payload(tool(&mut h, connection, "inspect_editor", json!({})));
        assert_eq!(inspected["file"]["location"], json!({"path": path.display().to_string(), "format": format}));
        assert_eq!(
            inspected["file"]["last"],
            json!({"id": id, "operation": "open", "status": "succeeded", "path": path.display().to_string(), "error": null})
        );
        assert_eq!(inspected["unsaved"], false);
        assert_eq!(authored(&h), saved, "{format}");
    }
}

/// A real native file command must finish successfully at the requested location, not just queue.
fn native_file_command(h: &mut Harness<'_, PcbApp>, connection: (u16, &str), command: &str, params: Value, path: &std::path::Path, format: &str) {
    let started = window(h, connection, command, params);
    let operation = &started["file"]["operation"];
    assert!(operation["id"].is_u64(), "{started}");
    finish_file(h);
    let completed = payload(tool(h, connection, "inspect_editor", json!({})));
    assert_eq!(completed["file"]["last"]["id"], operation["id"]);
    assert_eq!(completed["file"]["last"]["operation"], operation["kind"]);
    assert_eq!(completed["file"]["last"]["status"], "succeeded", "{completed}");
    assert_eq!(completed["file"]["location"], json!({"path":path.display().to_string(),"format":format}));
    assert_eq!(completed["unsaved"], false);
}

/// Read exact bytes, including any unexpected files inside this otherwise empty fixture folder.
fn folder_bytes(root: &std::path::Path) -> pcbcraft_engine::persistence::Documents {
    let mut files = pcbcraft_engine::persistence::Documents::new();
    let mut directories = vec![root.to_owned()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                directories.push(path);
            } else {
                assert!(kind.is_file(), "unexpected entry: {}", path.display());
                let name = path.strip_prefix(root).unwrap().iter().map(|part| part.to_str().unwrap()).collect::<Vec<_>>().join("/");
                files.insert(name, std::fs::read(path).unwrap());
            }
        }
    }
    files
}

/// Resolve a named net for authoring, then check its stored UUID after renaming and opening it.
fn net_id(project: &Value, name: &str) -> Value {
    let row = project["net_registry"]["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap();
    assert!(row["id"].is_string(), "{row}");
    row["id"].clone()
}

/// A populated split layer may clear its role without changing copper or the reference verdict.
/// Read-only operations preserve its Redo; native folder and packed files retain only authored data.
#[test]
fn live_native_files_preserve_four_layer_reference_intent_without_fill() {
    use pcbcraft_engine::{
        ADD_DRAWING, ADD_TRACKS, EXPORT_FABRICATION, INITIALIZE_BOARD_SETUP, REFILL_ZONES, SET_BOARD_SETUP,
        board::{
            fill::INSPECT_FILL,
            identity::CREATE_BOARD,
            plane_zone::{APPLY_PLANE_ZONE, PREVIEW_PLANE_ZONE},
            reference_check::CHECK,
            zones::ADD_ZONE,
        },
        net_labels,
        persistence::decode_packed,
    };

    let (_dir, root) = project_directory();
    let (folder, archive) = (root.join("reference-board"), root.join("reference-board.pc"));
    let mut h = harness();
    new_project(&mut h);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let edit = |h: &mut Harness<'_, PcbApp>, command, mut params: Value| {
        params["expected_revision"] = json!(h.state().session().revision());
        window(h, connection, command, params)
    };
    let created = edit(&mut h, CREATE_BOARD, json!({}));
    let board = &created["project"]["boards"][0]["id"];
    let configured = edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":4}));
    let mut setup = configured["project"]["board"]["setup"].clone();
    let [front, inner_plane, inner_mixed, back]: [&mut Value; 4] =
        setup["stackup"]["strata"].as_array_mut().unwrap().iter_mut().filter(|row| row["kind"] == "copper").collect::<Vec<_>>().try_into().unwrap();
    front["role"] = json!("signal");
    inner_plane["role"] = json!("plane");
    inner_mixed["role"] = json!("mixed");
    back["role"] = json!("signal");
    let (signal, plane, mixed, bottom) = (front["layer"].clone(), inner_plane["layer"].clone(), inner_mixed["layer"].clone(), back["layer"].clone());
    let ground = edit(&mut h, net_labels::ADD, json!({"name":"GND","style":"global","x_nm":0,"y_nm":0}));
    let ground = &ground["project"];
    let ground_label = &ground["schematic"]["net_labels"][0]["id"];
    let gnd = net_id(ground, "GND");
    let power = edit(&mut h, net_labels::ADD, json!({"name":"VDD","style":"global","x_nm":25_400_000,"y_nm":0}));
    let vdd = net_id(&power["project"], "VDD");
    let profile = uuid::Uuid::from_u128(1);
    let intent = json!({
        "plane_defaults":[{"layer":plane,"net":gnd}],
        "profiles":[{"id":profile,"name":"Front over ground","signals":[{"signal_layer":signal,"below":{"layer":mixed,"net":gnd}}]}]
    });
    edit(&mut h, SET_BOARD_SETUP, json!({"board":board,"setup":setup,"reference_intent":intent}));

    let rect =
        |left, right, top, bottom| [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}));
    let catalog = setup["layers"].as_array_mut().unwrap();
    let outline = catalog.iter().find(|layer| layer["purpose"] == "outline").unwrap()["id"].clone();
    edit(&mut h, ADD_DRAWING, json!({"board":board,"layer":outline,"points":rect(0, 8_000_000, 0, 6_000_000),"closed":true}));
    let review = edit(&mut h, PREVIEW_PLANE_ZONE, json!({"board":board,"layer":plane}));
    let generated = edit(&mut h, APPLY_PLANE_ZONE, json!({"board":board,"layer":plane,"acceptance":review["acceptance"]}));
    assert_eq!(generated["created"], true);
    for (net, left, right) in [(&gnd, 500_000, 3_500_000), (&vdd, 4_500_000, 7_500_000)] {
        edit(&mut h, ADD_ZONE, json!({"board":board,"layer":mixed,"net":net,"points":rect(left, right, 500_000, 5_500_000)}));
    }
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    // The top leg crosses the split and continues on Plane and Bottom through two vias.
    // A separate mixed-layer leg exercises the layer whose role will be removed.
    edit(
        &mut h,
        ADD_TRACKS,
        json!({"board":board,"layer":signal,"width_nm":250_000,"points":[point(1_000_000,2_000_000),point(6_000_000,2_000_000),point(6_500_000,3_000_000),point(7_000_000,4_000_000)],"layer_changes":[{"at":1,"layer":plane},{"at":2,"layer":bottom}],"via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    edit(
        &mut h,
        ADD_TRACKS,
        json!({"board":board,"layer":mixed,"width_nm":250_000,"points":[point(1_500_000,4_500_000),point(3_000_000,4_500_000)]}),
    );
    let before = payload(tool(&mut h, connection, "inspect_project", json!({})));
    let physical = &before["project"]["boards"][0];
    let tracks = physical["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 4);
    assert!(tracks.iter().any(|track| track["layer"] == plane));
    assert_eq!(physical["vias"].as_array().unwrap().len(), 2);
    let track = &tracks.iter().find(|track| track["layer"] == signal).unwrap()["id"];
    let zones = &physical["zones"];
    let rows = zones.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().any(|zone| zone["id"] == generated["zone"] && zone["layer"] == plane && zone["net"] == gnd));
    for net in [&gnd, &vdd] {
        assert!(rows.iter().any(|zone| zone["layer"] == mixed && zone["net"] == *net));
    }

    // Names change through the ordinary editor commands, without resending the saved bindings.
    for (id, name) in [(&signal, "Top routing"), (&plane, "Ground plane")] {
        catalog.iter_mut().find(|layer| layer["id"] == *id).unwrap()["name"] = json!(name);
    }
    edit(&mut h, SET_BOARD_SETUP, json!({"board":board,"setup":setup}));
    edit(&mut h, net_labels::SET, json!({"id":ground_label,"name":"RETURN","style":"global","x_nm":0,"y_nm":0}));
    // Acquire actual Ready after each asynchronous refill, never rely on the job finishing
    // before the next socket request or let a historical Pending check stand in for geometry.
    let wait_for_fill = |h: &mut Harness<'_, PcbApp>| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = window(h, connection, INSPECT_FILL, json!({"board":board}));
            let fill = &status["zone_fill"]["result"];
            if fill["state"] == "ready" {
                break fill.clone();
            }
            assert_eq!(fill["state"], "pending", "{status}");
            assert!(Instant::now() < deadline, "The current pour did not finish: {status}");
        }
    };
    let fill = wait_for_fill(&mut h);
    let poured = fill["zones"].as_array().unwrap();
    assert_eq!(poured.len(), rows.len());
    assert!(poured.iter().all(|zone| zone["islands"].as_u64().is_some_and(|count| count > 0)), "{fill}");

    let foreign_zone = &rows.iter().find(|zone| zone["net"] == vdd).unwrap()["id"];
    let query = |h: &mut Harness<'_, PcbApp>| {
        let revision = h.state().session().revision();
        let reply = window(h, connection, CHECK, json!({"board":board,"track":track,"profile":profile,"expected_revision":revision}));
        assert_eq!(reply["revision"], revision);
        let row = &reply["reference_copper"]["references"][0];
        assert_eq!(row["status"], "evaluated", "{reply}");
        assert_eq!(row["geometry"]["state"], "uncovered", "{reply}");
        let findings = row["geometry"]["findings"].as_array().unwrap();
        assert!(findings.iter().any(|f| f["kind"] == "wrong_net" && f["net"] == vdd && f["zone"] == *foreign_zone), "{reply}");
        assert!(findings.iter().any(|f| f["kind"] == "no_zone_fill"), "{reply}");
        row.clone()
    };
    let export = |h: &mut Harness<'_, PcbApp>| {
        let result = window(
            h,
            connection,
            EXPORT_FABRICATION,
            json!({"board":board,"configuration":{"board":board,"name":"Roles","file_stem":"roles","units":"mm","gerber_layers":[signal,plane,mixed,bottom,outline],"drill":true,"origin":{"kind":"board_zero"}}}),
        );
        assert_eq!(result["fabrication"]["manifest"]["selected_outputs"], true);
        let files = result["fabrication"]["files"].as_array().unwrap();
        assert_eq!(files.len(), 6, "{result}");
        files.clone()
    };
    let specified = authored(&h);
    let original_result = query(&mut h);
    let original_artwork = export(&mut h);
    // Keep the net mapping untouched. The full setup carries neither a null nor an inferred role.
    setup["stackup"]["strata"].as_array_mut().unwrap().iter_mut().find(|s| s["layer"] == mixed).unwrap().as_object_mut().unwrap().remove("role");
    edit(&mut h, SET_BOARD_SETUP, json!({"board":board,"setup":setup}));
    let unspecified = authored(&h);
    assert_ne!(specified, unspecified);
    window(&mut h, connection, "edit.undo", json!({}));
    assert_eq!(authored(&h), specified);
    assert!(h.state().session().available("edit.redo"));
    window(&mut h, connection, REFILL_ZONES, json!({"board":board}));
    wait_for_fill(&mut h);
    let undone = payload(tool(&mut h, connection, "inspect_project", json!({})));
    assert_eq!(query(&mut h), original_result);
    assert_eq!(export(&mut h), original_artwork);
    assert_eq!(payload(tool(&mut h, connection, "inspect_project", json!({}))), undone);
    assert_eq!(authored(&h), specified);
    assert!(h.state().session().available("edit.redo"));
    window(&mut h, connection, "edit.redo", json!({}));
    assert_eq!(authored(&h), unspecified);
    window(&mut h, connection, REFILL_ZONES, json!({"board":board}));
    wait_for_fill(&mut h);
    assert_eq!(query(&mut h), original_result);
    assert_eq!(export(&mut h), original_artwork);

    native_file_command(&mut h, connection, "file.save_as", json!({"path":folder,"format":"folder"}), &folder, "folder");
    let saved_folder = folder_bytes(&folder);
    // First Save As adopts the native layout and can name the formerly Untitled design.
    let saved_authored = authored(&h);
    let board_path = h.state().session().project().unwrap().board_document_path().unwrap();
    let board_document: Value = serde_json::from_slice(&saved_folder[&board_path]).unwrap();
    assert_eq!(board_document["setup"], setup);
    assert_eq!(board_document["reference_intent"], intent);
    let mut authored_zones = zones.clone();
    for zone in authored_zones.as_array_mut().unwrap() {
        zone.as_object_mut().unwrap().remove("net_state");
    }
    assert_eq!(board_document["zones"], authored_zones, "only authored zone records belong in native files");
    assert!(board_document.get("zone_fill").is_none());
    native_file_command(&mut h, connection, "file.save_as", json!({"path":archive,"format":"archive"}), &archive, "archive");
    let saved_archive = std::fs::read(&archive).unwrap();
    assert_eq!(decode_packed(&saved_archive).unwrap().documents, saved_folder);

    for (path, format) in [(&folder, "folder"), (&archive, "archive")] {
        let prior = h.state().session().snapshot().unwrap();
        native_file_command(&mut h, connection, "file.open", json!({"path":path}), path, format);
        assert!(!Arc::ptr_eq(&prior, &h.state().session().snapshot().unwrap()), "{format} must reopen from disk");
        let opened = payload(tool(&mut h, connection, "inspect_project", json!({})));
        let project = &opened["project"];
        let reopened = &project["boards"][0];
        assert_eq!(reopened["id"], *board, "{format}");
        assert_eq!(reopened["reference_intent"], intent, "{format}");
        assert_eq!(reopened["zones"], *zones, "{format}");
        assert_eq!(reopened["tracks"], physical["tracks"], "{format}");
        assert_eq!(reopened["vias"], physical["vias"], "{format}");
        assert_eq!(project["board"]["setup"], setup, "{format}");
        assert!(authored(&h) == saved_authored, "{format} reopened authored data changed");
        assert_eq!(net_id(project, "RETURN"), gnd, "{format}");
        assert_eq!(net_id(project, "VDD"), vdd, "{format}");
        native_file_command(&mut h, connection, "file.save", json!({}), path, format);
    }
    assert_eq!(folder_bytes(&folder), saved_folder, "no-op save must preserve every folder document");
    assert!(std::fs::read(&archive).unwrap() == saved_archive, "no-op save must preserve the complete archive");
}

/// Refused, failed and superseded operations keep the current design, its unsaved state and its
/// undo history, and inspection reports each failure.
#[test]
fn failed_live_file_commands_preserve_the_design() {
    let (_dir, root) = project_directory();
    let mut h = harness();
    wiring_project(&mut h);
    let ctx = h.ctx.clone();
    let folder = root.join("board");
    let unchanged = |h: &Harness<'_, PcbApp>, snapshot: &Arc<pcbcraft_engine::Project>| {
        assert!(Arc::ptr_eq(snapshot, &h.state().session().snapshot().unwrap()));
        assert!(h.state().session().available("edit.undo"));
    };

    let relative = h.state_mut().run_window_command(&ctx, "file.save_as", &json!({"path": "board", "format": "folder"})).unwrap_err();
    assert!(relative.contains("absolute"), "{relative}");
    let dirty = h.state_mut().run_window_command(&ctx, "file.open", &json!({"path": folder})).unwrap_err();
    assert!(dirty.contains("unsaved changes"), "{dirty}");
    assert!(!h.state().files.busy());

    // An occupied destination fails in the worker and changes nothing.
    std::fs::write(root.join("taken.pc"), "x").unwrap();
    let before = h.state().session().snapshot().unwrap();
    h.state_mut().run_window_command(&ctx, "file.save_as", &json!({"path": root.join("taken"), "format": "archive"})).unwrap();
    finish_file(&mut h);
    let file = &window_commands::inspect_editor(h.state())["file"];
    assert_eq!(file["last"]["status"], "failed", "{file}");
    assert!(file["last"]["error"].as_str().unwrap().contains("already exists"), "{file}");
    assert_eq!(file["location"], Value::Null);
    unchanged(&h, &before);
    assert!(h.state().files.dirty(h.state().session()));

    // Saved elsewhere, then edited: a destination changed on disk refuses the in-place save.
    let folder = root.join("saved");
    h.state_mut().run_window_command(&ctx, "file.save_as", &json!({"path": folder, "format": "folder"})).unwrap();
    finish_file(&mut h);
    let revision = h.state().session().revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": revision}));
    h.run();
    let entry = folder.join(pcbcraft_engine::persistence::ENTRY_POINT);
    let mut changed = std::fs::read_to_string(&entry).unwrap();
    changed.push('\n');
    std::fs::write(&entry, changed).unwrap();
    let before = h.state().session().snapshot().unwrap();
    h.state_mut().run_window_command(&ctx, "file.save", &json!({})).unwrap();
    finish_file(&mut h);
    let file = &window_commands::inspect_editor(h.state())["file"];
    assert!(file["last"]["error"].as_str().unwrap().contains("changed on disk"), "{file}");
    unchanged(&h, &before);
    assert!(h.state().files.dirty(h.state().session()));

    // An open that fails, or whose project is edited while it reads, keeps the current design.
    h.state_mut().run_window_command(&ctx, "file.save_as", &json!({"path": root.join("clean"), "format": "folder"})).unwrap();
    finish_file(&mut h);
    let before = h.state().session().snapshot().unwrap();
    h.state_mut().run_window_command(&ctx, "file.open", &json!({"path": root.join("missing")})).unwrap();
    finish_file(&mut h);
    assert_eq!(window_commands::inspect_editor(h.state())["file"]["last"]["status"], "failed");
    assert!(Arc::ptr_eq(&before, &h.state().session().snapshot().unwrap()));
    h.state_mut().run_window_command(&ctx, "file.open", &json!({"path": root.join("clean")})).unwrap();
    let revision = h.state().session().revision();
    h.state_mut().run(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": revision}));
    let before = h.state().session().snapshot().unwrap();
    finish_file(&mut h);
    let file = &window_commands::inspect_editor(h.state())["file"];
    assert!(file["last"]["error"].as_str().unwrap().contains("Project changed while opening"), "{file}");
    unchanged(&h, &before);
}

/// An open stalled on an unresponsive disk holds live commands until a client stops waiting for
/// it; its late result reaches nobody and the design stays as it was. A save can't be abandoned,
/// and abandoned workers still running are bounded.
#[test]
fn stopping_a_stalled_open_releases_the_editor() {
    let mut h = harness();
    wiring_project(&mut h);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());
    let revision = h.state().session().revision();
    let before = h.state().session().snapshot().unwrap();
    let late = h.state_mut().files.stall("open", Some("/stalled/board"), revision);
    let blocked = tool(&mut h, connection, "execute", json!({"command": "view.fit", "params": {"view": 0}}));
    assert!(blocked["content"][0]["text"].as_str().unwrap().contains("file operation"), "{blocked}");

    let id = payload(tool(&mut h, connection, "inspect_editor", json!({})))["file"]["operation"]["id"].as_u64().unwrap();
    let stale = tool(&mut h, connection, "execute", json!({"command": "file.abandon", "params": {"operation": id + 1}}));
    assert!(stale["content"][0]["text"].as_str().unwrap().contains("no longer running"), "{stale}");
    let inspected = window(&mut h, connection, "file.abandon", json!({"operation": id}));
    assert_eq!(inspected["file"]["operation"], Value::Null);
    assert_eq!(inspected["file"]["last"]["status"], "abandoned");
    let other = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc");
    assert!(late(Some(&other)), "the stalled worker's successful open is received");
    h.run();
    assert!(!h.state().files.holds_stalled(), "and dropped on the next frame");
    assert!(Arc::ptr_eq(&before, &h.state().session().snapshot().unwrap()), "the late project is not adopted");
    let file = &payload(tool(&mut h, connection, "inspect_editor", json!({})))["file"];
    assert_eq!(file["last"]["id"], id);
    assert_eq!(file["last"]["status"], "abandoned");
    window(&mut h, connection, "view.fit", json!({"view": 0}));

    let _save = h.state_mut().files.stall("save", Some("/stalled/board"), revision);
    let refused = tool(&mut h, connection, "execute", json!({"command": "file.abandon", "params": {"operation": id + 1}}));
    assert!(refused["content"][0]["text"].as_str().unwrap().contains("may still be writing"), "{refused}");
    assert!(h.state().files.busy());
}

/// Abandoned opens whose workers keep running are bounded, from a live client or the Close
/// Project wait alike, and one that ends frees its place.
#[test]
fn abandoned_open_workers_are_bounded() {
    let mut app = PcbApp::default();
    let mut late = Vec::new();
    for id in 1..=4 {
        late.push(app.files.stall("open", Some("/stalled"), 0));
        app.files.abandon(Some(id)).unwrap();
    }
    let _fifth = app.files.stall("open", Some("/stalled"), 0);
    assert!(app.files.abandon(Some(5)).unwrap_err().contains("Too many"));
    assert!(late.pop().unwrap()(None), "one stalled worker ends");
    app.files.abandon(Some(5)).unwrap();
    let _sixth = app.files.stall("open", Some("/stalled"), 0);
    assert!(app.files.abandon(None).unwrap_err().contains("Too many"), "the Close Project wait obeys the limit too");
}
