//! Real editor interactions, queue authority and authenticated MCP discovery.
use super::*;
use egui_kittest::{Harness, kittest::Queryable};

mod auto_heal_preference;
#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
mod native_detached;
#[cfg(not(target_arch = "wasm32"))]
mod reference_cold;
mod ribbon_fit;
mod screenshot;
mod window_size;

/// Use the ordinary resistor fixture and an explicitly enabled local endpoint.
fn ready() -> Harness<'static, PcbApp> {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600.0, 1000.0));
    crate::tests::resistor_at_origin(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    h
}

/// Exercise the production dispatcher; production callers attach the same endpoint authority.
fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let result = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    if let Some(live) = &h.state().live_control {
        let owner = live.automation_owner(false, live.current());
        h.state_mut().automation.authorize(owner);
    }
    result.map_err(|failure| failure.to_string())
}

/// The headless harness does not call eframe's raw hook; use that identical hook before a pass.
fn tick(h: &mut Harness<'_, PcbApp>) {
    let ctx = h.ctx.clone();
    let mut input = std::mem::take(h.input_mut());
    h.state_mut().automation_input(&ctx, &mut input);
    *h.input_mut() = input;
    h.step();
}

/// Stop after the bounded queue retires; an unfinished operation is a failed test.
fn finish(h: &mut Harness<'_, PcbApp>) -> Value {
    for _ in 0..130 {
        tick(h);
        if h.state().automation.job.is_none() && h.state().automation.release.is_none() {
            return h.state().automation.status();
        }
    }
    panic!("UI input did not finish");
}

/// Find an original symbol through its camera, not a hardcoded pixel fixture.
fn symbol(h: &Harness<'_, PcbApp>) -> Pos2 {
    let view = &h.state().views.active;
    view.camera.screen(h.state().session.project().unwrap().symbols()[0].position, view.camera.schematic_rect().unwrap())
}

#[test]
fn named_ribbon_click_and_keyboard_follow_real_editor_tools() {
    let mut h = ready();
    let before = h.state().session.inspect();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:Connect:"})).unwrap();
    assert!(handles["handles"].as_array().unwrap().iter().any(|t| t["name"] == "toolbar:Connect:Wire" && t["enabled"] == true), "{handles}");
    let at = command(&mut h, "ui.at", json!({"window":0,"handle":"toolbar:Connect:Wire"})).unwrap();
    assert!(at["x"].as_f64().unwrap() > 0.0);
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Connect:Wire"}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Wire { .. })));
    command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.inspect(), before);
}

/// #43: the Bus and Bus entry tools are live targets. Named clicks draw a bus through the
/// shared command, a named key turns the next entry and a click places it; Escape leaves the
/// tool, the Modify ribbon turns and reflects the selected entry, and undo removes those edits
/// and the entry, leaving the bus.
#[test]
fn named_bus_tools_draw_buses_and_place_entries() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:Connect:Bus"})).unwrap();
    for name in ["toolbar:Connect:Bus", "toolbar:Connect:Bus entry"] {
        assert!(handles["handles"].as_array().unwrap().iter().any(|t| t["name"] == name && t["enabled"] == true), "{name} {handles}");
    }
    let g = pcbcraft_engine::schematic::GRID_NM;
    let click = |h: &mut Harness<'_, PcbApp>, x: i64, y: i64| {
        let at = project(h, view, x, y).unwrap();
        assert_eq!(at["on_canvas"], true, "{at}");
        command(h, "ui.click", json!({"window":0,"layout":at["layout"],"target":{"x":at["x"],"y":at["y"]}})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
    };
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Connect:Bus"}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Bus { .. })));
    click(&mut h, -6 * g, -10 * g);
    click(&mut h, 6 * g, -10 * g);
    click(&mut h, 6 * g, -10 * g);
    let buses = h.state().session.project().unwrap().buses().to_vec();
    assert_eq!(buses.len(), 1);
    assert_eq!(
        buses[0].points,
        [pcbcraft_engine::schematic::Point { x_nm: -6 * g, y_nm: -10 * g }, pcbcraft_engine::schematic::Point { x_nm: 6 * g, y_nm: -10 * g }]
    );
    assert!(matches!(&h.state().views.active.schematic.tool, Some(crate::Tool::Bus { points, .. }) if points.is_empty()), "the tool stays armed");

    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Connect:Bus entry"}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    command(&mut h, "ui.key", json!({"window":0,"key":"R"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    click(&mut h, 2 * g, -10 * g);
    let entries = h.state().session.project().unwrap().bus_entries().to_vec();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].at, entries[0].direction),
        (pcbcraft_engine::schematic::Point { x_nm: 2 * g, y_nm: -10 * g }, pcbcraft_engine::buses::Direction::UpLeft)
    );
    command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(h.state().views.active.schematic.tool.is_none());

    // The Modify ribbon turns and reflects a selected entry through the same command.
    h.state_mut().views.active.schematic.selection = crate::bus::Item::Entry(entries[0].id).selection();
    // Repaint so the ribbon publishes Rotate and Mirror as enabled for the selection.
    h.run();
    for (handle, direction) in [
        ("toolbar:Modify:Rotate", pcbcraft_engine::buses::Direction::DownLeft),
        ("toolbar:Modify:Mirror X", pcbcraft_engine::buses::Direction::DownRight),
    ] {
        command(&mut h, "ui.click", json!({"window":0,"target":{"handle":handle}})).unwrap_or_else(|error| panic!("{handle}: {error:?}"));
        assert_eq!(finish(&mut h)["state"], "completed");
        assert_eq!(h.state().session.project().unwrap().bus_entries()[0].direction, direction, "{handle}");
    }
    for _ in 0..3 {
        h.state_mut().run("edit.undo", &json!({}));
    }
    assert!(h.state().session.project().unwrap().bus_entries().is_empty());
    assert_eq!(h.state().session.project().unwrap().buses().len(), 1);
}

/// #1030: the View ribbon's Preferences button is a stable live target that opens the
/// Preferences dialog at the view options, without changing the project.
#[test]
fn named_view_preferences_opens_preferences_at_the_view_options() {
    let mut h = ready();
    let before = h.state().session.inspect();
    crate::tests::click(&mut h, "View");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:Editors:"})).unwrap();
    let names = handles["handles"].as_array().unwrap();
    assert!(names.iter().any(|t| t["name"] == "toolbar:Editors:Preferences" && t["enabled"] == true), "{handles}");
    assert!(!names.iter().any(|t| t["name"] == "toolbar:Editors:Settings"), "{handles}");
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Editors:Preferences"}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(matches!(h.state().dialog, crate::Dialog::Preferences(_)));
    h.run();
    h.get_by_label("Follow selection mode");
    assert_eq!(h.state().session.inspect(), before);
}

/// The named Home action starts the open job directly.
#[test]
fn named_home_open_starts_the_project_picker() {
    let mut h = crate::tests::startup_harness();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"home:open_tile"})).unwrap();
    assert!(handles["handles"].as_array().unwrap().iter().any(|t| t["name"] == "home:open_tile" && t["enabled"] == true), "{handles}");
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"home:open_tile"}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    let files = h.state().files.inspect(h.state().session());
    assert!(files["operation"]["kind"] == "open" || files["last"]["operation"] == "open", "{files}");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
}

/// Parts Library's early content return still publishes the shared host's named
/// controls and accepts queued input without changing the parked project.
#[test]
fn library_workspace_retains_shared_automation_host() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let before = h.state().session.inspect();
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":view,"workspace":"library"})).unwrap();
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:Sources:"})).unwrap();
    assert!(handles["handles"].as_array().unwrap().iter().any(|t| t["name"] == "toolbar:Sources:Add library" && t["enabled"] == true));
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Sources:Add library"}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(egui::Popup::is_any_open(&h.ctx));
    // Completion accepts the click's UI pass; egui paints the newly opened
    // popup on the following pass rather than making that presentation promise.
    h.run();
    h.get_by_label("Choose folder…");
    h.get_by_label("Choose bundle…");
    assert_eq!(h.state().session.inspect(), before);
}

#[cfg(not(target_arch = "wasm32"))]
fn git_picker_fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    std::fs::create_dir(&remote).unwrap();
    let empty_config = root.path().join("empty.gitconfig");
    std::fs::write(&empty_config, "").unwrap();
    let git = |dir: &std::path::Path, args: &[&str], stdin: &str| {
        use std::io::Write;
        let mut command = std::process::Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let mut child = command
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", &empty_config)
            .env("GIT_CONFIG_GLOBAL", &empty_config)
            .arg("-c")
            .arg(format!("core.excludesFile={}", empty_config.display()))
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&remote, &["init", "--quiet", "--template="], "");
    let manifest = include_str!("../../../../examples/native-parts/library.json")
        .replace("\"parts-demo\"", "\"git-live-demo\"")
        .replace("\"Native Parts Demo\"", "\"Live Handle Git Parts\"");
    let symbol = include_str!("../../../../examples/native-parts/symbols/resistor.json").replace("\"parts-demo\"", "\"git-live-demo\"");
    let footprint = include_str!("../../../../examples/native-parts/footprints/resistor-0603.json").replace("\"parts-demo\"", "\"git-live-demo\"");
    let category = include_str!("../../../../examples/native-parts/categories/resistor.json").replace("\"parts-demo\"", "\"git-live-demo\"");
    let part = include_str!("../../../../examples/native-parts/parts/resistor.json")
        .replace("\"parts-demo\"", "\"git-live-demo\"")
        .replace("\"Generic resistor\"", "\"Live Git resistor\"");
    for (rel, text) in [
        ("library.json", manifest),
        ("symbols/resistor.json", symbol),
        ("footprints/resistor-0603.json", footprint),
        ("categories/resistor.json", category),
        ("parts/resistor.json", part),
    ] {
        let path = remote.join("native").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(&remote, &["add", "native"], "");
    let tree = git(&remote, &["write-tree"], "");
    let author = "Fixture <fixture@example.invalid> 1700000000 +0000";
    let commit = git(
        &remote,
        &["hash-object", "-w", "-t", "commit", "--stdin"],
        &format!("tree {tree}\nauthor {author}\ncommitter {author}\n\nInitial fixture\n"),
    );
    git(&remote, &["update-ref", "refs/heads/stable", &commit], "");
    git(&remote, &["symbolic-ref", "HEAD", "refs/heads/stable"], "");
    std::fs::copy(remote.join("native/library.json"), remote.join("library.json")).unwrap();
    std::fs::create_dir(remote.join("symbols")).unwrap();
    std::fs::write(remote.join("symbols/broken.json"), "{").unwrap();
    git(&remote, &["add", "library.json", "symbols"], "");
    let tagged_tree = git(&remote, &["write-tree"], "");
    let tagged = git(
        &remote,
        &["hash-object", "-w", "-t", "commit", "--stdin"],
        &format!("tree {tagged_tree}\nauthor {author}\ncommitter {author}\n\nTwo libraries\n"),
    );
    git(&remote, &["update-ref", "refs/tags/two", &tagged], "");
    root
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn add_connection_switching_git_libraries_clears_the_failed_selection_error() {
    use pcbcraft_engine::library::sources::Kind;

    let root = git_picker_fixture();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    let mut h = ready();
    h.state_mut().set_git_cache_lease(Some(crate::native_sources::git::CacheLease::open(cache).unwrap()));
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":view,"workspace":"library"})).unwrap();
    h.run();
    click_handle(&mut h, "library:add_connection");
    click_handle(&mut h, "add_connection:provider:git");
    click_handle(&mut h, "add_connection:git:advanced");
    replace_named_text(&mut h, "add_connection:git:origin", remote.to_str().unwrap());
    replace_named_text(&mut h, "add_connection:git:reference", "refs/tags/two");
    // Wait for the click, not a settled UI: discovery and Connect repaint while Git runs.
    let start_job = |h: &mut Harness<'_, PcbApp>, handle: &str| {
        command(h, "ui.click", json!({"window":0,"target":{"handle":handle}})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        std::time::Instant::now()
    };
    let start = start_job(&mut h, "add_connection:test");
    loop {
        h.step();
        let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"field:"})).unwrap();
        if handles["handles"].as_array().unwrap().iter().any(|t| t["name"] == "field:Library" && t["enabled"] == true) {
            break;
        }
        assert!(start.elapsed().as_secs() < 10, "waiting for library choices");
    }
    h.run();
    click_handle(&mut h, "field:Library");
    h.get_by_label("Live Handle Git Parts — /").click();
    h.run();
    let start = start_job(&mut h, "add_connection:save");
    while h.query_by_label_contains("symbols/broken.json").is_none() {
        assert!(start.elapsed().as_secs() < 10, "waiting for the root library error");
        h.step();
    }
    assert!(h.state().library_sources.registered.is_empty());
    click_handle(&mut h, "field:Library");
    h.get_by_label("Live Handle Git Parts — native").click();
    h.run();
    assert!(h.query_by_label_contains("symbols/broken.json").is_none());
    let start = start_job(&mut h, "add_connection:save");
    while !matches!(h.state().dialog, crate::Dialog::None) {
        assert!(start.elapsed().as_secs() < 10, "waiting for the selected library to connect");
        h.step();
    }
    assert_eq!(h.state().library_sources.registered.len(), 1);
    assert_eq!(h.state().session.libraries().search("Live Git resistor", Some(Kind::Part)).len(), 1);
}

/// Add connection + and its Git setup dialog publish stable live MCP handles for the ribbon trigger,
/// provider choice, form inputs, preview/save buttons and scoped dismiss target, and complete a full
/// connect/cancel/save cycle through `ui.handles` and named input.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn add_connection_git_flow_uses_live_handles_and_named_input() {
    use pcbcraft_engine::library::sources::Kind;

    let root = git_picker_fixture();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");

    let mut h = ready();
    h.state_mut().set_git_cache_lease(Some(crate::native_sources::git::CacheLease::open(cache).unwrap()));
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":view,"workspace":"library"})).unwrap();
    h.run();

    let has_enabled = |h: &mut Harness<'_, PcbApp>, prefix: &str, name: &str| {
        let handles = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
        handles["handles"].as_array().unwrap().iter().any(|t| t["name"] == name && t["enabled"] == true)
    };
    let origin = remote.to_str().unwrap().to_owned();
    let test_and_wait = |h: &mut Harness<'_, PcbApp>| {
        command(h, "ui.click", json!({"window":0,"target":{"handle":"add_connection:test"}})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        let start = std::time::Instant::now();
        while h.state().library_sources.busy() || h.query_by_label("Connect").is_none() {
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "timed out waiting for Git preview");
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run();
    };

    // 1. Discover Add connection + and its Git provider row through ui.handles.
    assert!(has_enabled(&mut h, "toolbar:Sources:", "toolbar:Sources:Add connection"));
    click_handle(&mut h, "library:add_connection");
    assert!(has_enabled(&mut h, "menu:", "menu:Git"));
    assert!(has_enabled(&mut h, "add_connection:provider:", "add_connection:provider:git"));
    click_handle(&mut h, "add_connection:provider:git");

    // Switching from the sole default library to a two-library tag requires a choice.
    // Test must not silently return to the default branch, and Back must still work.
    replace_named_text(&mut h, "add_connection:git:origin", &origin);
    test_and_wait(&mut h);
    click_handle(&mut h, "field:Revision");
    h.get_by_label("Tag: two").click();
    let start = std::time::Instant::now();
    loop {
        h.step();
        if has_enabled(&mut h, "field:", "field:Library") {
            break;
        }
        assert!(start.elapsed().as_secs() < 10, "waiting for the tag's library choices");
    }
    assert!(!has_enabled(&mut h, "add_connection:", "add_connection:test"));
    assert!(!has_enabled(&mut h, "add_connection:", "add_connection:save"));
    click_handle(&mut h, "add_connection:back");

    // 2. Dialog report and all Git form controls expose stable live MCP targets.
    assert_eq!(
        inspected_dialog(&h),
        json!({"kind": "add_connection", "title": "Add connection", "window": 0, "dismiss": "dialog:add_connection:cancel"})
    );
    assert!(has_enabled(&mut h, "add_connection:", "add_connection:git:browse"));
    click_handle(&mut h, "add_connection:git:advanced");
    for target in
        ["add_connection:git:origin", "add_connection:git:reference", "add_connection:git:folder", "add_connection:back", "add_connection:test"]
    {
        assert!(has_enabled(&mut h, "add_connection:", target), "missing target {target}");
    }
    assert!(has_enabled(&mut h, "dialog:add_connection:", "dialog:add_connection:cancel"));

    // 3. Back returns to ChooseProvider, which exposes the same stable Git provider target.
    click_handle(&mut h, "add_connection:back");
    assert!(has_enabled(&mut h, "add_connection:provider:", "add_connection:provider:git"));
    assert!(has_enabled(&mut h, "button:", "button:Git"));
    click_handle(&mut h, "add_connection:provider:git");

    // 4. Fill form inputs via named input, preview, then cancel via the scoped dismiss handle.
    click_handle(&mut h, "add_connection:git:advanced");
    replace_named_text(&mut h, "add_connection:git:origin", &origin);
    replace_named_text(&mut h, "add_connection:git:reference", "refs/heads/stable");
    replace_named_text(&mut h, "add_connection:git:folder", "native");
    test_and_wait(&mut h);
    assert!(has_enabled(&mut h, "add_connection:", "add_connection:save"));
    assert!(has_enabled(&mut h, "add_connection:", "add_connection:back"));
    click_handle(&mut h, "dialog:add_connection:cancel");
    assert!(inspected_dialog(&h).is_null());
    assert!(h.state().library_sources.registered.is_empty());

    // 5. Re-open, fill via named input, preview, and Save asynchronously via add_connection:save.
    click_handle(&mut h, "toolbar:Sources:Add connection");
    click_handle(&mut h, "add_connection:provider:git");
    click_handle(&mut h, "add_connection:git:advanced");
    replace_named_text(&mut h, "add_connection:git:origin", &origin);
    replace_named_text(&mut h, "add_connection:git:reference", "refs/heads/stable");
    replace_named_text(&mut h, "add_connection:git:folder", "native");
    test_and_wait(&mut h);
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"add_connection:save"}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    let start = std::time::Instant::now();
    while h.state().library_sources.busy() || !matches!(h.state().dialog, crate::Dialog::None) {
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "timed out waiting for Git save");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run();
    assert!(inspected_dialog(&h).is_null());
    assert_eq!(h.state().library_sources.registered.len(), 1);
    assert_eq!(h.state().session.libraries().search("Live Git resistor", Some(Kind::Part)).len(), 1);
}

#[test]
fn pointer_drag_commits_one_normal_edit_and_undo_restores_the_symbol() {
    let mut h = ready();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let from = symbol(&h);
    command(&mut h, "ui.drag", json!({"window":0,"from":{"x":from.x,"y":from.y},"to":{"x":from.x+40.64,"y":from.y},"steps":4})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert_ne!(h.state().session.project().unwrap().symbols()[0].position, before.symbols()[0].position);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(h.state().session.project().unwrap().symbols(), before.symbols());
}

#[test]
fn named_file_menu_opens_rename_and_edits_the_project() {
    for width in [1600., 700.] {
        for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
            let mut h = ready();
            h.set_size(egui::vec2(width, 850.));
            h.state_mut().preferences.theme = theme;
            h.run();
            let revision = h.state().session.revision();
            let rename = "file:project.rename";
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":rename})).is_err());
            click_handle(&mut h, "menu:File");
            let layout = format!("file:layouts:{}", h.state().arrangements.active());
            click_handle(&mut h, "file:layouts");
            click_handle(&mut h, &layout);
            let delete = format!("{layout}:delete");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":delete})).unwrap_err().contains("disabled"));
            click_handle(&mut h, &format!("{layout}:activate"));
            assert_eq!(h.state().session.revision(), revision);
            click_handle(&mut h, "menu:File");
            click_handle(&mut h, "file:save_as");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"file:save_as:archive"})).is_ok());
            click_handle(&mut h, "file:save_as:cancel");
            assert_eq!(h.state().session.revision(), revision);
            click_handle(&mut h, "menu:File");
            click_handle(&mut h, rename);
            assert!(matches!(h.state().dialog, crate::Dialog::Name { .. }));
            command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            command(&mut h, "ui.text", json!({"window":0,"text":"Recorded circuit"})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            click_handle(&mut h, "button:OK");
            assert_eq!(h.state().session.project().unwrap().name, "Recorded circuit");
            assert_eq!(h.state().session.revision(), revision + 1);

            h.state_mut().session.close_project();
            h.state_mut().show_home();
            h.run();
            click_handle(&mut h, "menu:File");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":rename})).unwrap_err().contains("disabled"));
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"file:close_project"})).unwrap_err().contains("disabled"));
        }
    }
}

/// The production dispatcher's refusal, keeping its code and details.
fn refusal(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> pcbcraft_mcp::Failure {
    let ctx = h.ctx.clone();
    pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    )
    .unwrap_err()
}

/// `inspect_editor`'s report of the open dialog, null when none is open.
fn inspected_dialog(h: &Harness<'_, PcbApp>) -> Value {
    crate::window_commands::inspect_editor(h.state())["dialog"].clone()
}

/// A dialog opened through named input is named by inspection and by the refusal of a held
/// command (#797); its scoped `dismiss` target closes it without changing revision, unsaved
/// state or history, and the refused command then runs.
#[test]
fn an_open_dialog_is_named_by_inspection_and_the_live_refusal() {
    let mut h = ready();
    let revision = h.state().session.revision();
    assert!(inspected_dialog(&h).is_null());
    click_handle(&mut h, "menu:File");
    click_handle(&mut h, "file:project.rename");
    let dialog = inspected_dialog(&h);
    let dismiss = "dialog:rename_project:cancel";
    assert_eq!(dialog, json!({"kind": "rename_project", "title": "Rename Project", "window": 0, "dismiss": dismiss}));
    assert_eq!(crate::window_commands::inspect_editor(h.state())["dialog_open"], true);
    let refused = refusal(&mut h, "project.rename", json!({"name": "Renamed"}));
    assert_eq!(refused.code(), "unavailable");
    assert_eq!(
        refused.message(),
        "The Rename Project dialog is open in window 0; close it (`dialog:rename_project:cancel`) or finish it before running `project.rename`"
    );
    assert_eq!(refused.details()["blocker"], "dialog", "{refused:?}");
    assert_eq!(refused.details()["dialog"], dialog, "{refused:?}");
    // The scoped targets sit beside the generic button names, which keep working.
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"dialog:rename_project:"})).unwrap();
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().map(|target| target["name"].clone()).collect();
    assert_eq!(names, [json!("dialog:rename_project:ok"), json!(dismiss)], "{handles}");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"button:Cancel"})).is_ok());
    let dirty = h.state().files.dirty(&h.state().session);
    let history = |h: &Harness<'_, PcbApp>| {
        let inspected = h.state().session.inspect();
        (inspected["can_undo"].clone(), inspected["can_redo"].clone())
    };
    let undo = history(&h);
    click_handle(&mut h, dismiss);
    assert!(inspected_dialog(&h).is_null());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().files.dirty(&h.state().session), dirty);
    assert_eq!(history(&h), undo);

    // Save As publishes a scoped cancel target, so both reports carry it as `dismiss`.
    click_handle(&mut h, "menu:File");
    click_handle(&mut h, "file:save_as");
    let dialog = inspected_dialog(&h);
    assert_eq!(dialog["kind"], "save_as");
    assert_eq!(dialog["window"], 0);
    assert_eq!(dialog["dismiss"], "file:save_as:cancel");
    let refused = refusal(&mut h, "project.rename", json!({"name": "Renamed"}));
    assert!(refused.message().contains("close it (`file:save_as:cancel`)"), "{refused}");
    assert_eq!(refused.details()["dialog"], dialog, "{refused:?}");
    click_handle(&mut h, dialog["dismiss"].as_str().unwrap());
    assert!(inspected_dialog(&h).is_null());
    assert_eq!(h.state().session.revision(), revision);
    command(&mut h, "project.rename", json!({"name": "Renamed"})).unwrap();
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// Opens one dialog in the harness through the same entry point its command or menu uses.
type Opener = fn(&mut Harness<'static, PcbApp>);

/// Dialogs the GUI harness opens for the dismiss test below, one or more from each group:
/// simple forms, forms whose targets are named from a view or sheet, and forms with their
/// own close logic (shared settings forms, reviews, a report).
const DISMISS_OPENERS: &[(&str, Opener)] = &[
    ("about", |h| h.state_mut().dialog = crate::Dialog::About),
    ("save_as", |h| h.state_mut().dialog = crate::Dialog::SaveEncoding),
    ("rename_project", |h| {
        h.state_mut().dialog = crate::Dialog::Name { command: "project.rename", text: String::new(), error: None, focused: false };
    }),
    ("local_mcp", |h| h.state_mut().dialog = crate::Dialog::LocalMcp { error: None, copied: false }),
    ("preferences", |h| {
        let app = h.state_mut();
        app.dialog = crate::Dialog::Preferences(crate::preferences::PreferencesWindow::at_shortcuts(app.preferences.clone(), &app.keymap));
    }),
    ("new_library", |h| h.state_mut().dialog = crate::Dialog::NewLibrary(Default::default())),
    #[cfg(not(target_arch = "wasm32"))]
    ("add_connection", |h| h.state_mut().open_connection_flow(None)),
    ("report_issue", |h| h.state_mut().open_report()),
    ("component_table", |h| h.state_mut().open_component_table()),
    ("variants", |h| h.state_mut().open_variants()),
    ("bom", |h| h.state_mut().open_bom()),
    ("no_connect_check", |h| h.state_mut().run_erc()),
    ("rating_rules", |h| {
        let app = h.state_mut();
        if let Some(source) = app.views.active.input(&app.session) {
            app.begin_rating_rules(source);
        }
    }),
    ("waive_erc_finding", |h| {
        let app = h.state_mut();
        app.run(pcbcraft_engine::erc::RUN, &json!({}));
        if let (Some(source), Some((report, _))) = (app.views.active.input(&app.session), app.session.erc_report()) {
            let finding = pcbcraft_engine::erc::waivers::FindingId { key: "unconnected_pin/component-1/1".into(), sheet: None };
            let draft = crate::erc_waivers::Draft::new(source, &report, finding, "R1 pin 1 · Unconnected pin".into());
            app.dialog = crate::Dialog::WaiveErc(Box::new(draft));
        }
    }),
    ("sheet", |h| {
        let app = h.state_mut();
        app.begin_sheet_edit(app.views.active.id(), pcbcraft_engine::sheets::CREATE_SHEET, None);
    }),
    ("text", |h| h.state_mut().begin_text()),
    ("net_label", |h| h.state_mut().begin_net_label(pcbcraft_engine::net_labels::Style::Local)),
    ("kicad_import", |h| h.state_mut().dialog = crate::Dialog::KiCadImport(crate::kicad_import_ui::Status::Failed("Unreadable file".into()))),
    ("easyeda_import", |h| h.state_mut().dialog = crate::Dialog::EasyEDAImport(crate::easyeda_import_ui::Status::Failed("Unreadable file".into()))),
    ("rules", |h| h.state_mut().begin_rules()),
    ("board_rules", |h| h.state_mut().begin_board_rules()),
    ("differential_pairs", |h| {
        let app = h.state_mut();
        let source = app.views.active.input(&app.session).unwrap();
        app.begin_pairs_from(source).unwrap();
    }),
    ("matching_groups", |h| {
        let app = h.state_mut();
        let source = app.views.active.input(&app.session).unwrap();
        app.begin_matching_groups_from(source).unwrap();
    }),
    ("annotate", |h| {
        let app = h.state_mut();
        app.begin_annotation(app.views.active.id()).unwrap();
    }),
    ("board_update", |h| {
        let app = h.state_mut();
        app.begin_board_update(app.views.active.id()).unwrap();
    }),
    ("board_renumber", |h| {
        let app = h.state_mut();
        app.begin_board_renumber(app.views.active.id()).unwrap();
    }),
    // Last: Board setup opens from the PCB workspace, so this leaves the view on the board.
    ("board_setup", |h| {
        let app = h.state_mut();
        app.views.active.switch(crate::Workspace::Board, &app.session);
        h.run();
        let app = h.state_mut();
        app.begin_board_setup(app.views.active.id());
    }),
];

/// The resistor fixture with a physical board, and an explicitly enabled local endpoint.
fn ready_with_board() -> Harness<'static, PcbApp> {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600.0, 1000.0));
    crate::tests::resistor_with_board_at_origin(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    h
}

/// Revision, unsaved state and undo/redo availability, which dismissing must not change.
fn document_state(h: &Harness<'_, PcbApp>) -> (u64, bool, Value, Value) {
    let app = h.state();
    let inspected = app.session.inspect();
    (app.session.revision(), app.files.dirty(&app.session), inspected["can_undo"].clone(), inspected["can_redo"].clone())
}

/// For each dialog the harness can open, `inspect_editor` reports its kind and a `dismiss`
/// target that `ui.at` resolves to exactly one enabled control and `ui.handles` lists once;
/// clicking it closes the dialog without changing revision, unsaved state or history (#797).
#[test]
fn each_opened_dialog_reports_a_unique_dismiss_target_that_closes_it_without_edits() {
    let mut h = ready_with_board();
    for (kind, open) in DISMISS_OPENERS {
        open(&mut h);
        h.run();
        let dialog = inspected_dialog(&h);
        assert_eq!(dialog["kind"], *kind, "{dialog}");
        assert_eq!(dialog["window"], 0, "{dialog}");
        let dismiss = dialog["dismiss"].as_str().unwrap_or_else(|| panic!("{kind} reports no dismiss: {dialog}")).to_owned();
        command(&mut h, "ui.at", json!({"window":0,"handle":dismiss})).unwrap_or_else(|error| panic!("{kind}: {error}"));
        let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":dismiss})).unwrap();
        let named = handles["handles"].as_array().unwrap().iter().filter(|target| target["name"] == dismiss.as_str()).count();
        assert_eq!(named, 1, "{kind}: {handles}");
        let before = document_state(&h);
        click_handle(&mut h, &dismiss);
        // Both forms open from the ERC dialog and go back to it.
        if matches!(*kind, "rating_rules" | "waive_erc_finding") {
            assert_eq!(inspected_dialog(&h)["kind"], "no_connect_check");
            h.state_mut().dialog = crate::Dialog::None;
            h.run();
        }
        assert!(inspected_dialog(&h).is_null(), "{kind} stayed open: {}", inspected_dialog(&h));
        assert_eq!(document_state(&h), before, "{kind}");
    }
}

/// A held command is refused while Rules is open, names its dismiss target, and runs once that
/// target has closed the dialog.
#[test]
fn a_command_refused_by_the_rules_dialog_runs_after_its_dismiss_target() {
    let mut h = ready_with_board();
    let revision = h.state().session.revision();
    h.state_mut().begin_rules();
    h.run();
    let dialog = inspected_dialog(&h);
    assert_eq!(dialog, json!({"kind": "rules", "title": "Rules", "window": 0, "dismiss": "dialog:rules:cancel"}));
    let refused = refusal(&mut h, "project.rename", json!({"name": "Renamed"}));
    assert_eq!(refused.details()["dialog"], dialog, "{refused:?}");
    assert!(refused.message().contains("close it (`dialog:rules:cancel`)"), "{refused}");
    assert_eq!(h.state().session.revision(), revision);
    click_handle(&mut h, "dialog:rules:cancel");
    assert!(inspected_dialog(&h).is_null());
    command(&mut h, "project.rename", json!({"name": "Renamed"})).unwrap();
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// A dialog that closes during the pass that accepts a click's move frame (as a pair save
/// closes its form) leaves that pass's targets painted under the dialog. The press must not be
/// issued against them: it waits for the settling paint, where the vanished target cancels the
/// rest of the click through the release path. A click that itself closes the dialog still
/// completes, because it has no button frame left.
#[test]
fn queued_press_waits_for_the_settling_paint_after_a_dialog_closes_mid_pass() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    h.state_mut().dialog = crate::Dialog::About;
    h.run();
    let dismiss = inspected_dialog(&h)["dismiss"].as_str().unwrap().to_owned();
    let before = document_state(&h);
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":dismiss}})).unwrap();

    // The move frame enters a pass that painted About, and About closes after painting:
    // the same accepted-paint step `editor_host_frame` runs with its painted discriminant.
    let mut pass = h.input_mut().clone();
    h.state_mut().automation_input(&ctx, &mut pass);
    assert!(pass.events.iter().any(|event| matches!(event, Event::PointerMoved(_))));
    assert!(!pass.events.iter().any(|event| matches!(event, Event::PointerButton { .. })));
    h.state_mut().dialog = crate::Dialog::None;
    h.state_mut().automation_painted(&ctx, std::mem::discriminant(&crate::Dialog::About));
    let job = h.state().automation.job.as_ref().unwrap();
    assert!(job.frames.front().is_some_and(|events| presses(events)));
    assert_eq!(h.state().automation.snapshots[&HostId::ROOT].authority.dialog, std::mem::discriminant(&crate::Dialog::About));

    // The next pass gets no button frame on that geometry; the job stays pending.
    let mut next = h.input_mut().clone();
    h.state_mut().automation_input(&ctx, &mut next);
    assert!(!next.events.iter().any(|event| matches!(event, Event::PointerButton { .. })), "{:?}", next.events);
    assert_eq!(h.state().automation.status()["state"], "pending");

    // The settling paint drops About's targets, so the held press is cancelled, not issued.
    let status = finish(&mut h);
    assert_eq!(status["state"], "cancelled", "{status}");
    assert!(status["reason"].as_str().unwrap().contains("moved"), "{status}");
    assert!(inspected_dialog(&h).is_null());
    assert_eq!(document_state(&h), before);

    // A click that closes the dialog itself completes once its last button frame is accepted.
    h.state_mut().dialog = crate::Dialog::About;
    h.run();
    click_handle(&mut h, &dismiss);
    assert!(inspected_dialog(&h).is_null());
    assert_eq!(document_state(&h), before);
}

#[test]
fn stale_resize_focus_disable_timeout_and_physical_input_cancel_pending_events() {
    for reason in ["stale", "resize", "focus", "disable", "replacement", "generation", "timeout", "physical", "leave"] {
        let mut h = ready();
        let from = symbol(&h);
        command(&mut h, "ui.drag", json!({"window":0,"from":{"x":from.x,"y":from.y},"to":{"x":from.x+40.64,"y":from.y},"steps":8})).unwrap();
        tick(&mut h);
        tick(&mut h);
        tick(&mut h);
        let before = h.state().session.inspect();
        match reason {
            "stale" => {
                h.state_mut().session.apply("project.rename", &json!({"name":"Changed"})).unwrap();
            }
            "resize" => {
                h.set_size(egui::vec2(1500.0, 900.0));
            }
            "focus" => h.input_mut().focused = false,
            "disable" => h.state_mut().live_control = None,
            "replacement" => {
                let ctx = h.ctx.clone();
                h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
            }
            "generation" => {
                h.state().live_control.as_ref().unwrap().next_generation();
            }
            "timeout" => h.state_mut().automation.job.as_mut().unwrap().deadline = Instant::now() - Duration::from_secs(1),
            "physical" => h.input_mut().events.push(Event::PointerMoved(egui::pos2(100.0, 100.0))),
            "leave" => h.input_mut().events.push(Event::PointerGone),
            _ => panic!("Unknown interruption fixture: {reason}"),
        }
        let expected = if reason == "stale" { h.state().session.inspect() } else { before };
        assert_eq!(finish(&mut h)["state"], "cancelled", "{reason}");
        assert_eq!(h.state().session.inspect(), expected, "{reason}");
        assert!(!h.ctx.input(|i| i.pointer.any_down()), "{reason}");
    }
}

/// The window system reports the IME opening or closing as an empty preedit whenever a text
/// field gains or loses focus. That is not a person's input and must not cancel queued UI
/// input, while text a person commits through the IME still does.
#[test]
fn ime_state_changes_do_not_cancel_queued_input_but_composed_text_does() {
    for (event, expected) in [
        (Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None }), "completed"),
        (Event::Ime(egui::ImeEvent::Commit("x".into())), "cancelled"),
    ] {
        let mut h = ready();
        let from = symbol(&h);
        command(&mut h, "ui.drag", json!({"window":0,"from":{"x":from.x,"y":from.y},"to":{"x":from.x+40.64,"y":from.y},"steps":8})).unwrap();
        tick(&mut h);
        tick(&mut h);
        h.input_mut().events.push(event.clone());
        assert_eq!(finish(&mut h)["state"], expected, "{event:?}");
    }
}

#[test]
fn queue_bounds_duplicate_handles_stale_layout_and_busy_commands_are_refused_atomically() {
    let mut h = ready();
    let before = h.state().session.inspect();
    for (id, params) in [
        ("ui.click", json!({"window":0,"target":{"x":-1,"y":0}})),
        ("ui.click", json!({"window":999,"target":{"x":10,"y":10}})),
        ("ui.key", json!({"window":0,"key":"not a key"})),
        ("ui.key", json!({"window":0,"key":"W","unknown":true})),
        ("ui.text", json!({"window":0,"text":"x".repeat(4097)})),
        ("ui.drag", json!({"window":0,"from":{"x":10,"y":10},"to":{"x":20,"y":20},"steps":121})),
        ("ui.scroll", json!({"window":0,"target":{"x":10,"y":10},"delta_x":0,"delta_y":10001})),
        ("ui.click", json!({"window":0,"target":{"handle":"toolbar:Connect:Wire"},"layout":0})),
    ] {
        assert!(command(&mut h, id, params).is_err(), "{id}");
        assert!(h.state().automation.job.is_none());
    }
    let targets = &mut h.state_mut().automation.snapshots.get_mut(&HostId(0)).unwrap().targets;
    let duplicate = targets.iter().find(|t| t.name == "toolbar:Connect:Wire").unwrap().clone();
    targets.push(duplicate);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"toolbar:Connect:Wire"})).unwrap_err().contains("ambiguous"));
    h.step();
    command(&mut h, "ui.key", json!({"window":0,"key":"W"})).unwrap();
    assert!(command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap_err().contains("busy"));
    assert!(command(&mut h, "view.fit", json!({"view":0})).unwrap_err().contains("queued UI input"));
    assert!(command(&mut h, "app.library_source", json!({"view":0,"action":"refresh"})).unwrap_err().contains("queued UI input"));
    command(&mut h, "ui.cancel", json!({})).unwrap();
    finish(&mut h);
    assert_eq!(h.state().session.inspect(), before);
}

#[test]
fn input_is_retained_until_an_accepted_paint_and_named_targets_cannot_move_under_a_click() {
    let mut h = ready();
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Connect:Wire"}})).unwrap();
    let ctx = h.ctx.clone();
    let mut first = h.input_mut().clone();
    h.state_mut().automation_input(&ctx, &mut first);
    let mut second = first.clone();
    h.state_mut().automation_input(&ctx, &mut second);
    assert_eq!(first.events, second.events);
    assert_eq!(h.state().automation.job.as_ref().unwrap().frames.len(), 2);
    *h.input_mut() = first;
    h.step();
    assert_eq!(h.state().automation.job.as_ref().unwrap().frames.len(), 1);
    let snapshot = h.state_mut().automation.snapshots.get_mut(&HostId(0)).unwrap();
    snapshot.targets.retain(|t| t.name != "toolbar:Connect:Wire");
    assert_eq!(finish(&mut h)["state"], "cancelled");
    assert!(h.state().views.active.schematic.tool.is_none());
}

/// Logic-only callbacks can retain an unconsumed release. Keep ownership until egui accepts
/// that frame, allowing either reinjection or cancellation cleanup to release the button.
#[test]
fn a_retained_release_stays_owned_until_the_accepted_paint() {
    for cancel in [false, true] {
        let mut h = ready();
        let at = symbol(&h);
        command(&mut h, "ui.drag", json!({"window":0,"from":{"x":at.x,"y":at.y},"to":{"x":at.x+40.0,"y":at.y},"steps":2})).unwrap();
        for _ in 0..4 {
            tick(&mut h);
        }
        assert!(h.ctx.input(|input| input.pointer.any_down()));
        let ctx = h.ctx.clone();
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        let first = raw.events.clone();
        if cancel {
            command(&mut h, "ui.cancel", json!({})).unwrap();
        }
        h.state_mut().automation_input(&ctx, &mut raw);
        assert_eq!(raw.events, first);
        assert!(h.state().automation.job.is_some());
        *h.input_mut() = raw;
        h.step();
        assert_eq!(finish(&mut h)["state"], if cancel { "cancelled" } else { "completed" });
        assert!(!h.ctx.input(|input| input.pointer.any_down()));
        command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
    }
}

#[test]
fn named_targets_are_window_scoped_and_covered_background_controls_are_unavailable() {
    let mut h = ready();
    h.state_mut().dialog = crate::Dialog::Name { command: "project.rename", text: "Circuit".into(), error: None, focused: false };
    h.run();
    let targets = command(&mut h, "ui.handles", json!({"window":0})).unwrap();
    assert!(targets["handles"].as_array().unwrap().iter().any(|t| t["name"] == "button:OK"), "{targets}");
    let covered = h.state().automation.snapshots[&HostId(0)].targets.iter().find(|t| t.name == "toolbar:Connect:Wire");
    assert!(covered.is_none_or(|target| !target.enabled));
    assert!(command(&mut h, "ui.handles", json!({"window":1})).is_err());
}

#[test]
fn live_transport_discovers_and_queues_ui_input_with_the_existing_token() {
    let mut h = ready();
    let live = h.state().live_control.as_ref().unwrap();
    let (port, token) = (live.port(), live.secret().to_owned());
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            use pcbcraft_mcp::Backend;
            let mut remote = pcbcraft_mcp::live::Remote::new(port, &token).unwrap();
            let catalog = remote.call("engine.commands", json!({})).unwrap();
            assert!(catalog.as_array().unwrap().iter().any(|c| c["id"] == "ui.drag"));
            remote.call("engine.execute", json!({"command":"ui.key","params":{"window":0,"key":"W"}})).unwrap()
        });
        let until = Instant::now() + Duration::from_secs(5);
        while !worker.is_finished() && Instant::now() < until {
            h.step();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(worker.is_finished());
        assert_eq!(worker.join().unwrap()["state"], "queued");
    });
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Wire { .. })));
}

#[test]
fn cancellation_during_an_inflight_button_pass_cannot_recreate_and_commit_a_drag() {
    let mut h = ready();
    let before = h.state().session.inspect();
    let from = symbol(&h);
    command(&mut h, "ui.drag", json!({"window":0,"from":{"x":from.x,"y":from.y},"to":{"x":from.x+80.0,"y":from.y},"steps":8})).unwrap();
    tick(&mut h);
    let ctx = h.ctx.clone();
    let mut raw = std::mem::take(h.input_mut());
    h.state_mut().automation_input(&ctx, &mut raw);
    command(&mut h, "ui.cancel", json!({})).unwrap();
    *h.input_mut() = raw;
    h.step();
    assert_eq!(finish(&mut h)["state"], "cancelled");
    assert_eq!(h.state().session.inspect(), before);
    assert!(!h.ctx.input(|i| i.pointer.any_down()));
}

#[test]
fn idle_cancel_preserves_the_persons_wire_tool_and_draft() {
    let mut h = ready();
    h.state_mut().views.active.schematic.tool = Some(crate::Tool::Wire { revision: h.state().session.revision(), start: None });
    h.state_mut().views.active.schematic.wire_draft.horizontal_first = false;
    command(&mut h, "ui.cancel", json!({})).unwrap();
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Wire { .. })));
    assert!(!h.state().views.active.schematic.wire_draft.horizontal_first);
}

/// A stationary physical press remains owned by the person, including a press that arrives
/// between admission and injection. Cancellation must leave its held state and gesture intact.
#[test]
fn stationary_held_buttons_block_automation_without_cancelling_the_persons_gesture() {
    for before_admission in [true, false] {
        let mut h = ready();
        let at = symbol(&h);
        if !before_admission {
            command(&mut h, "ui.key", json!({"window":0,"key":"W"})).unwrap();
        }
        h.input_mut().events.extend([
            Event::PointerMoved(at),
            Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        ]);
        h.step();
        h.input_mut().events.push(Event::PointerMoved(at + egui::vec2(40.0, 0.0)));
        h.step();
        assert!(h.ctx.input(|input| input.pointer.any_down()));
        assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Move { .. })));
        let before = h.state().session.inspect();
        if before_admission {
            assert!(command(&mut h, "ui.key", json!({"window":0,"key":"W"})).unwrap_err().contains("held"));
        } else {
            tick(&mut h);
            assert_eq!(h.state().automation.status()["state"], "cancelled");
        }
        assert!(h.ctx.input(|input| input.pointer.any_down()));
        assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Move { .. })));
        assert_eq!(h.state().session.inspect(), before);
    }
}

/// Provenance covers every synthetic pass and cleanup, then clears for ordinary human input.
#[test]
fn synthetic_input_provenance_is_set_by_the_raw_adapter_and_cleared_afterward() {
    let mut h = ready();
    command(&mut h, "ui.key", json!({"window":0,"key":"W"})).unwrap();
    tick(&mut h);
    assert!(!pcbcraft_chrome::automation::human_input(&h.ctx));
    tick(&mut h);
    assert!(pcbcraft_chrome::automation::human_input(&h.ctx));
}

/// Provisioning and credential export require a human even when coordinates or Enter target
/// the dialog; real enable/copy and synthetic revocation remain available.
#[test]
fn synthetic_input_cannot_enable_or_export_a_local_connection() {
    use egui_kittest::kittest::Queryable;
    let mut h = crate::tests::harness();
    h.state_mut().dialog = crate::Dialog::LocalMcp { error: None, copied: false };
    h.run();
    let at = h.get_by_label("Enable local connection").rect().center();
    pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, true);
    h.input_mut().events.extend([
        Event::PointerMoved(at),
        Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
    ]);
    h.step();
    assert!(h.state().live_control.is_none());
    pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, false);
    h.run();
    h.get_by_label("Enable local connection").click();
    h.run();
    assert!(h.state().live_control.is_some());
    h.get_by_label("Copy configuration").focus();
    h.run();
    pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, true);
    h.key_press(egui::Key::Enter);
    h.step();
    assert!(matches!(h.state().dialog, crate::Dialog::LocalMcp { copied: false, .. }));
    assert!(!h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_))));
    pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, false);
    h.run();
    h.get_by_label("Copy configuration").click();
    h.step();
    assert!(matches!(h.state().dialog, crate::Dialog::LocalMcp { copied: true, .. }));
    assert!(h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_))));
    h.run();
    let at = h.get_by_label("Disable connection").rect().center();
    pcbcraft_chrome::automation::mark_synthetic_input(&h.ctx, true);
    h.input_mut().events.extend([
        Event::PointerMoved(at),
        Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
    ]);
    h.step();
    assert!(h.state().live_control.is_none());
}

/// Project a model point through the production dispatcher.
fn project(h: &mut Harness<'_, PcbApp>, view: u64, x_nm: i64, y_nm: i64) -> Result<Value, String> {
    command(h, "ui.project", json!({"view":view,"at":{"x_nm":x_nm,"y_nm":y_nm}}))
}

/// Clicking the projection of a known symbol selects it; the query itself changes no camera,
/// selection or project data, and its layout guards the click.
#[test]
fn projected_symbol_click_selects_it_without_the_query_changing_state() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    let at = h.state().session.project().unwrap().symbols()[0].position;
    let (before, camera) = (h.state().session.inspect(), h.state().views.active.camera.saved_state());
    let projected = project(&mut h, view, at.x_nm, at.y_nm).unwrap();
    assert_eq!((projected["window"].clone(), projected["view"].clone()), (json!(0), json!(view)));
    assert_eq!((projected["on_canvas"].clone(), projected["uncovered"].clone()), (json!(true), json!(true)), "{projected}");
    let expected = symbol(&h);
    assert!(
        (projected["x"].as_f64().unwrap() as f32 - expected.x).abs() < 1e-3 && (projected["y"].as_f64().unwrap() as f32 - expected.y).abs() < 1e-3
    );
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(h.state().views.active.camera.saved_state(), camera);
    assert!(h.state().views.active.schematic.selection.single_symbol().is_none());
    let target = json!({"x":projected["x"],"y":projected["y"]});
    command(&mut h, "ui.click", json!({"window":0,"layout":projected["layout"],"target":target})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(h.state().views.active.schematic.selection.single_symbol().is_some());
}

/// Pan and zoom change the projection; coordinates from before the navigation are refused
/// both before and after the next paint.
#[test]
fn navigation_makes_projected_coordinates_stale() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    let click = |p: &Value| json!({"window":0,"layout":p["layout"],"target":{"x":p["x"],"y":p["y"]}});
    for navigate in [0, 1] {
        let first = project(&mut h, view, 0, 0).unwrap();
        let camera = &mut h.state_mut().views.active.camera;
        if navigate == 0 {
            camera.center_on(pcbcraft_engine::schematic::Point { x_nm: 2_540_000, y_nm: 0 })
        } else {
            camera.set_zoom(2.0)
        }
        assert!(command(&mut h, "ui.click", click(&first)).unwrap_err().contains("stale"));
        assert!(project(&mut h, view, 0, 0).unwrap_err().contains("stale"));
        h.run();
        assert!(command(&mut h, "ui.click", click(&first)).unwrap_err().contains("stale"));
        let moved = project(&mut h, view, 0, 0).unwrap();
        assert_ne!(
            (moved["x"].clone(), moved["y"].clone(), moved["layout"].clone()),
            (first["x"].clone(), first["y"].clone(), first["layout"].clone())
        );
    }
}

/// Each split pane projects through its own camera into its own canvas; a closed view is refused.
#[test]
fn split_panes_project_into_their_own_canvas_and_closed_views_are_refused() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    let first = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "view.split", &json!({"view":first.0,"split":true})).unwrap();
    h.run();
    h.run();
    let views = h.state().views.hosts[&HostId::ROOT].layout.visible_views();
    assert_eq!(views.len(), 2);
    let mut points = Vec::new();
    for view in &views {
        let projected = project(&mut h, view.0, 0, 0).unwrap();
        let rect = h.state().views.view(*view).unwrap().camera.schematic_rect().unwrap();
        let at = egui::pos2(projected["x"].as_f64().unwrap() as f32, projected["y"].as_f64().unwrap() as f32);
        assert!(rect.contains(at) && projected["uncovered"] == true, "{projected}");
        points.push(at);
    }
    assert_ne!(points[0], points[1]);
    let second = *views.iter().find(|view| **view != first).unwrap();
    h.state_mut().run_window_command(&ctx, "view.close", &json!({"view":second.0})).unwrap();
    h.run();
    assert!(project(&mut h, second.0, 0, 0).unwrap_err().contains("view"));
    assert!(project(&mut h, 999, 0, 0).unwrap_err().contains("Unknown view"));
}

/// A flipped board mirrors the projection, and clicking a projected pad selects its footprint.
#[test]
fn flipped_board_projection_reaches_the_pad() {
    for flipped in [false, true] {
        let mut h = ready_board();
        let ctx = h.ctx.clone();
        let view = h.state().views.active.id().0;
        h.state_mut().run_window_command(&ctx, "view.set_board_flipped", &json!({"view":view,"flipped":flipped})).unwrap();
        h.run();
        let pad = {
            let project = h.state().session.project().unwrap();
            let board = project.board_view(h.state().views.active.board.target.unwrap()).unwrap();
            board.footprints().next().unwrap().pads[0].center
        };
        let projected = project(&mut h, view, pad.x_nm, pad.y_nm).unwrap();
        let mirrored = project(&mut h, view, -pad.x_nm, pad.y_nm).unwrap();
        let center = project(&mut h, view, 0, pad.y_nm).unwrap();
        let (x, left) = (projected["x"].as_f64().unwrap(), center["x"].as_f64().unwrap());
        assert_eq!(x > left, (pad.x_nm > 0) != flipped, "flipped={flipped} {projected}");
        assert!((x - left + mirrored["x"].as_f64().unwrap() - left).abs() < 1e-3);
        assert_eq!(projected["uncovered"], true, "{projected}");
        command(&mut h, "ui.click", json!({"window":0,"layout":projected["layout"],"target":{"x":projected["x"],"y":projected["y"]}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        assert!(!h.state().views.active.board.selection.is_empty(), "flipped={flipped}");
    }
}

/// Display scaling changes physical pixels, not the logical coordinates input uses.
#[test]
fn projection_uses_logical_points_at_every_ui_scale() {
    for scale in [1.0, 1.5, 2.0] {
        let mut h = ready();
        h.ctx.set_pixels_per_point(scale);
        h.run();
        h.run();
        let view = h.state().views.active.id().0;
        let at = h.state().session.project().unwrap().symbols()[0].position;
        let projected = project(&mut h, view, at.x_nm, at.y_nm).unwrap();
        assert_eq!(projected["scale"], json!(scale));
        let expected = symbol(&h);
        assert!((projected["x"].as_f64().unwrap() as f32 - expected.x).abs() < 1e-3, "scale={scale} {projected}");
        command(&mut h, "ui.click", json!({"window":0,"layout":projected["layout"],"target":{"x":projected["x"],"y":projected["y"]}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        assert!(h.state().views.active.schematic.selection.single_symbol().is_some(), "scale={scale}");
    }
}

/// A point under an open menu still projects, but is reported as covered; one off the canvas
/// is reported as off-canvas.
#[test]
fn covered_and_off_canvas_points_are_identified() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    crate::tests::click(&mut h, "File");
    h.run();
    let menu = egui::Popup::is_any_open(&h.ctx);
    assert!(menu);
    let rect = h.state().views.active.camera.schematic_rect().unwrap();
    let region = h.state().automation.snapshots[&HostId::ROOT].targets.iter().find(|t| t.name == format!("canvas:{view}")).unwrap().rect;
    // The lowest menu rows reach over the canvas, partly clear of its floating cards.
    let popup = ["Quit", "Keyboard Shortcuts…", "Preferences…"]
        .into_iter()
        .map(|label| h.get_by_label(label).rect().intersect(region))
        .find(|overlap| overlap.is_positive())
        .expect("a File menu row over the uncovered canvas")
        .center();
    let under = h.state().views.active.camera.unsnapped(popup, rect);
    let covered = project(&mut h, view, under.x_nm, under.y_nm).unwrap();
    assert_eq!((covered["on_canvas"].clone(), covered["uncovered"].clone()), (json!(true), json!(false)), "{covered}");
    let far = project(&mut h, view, pcbcraft_engine::schematic::MAX_CENTER_NM, 0).unwrap();
    assert_eq!((far["on_canvas"].clone(), far["uncovered"].clone()), (json!(false), json!(false)));
}

/// Open the board workspace of a project with one placed footprint at the origin.
fn ready_board() -> Harness<'static, PcbApp> {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600.0, 1000.0));
    crate::tests::resistor_with_board_at_origin(&mut h);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.browser.open = false;
    app.run(
        pcbcraft_engine::PLACE_FOOTPRINT,
        &json!({"symbol":"symbol-2","definition":"generic-through-hole-2","pin_1_pad":2,"x_nm":0,"y_nm":0,"expected_revision":2}),
    );
    let view = app.views.active.id().0;
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":view,"workspace":"board"})).unwrap();
    h.run();
    h.state_mut().views.active.camera.center_on(pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 });
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    h
}

/// A definition view projects through its own presentation camera; Parts Library browsing
/// has no model canvas and is refused.
#[test]
fn definition_views_project_and_library_browsing_is_refused() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":view.0,"workspace":"symbol_editor"})).unwrap();
    h.run_steps(3);
    let projected = project(&mut h, view.0, 0, 0).unwrap();
    let definition = h.state().views.view(view).unwrap().definition.unwrap();
    let camera = h.state().library_editors.view_camera(definition, view).unwrap();
    let expected = camera.screen(pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 }, camera.painted_rect().unwrap());
    assert!((projected["x"].as_f64().unwrap() as f32 - expected.x).abs() < 1e-3, "{projected}");
    assert_eq!(projected["on_canvas"], true, "{projected}");
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":view.0,"workspace":"library"})).unwrap();
    h.run_steps(3);
    assert!(project(&mut h, view.0, 0, 0).unwrap_err().contains("no model canvas"));
}

/// Out-of-range model coordinates, including the extreme integers, are refused without overflow.
#[test]
fn projection_refuses_out_of_range_coordinates() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    let bound = pcbcraft_engine::schematic::MAX_CENTER_NM + pcbcraft_engine::schematic::MAX_PIN_OFFSET_NM;
    for (x, y) in [(i64::MIN, 0), (0, i64::MIN), (i64::MAX, 0), (0, bound + 1), (-bound - 1, 0)] {
        assert!(project(&mut h, view, x, y).unwrap_err().contains(&format!("±{bound}")), "({x}, {y})");
    }
    // A pin or pad beyond the largest placement center is still a valid target.
    project(&mut h, view, bound, -bound).unwrap();
}

/// Home hides the main workspace: its stale canvases are not projected, and returning to the
/// workspace changes the layout token.
#[test]
fn home_hides_the_main_canvas_from_projection() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    let before = project(&mut h, view, 0, 0).unwrap();
    h.state_mut().show_home();
    h.run();
    assert!(project(&mut h, view, 0, 0).unwrap_err().contains("Home"));
    h.state_mut().home = false;
    h.run();
    let after = project(&mut h, view, 0, 0).unwrap();
    assert_ne!(after["layout"], before["layout"]);
    assert_eq!((after["x"].clone(), after["y"].clone()), (before["x"].clone(), before["y"].clone()));
}

/// A canvas that moves after a coordinate click was admitted, as an eased zoom does, cancels
/// the click before its button press instead of landing on another model point.
#[test]
fn a_canvas_moving_after_admission_cancels_a_coordinate_click() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    let at = h.state().session.project().unwrap().symbols()[0].position;
    let projected = project(&mut h, view, at.x_nm, at.y_nm).unwrap();
    command(&mut h, "ui.click", json!({"window":0,"layout":projected["layout"],"target":{"x":projected["x"],"y":projected["y"]}})).unwrap();
    tick(&mut h);
    h.state_mut().views.active.camera.center_on(pcbcraft_engine::schematic::Point { x_nm: 2_540_000, y_nm: 0 });
    let status = finish(&mut h);
    assert_eq!(status["state"], "cancelled", "{status}");
    assert!(h.state().views.active.schematic.selection.single_symbol().is_none());
}

/// A clear canvas point beside a floating card, outside the largest clear rectangle that the
/// `canvas:` handle publishes, is still uncovered; a point on a card is not.
#[test]
fn coverage_uses_the_actual_cards_not_the_largest_clear_rectangle() {
    let mut h = ready();
    let view = h.state().views.active.id();
    let snapshot = &h.state().automation.snapshots[&HostId::ROOT];
    let region = snapshot.targets.iter().find(|t| t.name == format!("canvas:{}", view.0)).unwrap().rect;
    let canvas = snapshot.canvases.iter().find(|c| c.view == view).unwrap().clone();
    let covers: Vec<Rect> = canvas.cards.iter().chain(&snapshot.overlays).copied().collect();
    let grid = (0..64).flat_map(|i| (0..64).map(move |j| (i, j)));
    let points: Vec<Pos2> = grid.map(|(i, j)| canvas.rect.lerp_inside(egui::vec2(i as f32 / 63.0, j as f32 / 63.0))).collect();
    let clear = *points.iter().find(|p| !region.contains(**p) && !covers.iter().any(|c| c.contains(**p))).expect("a clear point beside a card");
    let carded = *points.iter().find(|p| canvas.cards.iter().any(|c| c.contains(**p))).expect("a point on a card");
    for (point, expected) in [(clear, true), (carded, false)] {
        let camera = &h.state().views.active.camera;
        let at = camera.unsnapped(point, canvas.rect);
        let projected = project(&mut h, view.0, at.x_nm, at.y_nm).unwrap();
        assert_eq!(projected["uncovered"], expected, "{point:?} {projected}");
    }
}

/// Deleting a sheet that has already painted leaves an unavailable placeholder with its old
/// camera; projecting into it is refused rather than reported as an uncovered canvas.
#[test]
fn an_unavailable_sheet_view_is_not_projected() {
    let mut h = ready();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let power = h.state().session.project().unwrap().sheets().nth(1).unwrap().target;
    crate::tests::click(&mut h, "Power");
    h.run();
    let view = h.state().views.active.id().0;
    project(&mut h, view, 0, 0).unwrap();
    let revision = h.state().session.revision();
    h.state_mut().session.apply(pcbcraft_engine::sheets::DELETE_SHEET, &json!({"sheet":power.id(),"expected_revision":revision})).unwrap();
    h.run();
    assert!(h.state().views.active.unavailable());
    assert!(project(&mut h, view, 0, 0).unwrap_err().contains("unavailable"));
}

/// Fit defers navigation until paint. Neither queries nor input can use the previous mapping
/// in that interval; the new projection is available as soon as the fit is painted.
#[test]
fn pending_fit_invalidates_projection_and_input_until_paint() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    command(&mut h, "view.center", json!({"view":view,"at":{"x_nm":12_700_000,"y_nm":0}})).unwrap();
    h.run();
    let before = project(&mut h, view, 0, 0).unwrap();
    command(&mut h, "view.fit", json!({"view":view})).unwrap();
    assert!(project(&mut h, view, 0, 0).unwrap_err().contains("stale"));
    let input = json!({"window":0,"layout":before["layout"],"target":{"x":before["x"],"y":before["y"]}});
    assert!(command(&mut h, "ui.move", input).unwrap_err().contains("stale"));
    h.run();
    let after = project(&mut h, view, 0, 0).unwrap();
    assert_ne!(before["layout"], after["layout"]);
    assert_ne!(before["x"], after["x"]);
}

/// A new overlay over a queued coordinate press cancels it; a new overlay elsewhere leaves
/// the same intended canvas click available, even when it changes the layout token.
#[test]
fn an_overlay_cancels_a_coordinate_press_only_if_it_covers_the_target() {
    use std::{cell::Cell, rc::Rc};
    let overlay_at = Rc::new(Cell::new(None::<Pos2>));
    let source = overlay_at.clone();
    let activated = Rc::new(Cell::new(false));
    let button_activated = activated.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
        move |ui, app: &mut PcbApp| {
            if let Some(at) = source.get() {
                egui::Area::new(egui::Id::unique("coordinate_press_test_overlay"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(at - egui::vec2(50.0, 12.0))
                    .show(ui.ctx(), |ui| {
                        if ui.add_sized([100.0, 24.0], egui::Button::new("Overlay action")).clicked() {
                            button_activated.set(true);
                        }
                    });
            }
            app.frame(ui);
        },
        PcbApp::default(),
    );
    crate::tests::resistor_at_origin(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let view = h.state().views.active.id().0;
    for (offset, uncovered, expected) in [(egui::Vec2::ZERO, false, "cancelled"), (egui::vec2(200.0, 0.0), true, "completed")] {
        overlay_at.set(None);
        h.run_steps(3);
        let projected = project(&mut h, view, 0, 0).unwrap();
        assert_eq!(projected["uncovered"], true);
        let click = json!({"window":0,"layout":projected["layout"],"target":{"x":projected["x"],"y":projected["y"]}});
        command(&mut h, "ui.click", click).unwrap();
        tick(&mut h);
        let at = egui::pos2(projected["x"].as_f64().unwrap() as f32, projected["y"].as_f64().unwrap() as f32);
        overlay_at.set(Some(at + offset));
        h.run_steps(3);
        let latest = project(&mut h, view, 0, 0).unwrap();
        assert_eq!(latest["uncovered"], uncovered, "{latest}");
        assert_ne!(latest["layout"], projected["layout"]);
        let outcome = finish(&mut h);
        assert_eq!(outcome["state"], expected, "{outcome}; overlay activated: {}", activated.get());
        assert!(!activated.get());
        assert_eq!(h.state().views.active.schematic.selection.single_symbol().is_some(), uncovered);
    }
}

/// Routing and dragging can select different policies through the shared menus in either theme.
#[test]
fn named_router_settings_keep_routing_and_dragging_independent() {
    use crate::board_tracks::DragPolicy;
    use pcbcraft_chrome::workspace::panels::Position;
    use pcbcraft_engine::board::route::Mode;
    let combo_box = egui::accesskit::Role::ComboBox;

    for theme in ["dark", "light"] {
        for (width, position) in [(1600., Position::Floating), (820., Position::Right)] {
            let mut h = ready_board();
            h.set_size(egui::vec2(width, 950.));
            let ctx = h.ctx.clone();
            h.state_mut().run_window_command(&ctx, "app.set_preferences", &json!({"theme":theme})).unwrap();
            let view = &mut h.state_mut().views.active;
            view.panels[crate::workspace_panels::ROUTER].set_position(position, None);
            view.board.tracks.select_mode(Mode::Walkaround);
            assert_eq!(view.board.tracks.drag_policy, DragPolicy::Route(Mode::Highlight));
            h.run();
            click_handle(&mut h, "tab:Layout");
            click_handle(&mut h, "toolbar:Route:Router Settings");
            let revision = h.state().session.revision();
            assert_eq!(h.get_by_role_and_label(combo_box, "Routing new tracks").value().as_deref(), Some("Walkaround"));
            assert_eq!(h.get_by_role_and_label(combo_box, "Dragging existing tracks").value().as_deref(), Some("Highlight collisions"));

            click_handle(&mut h, "router:new_track_policy");
            click_handle(&mut h, "router:new_track_policy:shove");
            assert_eq!(h.state().views.active.board.tracks.policy().0, Mode::Shove);
            assert_eq!(h.state().views.active.board.tracks.drag_policy, DragPolicy::Route(Mode::Highlight));

            click_handle(&mut h, "router:track_drag_policy");
            click_handle(&mut h, "router:track_drag_policy:free");
            assert_eq!(h.state().views.active.board.tracks.drag_policy, DragPolicy::Free);
            click_handle(&mut h, "router:track_drag_policy");
            click_handle(&mut h, "router:track_drag_policy:stop_at_clearance");
            assert_eq!(h.state().views.active.board.tracks.drag_policy, DragPolicy::Stop);
            assert_eq!(h.state().views.active.board.tracks.policy().0, Mode::Shove);
            assert_eq!(h.get_by_role_and_label(combo_box, "Routing new tracks").value().as_deref(), Some("Shove"));
            assert_eq!(h.get_by_role_and_label(combo_box, "Dragging existing tracks").value().as_deref(), Some("Stop at clearance"));
            click_handle(&mut h, "toolbar:Route:Router Settings");
            assert!(!h.state().views.active.board.router_settings_open);
            click_handle(&mut h, "toolbar:Route:menu");
            click_handle(&mut h, "toolbar:Route:menu:Router Settings");
            assert_eq!(h.get_by_role_and_label(combo_box, "Dragging existing tracks").value().as_deref(), Some("Stop at clearance"));
            assert_eq!(h.state().session.revision(), revision);
        }
    }
}

/// Exercise view-scoped filter and physical-layer targets through ordinary editor input.
#[test]
fn named_board_layers_and_filters_work_at_both_widths_and_themes() {
    for (width, panel_style) in [(1600., pcbcraft_chrome::workspace::PanelStyle::Floating), (820., pcbcraft_chrome::workspace::PanelStyle::Compact)] {
        for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
            let mut h = ready();
            h.set_size(egui::vec2(width, 950.));
            h.state_mut().preferences.theme = theme;
            h.state_mut().preferences.panel_style = panel_style;
            h.state_mut().run("project.new", &json!({"create_board":true}));
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
            let ctx = h.ctx.clone();
            let view = h.state().views.active.id().0;
            h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":view,"workspace":"board"})).unwrap();
            h.state_mut().browser.open = false;
            h.state_mut().views.active.filters_open = true;
            h.run();
            let view = h.state().views.active.id().0;
            let bottom = h
                .state()
                .session
                .project()
                .unwrap()
                .boards()
                .next()
                .unwrap()
                .layers()
                .into_iter()
                .find(|layer| layer.name == "Bottom")
                .unwrap()
                .id
                .to_string();
            let before = h.state().session.inspect();

            let disabled = format!("selection_filter:{view}:dimensions");
            let tracks = format!("selection_filter:{view}:tracks");
            let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("selection_filter:{view}:")})).unwrap();
            assert!(
                handles["handles"].as_array().unwrap().iter().any(|target| target["name"] == disabled && target["enabled"] == false),
                "{handles}"
            );
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":disabled})).unwrap_err().contains("disabled"));
            for name in [tracks, format!("board_layer:{view}:{bottom}:activate"), format!("board_layer:{view}:{bottom}:visibility")] {
                let at = command(&mut h, "ui.at", json!({"window":0,"handle":name})).unwrap();
                command(&mut h, "ui.click", json!({"window":0,"target":{"handle":name},"layout":at["layout"]})).unwrap();
                assert_eq!(finish(&mut h)["state"], "completed");
                h.run();
            }
            assert!(!h.state().views.active.filters.tracks);
            assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(bottom.as_str()));
            assert!(h.state().views.active.board.hidden_layers.contains(&bottom));
            let accept = format!("board_layer:{view}:{bottom}:side_offer:accept");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":accept})).is_ok());
            click_handle(&mut h, &format!("board_layer:{view}:{bottom}:side_offer:dismiss"));
            assert!(h.state().views.active.board.side_offer.is_none());
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":accept})).is_err());

            let copper = format!("board_layers:{view}:group:copper");
            let color = format!("board_layer:{view}:{bottom}:color");
            click_handle(&mut h, &copper);
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":color})).is_err());
            click_handle(&mut h, &copper);
            click_handle(&mut h, &color);
            assert!(matches!(h.state().dialog, crate::Dialog::BoardColor(_)));
            let board = h.state().session.project().unwrap().board_target().unwrap().board;
            let color_scope = format!("board_color:{view}:{board}:layer:{bottom}");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{color_scope}:hex")})).is_ok());
            for control in ["sv", "hue", "channel:R", "format:hex"] {
                assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{color_scope}:picker:{control}")})).is_ok(), "{control}");
            }
            click_handle(&mut h, &format!("{color_scope}:picker:format:hex"));
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{color_scope}:picker:hex")})).is_ok());
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{color_scope}:picker:channel:R")})).is_err());
            click_handle(&mut h, &format!("{color_scope}:picker:format:rgb"));
            click_handle(&mut h, &format!("{color_scope}:cancel"));
            click_handle(&mut h, &format!("board_layers:{view}:show_all"));
            assert!(!h.state().views.active.board.hidden_layers.contains(&bottom));
            assert_eq!(h.state().session.inspect(), before);

            h.state_mut().views.active.filters_collapsed = true;
            h.run();
            let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("selection_filter:{view}:")})).unwrap();
            assert_eq!(handles["handles"], json!([]));
        }
    }
}

/// A sheet pin moves through named input alone: a projected right click on its name opens its
/// scoped menu, whose `Move` handle picks the pin up for a projected click to place; a projected
/// drag from its name then moves it onto the top edge. Each move is one revision.
#[test]
fn named_input_moves_a_sheet_pin_by_its_menu_and_by_a_drag() {
    use crate::tests::hierarchy::{movable_sheet, wired_sheet_pin};
    use pcbcraft_engine::schematic::{GRID_NM as G, Point, WireEndpoint};
    let mut h = movable_sheet(1400.);
    let pin = wired_sheet_pin(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let view = h.state().views.active.id().0;
    let end = WireEndpoint::SheetPin(pin);
    let at = |h: &mut Harness<'_, PcbApp>, x_nm: i64, y_nm: i64| {
        let projected = project(h, view, x_nm, y_nm).unwrap();
        assert_eq!(projected["on_canvas"], true, "{projected}");
        json!({"x":projected["x"],"y":projected["y"]})
    };
    let name = at(&mut h, 16 * G - 3 * G / 2, 4 * G);
    command(&mut h, "ui.click", json!({"window":0,"button":"right","target":name})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    let scope = format!("canvas_menu:{view}:schematic:hierarchy:label-{pin}:");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":scope})).unwrap();
    let handles = handles["handles"].as_array().unwrap();
    assert!(handles.iter().any(|target| target["name"] == format!("{scope}Move") && target["enabled"] == true), "{handles:?}");
    // A pin on the right edge offers Move and the mirror that moves it, X (#2124).
    let names = [format!("{scope}Move"), format!("{scope}Mirror X")];
    assert!(handles.iter().any(|target| target["name"] == names[1] && target["enabled"] == true), "{handles:?}");
    assert!(handles.iter().all(|target| names.iter().any(|name| target["name"] == *name)), "a right-edge pin offers Move and Mirror X: {handles:?}");
    let revision = h.state().session.revision();
    click_handle(&mut h, &format!("{scope}Move"));
    let to = at(&mut h, 16 * G, 8 * G);
    command(&mut h, "ui.click", json!({"window":0,"target":to})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    assert_eq!(h.state().session.project().unwrap().endpoint_position(end), Some(Point { x_nm: 16 * G, y_nm: 8 * G }));
    assert_eq!(h.state().session.revision(), revision + 1);

    let (from, to) = (at(&mut h, 16 * G - 3 * G / 2, 8 * G), at(&mut h, 6 * G, -2 * G));
    command(&mut h, "ui.drag", json!({"window":0,"from":from,"to":to,"steps":8})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    let project = h.state().session.project().unwrap();
    assert_eq!(project.endpoint_position(end), Some(Point { x_nm: 6 * G, y_nm: 0 }));
    assert_eq!(project.sheet_symbols()[0].at, Point { x_nm: 0, y_nm: 0 }, "the sheet stays");
    assert_eq!(h.state().session.revision(), revision + 2);

    // On the top edge the menu offers Mirror Y, which moves the pin to the bottom edge.
    let stub = at(&mut h, 6 * G, G / 2);
    command(&mut h, "ui.click", json!({"window":0,"button":"right","target":stub})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":scope})).unwrap();
    let handles = handles["handles"].as_array().unwrap();
    assert!(handles.iter().any(|target| target["name"] == format!("{scope}Mirror Y") && target["enabled"] == true), "{handles:?}");
    assert!(!handles.iter().any(|target| target["name"] == format!("{scope}Mirror X")), "{handles:?}");
    click_handle(&mut h, &format!("{scope}Mirror Y"));
    assert_eq!(h.state().session.project().unwrap().endpoint_position(end), Some(Point { x_nm: 6 * G, y_nm: 10 * G }));
    assert_eq!(h.state().session.revision(), revision + 3);
}

/// Wait for a named click's accepted UI pass before inspecting or sending more input.
fn click_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    command(h, "ui.click", json!({"window":0,"target":{"handle":handle}})).unwrap();
    let result = finish(h);
    assert_eq!(result["state"], "completed", "clicking {handle}: {result}");
    h.run();
}

/// A DRC finding row is a live target scoped to its view. A named click selects and frames the
/// reported track as a pointer click does, without editing the project; once an edit makes the
/// result out of date the row and its target disappear.
#[test]
fn named_drc_finding_selects_and_frames_its_track() {
    use pcbcraft_engine::schematic::Point;
    let mut h = ready();
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":view,"workspace":"board"})).unwrap();
    h.state_mut().browser.open = false;
    h.run();
    let view = h.state().views.active.id().0;
    let top = {
        let project = h.state().session.project().unwrap();
        project.boards().next().unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id.to_string()
    };
    let ends = [Point { x_nm: 40_000_000, y_nm: 30_000_000 }, Point { x_nm: 45_000_000, y_nm: 30_000_000 }];
    let revision = h.state().session.revision();
    // Narrower than the default minimum track width, so the check reports this one track.
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":ends,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let track = h.state().session.project().unwrap().boards().next().unwrap().tracks()[0].id;
    h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
    h.state_mut().run_drc();
    for _ in 0..1000 {
        h.step();
        if !h.state().views.active.board.drc.pending() {
            break;
        }
    }
    h.run();
    assert!(!h.state().views.active.board.drc.pending(), "checker did not complete");
    let board = h.state().views.active.board.target.unwrap().board;
    let report = h.state().session.check_design(&json!({"board":board})).unwrap();
    let index = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .position(|finding| finding["kind"] == "track_width" && finding["items"] == json!([track.to_string()]))
        .expect("a track width finding for the narrow track");
    let shown = |h: &Harness<'_, PcbApp>, at: Point| {
        let camera = &h.state().views.active.camera;
        camera.shows(egui::Rect::from_pos(camera.screen(at, egui::Rect::ZERO)))
    };
    assert!(!ends.iter().any(|&end| shown(&h, end)), "the track starts outside the view");

    let handle = format!("board_drc:{view}:finding:{index}");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("board_drc:{view}:")})).unwrap();
    assert!(handles["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle && target["enabled"] == true), "{handles}");
    let before = h.state().session.inspect();
    click_handle(&mut h, &handle);
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track]));
    assert!(ends.iter().all(|&end| shown(&h, end)), "the track is framed");
    assert_eq!(h.state().session.inspect(), before, "selecting a finding edits nothing");

    let revision = h.state().session.revision();
    let moved = [Point { x_nm: 40_000_000, y_nm: 35_000_000 }, Point { x_nm: 45_000_000, y_nm: 35_000_000 }];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":moved,"expected_revision":revision}));
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("board_drc:{view}:")})).unwrap();
    assert!(!handles["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle), "{handles}");
}

/// Wait for the focused view's DRC card to finish its queued check through ordinary frames.
fn finish_card_check(h: &mut Harness<'_, PcbApp>) {
    for _ in 0..1000 {
        h.step();
        if !h.state().views.active.board.drc.pending() {
            break;
        }
    }
    h.run();
    assert!(!h.state().views.active.board.drc.pending(), "checker did not complete");
}

/// The DRC card pages through more findings than one listing holds. Previous and Next page are
/// live targets disabled at the ends; each page lists the same findings as `pcb.check_design`
/// with that offset, with the engine's total. Row targets use the global finding position, so
/// `finding:1000` on the second page focuses that finding. Enter on a focused page button pages
/// like a click. An edit removes every paging and row target and a direct page request is
/// refused, and nothing ever edits the project. Collapse preserves the scrolled selection;
/// after filtering out warnings, Shift+F3 and F3 wrap across the remaining pages.
#[test]
fn named_drc_pages_list_every_finding_with_global_row_targets() {
    use pcbcraft_engine::{board::drc::MAX_LISTED, schematic::Point};
    let mut h = ready();
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":view,"workspace":"board"})).unwrap();
    h.state_mut().browser.open = false;
    h.run();
    let view = h.state().views.active.id().0;
    let top = {
        let project = h.state().session.project().unwrap();
        project.boards().next().unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id.to_string()
    };
    // Five zigzag routes of narrow segments: every segment is its own track width finding, so
    // the board has more findings than one card page lists.
    for row in 0..5i64 {
        let points: Vec<Point> =
            (0..256i64).map(|step| Point { x_nm: step * 200_000, y_nm: 20_000_000 + row * 2_000_000 + (step % 2) * 200_000 }).collect();
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":50_000,"points":points,"expected_revision":revision}));
        assert_eq!(h.state().message, None);
    }
    h.run();
    let board = h.state().views.active.board.target.unwrap().board;
    let engine = |h: &Harness<'_, PcbApp>, offset: usize| h.state().session.check_design(&json!({"board":board,"offset":offset})).unwrap();
    let first = engine(&h, 0);
    let second = engine(&h, MAX_LISTED);
    let total = first["total"].as_u64().unwrap() as usize;
    assert!(total > MAX_LISTED, "the fixture needs a second page: {total}");
    let state = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        (app.session.revision(), app.files.dirty(&app.session), app.session.available("edit.undo"), app.session.inspect())
    };
    let before = state(&h);

    let prefix = format!("board_drc:{view}:");
    let previous = format!("{prefix}page:previous");
    let next = format!("{prefix}page:next");
    let enabled = |h: &mut Harness<'_, PcbApp>, name: &str| {
        let handles = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
        handles["handles"].as_array().unwrap().iter().find(|target| target["name"] == name).map(|target| target["enabled"] == true)
    };
    let listed = |h: &Harness<'_, PcbApp>| {
        let report = h.state().views.active.board.drc.report().unwrap();
        (report.offset, report.total, report.next_offset, json!(report.violations))
    };
    let range = |from: usize| format!("{}–{} of {total} findings", from + 1, (from + MAX_LISTED).min(total));

    h.state_mut().run_drc();
    finish_card_check(&mut h);
    assert_eq!(listed(&h), (0, total, Some(MAX_LISTED), first["violations"].clone()));
    assert!(h.query_by_label_contains(&range(0)).is_some(), "the card shows the first page's range");
    assert_eq!(enabled(&mut h, &previous), Some(false), "the first page has no previous page");
    assert_eq!(enabled(&mut h, &next), Some(true));
    assert_eq!(enabled(&mut h, &format!("{prefix}finding:0")), Some(true));

    click_handle(&mut h, &next);
    finish_card_check(&mut h);
    let after = second["next_offset"].as_u64().map(|offset| offset as usize);
    assert_eq!(listed(&h), (MAX_LISTED, total, after, second["violations"].clone()));
    assert!(h.query_by_label_contains(&range(MAX_LISTED)).is_some(), "the card shows the second page's range");
    assert_eq!(enabled(&mut h, &previous), Some(true));
    assert_eq!(enabled(&mut h, &next), Some(after.is_some()));
    assert_eq!(enabled(&mut h, &format!("{prefix}finding:0")), None, "first-page rows are no longer listed");

    // The global row target on the second page focuses the engine's finding at that position.
    let finding = &second["violations"][0];
    let tracks: std::collections::BTreeSet<_> =
        finding["items"].as_array().unwrap().iter().filter_map(|item| uuid::Uuid::parse_str(item.as_str()?).ok()).collect();
    assert!(!tracks.is_empty(), "{finding}");
    click_handle(&mut h, &format!("{prefix}finding:{MAX_LISTED}"));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().views.active.board.tracks.selected, tracks);

    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F3);
    h.run();
    finish_card_check(&mut h);
    assert_eq!(listed(&h).0, 0);
    assert!(h.query_by_label(&format!("{MAX_LISTED} of {total}")).is_some());
    let last_row = format!("{prefix}finding:{}", MAX_LISTED - 1);
    assert_eq!(enabled(&mut h, &last_row), Some(true));
    click_handle(&mut h, "board_drc:collapse");
    click_handle(&mut h, "board_drc:collapse");
    assert_eq!(enabled(&mut h, &last_row), Some(true), "reopening preserves the scrolled page");
    assert_eq!(h.state().views.active.board.drc.focused(), Some(MAX_LISTED - 1));
    h.key_press(egui::Key::F3);
    h.run();
    finish_card_check(&mut h);
    assert_eq!(listed(&h).0, MAX_LISTED);
    assert_eq!(h.state().views.active.board.tracks.selected, tracks);

    click_handle(&mut h, &previous);
    finish_card_check(&mut h);
    assert_eq!(listed(&h), (0, total, Some(MAX_LISTED), first["violations"].clone()));
    assert_eq!(enabled(&mut h, &format!("{prefix}finding:0")), Some(true));

    h.get_by_label("Next page").focus();
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    finish_card_check(&mut h);
    assert_eq!(listed(&h).0, MAX_LISTED, "Enter on the focused Next page button pages");
    assert_eq!(state(&h), before, "paging and focusing edit nothing");

    // Exclude the missing-outline warning. Start over at the first match, then wrap
    // backwards and forwards across the filtered pages without using a page button.
    h.get_by_label("Finding filters").click();
    h.run();
    h.get_by_label("Error").click();
    h.run();
    h.get_by_label("Apply filters").click();
    h.run();
    finish_card_check(&mut h);
    let filtered = h.state().session.check_design(&json!({"board":board,"severities":["error"]})).unwrap();
    let matches = filtered["total"].as_u64().unwrap() as usize;
    assert!(matches > MAX_LISTED && matches < total);
    assert_eq!(listed(&h), (0, matches, Some(MAX_LISTED), filtered["violations"].clone()));
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F3);
    h.run();
    finish_card_check(&mut h);
    assert_eq!(listed(&h).0, MAX_LISTED);
    assert!(h.query_by_label(&format!("{matches} of {matches}")).is_some());
    h.key_press(egui::Key::F3);
    h.run();
    finish_card_check(&mut h);
    assert_eq!(listed(&h).0, 0);
    assert!(h.query_by_label(&format!("1 of {matches}")).is_some());

    let revision = h.state().session.revision();
    let ends = [Point { x_nm: 0, y_nm: 60_000_000 }, Point { x_nm: 5_000_000, y_nm: 60_000_000 }];
    h.state_mut().run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":ends,"expected_revision":revision}));
    h.run();
    assert_eq!(enabled(&mut h, &previous), None);
    assert_eq!(enabled(&mut h, &next), None);
    assert_eq!(enabled(&mut h, &format!("{prefix}finding:{MAX_LISTED}")), None);
    let edited = state(&h);
    h.state_mut().page_drc(Vec::new());
    assert_eq!(h.state().message.as_deref(), Some(crate::board_drc::OUT_OF_DATE));
    assert!(!h.state().views.active.board.drc.pending(), "a refused page queues no check");
    assert!(h.state().views.active.board.drc.report().is_none());
    assert_eq!(state(&h), edited);
}

/// A finding over two overlapping Board Outline drawings frames both and focuses its marker
/// whatever the selection filters say, but only an enabled Graphics filter puts the outlines in
/// the editable selection. With Graphics off, Delete removes nothing and the status bar names
/// the excluded filter, as a click on a filtered object does.
#[test]
fn named_drc_finding_honours_selection_filters_for_editing() {
    use pcbcraft_engine::schematic::Point;
    for graphics in [false, true] {
        let mut h = ready();
        h.state_mut().run("project.new", &json!({"create_board":true}));
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
        let ctx = h.ctx.clone();
        let view = h.state().views.active.id().0;
        h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":view,"workspace":"board"})).unwrap();
        h.state_mut().browser.open = false;
        h.run();
        let view = h.state().views.active.id().0;
        let outline = {
            let project = h.state().session.project().unwrap();
            let layers = project.boards().next().unwrap().layers();
            layers.into_iter().find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline).unwrap().id.to_string()
        };
        let square = |x: i64, y: i64| {
            let mm = 1_000_000;
            [(x, y), (x + 20, y), (x + 20, y + 20), (x, y + 20)].map(|(x, y)| Point { x_nm: x * mm, y_nm: y * mm })
        };
        let squares = [square(40, 30), square(50, 40)];
        for points in &squares {
            let revision = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::ADD_DRAWING, &json!({"layer":outline,"closed":true,"points":points,"expected_revision":revision}));
            assert_eq!(h.state().message, None);
        }
        let drawings: std::collections::BTreeSet<_> =
            h.state().session.project().unwrap().boards().next().unwrap().drawings().iter().map(|drawing| drawing.id).collect();
        assert_eq!(drawings.len(), 2);
        h.state_mut().views.active.filters.graphics = graphics;
        h.state_mut().views.active.camera.center_on(Point { x_nm: -500_000_000, y_nm: -500_000_000 });
        h.state_mut().run_drc();
        for _ in 0..1000 {
            h.step();
            if !h.state().views.active.board.drc.pending() {
                break;
            }
        }
        h.run();
        assert!(!h.state().views.active.board.drc.pending(), "checker did not complete");
        let board = h.state().views.active.board.target.unwrap();
        let report = h.state().session.check_design(&json!({"board":board.board})).unwrap();
        let mut ids: Vec<String> = drawings.iter().map(ToString::to_string).collect();
        ids.sort();
        let index = report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .position(|finding| {
                let mut items: Vec<String> = serde_json::from_value(finding["items"].clone()).unwrap_or_default();
                items.sort();
                finding["kind"] == "ambiguous_outline" && items == ids
            })
            .expect("an ambiguous outline finding naming both drawings");
        let corners = || squares.iter().flatten().copied();
        let shown = |h: &Harness<'_, PcbApp>, at: Point| {
            let camera = &h.state().views.active.camera;
            camera.shows(egui::Rect::from_pos(camera.screen(at, egui::Rect::ZERO)))
        };
        assert!(!corners().any(|at| shown(&h, at)), "the outlines start outside the view");

        let before = h.state().session.inspect();
        click_handle(&mut h, &format!("board_drc:{view}:finding:{index}"));
        assert!(corners().all(|at| shown(&h, at)), "both outlines are framed");
        let markers = h.state().views.active.board.drc.markers(Some(board), &h.state().session);
        assert_eq!(markers.iter().filter(|(_, focused)| *focused).count(), 1, "the finding stays highlighted");
        assert!(markers[index].1);
        let selected = h.state().views.active.board.drawing.selection();
        let hint = h.state().views.active.board.filter_hint.clone();
        if graphics {
            assert_eq!(selected, drawings);
            assert_eq!(hint, None);
        } else {
            assert!(selected.is_empty(), "{selected:?}");
            assert_eq!(hint.as_deref(), Some("Selection filters exclude graphics"));
        }
        assert_eq!(h.state().session.inspect(), before, "selecting a finding edits nothing");

        h.state_mut().delete_board_items();
        h.run();
        let left = h.state().session.project().unwrap().boards().next().unwrap().drawings().len();
        assert_eq!(left, if graphics { 0 } else { 2 }, "Delete removes only the editable selection");
    }
}

/// A symbol row's named Zoom to Selection action selects and frames the symbol for live
/// automation, as the context menu does for a person, without editing the project.
#[test]
fn named_browser_row_zooms_to_its_symbol() {
    let mut h = ready();
    h.state_mut().browser.open = true;
    h.run();
    let view = h.state().views.active.id().0;
    let project = h.state().session.project().unwrap();
    let sheet = project.sheet_target().id();
    let symbol = project.symbols()[0].id();
    let before = h.state().session.inspect();
    let child = format!("browser:{view}:symbol:{sheet}:{symbol}");
    let zoom = format!("{child}:menu:zoom_to_selection");
    click_handle(&mut h, &format!("browser:{view}:symbols:{sheet}:fold"));
    let fitted = h.state().views.active.camera.zoom();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":zoom})).is_err());
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":child},"button":"right"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    click_handle(&mut h, &zoom);
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbol.as_str()));
    assert!(h.state().views.active.camera.zoom() > fitted);
    assert_eq!(h.state().session.inspect(), before);
}

/// A selected straight track can be checked and located through named controls. Removing
/// derived pours at the same revision disables the old finding and yields unavailable evidence.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn named_reference_copper_check_locates_and_rejects_a_stale_fill() {
    use pcbcraft_engine::{
        ADD_TRACKS, REFILL_ZONES, UNFILL_ZONES,
        board::{reference_check::CHECK, zones::SET_ZONE},
        persistence::encode_documents,
    };
    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 850.));
    let inspected = h.state().session.inspect();
    let board = inspected["project"]["boards"][0]["id"].clone();
    let front = inspected["project"]["boards"][0]["zones"][0]["layer"].clone();
    let net = inspected["project"]["boards"][0]["zones"][0]["net"].clone();
    let setup = inspected["project"]["board"]["setup"].clone();
    let back = setup["stackup"]["strata"].as_array().unwrap().last().unwrap()["layer"].clone();
    let execute = |h: &mut Harness<'_, PcbApp>, id, mut params: Value| {
        if !matches!(id, REFILL_ZONES | UNFILL_ZONES) {
            params["expected_revision"] = json!(h.state().session.revision());
        }
        h.state_mut().session.execute(id, &params).unwrap()
    };
    // Shrink only the front zone; leave the back track clear of board edges and pads.
    let zone = inspected["project"]["boards"][0]["zones"][0]["id"].clone();
    let points = [[0, -4000000], [14000000, -4000000], [14000000, 6000000], [0, 6000000]].map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}));
    execute(&mut h, SET_ZONE, json!({"board":board,"zone":zone,"points":points}));
    execute(
        &mut h,
        ADD_TRACKS,
        json!({"board":board,"layer":back,"width_nm":250000,"points":[{"x_nm":-3000000,"y_nm":-2000000},{"x_nm":3000000,"y_nm":-2000000}]}),
    );
    execute(&mut h, REFILL_ZONES, json!({"board":board}));
    let track: uuid::Uuid = serde_json::from_value(h.state().session.inspect()["project"]["boards"][0]["tracks"][0]["id"].clone()).unwrap();
    let request = json!({"board":board,"track":track,"references":{"above":{"layer":front,"net":net}}});
    let report = execute(&mut h, CHECK, request.clone());
    assert!(report["reference_copper"].get("profile").is_none());
    let geometry = &report["reference_copper"]["references"][0]["geometry"];
    assert_eq!(geometry["state"], "uncovered", "{report}");
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().views.active.board.tracks.selected = [track].into();
    h.state_mut().views.active.board.set_layer(front.as_str().unwrap(), false, Some(false));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    click_handle(&mut h, "reference_copper:layer");
    click_handle(&mut h, &format!("reference_copper:layer:{}", front.as_str().unwrap()));
    click_handle(&mut h, "reference_copper:net");
    click_handle(&mut h, &format!("reference_copper:net:{}", net.as_str().unwrap()));
    click_handle(&mut h, "reference_copper:check");
    let locate = format!("reference_copper:locate:{}:0", front.as_str().unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err() {
        assert!(Instant::now() < deadline, "Reference result did not expose gap location");
        tick(&mut h);
        std::thread::yield_now();
    }
    click_handle(&mut h, &locate);
    let state = h.state();
    let target = state.views.active.board.target.unwrap();
    let selection = Some(crate::board_reference_check::Selection::Track { id: track, layer: serde_json::from_value(back).unwrap() });
    let region = state.views.active.board.reference_check.location(&state.session, target, selection).unwrap();
    assert_eq!(json!(region.layer), front);
    assert!(!state.views.active.board.hidden_layers.contains(front.as_str().unwrap()));
    assert!(region.bounds_nm[0] < region.bounds_nm[2]);
    let camera = &state.views.active.camera;
    assert!(camera.shows(crate::board_canvas::reference_range_rect(camera, egui::Rect::ZERO, region.bounds_nm)));
    assert_eq!(state.views.active.board.tracks.selected, [track].into());

    assert_eq!(json!(region.bounds_nm), geometry["findings"][0]["bounds_nm"]);
    assert_eq!(state.session.revision(), revision);
    assert_eq!(encode_documents(state.session.snapshot().unwrap()).unwrap(), before);
    execute(&mut h, UNFILL_ZONES, json!({"board":board}));
    let state = h.state();
    assert!(state.views.active.board.reference_check.location(&state.session, target, selection).is_none());
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    let unfilled = execute(&mut h, CHECK, request.clone());
    assert_eq!(unfilled["reference_copper"]["references"][0]["status"], "unavailable");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // Repair the authored zone, not the requirement or the track. The next named click
    // reuses the visible layer/net selection instead of asking for input again.
    let repaired =
        [[-6000000, -4000000], [14000000, -4000000], [14000000, 6000000], [-6000000, 6000000]].map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}));
    execute(&mut h, SET_ZONE, json!({"board":board,"zone":zone,"points":repaired}));
    execute(&mut h, REFILL_ZONES, json!({"board":board}));
    h.run();
    let result = execute(&mut h, CHECK, request);
    assert_eq!(result["reference_copper"]["references"][0]["geometry"]["state"], "covered", "{result}");
    click_handle(&mut h, "reference_copper:check");
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.state().views.active.board.reference_check.pending() {
        assert!(Instant::now() < deadline, "Reference repair check did not finish");
        tick(&mut h);
        std::thread::yield_now();
    }
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    h.get_by_label("Manual comparison — no schematic rule checked.");
    h.get_by_label("Zone fill only. Finished openings and return connections are not checked.");
    h.get_by_label("Retained zone fill spans the whole projection.");
    let group = &result["reference_copper"]["references"][0]["geometry"]["matching"][0];
    let id = group["component"]["copper"].as_u64().unwrap_or_else(|| panic!("expected a copper group: {group}"));
    let section = format!("reference_copper:matching:{}", front.as_str().unwrap());
    let witness = format!("{section}:copper:{id}");
    click_handle(&mut h, &section);
    let deadline = Instant::now() + Duration::from_secs(5);
    while command(&mut h, "ui.at", json!({"window":0,"handle":witness})).is_err() {
        assert!(Instant::now() < deadline, "Matching witness did not appear");
        // The unfolded group can open below the card's visible body; scroll it into view.
        let _ = command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":section},"delta_x":0,"delta_y":-60}));
        tick(&mut h);
    }
    h.get_by_label("Copper groups include modeled pad, track, via or arc copper.");
    assert!(h.query_by_label("Zone-only groups have no modeled pad, track, via or arc copper.").is_none());
    h.get_by_label("Finished connectivity is not verified.");
    h.get_by_role_and_label(egui::accesskit::Role::Button, &format!("Show copper group {id} overlap"));
    click_handle(&mut h, &witness);
    let state = h.state();
    let marker = state.views.active.board.reference_check.location(&state.session, target, selection).unwrap();
    assert_eq!(marker.marker, crate::board_reference_check::Marker::MaterialWitness);
    assert_eq!(json!(marker.bounds_nm), group["bounds_nm"]);
    assert_eq!(json!(marker.zone), group["zone"]);
    let board_view = state.session.project().unwrap().board_view(target).unwrap();
    assert_eq!(marker.frame_bounds_nm(board_view), marker.bounds_nm);
    assert_eq!(state.views.active.board.tracks.selected, [track].into());
    let before_unfill = encode_documents(state.session.snapshot().unwrap()).unwrap();
    execute(&mut h, UNFILL_ZONES, json!({"board":board}));
    let state = h.state();
    assert!(state.views.active.board.reference_check.location(&state.session, target, selection).is_none());
    assert_eq!(encode_documents(state.session.snapshot().unwrap()).unwrap(), before_unfill);
}

/// Folding a Browser group only changes visibility, while its named child uses normal selection.
#[test]
fn named_browser_rows_follow_folding_and_select_the_same_symbol() {
    use pcbcraft_chrome::workspace::PanelStyle;
    for (width, panel_style) in [(1600., PanelStyle::Floating), (960., PanelStyle::Compact)] {
        for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
            let mut h = ready();
            h.set_size(egui::vec2(width, 950.));
            h.state_mut().preferences.theme = theme;
            h.state_mut().preferences.panel_style = panel_style;
            h.state_mut().browser.open = true;
            h.run();
            let view = h.state().views.active.id().0;
            let project = h.state().session.project().unwrap();
            let sheet = project.sheet_target().id();
            let symbol = project.symbols()[0].id();
            let before = h.state().session.inspect();
            let collapse = format!("browser:{view}:collapse");
            let fold = format!("browser:{view}:symbols:{sheet}:fold");
            let child = format!("browser:{view}:symbol:{sheet}:{symbol}");

            click_handle(&mut h, &collapse);
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":fold})).is_err());
            click_handle(&mut h, &collapse);
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":child})).is_err());
            click_handle(&mut h, &fold);
            click_handle(&mut h, &child);
            assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbol.as_str()));
            click_handle(&mut h, &fold);
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":child})).is_err());
            assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(symbol.as_str()));
            assert_eq!(h.state().session.inspect(), before);
        }
    }
}

/// A context target belongs to the row that opened it, including its nested choices.
#[test]
fn named_browser_context_actions_follow_the_sheet_that_opened_them() {
    use pcbcraft_chrome::workspace::PanelStyle;
    use pcbcraft_engine::sheets::{CREATE_SHEET, page::Paper};

    let open_menu = |h: &mut Harness<'_, PcbApp>, handle: &str| {
        command(h, "ui.click", json!({"window":0,"target":{"handle":handle},"button":"right"})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        h.run();
    };

    for (width, style, theme) in [(1600., PanelStyle::Floating, crate::ThemeChoice::Dark), (760., PanelStyle::Compact, crate::ThemeChoice::Light)] {
        let mut h = ready();
        h.set_size(egui::vec2(width, 950.));
        h.state_mut().preferences.theme = theme;
        h.state_mut().preferences.panel_style = style;
        h.state_mut().browser.open = true;
        h.run();
        let view = h.state().views.active.id().0;
        let root = h.state().session.project().unwrap().sheet_target();
        let main = format!("browser:{view}:sheet:{}", root.id());
        let main_rename = format!("{main}:menu:rename_sheet");
        let main_delete = format!("{main}:menu:delete_sheet");

        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":main_rename})).is_err());
        open_menu(&mut h, &main);
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":main_rename})).is_ok());
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":main_delete})).unwrap_err().contains("disabled"));
        command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        let revision = h.state().session.revision();
        h.state_mut().session.apply(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision})).unwrap();
        h.run();

        let project = h.state().session.project().unwrap();
        let power = project.sheets().find(|sheet| sheet.name == "Power").unwrap().target;
        let main_name = project.sheet_name().to_owned();
        let power_handle = format!("browser:{view}:sheet:{}", power.id());
        let power_menu = format!("{power_handle}:menu");
        open_menu(&mut h, &power_handle);
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":main_rename})).is_err());
        let paper = format!("{power_menu}:paper");
        let size = format!("{paper}:a3");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":size})).is_err());
        click_handle(&mut h, &paper);
        click_handle(&mut h, &size);
        let project = h.state().session.project().unwrap();
        assert_eq!(project.for_sheet(power).unwrap().page().unwrap().paper(), Paper::A3);
        assert_eq!(project.for_sheet(root).unwrap().page().unwrap().paper(), Paper::A4);

        let revision = h.state().session.revision();
        open_menu(&mut h, &power_handle);
        click_handle(&mut h, &format!("{power_menu}:rename_sheet"));
        assert!(matches!(h.state().dialog, crate::Dialog::Sheet(_)));
        command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        command(&mut h, "ui.text", json!({"window":0,"text":"Supply"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        click_handle(&mut h, "button:OK");
        let project = h.state().session.project().unwrap();
        assert_eq!(project.for_sheet(power).unwrap().sheet_name(), "Supply");
        assert_eq!(project.for_sheet(root).unwrap().sheet_name(), main_name);
        assert_eq!(h.state().session.revision(), revision + 1);
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":power_handle})).is_ok());
    }
}

/// Canvas menu aliases follow the real popup and dispatch ordinary editor actions.
#[test]
fn named_canvas_menus_reach_symbol_and_router_actions() {
    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (760., crate::ThemeChoice::Light)] {
        let mut h = ready();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        h.run();
        let view = h.state().views.active.id().0;
        let symbol = h.state().session.project().unwrap().symbols()[0].id();
        let rotate = format!("canvas_menu:{view}:schematic:symbol:{symbol}:Rotate");
        let revision = h.state().session.revision();
        let at = project(&mut h, view, 0, 0).unwrap();
        command(&mut h, "ui.click", json!({"window":0,"button":"right","target":{"x":at["x"],"y":at["y"]}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        click_handle(&mut h, &rotate);
        assert_eq!(h.state().session.revision(), revision + 1);
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":rotate})).is_err());

        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        h.state_mut().automation.observing = true;
        h.run();
        click_handle(&mut h, "tab:Layout");
        let view = h.state().views.active.id().0;
        command(&mut h, "ui.click", json!({"window":0,"button":"right","target":{"handle":format!("canvas:{view}")}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("canvas_menu:{view}:board:Select all")})).is_ok());
        command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        click_handle(&mut h, "toolbar:Route:Track");
        let revision = h.state().session.revision();
        command(&mut h, "ui.click", json!({"window":0,"button":"right","target":{"handle":format!("canvas:{view}")}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        let finish_track = format!("canvas_menu:{view}:route:Finish track");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":finish_track})).unwrap_err().contains("disabled"));
        let next_section_menu = format!("canvas_menu:{view}:route:Place next section");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":next_section_menu})).unwrap_err().contains("disabled"));
        let next_section_button = format!("route:{view}:place_next_section");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":next_section_button})).is_err());
        click_handle(&mut h, &format!("canvas_menu:{view}:route:Cancel"));
        assert!(!h.state().views.active.board.tracks.tool);
        assert_eq!(h.state().session.revision(), revision);
    }
}

/// The named Board toolbar and its menu run the same derived fill without a project edit.
#[test]
fn named_board_actions_refill_zones() {
    use pcbcraft_engine::persistence::encode_documents;
    for (width, from_menu) in [(1600., false), (900., true)] {
        for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
            let mut h = crate::tests::fill_harness();
            h.set_size(egui::vec2(width, 850.));
            h.state_mut().preferences.theme = theme;
            let ctx = h.ctx.clone();
            h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
            h.state_mut().automation.observing = true;
            h.run();
            let project = h.state().session.project().unwrap();
            let target = project.board_target().unwrap();
            let (generation, _) = project.board_view(target).unwrap().completed_zone_fill().unwrap();
            let revision = h.state().session.revision();
            let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

            click_handle(&mut h, "tab:Layout");
            if from_menu {
                click_handle(&mut h, "toolbar:Route:menu");
                assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"toolbar:Route:menu:Tune length"})).is_ok());
                command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
                assert_eq!(finish(&mut h)["state"], "completed");
                h.run();
                click_handle(&mut h, "toolbar:Board:menu");
                click_handle(&mut h, "toolbar:Board:menu:Pour copper");
            } else {
                click_handle(&mut h, "toolbar:Board:Pour copper");
            }

            // The input job retires before the background fill is necessarily published.
            let deadline = Instant::now() + Duration::from_secs(5);
            let fill = loop {
                let project = h.state().session.project().unwrap();
                if let Some((_, fill)) = project.board_view(target).unwrap().completed_zone_fill().filter(|(current, _)| *current != generation) {
                    break fill;
                }
                assert!(Instant::now() < deadline, "Pour copper did not publish a new fill generation");
                tick(&mut h);
                std::thread::sleep(Duration::from_millis(2));
            };
            assert!(fill.zones.iter().any(|zone| zone.islands.iter().any(|island| !island.mesh.triangles.is_empty())));
            assert_eq!(h.state().session.revision(), revision);
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        }
    }
}

/// The same page and draft actions work through the rail and compact Board Setup chooser.
#[test]
fn named_board_setup_pages_stage_and_apply_copper_layers() {
    for (width, compact) in [(1600., false), (700., true)] {
        for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
            let mut h = ready_board();
            h.set_size(egui::vec2(width, 850.));
            h.state_mut().preferences.theme = theme;
            h.run();
            let view = h.state().views.active.id().0;
            let setup = format!("board_layers:{view}:setup");
            let before = h.state().session.inspect();
            click_handle(&mut h, &setup);
            if compact {
                assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:page:stackup"})).is_err());
                click_handle(&mut h, "board_setup:page");
            }
            click_handle(&mut h, "board_setup:page:stackup");
            click_handle(&mut h, "button:Cancel");
            assert_eq!(h.state().session.inspect(), before);

            let revision = h.state().session.revision();
            click_handle(&mut h, &setup);
            let layers = command(&mut h, "ui.handles", json!({"window":0,"prefix":"board_setup:layer:"})).unwrap();
            let required = layers["handles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|target| target["enabled"] == false && target["name"].as_str().is_some_and(|name| name.ends_with(":use")))
                .expect("required layer toggle should be discoverable");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":required["name"]})).unwrap_err().contains("disabled"));
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:copper_count:4"})).is_err());
            click_handle(&mut h, "board_setup:copper_count");
            click_handle(&mut h, "board_setup:copper_count:4");
            assert_eq!(h.state().session.revision(), revision);
            click_handle(&mut h, "button:Apply board setup");
            assert_eq!(h.state().session.revision(), revision + 1);
            let setup = h.state().session.project().unwrap().board_setup().unwrap();
            assert_eq!(setup.stackup().strata.len().div_ceil(2), 4);
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:copper_count"})).is_err());
        }
    }
}

/// Replace a named text field through ordinary input, preserving the form's validation.
fn replace_named_text(h: &mut Harness<'_, PcbApp>, handle: &str, text: &str) {
    click_handle(h, handle);
    command(h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
    assert_eq!(finish(h)["state"], "completed");
    command(h, "ui.text", json!({"window":0,"text":text})).unwrap();
    assert_eq!(finish(h)["state"], "completed");
    h.run();
}

/// Technical layer and material controls stage changes together for one Board Setup transaction.
#[test]
fn named_board_setup_stages_layers_and_materials_until_apply() {
    use pcbcraft_engine::{
        INITIALIZE_BOARD_SETUP,
        board::setup::{LayerPurpose, Side},
        persistence::encode_documents,
    };

    for (width, compact, theme) in [(1600., false, crate::ThemeChoice::Dark), (700., true, crate::ThemeChoice::Light)] {
        let mut h = ready_board();
        h.set_size(egui::vec2(width, 1050.));
        h.state_mut().preferences.theme = theme;
        let session = &mut h.state_mut().session;
        session
            .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
            .unwrap();
        let revision = session.revision();
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let view = h.state().views.active.id().0;
        h.run();

        click_handle(&mut h, &format!("board_layers:{view}:setup"));
        let layer_name = "board_setup:new_layer:name";
        if command(&mut h, "ui.at", json!({"window":0,"handle":layer_name})).is_err() {
            command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":"board_setup:copper_count"},"delta_x":0,"delta_y":-640})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            h.run();
        }
        replace_named_text(&mut h, layer_name, "Assembly notes");
        click_handle(&mut h, "board_setup:new_layer:purpose");
        click_handle(&mut h, "board_setup:new_layer:purpose:mechanical");
        click_handle(&mut h, "board_setup:new_layer:side");
        click_handle(&mut h, "board_setup:new_layer:side:back");
        click_handle(&mut h, "board_setup:new_layer:add");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

        let open_page = |h: &mut Harness<'_, PcbApp>, key: &str| {
            if compact {
                click_handle(h, "board_setup:page");
            }
            click_handle(h, &format!("board_setup:page:{key}"));
        };
        open_page(&mut h, "profiles");
        replace_named_text(&mut h, "board_setup:profiles:name", "Assembly stackup");
        for action in ["import", "export"] {
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("board_setup:profiles:{action}")})).is_ok());
        }

        open_page(&mut h, "materials");
        click_handle(&mut h, "board_setup:materials:add");
        let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":"board_setup:materials:edit:"})).unwrap();
        let name = targets["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).find(|name| name.ends_with(":name")).unwrap();
        let scope = name.strip_suffix(":name").unwrap();
        let tg = format!("{scope}:tg");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":tg})).is_err());
        click_handle(&mut h, &format!("{scope}:technical"));
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":tg})).is_ok());
        click_handle(&mut h, &format!("{scope}:technical"));
        replace_named_text(&mut h, name, "Test laminate");
        click_handle(&mut h, "button:Save material to draft");
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click_handle(&mut h, "button:Apply board setup");

        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        assert!(
            setup
                .layers()
                .iter()
                .any(|layer| layer.name == "Assembly notes" && layer.purpose == LayerPurpose::Mechanical && layer.side == Some(Side::Back))
        );
        assert!(setup.materials().iter().any(|material| material.name == "Test laminate"));
        assert_eq!(h.state().session.revision(), revision + 1);
        h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// IPC-2581 stackup controls on Profiles publish stable live targets and obey disabled/discard state.
#[test]
fn named_board_setup_ipc2581_controls_publish_live_targets() {
    use pcbcraft_engine::{
        EXPORT_STACKUP_IPC2581, INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, board::materials::Material, persistence::encode_documents,
    };

    for (width, compact, theme) in [(1600., false, crate::ThemeChoice::Dark), (700., true, crate::ThemeChoice::Light)] {
        let mut h = ready_board();
        h.set_size(egui::vec2(width, 1050.));
        h.state_mut().preferences.theme = theme;
        {
            let session = &mut h.state_mut().session;
            session
                .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
                .unwrap();
            let mut setup = json!(session.project().unwrap().board_setup().unwrap());
            let material = Material::new("Synthetic laminate".into()).unwrap();
            let reference = material.reference();
            setup["materials"] = json!([material]);
            for (index, stratum) in setup["stackup"]["strata"].as_array_mut().unwrap().iter_mut().enumerate() {
                if index.is_multiple_of(2) {
                    stratum["thickness_nm"] = json!(35_001);
                    stratum["thickness_tolerance_nm"] = json!(100);
                    stratum["role"] = json!("signal");
                    stratum["base_copper"] = json!({"weight_milli_oz":1001});
                } else {
                    stratum["thickness_nm"] = json!(200_003);
                    stratum["thickness_tolerance_nm"] = json!(1001);
                    stratum["construction"] = json!({"kind":"core","material":reference});
                }
            }
            setup["stackup"]["finished_thickness_nm"] = json!(270_005);
            setup["stackup"]["finished_thickness_tolerance_nm"] = json!(100_001);
            let rev = session.revision();
            session.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":rev})).unwrap();
        }
        let xml = {
            let session = &mut h.state_mut().session;
            let exported =
                session.execute(EXPORT_STACKUP_IPC2581, &json!({"timestamp":"2026-01-01T00:00:00Z","expected_revision":session.revision()})).unwrap();
            exported["ipc2581"]["xml"].as_str().unwrap().to_owned()
        };
        let revision = h.state().session.revision();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let view = h.state().views.active.id().0;
        h.run();

        click_handle(&mut h, &format!("board_layers:{view}:setup"));
        if compact {
            click_handle(&mut h, "board_setup:page");
        }
        click_handle(&mut h, "board_setup:page:profiles");

        let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"board_setup:profiles:ipc2581:"})).unwrap();
        let names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
        for expected in ["name", "import", "export"] {
            let handle = format!("board_setup:profiles:ipc2581:{expected}");
            assert!(names.contains(&handle.as_str()), "{handles}");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":handle})).is_ok());
        }
        assert!(!names.contains(&"board_setup:profiles:ipc2581:discard"), "{handles}");

        replace_named_text(&mut h, "board_setup:profiles:ipc2581:name", "stackup");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

        h.state_mut().deliver_ipc2581_import_for_test(xml);
        h.run();
        assert!(h.state().session.board_setup_preview().is_some());
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:profiles:ipc2581:export"})).unwrap_err().contains("disabled"));

        let discard = "board_setup:profiles:ipc2581:discard";
        if command(&mut h, "ui.at", json!({"window":0,"handle":discard})).is_err() {
            command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":"board_setup:profiles:ipc2581:name"},"delta_x":0,"delta_y":-640}))
                .unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            h.run();
        }
        click_handle(&mut h, discard);
        assert!(h.state().session.board_setup_preview().is_none());
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":discard})).is_err());
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:profiles:ipc2581:export"})).is_ok());
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
        click_handle(&mut h, "button:Cancel");
    }
}

/// Scroll the Board Setup page by its lowest visible stackup control until `handle` is published.
fn reveal_stackup_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    for _ in 0..20 {
        if command(h, "ui.at", json!({"window":0,"handle":handle})).is_ok() {
            return;
        }
        let visible = command(h, "ui.handles", json!({"window":0,"prefix":"board_setup:stackup:"})).unwrap();
        let lowest = visible["handles"]
            .as_array()
            .unwrap()
            .iter()
            .max_by(|a, b| a["y"].as_f64().unwrap().total_cmp(&b["y"].as_f64().unwrap()))
            .expect("a visible stackup control")["name"]
            .clone();
        command(h, "ui.scroll", json!({"window":0,"target":{"handle":lowest},"delta_x":0,"delta_y":-300})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        h.run();
    }
    panic!("{handle} was not published");
}

/// Solder mask fields stage both sides through named input, refuse a Dk of 1 before publication,
/// apply as one Undo step and clear back to the original bytes.
#[test]
fn named_solder_mask_fields_apply_and_undo_one_setup_edit() {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, board::setup::Side, persistence::encode_documents};

    let mut h = ready_board();
    h.set_size(egui::vec2(1600., 1050.));
    let view = h.state().views.active.id().0;
    let session = &mut h.state_mut().session;
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    h.run();
    click_handle(&mut h, &format!("board_layers:{view}:setup"));
    click_handle(&mut h, "board_setup:page:stackup");
    let scope = "board_setup:stackup:solder_mask";
    for (field, text) in [("front:thickness", "0.02 mm"), ("front:dk", "1"), ("front:df", "0.02"), ("back:thickness", "0.015 mm"), ("back:dk", "3.5")]
    {
        let handle = format!("{scope}:{field}");
        reveal_stackup_handle(&mut h, &handle);
        replace_named_text(&mut h, &handle, text);
    }
    click_handle(&mut h, "button:Apply board setup");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    reveal_stackup_handle(&mut h, &format!("{scope}:front:dk"));
    replace_named_text(&mut h, &format!("{scope}:front:dk"), "3.8");
    click_handle(&mut h, "button:Apply board setup");
    assert_eq!(h.state().session.revision(), revision + 1);
    let setup = h.state().session.project().unwrap().board_setup().unwrap();
    let front = setup.solder_mask(Side::Front).unwrap();
    assert_eq!((front.thickness_nm, front.dk_millionths, front.df_millionths), (20_000, 3_800_000, Some(20_000)));
    let back = setup.solder_mask(Side::Back).unwrap();
    assert_eq!((back.thickness_nm, back.dk_millionths, back.df_millionths), (15_000, 3_500_000, None));
    assert_eq!(h.state().session.inspect()["project"]["board"]["setup"]["stackup"]["front_solder_mask"]["dk_millionths"], json!(3_800_000));
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Named board defaults respect the built-in lock and reject invalid input before publication.
#[test]
fn named_board_defaults_use_their_existing_validation() {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, persistence::encode_documents};

    let mut h = ready_board();
    let view = h.state().views.active.id().0;
    let session = &mut h.state_mut().session;
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    let board = session.project().unwrap().board_target().unwrap();
    let revision = session.revision();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    h.run();
    click_handle(&mut h, &format!("board_layers:{view}:setup"));
    click_handle(&mut h, "board_setup:page:board_defaults");
    let scope = format!("board_rules:{view}:{}", board.board);
    let clearance = format!("{scope}:clearance_nm");
    let apply = "button:Apply board defaults";
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":clearance})).unwrap_err().contains("disabled"));
    click_handle(&mut h, &format!("{scope}:builtin"));
    replace_named_text(&mut h, &clearance, "bad");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":apply})).unwrap_err().contains("disabled"));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    replace_named_text(&mut h, &clearance, "0.35 mm");
    click_handle(&mut h, apply);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().board_view(board).unwrap().effective_rules().values.clearance_nm, 350_000);
    click_handle(&mut h, "button:Cancel");
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The optional drill-spacing fields publish named handles, apply through the shared command,
/// and an emptied field leaves its rule unchecked again.
#[test]
fn named_board_defaults_edit_optional_hole_rules() {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, persistence::encode_documents};

    let mut h = ready_board();
    let view = h.state().views.active.id().0;
    let session = &mut h.state_mut().session;
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    let board = session.project().unwrap().board_target().unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    h.run();
    click_handle(&mut h, &format!("board_layers:{view}:setup"));
    click_handle(&mut h, "board_setup:page:board_defaults");
    let scope = format!("board_rules:{view}:{}", board.board);
    let builtin = format!("{scope}:builtin");
    // Enable board values, then scroll the drill-spacing rows into view with named input.
    let scroll = |h: &mut Harness<'_, PcbApp>, over: &str, delta_y: i64| {
        command(h, "ui.scroll", json!({"window":0,"target":{"handle":over},"delta_x":0,"delta_y":delta_y})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        h.run();
    };
    click_handle(&mut h, &builtin);
    scroll(&mut h, &builtin, -2000);
    let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{scope}:hole_")})).unwrap();
    let names: Vec<_> = targets["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
    assert!(
        names.contains(&format!("{scope}:hole_to_hole_nm").as_str()) && names.contains(&format!("{scope}:hole_to_copper_nm").as_str()),
        "{names:?}"
    );
    let (hole, copper) = (format!("{scope}:hole_to_hole_nm"), format!("{scope}:hole_to_copper_nm"));
    replace_named_text(&mut h, &hole, "0.25 mm");
    replace_named_text(&mut h, &copper, "0.2 mm");
    click_handle(&mut h, "button:Apply board defaults");
    let rules = h.state().session.project().unwrap().board_view(board).unwrap().effective_rules().hole_spacing;
    assert_eq!((rules.hole_to_hole_nm, rules.hole_to_copper_nm), (Some(250_000), Some(200_000)));

    click_handle(&mut h, &copper);
    for (key, modifiers) in [("A", json!({"command":true})), ("Backspace", json!({}))] {
        command(&mut h, "ui.key", json!({"window":0,"key":key,"modifiers":modifiers})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
    }
    h.run();
    click_handle(&mut h, "button:Apply board defaults");
    let rules = h.state().session.project().unwrap().board_view(board).unwrap().effective_rules().hole_spacing;
    assert_eq!((rules.hole_to_hole_nm, rules.hole_to_copper_nm), (Some(250_000), None));
    click_handle(&mut h, "button:Cancel");
    for _ in 0..2 {
        h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    }
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The optional solder mask sliver field publishes a named handle beside the drill-spacing
/// rows, applies through the shared command, and an emptied field leaves it unchecked (#1217).
#[test]
fn named_board_defaults_edit_mask_sliver_rule() {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, persistence::encode_documents};

    let mut h = ready_board();
    let view = h.state().views.active.id().0;
    let session = &mut h.state_mut().session;
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    let board = session.project().unwrap().board_target().unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    h.run();
    click_handle(&mut h, &format!("board_layers:{view}:setup"));
    click_handle(&mut h, "board_setup:page:board_defaults");
    let scope = format!("board_rules:{view}:{}", board.board);
    let builtin = format!("{scope}:builtin");
    click_handle(&mut h, &builtin);
    command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":builtin},"delta_x":0,"delta_y":-2000})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    let sliver = format!("{scope}:min_mask_sliver_nm");
    let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":sliver})).unwrap();
    assert!(targets["handles"].as_array().unwrap().iter().any(|row| row["name"] == sliver.as_str()), "{targets}");
    replace_named_text(&mut h, &sliver, "0.1 mm");
    click_handle(&mut h, "button:Apply board defaults");
    let mask = || h.state().session.project().unwrap().board_view(board).unwrap().effective_rules().solder_mask.min_mask_sliver_nm;
    assert_eq!(mask(), Some(100_000));

    click_handle(&mut h, &sliver);
    for (key, modifiers) in [("A", json!({"command":true})), ("Backspace", json!({}))] {
        command(&mut h, "ui.key", json!({"window":0,"key":key,"modifiers":modifiers})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
    }
    h.run();
    click_handle(&mut h, "button:Apply board defaults");
    assert_eq!(h.state().session.project().unwrap().board_view(board).unwrap().effective_rules().solder_mask.min_mask_sliver_nm, None);
    click_handle(&mut h, "button:Cancel");
    for _ in 0..2 {
        h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    }
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A parallel run limit is added, edited, applied and removed through named controls, and an
/// unreadable gap stops Apply (#1372).
#[test]
fn named_board_defaults_edit_parallel_run_limits() {
    use pcbcraft_engine::INITIALIZE_BOARD_SETUP;

    let mut h = ready_board();
    let view = h.state().views.active.id().0;
    let session = &mut h.state_mut().session;
    session
        .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
        .unwrap();
    let board = session.project().unwrap().board_target().unwrap();
    h.run();
    click_handle(&mut h, &format!("board_layers:{view}:setup"));
    click_handle(&mut h, "board_setup:page:board_defaults");
    let scope = format!("board_rules:{view}:{}", board.board);
    let builtin = format!("{scope}:builtin");
    click_handle(&mut h, &builtin);
    command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":builtin},"delta_x":0,"delta_y":-4000})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    click_handle(&mut h, &format!("{scope}:parallel_runs:add"));
    h.run();
    let limit = format!("{scope}:parallel_runs:0");
    click_handle(&mut h, &format!("{limit}:layers"));
    click_handle(&mut h, &format!("{limit}:layers:neighboring"));
    replace_named_text(&mut h, &format!("{limit}:gap"), "wide");
    let apply = |h: &mut Harness<'_, PcbApp>| command(h, "ui.at", json!({"window":0,"handle":"button:Apply board defaults"}));
    assert!(apply(&mut h).unwrap_err().contains("disabled"));
    replace_named_text(&mut h, &format!("{limit}:gap"), "0.4 mm");
    replace_named_text(&mut h, &format!("{limit}:length"), "15 mm");
    click_handle(&mut h, "button:Apply board defaults");
    let saved = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().board_view(board).unwrap().effective_rules().parallel_runs;
    assert_eq!(json!(saved(&h)), json!([{"classes":[null,null],"layers":"neighboring","gap_nm":400_000,"length_nm":15_000_000}]));
    click_handle(&mut h, &format!("{limit}:remove"));
    click_handle(&mut h, "button:Apply board defaults");
    assert!(saved(&h).is_empty());

    // A class made in the same window can be named at once, and the unsaved limit stays.
    click_handle(&mut h, &format!("{scope}:parallel_runs:add"));
    h.run();
    replace_named_text(&mut h, &format!("{limit}:length"), "7 mm");
    click_handle(&mut h, "board_setup:page:net_classes");
    click_handle(&mut h, &format!("net_classes:{view}:class:new"));
    replace_named_text(&mut h, &format!("net_classes:{view}:definition:new:name"), "Clocks");
    click_handle(&mut h, "button:Save class");
    let class = h.state().session.project().unwrap().net_classes().definitions[0].id;
    click_handle(&mut h, "board_setup:page:board_defaults");
    click_handle(&mut h, &format!("{limit}:class:0"));
    click_handle(&mut h, &format!("{limit}:class:0:{class}"));
    click_handle(&mut h, "button:Apply board defaults");
    assert_eq!((saved(&h)[0].classes, saved(&h)[0].length_nm), ([Some(class), None], 7_000_000));
}

/// Rule page handles distinguish editable class fields, assignment targets and voltage owners.
#[test]
fn named_net_classes_create_and_assign_a_class() {
    for (width, compact) in [(1600., false), (700., true)] {
        let mut h = ready_board();
        h.set_size(egui::vec2(width, 950.));
        let revision = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::net_labels::ADD, &json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0,"expected_revision":revision}));
        assert!(h.state().message.is_none());
        h.run();
        let revision = h.state().session.revision();
        let view = h.state().views.active.id().0;
        let scope = format!("net_classes:{view}");
        click_handle(&mut h, &format!("board_layers:{view}:setup"));
        if compact {
            click_handle(&mut h, "board_setup:page");
        }
        click_handle(&mut h, "board_setup:page:net_classes");
        click_handle(&mut h, &format!("{scope}:class:new"));
        let draft = format!("{scope}:definition:new");
        let value = format!("{draft}:clearance_nm:value");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":value})).unwrap_err().contains("disabled"));
        replace_named_text(&mut h, &format!("{draft}:name"), "Ground");
        click_handle(&mut h, &format!("{draft}:clearance_nm:enabled"));
        replace_named_text(&mut h, &value, "0.35 mm");
        click_handle(&mut h, "button:Save class");
        let class = &h.state().session.project().unwrap().net_classes().definitions[0];
        assert_eq!(class.name, "Ground");
        let id = class.id;
        assert_eq!(h.state().session.revision(), revision + 1);

        click_handle(&mut h, &format!("{scope}:page:net"));
        replace_named_text(&mut h, &format!("{scope}:net:search"), "GND");
        click_handle(&mut h, &format!("{scope}:net"));
        let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{scope}:net:")})).unwrap();
        let net = targets["handles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["name"].as_str())
            .find(|name| !name.ends_with(":search") && !name.ends_with(":revert"))
            .unwrap();
        let key = net.strip_prefix(&format!("{scope}:net:")).unwrap();
        click_handle(&mut h, net);
        click_handle(&mut h, &format!("{scope}:assignment:{key}:{id}"));
        click_handle(&mut h, "button:Assign classes");
        assert_eq!(h.state().session.revision(), revision + 2);

        click_handle(&mut h, &format!("{scope}:page:voltage"));
        click_handle(&mut h, &format!("{scope}:voltage:owner"));
        let owners = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{scope}:voltage:owner:")})).unwrap();
        let owner =
            owners["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).find(|name| name.contains(&id.to_string())).unwrap();
        let owner_key = owner.strip_prefix(&format!("{scope}:voltage:owner:")).unwrap();
        click_handle(&mut h, owner);
        assert!(
            command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:voltage:requirement:{owner_key}:value")}))
                .unwrap_err()
                .contains("disabled")
        );
        click_handle(&mut h, "button:Cancel");
    }
}

/// A stackup field is tied to its stratum and stays in the draft until validation succeeds.
#[test]
fn named_stackup_fields_validate_before_applying() {
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, board::setup::Stratum, persistence::encode_documents};

    for (width, compact, theme) in [(1600., false, crate::ThemeChoice::Dark), (700., true, crate::ThemeChoice::Light)] {
        let mut h = ready_board();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        let session = &mut h.state_mut().session;
        session
            .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
            .unwrap();
        let setup = session.project().unwrap().board_setup().unwrap();
        let Stratum::Copper { layer, .. } = setup.stackup().strata[0] else { panic!("expected top copper") };
        let Stratum::Dielectric { id, .. } = setup.stackup().strata[1] else { panic!("expected dielectric") };
        let revision = session.revision();
        let before = encode_documents(session.snapshot().unwrap()).unwrap();
        let view = h.state().views.active.id().0;
        h.run();

        click_handle(&mut h, &format!("board_layers:{view}:setup"));
        if compact {
            click_handle(&mut h, "board_setup:page");
        }
        click_handle(&mut h, "board_setup:page:stackup");
        let copper = format!("board_setup:stackup:copper:{layer}");
        let dielectric = format!("board_setup:stackup:dielectric:{id}");
        click_handle(&mut h, &format!("{dielectric}:select"));
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{copper}:role")})).is_err());

        let thickness = format!("{copper}:thickness");
        for text in ["bad", "0.07 mm"] {
            click_handle(&mut h, &thickness);
            command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            command(&mut h, "ui.text", json!({"window":0,"text":text})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            assert_eq!(h.state().session.revision(), revision);
            click_handle(&mut h, "button:Apply board setup");
            if text == "bad" {
                assert!(matches!(h.state().dialog, crate::Dialog::BoardSetup(_)));
                assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
            }
        }
        assert!(matches!(h.state().dialog, crate::Dialog::None));
        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        assert_eq!(setup.stackup().strata[0].thickness_nm(), Some(70_000));
        assert_eq!(h.state().session.revision(), revision + 1);
        h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Metal-base construction and stratum detail controls work through named live automation handles.
#[test]
fn named_metal_base_board_setup_switches_edits_and_undoes() {
    use pcbcraft_engine::{
        INITIALIZE_BOARD_SETUP,
        board::setup::{BaseMetal, Stratum},
        persistence::encode_documents,
    };

    for (width, compact, theme) in [(1600., false, crate::ThemeChoice::Dark), (700., true, crate::ThemeChoice::Light)] {
        let mut h = ready();
        h.set_size(egui::vec2(width, 1050.));
        h.state_mut().preferences.theme = theme;
        h.state_mut().run("project.new", &json!({"create_board":true}));
        let revision = h.state().session.revision();
        h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":revision}));
        let ctx = h.ctx.clone();
        let view = h.state().views.active.id().0;
        h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":view,"workspace":"board"})).unwrap();
        h.state_mut().browser.open = false;
        h.run();
        assert!(h.state().session.project().unwrap().board_setup().is_some());
        let revision = h.state().session.revision();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let view = h.state().views.active.id().0;

        click_handle(&mut h, &format!("board_layers:{view}:setup"));
        if compact {
            click_handle(&mut h, "board_setup:page");
        }
        click_handle(&mut h, "board_setup:page:stackup");
        click_handle(&mut h, "board_setup:construction");
        click_handle(&mut h, "board_setup:construction:metal_base");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:copper_count"})).is_err());
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:stackup:preset"})).unwrap_err().contains("disabled"));
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:stackup:target_thickness"})).is_err());
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"board_setup:stackup:fit"})).is_err());

        let thermal_rows = command(&mut h, "ui.handles", json!({"window":0,"prefix":"board_setup:stackup:thermal_dielectric:"})).unwrap();
        let thermal = thermal_rows["handles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["name"].as_str())
            .find_map(|name| name.strip_suffix(":select"))
            .expect("thermal dielectric row handle")
            .to_owned();
        let metal_rows = command(&mut h, "ui.handles", json!({"window":0,"prefix":"board_setup:stackup:metal_base:"})).unwrap();
        let metal = metal_rows["handles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["name"].as_str())
            .find_map(|name| name.strip_suffix(":select"))
            .expect("metal base row handle")
            .to_owned();

        click_handle(&mut h, &format!("{thermal}:select"));
        replace_named_text(&mut h, &format!("{thermal}:thickness"), "0.15 mm");
        let thermal_tol = format!("{thermal}:tolerance");
        if command(&mut h, "ui.at", json!({"window":0,"handle":&thermal_tol})).is_err() {
            command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":"board_setup:construction"},"delta_x":0,"delta_y":-480})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            h.run();
        }
        replace_named_text(&mut h, &thermal_tol, "0.02 mm");

        let metal_select = format!("{metal}:select");
        if command(&mut h, "ui.at", json!({"window":0,"handle":&metal_select})).is_err() {
            command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":&thermal_tol},"delta_x":0,"delta_y":480})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            h.run();
        }
        click_handle(&mut h, &metal_select);
        let base_metal = format!("{metal}:base_metal");
        if command(&mut h, "ui.at", json!({"window":0,"handle":&base_metal})).is_err() {
            command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":&metal_select},"delta_x":0,"delta_y":-480})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            h.run();
        }
        click_handle(&mut h, &base_metal);
        click_handle(&mut h, &format!("{base_metal}:copper"));

        let material = format!("{metal}:material");
        click_handle(&mut h, &material);
        let choices = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{material}:")})).unwrap();
        assert!(!choices["handles"].as_array().unwrap().is_empty(), "pinned material options should be discoverable");
        command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();

        assert_eq!(h.state().session.revision(), revision);
        click_handle(&mut h, "button:Apply board setup");
        assert!(matches!(h.state().dialog, crate::Dialog::None));

        let setup = h.state().session.project().unwrap().board_setup().unwrap();
        assert!(setup.has_metal_base());
        assert_eq!(setup.copper_layer_count(), 1);
        assert!(matches!(
            setup.stackup().strata.get(1),
            Some(Stratum::ThermalDielectric { thickness_nm: 150_000, thickness_tolerance_nm: Some(20_000), .. })
        ));
        assert!(matches!(setup.stackup().strata.get(2), Some(Stratum::MetalBase { metal: BaseMetal::Copper, .. })));
        assert_eq!(h.state().session.revision(), revision + 1);

        h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Numeric presets and custom sizes change the active view without editing the board.
#[test]
fn named_routing_sizes_use_presets_and_custom_dimensions() {
    for width in [1600., 700.] {
        for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
            let mut h = ready_board();
            h.set_size(egui::vec2(width, 850.));
            h.state_mut().preferences.theme = theme;
            h.run();
            click_handle(&mut h, "tab:Layout");
            let view = h.state().views.active.id().0;
            let width = format!("routing_size:{view}:width");
            let via = format!("routing_size:{view}:via");
            let before = h.state().session.inspect();

            click_handle(&mut h, &width);
            click_handle(&mut h, &format!("{width}:preset:400000"));
            assert_eq!(h.state().views.active.board.tracks.width_nm, 400_000);

            click_handle(&mut h, &via);
            click_handle(&mut h, &format!("{via}:custom"));
            click_handle(&mut h, &format!("{via}:save_preset"));
            for (field, value) in [("pad", "0.9 mm"), ("drill", "0.35 mm")] {
                click_handle(&mut h, &format!("{via}:{field}"));
                command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
                assert_eq!(finish(&mut h)["state"], "completed");
                command(&mut h, "ui.text", json!({"window":0,"text":value})).unwrap();
                assert_eq!(finish(&mut h)["state"], "completed");
                h.run();
            }
            click_handle(&mut h, &format!("{via}:use"));
            let tracks = &h.state().views.active.board.tracks;
            assert_eq!([tracks.via_diameter_nm, tracks.via_drill_nm], [900_000, 350_000]);
            assert!(matches!(h.state().dialog, crate::Dialog::None));
            assert_eq!(h.state().session.inspect(), before);
            assert!(h.state().routing_presets.storage_text().is_some_and(|text| text.contains(r#""vias":[]"#)));
        }
    }
}

/// Filter the actual chooser, find the original net address again, and stage placement intent.
#[test]
fn named_via_net_search_uses_electrical_identity() {
    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (700., crate::ThemeChoice::Light)] {
        let mut h = ready_board();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::INITIALIZE_BOARD_SETUP,
            &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}),
        );
        assert!(h.state().message.is_none());
        let revision = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::net_labels::ADD, &json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0,"expected_revision":revision}));
        assert!(h.state().message.is_none());
        h.run();
        let before = h.state().session.inspect();
        click_handle(&mut h, "tab:Layout");
        click_handle(&mut h, "toolbar:Route:Via");
        let (_, _, choices) = h.state().views.active.board.tracks.via_choices.as_ref().unwrap();
        let expected = choices.iter().find(|choice| choice.label == "GND").unwrap();
        let handle = format!("via_net:net:{}", expected.key());
        let target = expected.target.clone();

        click_handle(&mut h, "field:Via placement net");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":handle})).is_ok());
        click_handle(&mut h, "via_net:search");
        command(&mut h, "ui.text", json!({"window":0,"text":"unmatched"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":handle})).is_err());
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"button:Use net"})).unwrap_err().contains("disabled"));

        command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        command(&mut h, "ui.text", json!({"window":0,"text":"GND"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        click_handle(&mut h, &handle);
        click_handle(&mut h, "button:Use net");
        assert_eq!(h.state().views.active.board.tracks.via_target.as_ref(), Some(&target));
        assert_eq!(h.state().session.inspect(), before);
    }
}

/// Zone fields follow the selected object id. A scalar edit authors one undoable transaction.
#[test]
fn named_zone_priority_edits_the_selected_zone() {
    use pcbcraft_engine::persistence::encode_documents;

    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (700., crate::ThemeChoice::Light)] {
        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        h.state_mut().automation.observing = true;
        h.run();
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let zone = board.zones()[0].id;
        let view = h.state().views.active.id().0;
        let priority = format!("zone_properties:{view}:{zone}:priority");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":priority})).is_err());
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        click_handle(&mut h, "tab:Layout");
        click_handle(&mut h, "toolbar:Place:Zone");
        click_handle(&mut h, "new_zone:net");
        let choices = command(&mut h, "ui.handles", json!({"window":0,"prefix":"new_zone:net:"})).unwrap();
        let choice = choices["handles"][0]["name"].as_str().expect("expected one visible net choice");
        click_handle(&mut h, choice);
        click_handle(&mut h, "new_zone:rectangle");
        click_handle(&mut h, "button:Cancel");
        assert_eq!(h.state().session.revision(), revision);
        h.state_mut().views.active.board.zones.selected = Some(zone.to_string());
        h.state_mut().views.active.board.properties_collapsed = false;
        h.run();

        click_handle(&mut h, &priority);
        command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        command(&mut h, "ui.text", json!({"window":0,"text":"7"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        assert_eq!(h.state().session.revision(), revision);
        command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        assert_eq!(h.state().session.revision(), revision + 1);
        assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.priority, 7);
        h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// The zone panel publishes the unconnected-island area limit as a live target that accepts
/// named text input, and removes the target while every unconnected island is removed.
#[test]
fn named_zone_unconnected_island_area_limit_edits_the_selected_zone() {
    use pcbcraft_engine::persistence::encode_documents;

    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 850.));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let zone = h.state().session.project().unwrap().boards().next().unwrap().zones()[0].clone();
    assert!(!zone.options.remove_unconnected_islands, "the fixture leaves unconnected islands in place");
    let view = h.state().views.active.id().0;
    let base = format!("zone_properties:{view}:{}", zone.id);
    let limit = format!("{base}:unconnected_island_area_limit");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    h.state_mut().views.active.board.zones.selected = Some(zone.id.to_string());
    h.state_mut().views.active.board.properties_collapsed = false;
    h.run();
    // The field sits at the end of the panel; bring it into view so its target is published.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Unconnected island area limit").scroll_to_me();
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":base})).unwrap();
    assert!(handles["handles"].as_array().unwrap().iter().any(|handle| handle["name"] == limit), "{handles}");

    click_handle(&mut h, &limit);
    command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    command(&mut h, "ui.text", json!({"window":0,"text":"1.5"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    assert_eq!(h.state().session.revision(), revision + 1);
    let options = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().zones()[0].options.clone();
    assert_eq!(options(&h).min_unconnected_island_area_nm2, 1_500_000_000_000);

    click_handle(&mut h, &format!("{base}:remove_unconnected_islands"));
    h.run();
    assert_eq!(h.state().session.revision(), revision + 2);
    assert_eq!(options(&h).min_unconnected_island_area_nm2, 0);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":limit})).is_err());
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// The zone Layers multi-select publishes one stable target per copper layer. Checking a second
/// layer through named input fills the zone on both in one undoable edit (#1062).
#[test]
fn named_zone_layers_choose_several_copper_layers() {
    use pcbcraft_engine::{board::setup::LayerPurpose, persistence::encode_documents};

    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (700., crate::ThemeChoice::Light)] {
        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        h.state_mut().automation.observing = true;
        h.run();
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let zone = board.zones()[0].clone();
        let mut copper: Vec<_> = board.layers().into_iter().filter(|l| l.purpose == LayerPurpose::Copper).map(|l| l.id).collect();
        copper.sort();
        assert_eq!((zone.layers.len(), copper.len()), (1, 2));
        let view = h.state().views.active.id().0;
        let layers = format!("zone_properties:{view}:{}:layers", zone.id);
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();
        click_handle(&mut h, "tab:Layout");
        h.state_mut().views.active.board.zones.selected = Some(zone.id.to_string());
        h.state_mut().views.active.board.properties_collapsed = false;
        h.run();

        click_handle(&mut h, &layers);
        let listed = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{layers}:")})).unwrap();
        let mut names: Vec<_> = listed["handles"].as_array().unwrap().iter().map(|handle| handle["name"].as_str().unwrap().to_owned()).collect();
        names.sort();
        let mut expected: Vec<_> = copper.iter().map(|layer| format!("{layers}:{layer}")).collect();
        expected.sort();
        assert_eq!(names, expected);
        assert_eq!(h.state().session.revision(), revision, "opening the choice edits nothing");

        let other = copper.iter().copied().find(|layer| !zone.on_layer(*layer)).unwrap();
        click_handle(&mut h, &format!("{layers}:{other}"));
        assert_eq!(h.state().session.revision(), revision + 1);
        assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().zones()[0].layers, copper);
        h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// The footprint modal keeps side edits in its draft until the named Apply action.
#[test]
fn named_footprint_properties_apply_one_edit() {
    for width in [1600., 900.] {
        for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
            let mut h = crate::tests::fill_harness();
            h.set_size(egui::vec2(width, 850.));
            h.state_mut().preferences.theme = theme;
            let ctx = h.ctx.clone();
            h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
            h.state_mut().automation.observing = true;
            let project = h.state().session.project().unwrap();
            let target = project.board_target().unwrap();
            let footprint = project.board_view(target).unwrap().footprints().next().unwrap().id;
            let view = h.state().views.active.id().0;
            let base = format!("footprint_properties:{view}:{footprint}");
            let apply = format!("{base}:apply");
            let side = format!("{base}:side");
            let bottom = format!("{side}:bottom");
            let revision = h.state().session.revision();
            h.state_mut().open_board_properties(crate::board_canvas::PropertiesTarget::Footprint(footprint.clone()));
            h.run();

            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":apply})).unwrap_err().contains("disabled"));
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":bottom})).is_err());
            click_handle(&mut h, &side);
            click_handle(&mut h, &bottom);
            assert_eq!(h.state().session.revision(), revision);
            click_handle(&mut h, &apply);
            assert_eq!(h.state().session.revision(), revision + 1);
            assert!(h.state().session.project().unwrap().board_view(target).unwrap().footprint(&footprint).unwrap().bottom);
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":apply})).is_err());
        }
    }
}

/// Sheet and project parameter rows with the same label resolve independently.
#[test]
fn named_sheet_properties_scope_parameter_rows_and_paper() {
    for width in [1600., 900.] {
        for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
            let mut h = ready();
            h.set_size(egui::vec2(width, 950.));
            h.state_mut().preferences.theme = theme;
            h.state_mut().views.active.schematic.selection = Default::default();
            h.state_mut().parts.open = false;
            h.state_mut().views.active.filters_open = false;
            h.state_mut().properties_open = true;
            h.run();
            assert!(h.query_by_label("Collapse Properties").is_some(), "Properties is visible at width {width}");
            let view = h.state().views.active.id().0;
            let sheet = h.state().session.project().unwrap().sheet_target();
            let scope = format!("properties:{view}:sheet:{}", sheet.id());
            click_handle(&mut h, "panel:Properties:collapse");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:paper:size")})).is_err());
            click_handle(&mut h, "panel:Properties:collapse");
            let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":"properties:"})).unwrap();
            let sheet_row = command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:parameter:sheet:value:Revision")}))
                .unwrap_or_else(|error| panic!("{error}. Width {width}. Visible properties: {targets}"));
            let project_row = command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:parameter:project:value:Revision")}))
                .unwrap_or_else(|error| panic!("{error}. Width {width}. Visible properties: {targets}"));
            assert_ne!(sheet_row["y"], project_row["y"]);
            let before = h.state().session.revision();
            let orientation = format!("{scope}:paper:orientation");
            click_handle(&mut h, &orientation);
            click_handle(&mut h, &format!("{orientation}:portrait"));
            assert_eq!(h.state().session.revision(), before + 1);
            let project = h.state().session.project().unwrap();
            assert_eq!(project.for_sheet(sheet).unwrap().page().unwrap().orientation().as_str(), "portrait");
        }
    }
}

/// Wire appearance exposes disabled channels and withdraws the old targets after deselection.
#[test]
fn named_net_appearance_respects_the_current_selection() {
    let mut h = ready();
    let session = &mut h.state_mut().session;
    session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":25_400_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let parts = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect::<Vec<_>>();
    session
        .apply(
            pcbcraft_engine::CONNECT_PINS,
            &json!({
                "from":{"symbol":parts[0],"terminal":"2"},
                "to":{"symbol":parts[1],"terminal":"1"},
                "expected_revision":session.revision()
            }),
        )
        .unwrap();
    let wire = session.project().unwrap().wires()[0].id();
    h.state_mut().properties_open = true;
    h.state_mut().parts.open = false;
    h.state_mut().views.active.schematic.selection = pcbcraft_engine::selection::Selection::one_wire(wire);
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"net_properties:"})).unwrap();
    let toggle = handles["handles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|target| target["name"].as_str())
        .find(|name| name.ends_with(":width:enabled"))
        .unwrap();
    let scope = toggle.strip_suffix(":width:enabled").unwrap();
    let width = format!("{scope}:width:value");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":width})).unwrap_err().contains("disabled"));
    let color = format!("{scope}:color:value");
    let hue = format!("{color}:picker:hue");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":hue})).is_err());
    click_handle(&mut h, &format!("{scope}:color:enabled"));
    click_handle(&mut h, &color);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":hue})).is_ok());
    click_handle(&mut h, &format!("{color}:picker:format:hex"));
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{color}:picker:hex")})).is_ok());
    command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":hue})).is_err());
    click_handle(&mut h, &format!("{scope}:color:enabled"));
    click_handle(&mut h, toggle);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":width})).is_ok());
    let before = h.state().session.revision();
    click_handle(&mut h, &format!("{scope}:apply"));
    assert_eq!(h.state().session.revision(), before + 1);
    h.state_mut().views.active.schematic.selection = Default::default();
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":width})).is_err());
}

/// Definition fields keep their identity after a change, and Apply reflects the draft state.
#[test]
fn named_definition_properties_edit_a_definition() {
    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (900., crate::ThemeChoice::Light)] {
        let mut h = ready();
        h.set_size(egui::vec2(width, 950.));
        h.state_mut().preferences.theme = theme;
        let ctx = h.ctx.clone();
        h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"symbol"})).unwrap();
        h.run();
        let view = h.state().views.active.id().0;
        let base = format!("definition_properties:{view}:main:definition");
        let apply = format!("{base}:apply");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":apply})).unwrap_err().contains("disabled"));
        click_handle(&mut h, &format!("{base}:field:name"));
        command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        command(&mut h, "ui.text", json!({"window":0,"text":"Named symbol"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        click_handle(&mut h, &apply);
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":apply})).unwrap_err().contains("disabled"));
        assert_eq!(h.get_by_label("Name").value().as_deref(), Some("Named symbol"));
        click_handle(&mut h, &format!("definition_properties:{view}:more"));
        let name = format!("{base}:field:name");
        let modal_targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":name})).unwrap();
        assert_eq!(modal_targets["handles"].as_array().unwrap().len(), 1);
        click_handle(&mut h, &name);
        click_handle(&mut h, &format!("definition_properties:{view}:close"));
    }
}

/// Footprint courtyard requirement and polygon courtyard height fields publish stable
/// `definition_properties` targets and apply through named input.
#[test]
fn named_courtyard_requirement_and_height_fields_apply() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"footprint"})).unwrap();
    h.run();
    let view = h.state().views.active.id().0;
    let doc_id = h.state().library_editors.active.unwrap();
    let def_scope = format!("definition_properties:{view}:main:definition");
    let req_handle = format!("{def_scope}:field:courtyard_required");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":req_handle})).unwrap();
    assert_eq!(handles["handles"].as_array().unwrap().len(), 1, "{handles}");
    click_handle(&mut h, &req_handle);
    click_handle(&mut h, &format!("{def_scope}:apply"));

    let inspected = h.state().library_editors.inspect();
    let doc = inspected["documents"].as_array().unwrap().iter().find(|d| d["document"] == doc_id).unwrap();
    assert_eq!(doc["state"]["item"]["courtyard_required"], json!(true));
    let rev = doc["state"]["revision"].as_u64().unwrap();

    h.state_mut()
        .run_window_command(
            &ctx,
            "app.library_edit",
            &json!({"document":doc_id,"expected_revision":rev,"action":{"operation":"generate_courtyard","clearance_nm":250_000}}),
        )
        .unwrap();
    h.run();
    let inspected = h.state().library_editors.inspect();
    let doc = inspected["documents"].as_array().unwrap().iter().find(|d| d["document"] == doc_id).unwrap();
    let cy_id = doc["selected"].as_u64().unwrap();
    let cy_scope = format!("definition_properties:{view}:main:{cy_id}");
    for suffix in ["height_min", "height_max"] {
        let handle = format!("{cy_scope}:{suffix}");
        let found = command(&mut h, "ui.handles", json!({"window":0,"prefix":handle})).unwrap();
        assert_eq!(found["handles"].as_array().unwrap().len(), 1, "{found}");
    }
    for (suffix, text) in [("height_min", "0.2"), ("height_max", "0.8")] {
        click_handle(&mut h, &format!("{cy_scope}:{suffix}"));
        command(&mut h, "ui.text", json!({"window":0,"text":text})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
    }
    click_handle(&mut h, &format!("{cy_scope}:apply"));
    let inspected = h.state().library_editors.inspect();
    let doc = inspected["documents"].as_array().unwrap().iter().find(|d| d["document"] == doc_id).unwrap();
    let artwork = &doc["state"]["item"]["objects"][cy_id.to_string()]["artwork"];
    assert_eq!(artwork["height_min_nm"], json!(200_000));
    assert_eq!(artwork["height_max_nm"], json!(800_000));
}

/// Pin-table staging and publication can be reached by name without using a native file picker.
#[test]
fn named_definition_library_menu_reaches_pin_table_and_publish() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"symbol"})).unwrap();
    h.run();
    click_handle(&mut h, "menu:Library");
    click_handle(&mut h, "definition_library:publish");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"library_publish:primary"})).unwrap_err().contains("disabled"));
    click_handle(&mut h, "library_publish:cancel");
    click_handle(&mut h, "menu:Library");
    click_handle(&mut h, "definition_library:pin_table");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"pin_table:"})).unwrap();
    let text = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).find(|name| name.ends_with(":text")).unwrap();
    let scope = text.strip_suffix(":text").unwrap();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:stage")})).unwrap_err().contains("disabled"));
    click_handle(&mut h, text);
    command(&mut h, "ui.text", json!({"window":0,"text":"Number,Name,Type"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    command(&mut h, "ui.text", json!({"window":0,"text":"42,Supply,power_in"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    click_handle(&mut h, &format!("{scope}:stage"));
    assert!(matches!(h.state().dialog, crate::Dialog::None));
}

/// Footprint Editor exposes Check land pattern through the Library menu and publishes live
/// automation handles for its inputs, presets and close action.
#[test]
fn named_definition_library_menu_reaches_land_pattern_checker() {
    use egui_kittest::kittest::NodeT as _;
    let mut h = ready();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"footprint"})).unwrap();
    h.run();
    click_handle(&mut h, "menu:Library");
    click_handle(&mut h, "definition_library:land_pattern");
    assert!(matches!(h.state().dialog, crate::Dialog::LibraryLandPattern(_)));
    // The first check runs on a worker and its report resizes the dialog; settle before naming targets.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h.get_by_label("Run check").accesskit_node().is_disabled() {
        assert!(std::time::Instant::now() < until, "no checker reply");
        std::thread::yield_now();
        h.step();
    }
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"land_pattern:"})).unwrap();
    let names: Vec<&str> = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
    let close = names.iter().copied().find(|name| name.ends_with(":close")).expect("close handle");
    let scope = close.strip_suffix(":close").unwrap();
    for suffix in [":preset:chip_0603", ":preset:soic8", ":family", ":density", ":lead_span_min", ":tolerance"] {
        let expected = format!("{scope}{suffix}");
        assert!(names.contains(&expected.as_str()), "missing handle {expected} in {names:?}");
    }
    click_handle(&mut h, &format!("{scope}:preset:soic8"));
    click_handle(&mut h, close);
    assert!(matches!(h.state().dialog, crate::Dialog::None));
}

/// The Symbol Editor's Pin types view toggle is a named target that switches the labels.
#[test]
fn named_pin_types_toggle_switches_the_labels() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"symbol"})).unwrap();
    h.run();
    let document = h.state().library_editors.active.unwrap();
    assert_eq!(h.state().library_editors.shows_pin_types(document), Some(true), "labels start shown");
    click_handle(&mut h, "tab:View");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:View:Pin types"})).unwrap();
    assert_eq!(handles["handles"].as_array().unwrap().len(), 1, "{handles}");
    click_handle(&mut h, "toolbar:View:Pin types");
    assert_eq!(h.state().library_editors.shows_pin_types(document), Some(false));
    click_handle(&mut h, "toolbar:View:Pin types");
    assert_eq!(h.state().library_editors.shows_pin_types(document), Some(true));
}

/// Pin-table symbol generation publishes a named target that starts disabled and creates units on click.
#[test]
fn named_pin_table_generate_creates_symbol_units_and_reports_disabled_when_blocked() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"symbol"})).unwrap();
    h.run();
    let doc_id = h.state().library_editors.active.unwrap();
    let revision_before = h.state().library_editors.document_revision(doc_id).unwrap();
    click_handle(&mut h, "menu:Library");
    click_handle(&mut h, "definition_library:pin_table");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"pin_table:"})).unwrap();
    let text = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).find(|name| name.ends_with(":text")).unwrap();
    let scope = text.strip_suffix(":text").unwrap();
    let generate = format!("{scope}:generate");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":generate})).unwrap_err().contains("disabled"));
    click_handle(&mut h, text);
    for (idx, line) in ["Number,Name,Type,Unit,Side", "1,VCC,power_in,power,top", "2,SDA,bidirectional,io,left"].into_iter().enumerate() {
        if idx > 0 {
            command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
        }
        command(&mut h, "ui.text", json!({"window":0,"text":line})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
    }
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":generate})).is_ok());
    click_handle(&mut h, &generate);
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    assert_eq!(h.state().library_editors.document_revision(doc_id), Some(revision_before + 1));
    let inspected = h.state().library_editors.inspect();
    let doc = inspected["documents"].as_array().unwrap().iter().find(|row| row["document"].as_u64() == Some(doc_id)).unwrap();
    assert_eq!(doc["state"]["item"]["unit_order"], json!(["power", "io"]));
}

/// The pin table's row menu opens from a named secondary click on a cell, and its named items
/// insert a pin below and above the row and delete one, through named input only.
#[test]
fn named_pin_table_row_menu_inserts_and_deletes_pins() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"symbol"})).unwrap();
    h.run();
    click_handle(&mut h, "menu:Library");
    click_handle(&mut h, "definition_library:pin_list");
    let count = |h: &Harness<'_, PcbApp>| (0..8).find(|n| h.query_by_label(&format!("Pins: {n}")).is_some());
    assert_eq!(count(&h), Some(2));
    for (item, pins) in [("insert_below", 3), ("insert_above", 4), ("delete", 3)] {
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("library_pin_list:pin-0:menu:{item}")})).is_err(), "closed menu");
        command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"library_pin_list:pin-0:name"},"button":"right"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        click_handle(&mut h, &format!("library_pin_list:pin-0:menu:{item}"));
        assert_eq!(count(&h), Some(pins), "after {item}");
        if item != "delete" {
            // An inserted pin's Number is being edited; Escape ends that edit only.
            command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            h.run();
            assert!(matches!(h.state().dialog, crate::Dialog::LibraryPinList(_)), "Escape ended the cell edit, not the dialog");
        }
    }
}

/// The pin table can be edited through named input only: a name cell, a type option, an added
/// pin, a deleted pin and OK, applied as one library edit.
#[test]
fn named_pin_table_edits_pins_through_named_targets() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.library_new", &json!({"kind":"symbol"})).unwrap();
    h.run();
    let document = h.state().library_editors.active.unwrap();
    let revision = h.state().library_editors.document_revision(document).unwrap();
    click_handle(&mut h, "menu:Library");
    click_handle(&mut h, "definition_library:pin_list");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"library_pin_list:"})).unwrap();
    let names: Vec<&str> = handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).collect();
    for expected in
        ["library_pin_list:copy", "library_pin_list:import", "library_pin_list:add", "library_pin_list:primary", "library_pin_list:cancel"]
    {
        assert!(names.contains(&expected), "{expected} in {names:?}");
    }
    let first = names.iter().find_map(|name| name.strip_suffix(":name")).unwrap().to_owned();
    let second = names.iter().filter_map(|name| name.strip_suffix(":delete")).find(|row| *row != first).unwrap().to_owned();
    click_handle(&mut h, &format!("{first}:name"));
    click_handle(&mut h, &format!("{first}:name"));
    command(&mut h, "ui.key", json!({"window":0,"key":"End"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    command(&mut h, "ui.text", json!({"window":0,"text":"X"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    click_handle(&mut h, &format!("{first}:type"));
    click_handle(&mut h, &format!("{first}:type:input"));
    click_handle(&mut h, &format!("{second}:delete"));
    click_handle(&mut h, "library_pin_list:add");
    click_handle(&mut h, "library_pin_list:primary");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    assert_eq!(h.state().library_editors.document_revision(document), Some(revision + 1), "one library edit");
    let pins: Vec<_> = h
        .state()
        .library_editors
        .document_snapshot(document)
        .unwrap()
        .objects
        .values()
        .filter_map(|primitive| match primitive {
            pcbcraft_engine::authoring::Primitive::Pin { number, name, electrical_type, .. } => {
                Some((number.clone(), name.clone(), electrical_type.as_str()))
            }
            _ => None,
        })
        .collect();
    assert!(pins.contains(&("1".into(), Some("INX".into()), "input")), "{pins:?}");
    assert_eq!(pins.len(), 2, "one deleted and one added: {pins:?}");
}

/// Assignment searches and picks a pinned footprint before committing the draft.
#[test]
fn named_footprint_assignment_selects_a_pinned_revision() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    let scope = format!("footprint_assignment:{view}:{component}");
    h.state_mut().begin_footprint_assignment(Some(component.clone()));
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"footprint_assignment:assign"})).unwrap_err().contains("disabled"));
    click_handle(&mut h, &format!("{scope}:search"));
    command(&mut h, "ui.text", json!({"window":0,"text":"0603"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    let items = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{scope}:footprint:")})).unwrap();
    let resistor =
        items["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str()).find(|name| name.contains("\"resistor-0603\"")).unwrap();
    click_handle(&mut h, resistor);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:terminal:1")})).is_ok());
    let revision = h.state().session.revision();
    click_handle(&mut h, "footprint_assignment:assign");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(
        h.state()
            .session
            .project()
            .unwrap()
            .footprint_assignments()
            .iter()
            .any(|item| { item["component"] == component && item["definition"] == "resistor-0603" })
    );
}

/// Board Update uses its named primary action to create a PCB and then review it.
#[test]
fn named_update_pcb_creates_board_and_can_close_review() {
    let mut h = ready();
    let view = h.state().views.active.id();
    assert!(h.state().session.project().unwrap().board_target().is_none());
    h.state_mut().begin_board_update(view).unwrap();
    h.run();
    click_handle(&mut h, "board_update:primary");
    assert!(h.state().session.project().unwrap().board_target().is_some());
    click_handle(&mut h, "board_update:close");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
}

/// Update PCB exposes selectable row checkboxes and disabled blocked choices by report-scoped handles.
#[test]
fn named_update_pcb_selective_choices_toggle_and_respect_blockers() {
    let mut h = ready();
    let package = h.state().session.project().unwrap().footprint_catalog().into_iter().find(|p| p.id == "resistor-0402").unwrap();
    let assign = |h: &mut Harness<'_, PcbApp>, component: String| {
        let revision = h.state().session.revision();
        h.state_mut()
            .session
            .apply(
                pcbcraft_engine::ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"},"expected_revision":revision}),
            )
            .unwrap();
    };
    let r1 = h.state().session.project().unwrap().components().next().unwrap().id();
    assign(&mut h, r1.clone());
    let mut r2 = String::new();
    for (x_nm, assigned) in [(10_000_000_i64, true), (20_000_000_i64, false)] {
        let revision = h.state().session.revision();
        h.state_mut().session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":revision})).unwrap();
        if assigned {
            r2 = h.state().session.project().unwrap().components().last().unwrap().id();
            assign(&mut h, r2.clone());
        }
    }
    let app = h.state_mut();
    app.views.sync(&app.session);
    h.run();

    let view = h.state().views.active.id();
    h.state_mut().begin_board_update(view).unwrap();
    h.run();
    click_handle(&mut h, "board_update:primary");

    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"board_update:report:"})).unwrap();
    let rows = handles["handles"].as_array().unwrap();
    let enabled_choices: Vec<String> = rows
        .iter()
        .filter(|row| row["name"].as_str().is_some_and(|name| name.ends_with(":choice")) && row["enabled"] == true)
        .filter_map(|row| row["name"].as_str().map(str::to_owned))
        .collect();
    let blocked_choices: Vec<String> = rows
        .iter()
        .filter(|row| row["name"].as_str().is_some_and(|name| name.ends_with(":choice")) && row["enabled"] == false)
        .filter_map(|row| row["name"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(enabled_choices.len(), 2, "{handles}");
    assert!(blocked_choices.is_empty(), "{handles}");
    let probe = |index: usize| enabled_choices[index].replace(":choice", ":probe");
    click_handle(&mut h, &probe(0));
    h.get_by_label_contains("R1   ·   ");
    click_handle(&mut h, &probe(1));
    h.get_by_label_contains("R2   ·   ");
    assert!(h.query_by_label_contains("R1   ·   ").is_none());

    click_handle(&mut h, &enabled_choices[1]);
    click_handle(&mut h, "board_update:place_new");
    click_handle(&mut h, "board_update:primary");

    let assignments = h.state().session.project().unwrap().footprint_assignments();
    let accepted: Vec<_> = assignments
        .iter()
        .filter(|a| a["placed"] == false && a["pending_update"] != true && a["pending_removal"] != true)
        .filter_map(|a| a["component"].as_str())
        .collect();
    let pending: Vec<_> = assignments.iter().filter(|a| a["pending_update"] == true).filter_map(|a| a["component"].as_str()).collect();
    assert_eq!(accepted, [r1.as_str()]);
    assert_eq!(pending, [r2.as_str()]);

    let applied_handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"board_update:report:"})).unwrap();
    assert!(
        applied_handles["handles"].as_array().unwrap().iter().all(|row| !row["name"].as_str().is_some_and(|name| name.ends_with(":choice"))),
        "{applied_handles}"
    );
    click_handle(&mut h, "board_update:close");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
}

/// Named copper fields retire with their selection and retain the ordinary lock and edit guards.
#[test]
fn named_copper_properties_follow_the_current_selection() {
    use pcbcraft_engine::{ADD_TRACKS, INITIALIZE_BOARD_SETUP, schematic::Point};

    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (760., crate::ThemeChoice::Light)] {
        let mut h = ready_board();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        let session = &mut h.state_mut().session;
        session
            .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
            .unwrap();
        let top = session.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.name == "Top").unwrap().id;
        for y_nm in [2_540_000, 5_080_000] {
            let points = [Point { x_nm: 2_540_000, y_nm }, Point { x_nm: 7_620_000, y_nm }];
            session.apply(ADD_TRACKS, &json!({"layer":top,"width_nm":250_000,"points":points,"expected_revision":session.revision()})).unwrap();
        }
        let track_ids: Vec<_> = session.project().unwrap().boards().next().unwrap().tracks().iter().map(|track| track.id).collect();
        let view = h.state().views.active.id().0;
        let prefix = format!("copper_properties:{view}:");
        let width_handle = |h: &mut Harness<'_, PcbApp>| {
            let targets = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
            targets["handles"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|target| target["name"].as_str())
                .find(|name| name.ends_with(":width"))
                .unwrap()
                .to_owned()
        };
        h.state_mut().views.active.board.properties_collapsed = false;
        h.state_mut().views.active.board.tracks.selected = [track_ids[0]].into();
        h.run();
        let old_width = width_handle(&mut h);
        h.state_mut().views.active.board.tracks.selected = [track_ids[1]].into();
        h.run();

        let width = width_handle(&mut h);
        assert_ne!(old_width, width);
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":old_width})).is_err());
        let revision = h.state().session.revision();
        click_handle(&mut h, &width);
        command(&mut h, "ui.text", json!({"window":0,"text":"0.4 mm"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        let tracks = h.state().session.project().unwrap().boards().next().unwrap().tracks();
        assert_eq!(tracks.iter().map(|track| track.width_nm).collect::<Vec<_>>(), [250_000, 400_000]);
        assert_eq!(h.state().session.revision(), revision + 1);

        let scope = width.strip_suffix(":width").unwrap();
        click_handle(&mut h, &format!("{scope}:lock"));
        click_handle(&mut h, &format!("{scope}:lock:locked"));
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":width})).unwrap_err().contains("disabled"));
        assert_eq!(h.state().session.revision(), revision + 2);
    }
}

/// A selected circular arc shows its geometry read-only and edits width and layer through named
/// Properties targets, each as one undoable `pcb.set_arc_tracks` edit, in both themes.
#[test]
fn named_arc_properties_edit_width_and_layer() {
    use pcbcraft_engine::{
        INITIALIZE_BOARD_SETUP,
        board::{arc::SET_ARCS, setup::LayerPurpose},
    };

    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (760., crate::ThemeChoice::Light)] {
        let mut h = ready_board();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        let session = &mut h.state_mut().session;
        session
            .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
            .unwrap();
        let board = session.project().unwrap().boards().next().unwrap();
        let copper: Vec<_> = board.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
        let (top, bottom) = (copper[0], copper[1]);
        let target = session.project().unwrap().board_target().unwrap().board;
        let id = uuid::Uuid::from_u128(1);
        session
            .apply(
                SET_ARCS,
                &json!({"board":target,"arcs":[{"id":id,"layer":top,"width_nm":250_000,"center":{"x_nm":0,"y_nm":20_000_000},
                "start":{"x_nm":2_540_000,"y_nm":20_000_000},"end":{"x_nm":0,"y_nm":22_540_000},"direction":"clockwise"}],
                "expected_revision":session.revision()}),
            )
            .unwrap();
        let arc = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().arc_tracks()[0].clone();
        let original = arc(&h);
        let view = h.state().views.active.id().0;
        h.state_mut().views.active.board.properties_collapsed = false;
        h.state_mut().views.active.board.tracks.selected = [id].into();
        h.run();
        let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("copper_properties:{view}:")})).unwrap();
        let names: Vec<_> = targets["handles"].as_array().unwrap().iter().filter_map(|target| target["name"].as_str()).collect();
        let width_handle = names.iter().find(|name| name.ends_with(":arc_width")).expect("arc width target").to_string();
        let scope = width_handle.strip_suffix(":arc_width").unwrap().to_owned();
        assert!(names.contains(&format!("{scope}:arc_layer").as_str()), "{names:?}");
        assert!(!names.iter().any(|name| name.ends_with(":lock")), "arcs have no lock control: {names:?}");

        let revision = h.state().session.revision();
        click_handle(&mut h, &width_handle);
        command(&mut h, "ui.text", json!({"window":0,"text":"0.4 mm"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        assert_eq!(h.state().message, None);
        assert_eq!(arc(&h).width_nm, 400_000);
        assert_eq!(h.state().session.revision(), revision + 1);

        click_handle(&mut h, &format!("{scope}:arc_layer"));
        click_handle(&mut h, &format!("{scope}:arc_layer:{bottom}"));
        assert_eq!(h.state().message, None);
        let edited = arc(&h);
        assert_eq!((edited.layer, edited.width_nm), (bottom, 400_000));
        assert_eq!((edited.center, edited.start, edited.end, edited.direction), (original.center, original.start, original.end, original.direction));
        assert_eq!(h.state().session.revision(), revision + 2);
        h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(arc(&h).layer, top);
        h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(arc(&h).width_nm, 250_000);
    }
}

/// Via protection is chosen through named Properties targets in both themes, reaches the
/// engine as one undo step through `pcb.set_via_protection`, and stays editable on locked vias.
#[test]
fn named_via_protection_choice_sets_and_restores_the_board_default() {
    use pcbcraft_engine::{ADD_VIA, INITIALIZE_BOARD_SETUP, board::via_protection::ViaProtection};

    /// The authored protection of the single test board's first via.
    fn protection(h: &Harness<'_, PcbApp>) -> Option<ViaProtection> {
        h.state().session.project().unwrap().boards().next().unwrap().vias()[0].protection
    }

    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (760., crate::ThemeChoice::Light)] {
        let mut h = ready_board();
        h.set_size(egui::vec2(width, 850.));
        h.state_mut().preferences.theme = theme;
        let session = &mut h.state_mut().session;
        session
            .apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":session.revision()}))
            .unwrap();
        session.apply(ADD_VIA, &json!({"at":{"x_nm":2_540_000,"y_nm":20_000_000},"expected_revision":session.revision()})).unwrap();
        let via = session.project().unwrap().boards().next().unwrap().vias()[0].id;
        let view = h.state().views.active.id().0;
        h.state_mut().views.active.board.properties_collapsed = false;
        h.state_mut().views.active.board.tracks.selected = [via].into();
        h.run();
        let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("copper_properties:{view}:")})).unwrap();
        let choice = targets["handles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|target| target["name"].as_str())
            .find(|name| name.ends_with(":via_protection"))
            .unwrap()
            .to_owned();
        let revision = h.state().session.revision();
        click_handle(&mut h, &choice);
        click_handle(&mut h, &format!("{choice}:filled_capped"));
        assert_eq!(protection(&h), Some(ViaProtection::FilledCapped));
        assert_eq!(h.state().session.revision(), revision + 1);

        let scope = choice.strip_suffix(":via_protection").unwrap();
        click_handle(&mut h, &format!("{scope}:lock"));
        click_handle(&mut h, &format!("{scope}:lock:locked"));
        click_handle(&mut h, &choice);
        click_handle(&mut h, &format!("{choice}:board_default"));
        assert_eq!(protection(&h), None);
        assert_eq!(h.state().session.revision(), revision + 3);
        h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(protection(&h), Some(ViaProtection::FilledCapped));
    }
}

/// The Test point field of a selected via and pad sets and clears one purpose per undo step
/// through named targets. Marking a pad keeps it selected and keeps its unapplied fields, and the
/// field never widens the Properties panel.
#[test]
fn named_test_point_choices_edit_the_selected_via_and_pad() {
    use pcbcraft_engine::{
        ADD_VIA,
        board::{
            Pad,
            correspondence::{PadTarget, Source},
            test_points::{Flags, Sides},
        },
    };
    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (760., crate::ThemeChoice::Light)] {
        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(width, 1050.));
        h.state_mut().preferences.theme = theme;
        h.state_mut().browser.open = false;
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        h.state_mut().automation.observing = true;
        let session = &mut h.state_mut().session;
        session.apply(ADD_VIA, &json!({"at":{"x_nm":2_540_000,"y_nm":20_000_000},"expected_revision":session.revision()})).unwrap();
        let board = session.project().unwrap().boards().next().unwrap();
        let (target, via) = (board.target, board.vias()[0].id);
        let footprint = board.footprints().next().unwrap();
        let (part, number) = (footprint.id.clone(), footprint.pads[0].number.clone());
        let view = h.state().views.active.id();
        h.state_mut().views.active.board.properties_collapsed = false;
        h.state_mut().views.active.board.layers_collapsed = true;
        h.state_mut().views.active.board.tracks.selected = [via].into();
        h.run();
        let via_marks = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().vias()[0].test_points;
        let scope = format!("test_point:{}:{via}", view.0);
        let revision = h.state().session.revision();
        click_handle(&mut h, &format!("{scope}:assembly"));
        click_handle(&mut h, &format!("{scope}:assembly:bottom"));
        assert_eq!(via_marks(&h), Flags { assembly: Some(Sides::Bottom), fabrication: None });
        // The via has no protection value, so the solder mask covers it.
        h.get_by_label("A marked side has no open copper.");
        click_handle(&mut h, &format!("{scope}:fabrication"));
        click_handle(&mut h, &format!("{scope}:fabrication:both"));
        assert_eq!(via_marks(&h), Flags { assembly: Some(Sides::Bottom), fabrication: Some(Sides::Both) });
        assert_eq!(h.state().session.revision(), revision + 2);
        h.state_mut().run("edit.undo", &json!({}));
        assert_eq!(via_marks(&h), Flags { assembly: Some(Sides::Bottom), fabrication: None });

        h.state_mut().views.active.filters.pads = true;
        let pad = Source::Pad(PadTarget { board: target, pad: Pad::parse(&part, &number).unwrap().on_board(target.board) });
        h.state_mut().select_inspection(view, vec![pad], "replace").unwrap();
        h.run();
        let pad_mark = |h: &Harness<'_, PcbApp>| {
            let board = h.state().session.project().unwrap().boards().next().unwrap();
            board.pad_test_points(&part).and_then(|marks| marks.get(&number).copied())
        };
        let scope = format!("test_point:{}:{part}:{number}", view.0);
        // The pad's own fields can leave the second choice below the card's visible body.
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Test point, bare board").scroll_to_me();
        h.run();
        click_handle(&mut h, &format!("{scope}:fabrication"));
        click_handle(&mut h, &format!("{scope}:fabrication:top"));
        assert_eq!(pad_mark(&h), Some(Flags { assembly: None, fabrication: Some(Sides::Top) }));
        assert_eq!(h.state().views.active.inspection, [pad], "the pad stays selected");
        click_handle(&mut h, &format!("{scope}:fabrication"));
        click_handle(&mut h, &format!("{scope}:fabrication:none"));
        assert_eq!((pad_mark(&h), h.state().message.clone()), (None, None));
        let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{scope}:")})).unwrap();
        let limit = pcbcraft_chrome::workspace::panels::card_width(h.ctx.content_rect(), false);
        for handle in handles["handles"].as_array().unwrap() {
            assert!(handle["rect"][2].as_f64().unwrap() as f32 <= limit, "{handle}");
        }
    }
}

/// Pad fields follow the selected aperture and keep changes in the draft until Apply.
#[test]
fn named_pad_properties_keep_layer_fields_scoped_until_apply() {
    use pcbcraft_engine::{
        board::{Pad, padstack::LayerFeature},
        persistence::encode_documents,
    };

    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (540., crate::ThemeChoice::Light)] {
        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(width, 1050.));
        h.state_mut().preferences.theme = theme;
        let ctx = h.ctx.clone();
        h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        h.state_mut().automation.observing = true;
        h.run();
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let target = board.target;
        let footprint = board.footprints().next().unwrap();
        let number = footprint.pads[0].number.clone();
        let footprint_id = footprint.id.clone();
        let pad = Pad::parse(&footprint_id, &number).unwrap().on_board(target.board);
        let view = h.state().views.active.id().0;
        let scope = format!("pad_properties:{view}:{footprint_id}:{number}");
        let apply = format!("{scope}:apply");
        let aperture = format!("{scope}:aperture");
        let mounting = format!("{scope}:opening:mounting_mask:mode");
        let opposite = format!("{scope}:opening:opposite_mask:mode");
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let revision = h.state().session.revision();

        h.state_mut().open_board_properties(crate::board_canvas::PropertiesTarget::Pad(pad));
        h.run();
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":apply})).unwrap_err().contains("disabled"));
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:default:width")})).is_ok());
        click_handle(&mut h, &aperture);
        click_handle(&mut h, &format!("{aperture}:opposite_mask"));
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":mounting})).is_err());
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":opposite})).is_ok());
        click_handle(&mut h, &aperture);
        click_handle(&mut h, &format!("{aperture}:mounting_mask"));
        click_handle(&mut h, &mounting);
        click_handle(&mut h, &format!("{mounting}:custom"));
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:opening:mounting_mask:width")})).is_ok());
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

        click_handle(&mut h, &apply);
        let board = h.state().session.project().unwrap().board_view(target).unwrap();
        let stack = board.pad_properties(&footprint_id, &number).unwrap().effective.pad_stack.as_deref().unwrap();
        assert!(matches!(stack.mounting_mask, Some(LayerFeature::Shape { .. })));
        assert!(stack.opposite_mask.is_none());
        assert_eq!(h.state().session.revision(), revision + 1);
        h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Catalog filters use native category and field identities and apply personal settings only.
#[test]
fn named_catalog_filter_edits_are_applied_through_preferences() {
    for (width, theme) in [(1600., crate::ThemeChoice::Dark), (960., crate::ThemeChoice::Light)] {
        let mut h = ready();
        h.set_size(egui::vec2(width, 960.));
        h.state_mut().preferences.theme = theme;
        let library =
            pcbcraft_storage::library::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts"))).unwrap();
        h.state_mut().session.install_library_source("automation-catalog-filter", std::sync::Arc::new(library)).unwrap();
        h.run();
        let before = h.state().session.revision();
        command(&mut h, "ui.key", json!({"window":0,"key":"A"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        click_handle(&mut h, "catalog:filters");
        click_handle(&mut h, "catalog:filters:preferences");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"preferences:apply"})).unwrap_err().contains("disabled"));

        click_handle(&mut h, "catalog:filter:enabled");
        click_handle(&mut h, "catalog:filter:category");
        click_handle(&mut h, "catalog:filter:category:parts-demo/resistor@1");
        click_handle(&mut h, "catalog:filter:parameter");
        click_handle(&mut h, "catalog:filter:parameter:pcbcraft:resistance");
        click_handle(&mut h, "catalog:filter:add_parameter");
        let scope = "catalog:filter:parameter:parts-demo/resistor@1:pcbcraft:resistance";
        if command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:operator")})).is_err() {
            command(&mut h, "ui.scroll", json!({"window":0,"target":{"handle":"catalog:filter:add_parameter"},"delta_x":0,"delta_y":-260})).unwrap();
            assert_eq!(finish(&mut h)["state"], "completed");
            h.run();
        }
        click_handle(&mut h, &format!("{scope}:operator"));
        click_handle(&mut h, &format!("{scope}:operator:exact"));
        click_handle(&mut h, &format!("{scope}:value:0"));
        command(&mut h, "ui.text", json!({"window":0,"text":"0.1 Ohm"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        assert!(!h.state().library_preferences.filter.enabled);
        click_handle(&mut h, "preferences:apply");
        let filter = &h.state().library_preferences.filter;
        assert!(filter.enabled);
        assert!(filter.parameters[0].requirement.is_some());
        assert_eq!(h.state().session.revision(), before);
        click_handle(&mut h, "preferences:cancel");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"catalog:filter:enabled"})).is_err());
    }
}

/// A registered native library part reaches the canvas through ordinary catalog controls,
/// retaining package/MPN identity, one-step Undo/Redo and normal native persistence.
#[test]
fn named_catalog_controls_place_library_parts_through_the_ui() {
    use pcbcraft_engine::persistence::{decode_documents, encode_documents};
    for (compact, width, theme) in [
        (false, 1600., crate::ThemeChoice::Dark),
        (false, 960., crate::ThemeChoice::Light),
        (true, 1600., crate::ThemeChoice::Light),
        (true, 960., crate::ThemeChoice::Dark),
    ] {
        let mut h = ready();
        h.set_size(egui::vec2(width, 960.));
        h.state_mut().preferences.theme = theme;
        let library =
            pcbcraft_storage::library::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts"))).unwrap();
        h.state_mut().session.install_library_source("automation-native-parts", std::sync::Arc::new(library)).unwrap();
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        command(&mut h, "ui.key", json!({"window":0,"key":"A"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        if compact {
            click_handle(&mut h, "catalog:dock");
            click_handle(&mut h, "catalog:collapse");
            assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"catalog:search"})).is_err());
            click_handle(&mut h, "catalog:collapse");
            click_handle(&mut h, "catalog:position");
            click_handle(&mut h, "catalog:position:right");
            let saved = serde_json::to_value(h.state().parts.saved_state()).unwrap();
            assert_eq!(saved["panel"]["position"], "Right");
            click_handle(&mut h, "catalog:position");
            click_handle(&mut h, "catalog:position:left");
        }
        if command(&mut h, "ui.at", json!({"window":0,"handle":"catalog:density:large"})).is_ok() {
            click_handle(&mut h, "catalog:density:large");
            assert_eq!(serde_json::to_value(h.state().parts.saved_state()).unwrap()["view"], "Large");
            click_handle(&mut h, "catalog:density:list");
        }
        let library = "catalog:library:library:parts-demo";
        if command(&mut h, "ui.at", json!({"window":0,"handle":library})).is_err() {
            click_handle(&mut h, "catalog:library");
        }
        click_handle(&mut h, library);
        let category = "catalog:category:named:Resistor";
        if command(&mut h, "ui.at", json!({"window":0,"handle":category})).is_err() {
            click_handle(&mut h, "catalog:category");
        }
        click_handle(&mut h, category);
        click_handle(&mut h, "catalog:search");
        command(&mut h, "ui.text", json!({"window":0,"text":"Generic resistor"})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        click_handle(&mut h, &format!("catalog:item:part:{}", json!(["parts-demo", "resistor", 1])));
        click_handle(&mut h, "catalog:package");
        click_handle(&mut h, "catalog:package:unassigned");
        click_handle(&mut h, "catalog:package");
        click_handle(&mut h, &format!("catalog:package:{}", json!("0603")));
        click_handle(&mut h, "catalog:manufacturer");
        click_handle(&mut h, &format!("catalog:manufacturer:{}", json!(["parts-demo", "test-resistor-100m", 1])));
        click_handle(&mut h, "catalog:place");
        let view = h.state().views.active.id().0;
        let at = project(&mut h, view, 5_080_000, 0).unwrap();
        assert_eq!(at["uncovered"], true, "{at}");
        command(&mut h, "ui.click", json!({"window":0,"layout":at["layout"],"target":{"x":at["x"],"y":at["y"]}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        h.run();
        assert_eq!(h.state().session.revision(), revision + 1);
        let project = h.state().session.project().unwrap();
        let component = project.components().find(|component| component.part.is_some()).unwrap();
        let selection = component.part.as_ref().unwrap();
        assert_eq!(selection.resolved.definition.library, "parts-demo");
        assert_eq!(selection.resolved.definition.id, "resistor");
        assert_eq!(selection.package.as_deref(), Some("0603"));
        assert_eq!(selection.manufacturer.as_ref().unwrap().mpn, "TEST-R100M-0603");
        assert_eq!(component.value(), "0.1 Ohm");
        assert_eq!(project.footprint_assignments().len(), before.footprint_assignments().len() + 1);
        let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
        command(&mut h, "ui.key", json!({"window":0,"key":"Z","modifiers":{"command":true}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        crate::tests::assert_same_content(&before, &h.state().session.snapshot().unwrap());
        command(&mut h, "ui.key", json!({"window":0,"key":"Y","modifiers":{"command":true}})).unwrap();
        assert_eq!(finish(&mut h)["state"], "completed");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved);
        if !compact && width == 1600. {
            let component = h.state().session.project().unwrap().components().find(|component| component.part.is_some()).unwrap().id().to_owned();
            let scope = format!("native_part_properties:{view}:{component}");
            h.state_mut().begin_native_part_properties(component);
            h.run();
            let package = format!("{scope}:package");
            click_handle(&mut h, &package);
            click_handle(&mut h, &format!("{package}:unassigned"));
            click_handle(&mut h, &package);
            click_handle(&mut h, &format!("{package}:{}", json!("0603")));
            let manufacturer = format!("{scope}:manufacturer");
            click_handle(&mut h, &manufacturer);
            click_handle(&mut h, &format!("{manufacturer}:generic"));
            click_handle(&mut h, &manufacturer);
            click_handle(&mut h, &format!("{manufacturer}:{}", json!(["parts-demo", "test-resistor-100m", 1])));
            let resistance = format!("{scope}:requirement:pcbcraft:resistance");
            click_handle(&mut h, &format!("{resistance}:operator"));
            click_handle(&mut h, &format!("{resistance}:operator:exact"));
            click_handle(&mut h, &format!("{resistance}:value:0"));
            click_handle(&mut h, "native_part_selection:cancel");
            assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved);
        }
    }
}

/// A failed catalog search leaves the placement action visibly disabled and cannot edit data.
#[test]
fn named_catalog_refuses_unavailable_parts_without_changing_history() {
    let mut h = ready();
    let before = h.state().session.snapshot().unwrap();
    command(&mut h, "ui.key", json!({"window":0,"key":"A"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    click_handle(&mut h, "catalog:search");
    command(&mut h, "ui.text", json!({"window":0,"text":"unavailable-automation-part"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    assert!(command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"catalog:place"}})).unwrap_err().contains("disabled"));
    assert!(h.state().automation.job.is_none());
    click_handle(&mut h, "catalog:cancel");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Home's recovery entry and the startup recovery modal expose stable targets for listing,
/// confirmation, discard, pagination and recovery without duplicate row handles.
#[test]
fn named_recovery_controls_list_discard_paginate_and_recover() {
    use pcbcraft_engine::{Session, persistence::encode_documents};
    use pcbcraft_storage::recovery::{EditJournal, new_entry_id};

    let store = tempfile::tempdir().unwrap();
    let make_entry = |name: &str| {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name": name})).unwrap();
        let project = session.snapshot().unwrap();
        let id = new_entry_id(&project);
        drop(EditJournal::create(store.path(), &id, encode_documents(project).unwrap()).unwrap());
        id
    };
    let wait_recovery = |h: &mut Harness<'_, PcbApp>| {
        while h.state().recovery.busy() {
            h.state_mut().recovery.wait_for_job();
            h.run();
        }
    };

    let first_id = make_entry("First recovered");
    let second_id = make_entry("Second recovered");

    let mut h = ready();
    h.state_mut().session.close_project();
    h.state_mut().show_home();
    h.state_mut().recovery.set_test_dir(store.path().to_owned());
    h.run();

    let home_handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"home:recovery"})).unwrap();
    let names: Vec<_> = home_handles["handles"].as_array().unwrap().iter().filter_map(|item| item["name"].as_str()).collect();
    assert_eq!(names, vec!["home:recovery"]);

    click_handle(&mut h, "home:recovery");
    wait_recovery(&mut h);
    assert!(matches!(h.state().dialog, crate::Dialog::Recovery));
    assert_eq!(inspected_dialog(&h), json!({"kind": "recovery", "title": "Recover unsaved work", "window": 0, "dismiss": "startup_recovery:keep"}));

    let dialog_handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"startup_recovery:"})).unwrap();
    let dialog_names: Vec<_> = dialog_handles["handles"].as_array().unwrap().iter().filter_map(|item| item["name"].as_str()).collect();
    for expected in [
        format!("startup_recovery:entry:{first_id}:recover"),
        format!("startup_recovery:entry:{first_id}:discard"),
        format!("startup_recovery:entry:{second_id}:recover"),
        format!("startup_recovery:entry:{second_id}:discard"),
        "startup_recovery:refresh".into(),
        "startup_recovery:keep".into(),
    ] {
        assert!(dialog_names.contains(&expected.as_str()), "missing {expected} in {dialog_names:?}");
    }

    click_handle(&mut h, &format!("startup_recovery:entry:{second_id}:discard"));
    assert_eq!(
        inspected_dialog(&h),
        json!({"kind": "recovery", "title": "Recover unsaved work", "window": 0, "dismiss": "startup_recovery:confirm_back"})
    );
    let confirm_handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"startup_recovery:confirm_"})).unwrap();
    let confirm_names: Vec<_> = confirm_handles["handles"].as_array().unwrap().iter().filter_map(|item| item["name"].as_str()).collect();
    assert!(confirm_names.contains(&"startup_recovery:confirm_discard"));
    assert!(confirm_names.contains(&"startup_recovery:confirm_back"));

    click_handle(&mut h, "startup_recovery:confirm_back");
    assert!(store.path().join(format!("{second_id}.pc")).is_file());

    click_handle(&mut h, &format!("startup_recovery:entry:{second_id}:discard"));
    click_handle(&mut h, "startup_recovery:confirm_discard");
    wait_recovery(&mut h);
    assert!(!store.path().join(format!("{second_id}.pc")).exists());
    assert!(store.path().join(format!("{first_id}.pc")).is_file());

    click_handle(&mut h, "startup_recovery:keep");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    assert!(h.state().home);

    click_handle(&mut h, "home:recovery");
    wait_recovery(&mut h);
    click_handle(&mut h, &format!("startup_recovery:entry:{first_id}:recover"));
    wait_recovery(&mut h);
    assert!(!h.state().home);
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    assert_eq!(h.state().session.project().unwrap().name, "First recovered");
    assert!(h.state().files.dirty(&h.state().session));
    assert!(store.path().join(format!("{first_id}.pc")).is_file());

    h.state_mut().session.close_project();
    h.state_mut().show_home();
    h.run();
    for index in 0..6 {
        make_entry(&format!("Extra {index}"));
    }
    click_handle(&mut h, "home:recovery");
    wait_recovery(&mut h);
    assert!(command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"startup_recovery:previous"}})).unwrap_err().contains("disabled"));
    click_handle(&mut h, "startup_recovery:next");
    assert!(command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"startup_recovery:next"}})).unwrap_err().contains("disabled"));
    click_handle(&mut h, "startup_recovery:previous");
    click_handle(&mut h, "startup_recovery:refresh");
    wait_recovery(&mut h);
    assert!(command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"startup_recovery:previous"}})).unwrap_err().contains("disabled"));
    click_handle(&mut h, "startup_recovery:keep");
    assert!(matches!(h.state().dialog, crate::Dialog::None));
}

/// Each pane's navigation bar is reachable by name: Zoom in steps that view's camera through a
/// named click, and Zoom to selection reports disabled until the view has a selection.
#[test]
fn named_navigation_bar_steps_the_addressed_view() {
    let mut h = ready();
    let view = h.state().views.active.id().0;
    let base = format!("canvas_navigation:{view}");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":base})).unwrap();
    assert_eq!(handles["handles"].as_array().unwrap().len(), 4, "{handles}");
    let zoom = h.state().views.active.camera.zoom();
    click_handle(&mut h, &format!("{base}:zoom_in"));
    assert!((h.state().views.active.camera.zoom() - zoom * 1.25).abs() < 1e-4 * zoom);
    let selection = format!("{base}:zoom_selection");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":selection})).unwrap_err().contains("disabled"));
}

/// Differential pairs exposes stable named targets for its Rules entry point, choosers, and actions.
#[test]
fn named_differential_pairs_create_and_remove_through_live_targets() {
    let mut h = ready();
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    let mut pins = Vec::new();
    for index in 0..4 {
        let rev = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::PLACE_RESISTOR, &json!({"sheet":sheet,"x_nm":(index + 1) * 25_400_000,"y_nm":25_400_000,"expected_revision":rev}));
        assert!(h.state().message.is_none());
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        pins.push(json!({"symbol":symbol,"terminal":"1"}));
    }
    for pair in pins.as_chunks::<2>().0 {
        let rev = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::CONNECT_PINS, &json!({"sheet":sheet,"from":pair[0],"to":pair[1],"expected_revision":rev}));
        assert!(h.state().message.is_none());
        let rev = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::nets::PROMOTE, &json!({"sheet":sheet,"anchor":pair[0],"expected_revision":rev}));
        assert!(h.state().message.is_none());
    }
    h.run();
    let registry = h.state().session.project().unwrap().inspect_net_registry().unwrap();
    let net_ids: Vec<_> = crate::board_net_choice::net_choices(&registry).into_iter().filter_map(|choice| choice.id).collect();
    assert_eq!(net_ids.len(), 2);
    let view = h.state().views.active.id().0;
    let scope = format!("differential_pairs:{view}");
    let wait_ready = |h: &mut Harness<'_, PcbApp>| {
        for _ in 0..64 {
            if h.query_by_label("Preparing pair choices…").is_none() {
                break;
            }
            h.step();
        }
        assert!(h.query_by_label("Preparing pair choices…").is_none());
    };
    let wait_revision = |h: &mut Harness<'_, PcbApp>, expected: u64| {
        for _ in 0..128 {
            if h.state().session.revision() == expected && matches!(h.state().dialog, crate::Dialog::None) {
                // Closing the modal mid-frame must leave its pre-close targets stale until the
                // settling pass repaints the re-enabled workspace controls.
                assert!(command(h, "ui.at", json!({"window":0,"handle":"toolbar:Electrical:Rules"})).unwrap_err().contains("stale"));
                assert!(command(h, "ui.handles", json!({"window":0,"prefix":"differential_pairs:"})).unwrap_err().contains("stale"));
                h.run();
                assert!(command(h, "ui.at", json!({"window":0,"handle":"toolbar:Electrical:Rules"})).is_ok());
                return;
            }
            h.step();
        }
        panic!("expected revision {expected}, got {}", h.state().session.revision());
    };

    let revision = h.state().session.revision();
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Electrical:Rules");
    click_handle(&mut h, &format!("net_classes:{view}:pairs"));
    wait_ready(&mut h);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"button:Save pair"})).unwrap_err().contains("disabled"));

    replace_named_text(&mut h, &format!("{scope}:name"), "USB data");
    click_handle(&mut h, &format!("{scope}:positive"));
    let positive_targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{scope}:positive:")})).unwrap();
    let pos_handle = format!("{scope}:positive:{}", net_ids[0]);
    assert!(positive_targets["handles"].as_array().unwrap().iter().any(|row| row["name"] == pos_handle && row["enabled"] == true));
    click_handle(&mut h, &pos_handle);

    click_handle(&mut h, &format!("{scope}:negative"));
    let neg_handle = format!("{scope}:negative:{}", net_ids[1]);
    click_handle(&mut h, &neg_handle);
    click_handle(&mut h, "button:Save pair");
    wait_revision(&mut h, revision + 1);

    let pairs = h.state().session.project().unwrap().differential_pairs();
    assert_eq!(pairs.len(), 1);
    let pair_id = pairs[0].id;
    assert_eq!(pairs[0].name, "USB data");
    assert_eq!((pairs[0].positive, pairs[0].negative), (net_ids[0], net_ids[1]));

    click_handle(&mut h, "toolbar:Electrical:Rules");
    click_handle(&mut h, &format!("net_classes:{view}:pairs"));
    wait_ready(&mut h);
    replace_named_text(&mut h, &format!("{scope}:filter"), "USB");
    wait_ready(&mut h);
    click_handle(&mut h, &format!("{scope}:pair"));
    let pair_handle = format!("{scope}:pair:{pair_id}");
    let pair_targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{scope}:pair:")})).unwrap();
    assert!(pair_targets["handles"].as_array().unwrap().iter().any(|row| row["name"] == pair_handle && row["enabled"] == true));
    click_handle(&mut h, &pair_handle);
    wait_ready(&mut h);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{scope}:new")})).is_ok());
    click_handle(&mut h, &format!("{scope}:remove"));
    wait_revision(&mut h, revision + 2);
    assert!(h.state().session.project().unwrap().differential_pairs().is_empty());
}

/// Differential pair suggestion review exposes stable named targets for opening, custom suffixes,
/// paging, and returning to the pair form without changing revision or project state.
#[test]
fn named_differential_pair_review_through_live_targets() {
    let mut h = ready();
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    for (index, name) in
        ["CLK_P", "CLK_N", "MISS_P", "S0.POS", "S1.POS", "S2.POS", "S3.POS", "S4.POS", "S5.POS", "S6.POS", "S7.POS", "S8.POS"].into_iter().enumerate()
    {
        let rev = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::net_labels::ADD,
            &json!({"sheet":sheet,"name":name,"style":"local","x_nm":index * 2_540_000,"y_nm":25_400_000,"expected_revision":rev}),
        );
        assert!(h.state().message.is_none());
        if index < 3 {
            let label = h.state().session.project().unwrap().net_labels().last().unwrap().object_id();
            let rev = h.state().session.revision();
            h.state_mut().run(pcbcraft_engine::nets::PROMOTE, &json!({"sheet":sheet,"anchor":{"net_label":label},"expected_revision":rev}));
            assert!(h.state().message.is_none());
        }
    }
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let view = h.state().views.active.id().0;
    let scope = format!("differential_pairs:{view}");
    let review_scope = format!("{scope}:review");
    let wait_review = |h: &mut Harness<'_, PcbApp>| {
        for _ in 0..128 {
            if h.query_by_label("Building pair review list…").is_none() {
                break;
            }
            h.step();
        }
        h.run();
        assert!(h.query_by_label("Building pair review list…").is_none());
    };

    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Electrical:Rules");
    click_handle(&mut h, &format!("net_classes:{view}:pairs"));
    let pair_targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{scope}:")})).unwrap();
    assert!(pair_targets["handles"].as_array().unwrap().iter().any(|row| row["name"] == review_scope && row["enabled"] == true));
    click_handle(&mut h, &review_scope);

    let review_targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("{review_scope}:")})).unwrap();
    for suffix in ["back", "custom"] {
        let handle = format!("{review_scope}:{suffix}");
        assert!(review_targets["handles"].as_array().unwrap().iter().any(|row| row["name"] == handle && row["enabled"] == true), "{handle}");
    }
    click_handle(&mut h, "button:Build review list");
    wait_review(&mut h);
    h.get_by_label("Suggested pairs: 1 · Skipped nets: 1");

    click_handle(&mut h, &format!("{review_scope}:custom"));
    replace_named_text(&mut h, &format!("{review_scope}:positive_suffix"), ".POS");
    replace_named_text(&mut h, &format!("{review_scope}:negative_suffix"), ".NEG");
    click_handle(&mut h, "button:Build review list");
    wait_review(&mut h);
    h.get_by_label("Page 1 of 2");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{review_scope}:previous_page")})).unwrap_err().contains("disabled"));
    click_handle(&mut h, &format!("{review_scope}:next_page"));
    h.get_by_label("Page 2 of 2");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{review_scope}:next_page")})).unwrap_err().contains("disabled"));
    click_handle(&mut h, &format!("{review_scope}:previous_page"));
    h.get_by_label("Page 1 of 2");

    click_handle(&mut h, &format!("{review_scope}:back"));
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":review_scope})).is_ok());
    click_handle(&mut h, "button:Cancel");
    assert_eq!(h.state().session.revision(), revision);
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The Item tab's Edit action is a named target; pressing it twice for the same published
/// symbol shows the open document the second time instead of failing.
#[test]
fn named_item_edit_switches_to_the_open_symbol_the_second_time() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workshop");
    let manifest = pcbcraft_engine::authoring::publishing::new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    pcbcraft_storage::library::publishing::create(&root, &manifest).unwrap();
    let original = pcbcraft_engine::Session::default().libraries().latest_symbol("basic-components", "connector").unwrap();
    let mut item = pcbcraft_engine::authoring::Item::edit_symbol(&original).unwrap();
    item.library = "workshop".into();
    let latest = item.revision - 1;
    let prepared = pcbcraft_engine::authoring::publishing::prepare(std::sync::Arc::new(item), &manifest, latest, None, true).unwrap();
    pcbcraft_storage::library::publishing::publish(&root, &prepared).unwrap();
    let mut h = ready();
    let ctx = h.ctx.clone();
    let source = std::sync::Arc::new(pcbcraft_storage::library::load(&root).unwrap());
    h.state_mut().session.install_library_source("workshop-source", source).unwrap();
    h.state_mut().library_sources.registered.push(crate::native_sources::Registration {
        source: "workshop-source".into(),
        path: root.to_str().unwrap().into(),
        name: "Workshop".into(),
        writable: true,
    });
    h.state_mut().place_library_workspace(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    let view = h.state().views.active.id().0;
    h.state_mut()
        .run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"workshop-source","type":1,"item":"connector"}))
        .unwrap();
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:Item:Edit"})).unwrap();
    let exact = handles["handles"].as_array().unwrap().iter().filter(|handle| handle["name"] == "toolbar:Item:Edit").count();
    assert_eq!(exact, 1, "{handles}");
    click_handle(&mut h, "toolbar:Item:Edit");
    let document = h.state().library_editors.active.unwrap();
    assert_eq!(crate::window_commands::inspect_editor(h.state())["library_editors"]["documents"].as_array().unwrap().len(), 1);
    // Back in the library pane, the same action again.
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":view,"workspace":"library"})).unwrap();
    h.state_mut()
        .run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"workshop-source","type":1,"item":"connector"}))
        .unwrap();
    h.run();
    click_handle(&mut h, "toolbar:Item:Edit");
    assert_eq!(crate::window_commands::inspect_editor(h.state())["library_editors"]["documents"].as_array().unwrap().len(), 1);
    assert_eq!(h.state().library_editors.active, Some(document));
    assert_eq!(h.state().library_editors.notice(), Some("Switched to the open symbol; its edits were kept."));
    assert_eq!(h.state().message, None);
}

/// Saved recipes whose display names duplicate a built-in Fabrication menu action or another
/// recipe keep distinct UUID-based menu handles while displaying their saved names unchanged.
#[test]
fn named_fabrication_menu_keeps_saved_recipe_identities_distinct() {
    let mut h = ready_board();
    h.state_mut().preferences.open_manufacturing_after_export = false;
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let (board, outline, top) = {
        let project = h.state().session.project().unwrap();
        let target = project.board_target().unwrap().board;
        let view = project.boards().next().unwrap();
        let layer_id = |name: &str| view.layers().into_iter().find(|layer| layer.name == name).unwrap().id.to_string();
        (target, layer_id("Board Outline"), layer_id("Top"))
    };
    let p = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_DRAWING,
        &json!({
            "layer": outline,
            "points": [p(-5_000_000, -5_000_000), p(15_000_000, -5_000_000), p(15_000_000, 5_000_000), p(-5_000_000, 5_000_000)],
            "closed": true,
            "expected_revision": revision,
        }),
    );
    let first = uuid::Uuid::from_u128(0x1111_2222_3333_4444_8555_6666_7777_8888);
    let second = uuid::Uuid::from_u128(0x9999_aaaa_bbbb_4ccc_8ddd_eeee_ffff_0001);
    for (recipe, stem) in [(first, "setup-a"), (second, "setup-b")] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::SET_OUTPUT_RECIPE,
            &json!({
                "recipe": recipe,
                "expected_revision": revision,
                "content": {
                    "name": "Output Setup",
                    "board": board,
                    "units": "mm",
                    "file_stem": stem,
                    "gerber_layers": [top, outline],
                    "drill": true
                }
            }),
        );
    }
    h.run();
    assert_eq!(h.state().message, None);

    click_handle(&mut h, "tab:Manufacture");
    click_handle(&mut h, "toolbar:Fabrication:menu");

    let first_handle = format!("toolbar:Fabrication:menu:recipe:{first}");
    let second_handle = format!("toolbar:Fabrication:menu:recipe:{second}");
    for handle in ["toolbar:Fabrication:menu:Output Setup", "toolbar:Fabrication:menu:Manufacturing", first_handle.as_str(), second_handle.as_str()] {
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":handle})).is_ok(), "{handle} should resolve unambiguously");
    }
    assert_eq!(h.query_all_by_label("Output Setup").count(), 3, "built-in action and both recipes keep the visible Output Setup label");

    click_handle(&mut h, &second_handle);
    let (name, _) = h.state().fabrication_exports.captured.clone().expect("second recipe export started");
    assert_eq!(name, "setup-b-fabrication.zip");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();

    click_handle(&mut h, "toolbar:Fabrication:menu");
    click_handle(&mut h, &first_handle);
    let (name, _) = h.state().fabrication_exports.captured.clone().expect("first recipe export started");
    assert_eq!(name, "setup-a-fabrication.zip");
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.into()))).unwrap();
    h.run();

    click_handle(&mut h, "toolbar:Fabrication:menu");
    click_handle(&mut h, "toolbar:Fabrication:menu:Output Setup");
    assert!(matches!(h.state().dialog, crate::Dialog::OutputSetup(_)), "built-in Output Setup action still opens Output Setup");
    assert_eq!(h.state().message, None);
}

/// The theme picker publishes a live target for its import button and each theme card. A named
/// click on a built-in card changes the interface palette but not the canvas colours, Cancel
/// puts the previous theme back, and Apply keeps a chosen one.
#[test]
fn named_theme_cards_choose_a_theme_and_follow_cancel_and_apply() {
    pcbcraft_chrome::theme::install_themes();
    let mut h = ready();
    h.state_mut().dialog = crate::Dialog::Preferences(crate::preferences::PreferencesWindow::new(h.state().preferences.clone(), &h.state().keymap));
    h.run();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"preferences:theme"})).unwrap();
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|entry| entry["name"].as_str()).collect();
    for expected in ["preferences:theme_import", "preferences:theme:system", "preferences:theme:dark", "preferences:theme:light"] {
        assert!(names.contains(&expected), "{expected} in {names:?}");
    }
    assert!(names.len() > 6, "built-in theme cards are published: {names:?}");
    let plain = pcbcraft_chrome::Tokens::get();
    let before = h.state().session.revision();

    // A light-based and a dark-based built-in theme whose cards are in view.
    let visible = |dark: bool| {
        pcbcraft_chrome::theme::theme_files::builtin()
            .iter()
            .map(|theme| (theme.base.is_dark(), format!("preferences:theme:{}", theme.id)))
            .find(|(base, handle)| *base == dark && names.contains(&handle.as_str()))
            .map(|(_, handle)| handle)
            .unwrap_or_else(|| panic!("a built-in card with dark={dark} is in view: {names:?}"))
    };
    let (card, dark_card) = (visible(false), visible(true));
    let card = card.as_str();
    click_handle(&mut h, card);
    assert_eq!(format!("preferences:theme:{}", h.state().preferences.theme_id()), card);
    assert_eq!(h.state().preferences.theme, crate::ThemeChoice::Light);
    let themed = pcbcraft_chrome::Tokens::get();
    assert_ne!(themed.panel, plain.panel);
    assert_ne!(themed.canvas, themed.backdrop, "the schematic draws on an opaque sheet apart from the theme's backdrop");
    let followed = pcbcraft_chrome::canvas_scheme::follow_theme(Some(h.state().preferences.theme_id()), false);
    assert!(!followed.dark);
    assert_eq!(*pcbcraft_chrome::canvas_scheme::active(), *followed, "a light theme gets its own light board canvas");
    click_handle(&mut h, "preferences:cancel");
    assert_eq!(h.state().preferences.theme_id(), "dark");
    assert_eq!(pcbcraft_chrome::Tokens::get(), plain);

    // A dark-based built-in theme, kept with Apply.
    h.state_mut().dialog = crate::Dialog::Preferences(crate::preferences::PreferencesWindow::new(h.state().preferences.clone(), &h.state().keymap));
    h.run();
    click_handle(&mut h, &dark_card);
    click_handle(&mut h, "preferences:apply");
    click_handle(&mut h, "preferences:cancel");
    assert_eq!(format!("preferences:theme:{}", h.state().preferences.theme_id()), dark_card);
    assert_eq!(h.state().preferences.theme, crate::ThemeChoice::Dark);
    let nord = pcbcraft_chrome::Tokens::get();
    assert_ne!(nord.panel, plain.panel);
    assert_ne!(nord.canvas, plain.canvas, "the schematic canvas follows the theme");
    assert_eq!(
        *pcbcraft_chrome::canvas_scheme::active(),
        *pcbcraft_chrome::canvas_scheme::follow_theme(Some(h.state().preferences.theme_id()), true)
    );
    assert_eq!(h.state().session.revision(), before, "a theme is not a project edit");
}

/// A canvas colour scheme repaints the board canvas at once, whether chosen with
/// `app.set_preferences` or with a named click on its card in Preferences › Appearance. Cancel
/// puts the previous choice back, Follow returns to the interface's scheme, and none of it is a
/// project edit.
#[test]
fn canvas_schemes_repaint_the_board_from_mcp_and_their_cards() {
    use pcbcraft_chrome::canvas_scheme::{self, CanvasScheme};
    let mut h = ready_board();
    let scheme = |id: &str| canvas_scheme::find(id, &[]).unwrap().clone();
    let (classic, realistic, dark) = (scheme("classic"), scheme("realistic"), scheme("dark"));
    // Whether the frame paints `s`'s canvas background and not `other`'s. Copper lands are
    // checked by `tests::board_colors::canvas_schemes_repaint_copper_lands`.
    let shows = |h: &Harness<'_, PcbApp>, s: &CanvasScheme, other: &CanvasScheme| {
        let painted = crate::tests::painted_colors(h.output());
        painted.contains(&s.background) && !painted.contains(&other.background)
    };
    let revision = h.state().session.revision();
    assert!(shows(&h, &classic, &realistic), "the board starts in the classic scheme");

    command(&mut h, "app.set_preferences", json!({"canvas_scheme": "realistic"})).unwrap();
    h.run();
    assert_eq!(crate::window_commands::inspect_editor(h.state())["preferences"]["canvas_scheme"], "realistic");
    assert!(shows(&h, &realistic, &classic), "the board repaints in the realistic scheme");

    // The scheme cards lead Appearance › Canvas, below the interface theme: scroll the page from
    // beside the theme toolbar until they show.
    let reveal = |h: &mut Harness<'_, PcbApp>, name: &str| {
        if command(h, "ui.at", json!({"window":0,"handle":name})).is_ok() {
            return;
        }
        let at = command(h, "ui.at", json!({"window":0,"handle":"preferences:theme_import"})).unwrap();
        let (x, y) = (at["x"].as_f64().unwrap() - 200.0, at["y"].as_f64().unwrap());
        for _ in 0..20 {
            if command(h, "ui.at", json!({"window":0,"handle":name})).is_ok() {
                return;
            }
            command(h, "ui.scroll", json!({"window":0,"target":{"x":x,"y":y},"delta_x":0,"delta_y":-120})).unwrap();
            assert_eq!(finish(h)["state"], "completed");
            h.run();
        }
        panic!("{name} never came into view");
    };
    h.state_mut().dialog = crate::Dialog::Preferences(crate::preferences::PreferencesWindow::new(h.state().preferences.clone(), &h.state().keymap));
    h.run();
    reveal(&mut h, "preferences:canvas_scheme:dark");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"preferences:canvas_scheme"})).unwrap();
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|entry| entry["name"].as_str()).collect();
    for expected in [
        "preferences:canvas_scheme_import",
        "preferences:canvas_scheme:follow",
        "preferences:canvas_scheme:classic",
        "preferences:canvas_scheme:dark",
    ] {
        assert!(names.contains(&expected), "{expected} in {names:?}");
    }
    // The cards picture every scheme, so behind Preferences compare how often each background is
    // painted: the board moves from one scheme's to the other's.
    let count = |h: &Harness<'_, PcbApp>, color: egui::Color32| crate::tests::painted_colors(h.output()).iter().filter(|&&c| c == color).count();
    let before = (count(&h, dark.background), count(&h, realistic.background));
    click_handle(&mut h, "preferences:canvas_scheme:dark");
    assert_eq!(h.state().preferences.canvas_scheme_id(), "dark");
    assert_eq!(*canvas_scheme::active(), dark);
    let after = (count(&h, dark.background), count(&h, realistic.background));
    assert!(after.0 > before.0 && after.1 < before.1, "the board behind Preferences repaints at once: {before:?} -> {after:?}");
    click_handle(&mut h, "preferences:cancel");
    assert_eq!(h.state().preferences.canvas_scheme_id(), "realistic");
    assert!(shows(&h, &realistic, &dark));

    h.state_mut().dialog = crate::Dialog::Preferences(crate::preferences::PreferencesWindow::new(h.state().preferences.clone(), &h.state().keymap));
    h.run();
    reveal(&mut h, "preferences:canvas_scheme:follow");
    click_handle(&mut h, "preferences:canvas_scheme:follow");
    click_handle(&mut h, "preferences:ok");
    assert_eq!(h.state().preferences.canvas_scheme, None);
    assert!(shows(&h, &classic, &realistic), "Follow uses Classic with the dark interface");
    assert_eq!(h.state().session.revision(), revision, "a colour scheme is not a project edit");
}

/// A package's 3D model row, the chooser's exact-revision rows and the alignment fields publish
/// live targets distinct from the footprint row, so a model is chosen, aligned, marked as having
/// no body and cleared by name through `ui.handles` and named input.
#[test]
fn named_model_binding_is_chosen_aligned_and_cleared_through_ui_handles() {
    use pcbcraft_engine::library::parts::{ModelBinding, Package, Reference};
    let mut h = ready();
    h.set_size(egui::vec2(1600.0, 1400.0));
    let bodies = pcbcraft_engine::authoring::publishing::new_library("bodies", "Bodies", "CC0-1.0").unwrap();
    let model = json!({"format":"pcbcraft-model/1","library":"bodies","id":"header-body","revision":1,"name":"Header body","license":"CC0-1.0",
        "source":{"kind":"original","reference":"pcbcraft","locator":"tests"},"redistribution":"allowed",
        "geometry":{"kind":"step","sha256":"a".repeat(64),"size_bytes":2048}});
    let documents =
        pcbcraft_engine::library::sources::Documents::from([("library.json".into(), bodies), ("models/header-body.json".into(), model.to_string())]);
    let source = pcbcraft_engine::library::sources::NativeSource::load(&documents).unwrap();
    h.state_mut().session.install_library_source("bodies", std::sync::Arc::new(source)).unwrap();
    let ctx = h.ctx.clone();
    let symbol = h.state().session.libraries().latest_symbol("basic-components", "connector").unwrap();
    let symbol = Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision() };
    let id = h.state_mut().new_part_document(&ctx, Some(symbol)).unwrap();
    let mut record = h.state().library_editors.parts[&id].session.record().clone();
    let pcbcraft_engine::part_authoring::Record::Part(part) = &mut record else { panic!() };
    part.packages.insert(
        "header".into(),
        Package {
            model: None,
            name: "Header".into(),
            footprint: Reference { library: "basic-components".into(), id: "header-1x02-254".into(), revision: 3 },
            mapping: std::collections::BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
            unconnected_pads: Vec::new(),
        },
    );
    let revision = h.state().library_editors.parts[&id].session.revision();
    h.state_mut().replace_part_document(id, revision, record).unwrap();
    h.run();
    let binding = |h: &Harness<'_, PcbApp>| {
        let pcbcraft_engine::part_authoring::Record::Part(part) = h.state().library_editors.parts[&id].session.record() else { panic!() };
        part.packages["header"].model.clone()
    };
    let names = |h: &mut Harness<'_, PcbApp>, prefix: &str| -> Vec<String> {
        let handles = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
        handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str().map(str::to_owned)).collect()
    };

    let package = format!("part_document:{id}:package:header");
    let model = format!("{package}:model");
    click_handle(&mut h, &format!("{package}:details"));
    let shown = names(&mut h, &format!("{package}:"));
    for handle in [format!("{package}:footprint:browse"), format!("{model}:browse"), format!("{model}:no_body")] {
        assert!(shown.contains(&handle), "missing {handle} in {shown:?}");
    }
    assert!(!shown.contains(&format!("{model}:clear")), "an unbound package has nothing to clear");

    click_handle(&mut h, &format!("{model}:browse"));
    let choice = "part_reference_picker:choice:bodies/header-body/r1";
    assert_eq!(names(&mut h, "part_reference_picker:choice:bodies/"), [choice]);
    click_handle(&mut h, choice);
    click_handle(&mut h, "part_reference_picker:primary");
    let body: Reference = serde_json::from_value(json!({"library":"bodies","id":"header-body","revision":1})).unwrap();
    assert_eq!(binding(&h), Some(ModelBinding::Library { definition: body.clone(), alignment: None }));

    click_handle(&mut h, &format!("{model}:rotation_z"));
    command(&mut h, "ui.key", json!({"window":0,"key":"A","modifiers":{"command":true}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    command(&mut h, "ui.text", json!({"window":0,"text":"90"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    click_handle(&mut h, &format!("{model}:apply"));
    let aligned = serde_json::to_value(binding(&h)).unwrap();
    assert_eq!(aligned, json!({"kind":"library","definition":body,"alignment":{"rotation_mdeg":{"x":0,"y":0,"z":90000}}}));

    click_handle(&mut h, &format!("{model}:no_body"));
    assert_eq!(binding(&h), Some(ModelBinding::NoBody {}));
    assert!(!names(&mut h, &format!("{model}:")).contains(&format!("{model}:rotation_z")));
    click_handle(&mut h, &format!("{model}:clear"));
    assert_eq!(binding(&h), None);
}

/// Terminal pin-map rows, Released pad choice options, and remap controls publish stable live
/// targets under the part document's package scope while keeping row accessibility metadata.
#[test]
fn named_pin_map_terminal_rows_and_released_pad_controls_work_through_ui_handles() {
    use pcbcraft_engine::library::parts::{Package, Reference};
    let mut h = ready();
    h.set_size(egui::vec2(1600.0, 1400.0));
    let ctx = h.ctx.clone();
    let symbol = h.state().session.libraries().latest_symbol("basic-components", "connector").unwrap();
    let symbol = Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision() };
    let id = h.state_mut().new_part_document(&ctx, Some(symbol)).unwrap();
    let mut record = h.state().library_editors.parts[&id].session.record().clone();
    let pcbcraft_engine::part_authoring::Record::Part(part) = &mut record else { panic!() };
    part.packages.insert(
        "header".into(),
        Package {
            model: None,
            name: "Header".into(),
            footprint: Reference { library: "basic-components".into(), id: "header-1x02-254".into(), revision: 3 },
            mapping: std::collections::BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
            unconnected_pads: Vec::new(),
        },
    );
    let revision = h.state().library_editors.parts[&id].session.revision();
    h.state_mut().replace_part_document(id, revision, record).unwrap();
    h.run();

    let names = |h: &mut Harness<'_, PcbApp>, prefix: &str| -> Vec<String> {
        let handles = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
        handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str().map(str::to_owned)).collect()
    };

    let pin_map = format!("part_document:{id}:package:header:pin_map");
    let released = format!("{pin_map}:released");
    click_handle(&mut h, &pin_map);
    let shown = names(&mut h, &format!("{pin_map}:"));
    for handle in [
        format!("{pin_map}:terminal:1"),
        format!("{pin_map}:terminal:2"),
        format!("{pin_map}:terminal_id"),
        format!("{pin_map}:old_pad"),
        format!("{pin_map}:new_pad"),
        released.clone(),
        format!("{pin_map}:preview"),
    ] {
        assert!(shown.contains(&handle), "missing {handle} in {shown:?}");
    }
    h.get_by_label("Select terminal 1");
    h.get_by_label("Select terminal 2");

    click_handle(&mut h, &format!("{pin_map}:terminal:2"));
    assert!(h.query_all_by_label("Pads for terminal 2: 2").next().is_some());
    assert!(!h.state().library_editors.parts[&id].has_pending_pin_map());

    click_handle(&mut h, &format!("{pin_map}:terminal:1"));
    assert!(h.query_all_by_label("Pads for terminal 1: 1").next().is_some());
    assert!(!h.state().library_editors.parts[&id].has_pending_pin_map());

    click_handle(&mut h, &released);
    let choices = names(&mut h, &format!("{released}:"));
    for choice in [format!("{released}:swap"), format!("{released}:unconnected")] {
        assert!(choices.contains(&choice), "missing {choice} in {choices:?}");
    }
    click_handle(&mut h, &format!("{released}:unconnected"));
    assert!(h.state().library_editors.parts[&id].has_pending_pin_map());
    assert!(names(&mut h, &format!("{pin_map}:")).contains(&format!("{pin_map}:cancel")));

    click_handle(&mut h, &released);
    click_handle(&mut h, &format!("{released}:swap"));
    replace_named_text(&mut h, &format!("{pin_map}:new_pad"), "2");
    click_handle(&mut h, &format!("{pin_map}:preview"));
    assert!(h.state().library_editors.parts[&id].pin_map_review().is_some());
    assert!(h.query_all_by_label("Terminal 1: 1 → 2").next().is_some());
    assert!(names(&mut h, &format!("{pin_map}:")).contains(&format!("{pin_map}:apply")));

    click_handle(&mut h, &format!("{pin_map}:apply"));
    assert!(!h.state().library_editors.parts[&id].has_pending_pin_map());
    let pcbcraft_engine::part_authoring::Record::Part(part) = h.state().library_editors.parts[&id].session.record() else { panic!() };
    assert_eq!(part.packages["header"].mapping["1"], ["2"]);
    assert_eq!(part.packages["header"].mapping["2"], ["1"]);

    click_handle(&mut h, &released);
    click_handle(&mut h, &format!("{released}:unconnected"));
    assert!(h.state().library_editors.parts[&id].has_pending_pin_map());
    click_handle(&mut h, &format!("{pin_map}:cancel"));
    assert!(!h.state().library_editors.parts[&id].has_pending_pin_map());
}

/// Each pad's terminal menu in the part editor is a live target, and so is each of its choices,
/// keyed by terminal ID or `unassigned` and `unconnected`; a named pick edits the mapping.
#[test]
fn named_pad_terminal_menu_and_choices_work_through_ui_handles() {
    use pcbcraft_engine::library::parts::{Package, Reference};
    let mut h = ready();
    h.set_size(egui::vec2(1600.0, 1400.0));
    let ctx = h.ctx.clone();
    let symbol = h.state().session.libraries().latest_symbol("basic-components", "connector").unwrap();
    let symbol = Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision() };
    let id = h.state_mut().new_part_document(&ctx, Some(symbol)).unwrap();
    let mut record = h.state().library_editors.parts[&id].session.record().clone();
    let pcbcraft_engine::part_authoring::Record::Part(part) = &mut record else { panic!() };
    part.packages.insert(
        "header".into(),
        Package {
            model: None,
            name: "Header".into(),
            footprint: Reference { library: "basic-components".into(), id: "header-1x02-254".into(), revision: 3 },
            mapping: std::collections::BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
            unconnected_pads: Vec::new(),
        },
    );
    let revision = h.state().library_editors.parts[&id].session.revision();
    h.state_mut().replace_part_document(id, revision, record).unwrap();
    h.run();
    let names = |h: &mut Harness<'_, PcbApp>, prefix: &str| -> Vec<String> {
        let handles = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
        handles["handles"].as_array().unwrap().iter().filter_map(|row| row["name"].as_str().map(str::to_owned)).collect()
    };

    let pad = format!("part_document:{id}:package:header:pad:1");
    assert!(names(&mut h, &pad).contains(&pad), "missing {pad}");
    click_handle(&mut h, &pad);
    let options = names(&mut h, &format!("{pad}:option:"));
    for key in ["unassigned", "unconnected", "1", "2"] {
        let handle = format!("{pad}:option:{key}");
        assert!(options.contains(&handle), "missing {handle} in {options:?}");
    }
    click_handle(&mut h, &format!("{pad}:option:unconnected"));
    let pcbcraft_engine::part_authoring::Record::Part(part) = h.state().library_editors.parts[&id].session.record() else { panic!() };
    assert_eq!(part.packages["header"].unconnected_pads, ["1"]);
    assert!(!part.packages["header"].mapping.contains_key("1"));
}

/// Route › Pair is a live target: the Route menu row arms the tool, its width and gap are named
/// ribbon fields that take typed values, the pair canvas menu names its Finish and Switch layer
/// rows, and its Cancel disarms the tool without editing the project.
#[test]
fn named_route_pair_tool_and_its_size_fields() {
    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 850.));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    click_handle(&mut h, "tab:Layout");
    let view = h.state().views.active.id().0;
    let revision = h.state().session.revision();
    click_handle(&mut h, "toolbar:Route:menu");
    click_handle(&mut h, "toolbar:Route:menu:Pair");
    assert!(h.state().views.active.board.tracks.pair.tool);

    let prefix = format!("routing_size:{view}:pair_");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|target| target["name"].as_str()).collect();
    for field in ["width", "gap", "radius"] {
        assert!(names.contains(&format!("{prefix}{field}").as_str()), "{handles}");
    }
    replace_named_text(&mut h, &format!("{prefix}gap"), "0.3 mm");
    command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    assert_eq!(h.state().views.active.board.tracks.pair.size(crate::board_tracks::pair::Size::Gap), 300_000);

    command(&mut h, "ui.click", json!({"window":0,"button":"right","target":{"handle":format!("canvas:{view}")}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    let finish_pair = format!("canvas_menu:{view}:route_pair:Finish pair");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":finish_pair})).unwrap_err().contains("disabled"));
    // Switch layer is a named row too, enabled only while a pair route is in progress.
    let switch_layer = format!("canvas_menu:{view}:route_pair:Switch layer");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":switch_layer})).unwrap_err().contains("disabled"));
    click_handle(&mut h, &format!("canvas_menu:{view}:route_pair:Cancel"));
    assert!(!h.state().views.active.board.tracks.pair.tool);
    assert_eq!(h.state().session.revision(), revision);
}

/// Route › Tune length is a live menu target. Its spacing field and bump-side choice take the
/// place of the track and via sizes and are live targets, as are its canvas menu rows; the
/// options change the tool without editing the project, and Cancel leaves the tool.
#[test]
fn named_tune_tool_and_its_options() {
    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 850.));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    click_handle(&mut h, "tab:Layout");
    let view = h.state().views.active.id().0;
    let revision = h.state().session.revision();
    click_handle(&mut h, "toolbar:Route:menu");
    click_handle(&mut h, "toolbar:Route:menu:Tune length");
    assert!(h.state().views.active.board.tracks.tune.tool);

    let prefix = format!("routing_size:{view}:tune_");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|target| target["name"].as_str()).collect();
    for field in ["spacing", "sides"] {
        assert!(names.contains(&format!("{prefix}{field}").as_str()), "{handles}");
    }
    replace_named_text(&mut h, &format!("{prefix}spacing"), "0.3 mm");
    command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    assert_eq!(h.state().views.active.board.tracks.tune.spacing_nm, Some(300_000));
    click_handle(&mut h, &format!("{prefix}sides"));
    click_handle(&mut h, &format!("{prefix}sides:both"));
    assert!(h.state().views.active.board.tracks.tune.both_sides);

    command(&mut h, "ui.click", json!({"window":0,"button":"right","target":{"handle":format!("canvas:{view}")}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    // Without a track in several matching groups there is no other group to switch to.
    let next = format!("canvas_menu:{view}:route_tune:Next matching group");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":next})).unwrap_err().contains("disabled"));
    click_handle(&mut h, &format!("canvas_menu:{view}:route_tune:Cancel"));
    assert!(!h.state().views.active.board.tracks.tune.tool);
    assert_eq!(h.state().session.revision(), revision);
}

/// The board Net Inspector's ratsnest eyes and the board context menu's ratsnest rows are live
/// targets keyed by view and persistent net. They run the view's per-net filter without editing
/// the project.
#[test]
fn named_ratsnest_net_controls_reach_the_view_filter() {
    let (mut h, _) = crate::tests::two_nets_harness();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.state_mut().net_inspector.open = true;
    h.run();
    let before = h.state().session.inspect();
    let view = h.state().views.active.id().0;
    let nets = crate::tests::ratsnest_nets(&mut h);
    let (net, _, pad) = nets[0].clone();
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("net_inspector:{view}:")})).unwrap();
    let names: Vec<_> = handles["handles"].as_array().unwrap().iter().filter_map(|target| target["name"].as_str()).collect();
    for (id, _, _) in &nets {
        assert!(names.contains(&format!("net_inspector:{view}:ratsnest:{id}").as_str()), "{handles}");
        assert!(names.contains(&format!("net_inspector:{view}:net:{id}").as_str()), "{handles}");
    }
    assert!(!names.contains(&format!("net_inspector:{view}:ratsnest:all").as_str()), "{handles}");

    click_handle(&mut h, &format!("net_inspector:{view}:ratsnest:{net}"));
    assert!(h.state().views.active.board.ratsnest_nets.hides(Some(net)));
    click_handle(&mut h, &format!("net_inspector:{view}:ratsnest:all"));
    assert!(h.state().views.active.board.ratsnest_nets.is_default());

    // Collapsing the card through `window.set_panel` withdraws its rows; expanding republishes them.
    let eye = format!("net_inspector:{view}:ratsnest:{net}");
    let published = |h: &mut Harness<'_, PcbApp>| {
        let handles = command(h, "ui.handles", json!({"window":0,"prefix":format!("net_inspector:{view}:")})).unwrap();
        handles["handles"].as_array().unwrap().iter().any(|target| target["name"] == eye.as_str())
    };
    for collapsed in [true, false] {
        command(&mut h, "window.set_panel", json!({"window":0,"panel":"nets","collapsed":collapsed})).unwrap();
        h.run();
        assert_eq!(published(&mut h), !collapsed, "collapsed {collapsed}");
    }

    h.state_mut().net_inspector.open = false;
    h.run();
    let at = project(&mut h, view, pad.x_nm, pad.y_nm).unwrap();
    command(&mut h, "ui.click", json!({"window":0,"button":"right","target":{"x":at["x"],"y":at["y"]}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    let menu = format!("canvas_menu:{view}:board:ratsnest");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("{menu}:all")})).unwrap_err().contains("disabled"));
    click_handle(&mut h, &format!("{menu}:only"));
    assert!(h.state().views.active.board.ratsnest_nets.only());
    assert!(!h.state().views.active.board.ratsnest_nets.hides(Some(net)));
    assert!(h.state().views.active.board.ratsnest_nets.hides(Some(nets[1].0)));
    assert_eq!(h.state().session.inspect(), before);
}

/// Run inside the isolated desktop logger test so UI input cannot affect other tests.
pub(crate) fn exercise_diagnostic_controls(h: &mut Harness<'_, PcbApp>) {
    h.state_mut().automation.observing = true;
    h.run();
    const PREFIX: &str = "dialog:report_issue:diagnostics";
    click_handle(h, PREFIX);
    let listed = command(h, "ui.handles", json!({"window":0,"prefix":PREFIX})).unwrap();
    for action in ["file", "stderr", "review", "copy", "export", "clear"] {
        assert!(listed["handles"].as_array().unwrap().iter().any(|t| t["name"] == format!("{PREFIX}:{action}")), "{listed}");
    }
    click_handle(h, &format!("{PREFIX}:stderr"));
    click_handle(h, &format!("{PREFIX}:stderr:warn"));
    // The settings worker temporarily disables the level controls and shows a
    // status row above Review. Wait for the final layout before aiming the click.
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    let stderr = format!("{PREFIX}:stderr");
    loop {
        h.step();
        let controls = command(h, "ui.handles", json!({"window":0,"prefix":stderr})).unwrap();
        if controls["handles"].as_array().unwrap().iter().any(|t| t["name"] == stderr && t["enabled"] == true) {
            break;
        }
        assert!(Instant::now() < deadline, "logging settings did not settle: {controls}");
    }
    h.run();
    assert!(listed["handles"].as_array().unwrap().iter().any(|t| t["name"] == format!("{PREFIX}:clear") && t["enabled"] == false));
    click_handle(h, &format!("{PREFIX}:review"));
}

/// Pour Inspector exposes its shared panel header (`panel:Pour Inspector:collapse`) and
/// view-scoped named automation handles (row targets and close) that support live discovery, collapse (keeping the collapse/expand
/// header target live while collapsed), expansion, row selection with canvas highlighting, and
/// close purely through named UI input without mutating the board.
#[test]
fn named_pour_inspector_discovery_collapse_expand_select_and_close() {
    use crate::board_panels::pour_inspector::{
        PourKey,
        tests::{painted_pour_highlights, two_pour_three_piece_fixture},
    };
    use pcbcraft_engine::persistence::encode_documents;

    let (mut h, top, zone_a, zone_b) = two_pour_three_piece_fixture();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();

    let revision = h.state().session.revision();
    let undo_before = h.state().session.available("edit.undo");
    let dirty_before = h.state().files.dirty(&h.state().session);
    let docs_before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    // Open Pour Inspector via named ribbon input (View -> Panels -> Pours).
    click_handle(&mut h, "tab:View");
    if command(&mut h, "ui.at", json!({"window":0,"handle":"toolbar:Panels:Pours"})).is_ok() {
        click_handle(&mut h, "toolbar:Panels:Pours");
    } else {
        click_handle(&mut h, "toolbar:Panels:menu");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"toolbar:Panels:menu:Pours"})).is_ok());
        click_handle(&mut h, "toolbar:Panels:menu:Pours");
    }
    assert!(h.state().views.active.board.pour_inspector.open);
    assert!(!h.state().views.active.board.pour_inspector.collapsed);

    let view = h.state().views.active.id().0;
    let prefix = format!("pour_inspector:{view}:");
    // The shared panel header owns collapse, like the other side cards.
    let collapse = "panel:Pour Inspector:collapse".to_owned();
    let overview = format!("{prefix}overview");
    let row_a = format!("{prefix}row:{zone_a}:{top}");
    let row_b = format!("{prefix}row:{zone_b}:{top}");
    let close = format!("{prefix}close");

    let list_handles = |h: &mut Harness<'_, PcbApp>| -> Vec<(String, bool)> {
        let mut handles = Vec::new();
        for prefix in [prefix.as_str(), "panel:Pour Inspector:"] {
            let out = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
            handles.extend(
                out["handles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|entry| (entry["name"].as_str().unwrap().to_owned(), entry["enabled"].as_bool().unwrap())),
            );
        }
        handles
    };

    // The overview is visible, but cannot center until a row is selected.
    let expanded = list_handles(&mut h);
    assert!(expanded.contains(&(overview.clone(), false)));
    for handle in [&collapse, &row_a, &row_b, &close] {
        assert!(expanded.iter().any(|(name, enabled)| name == handle && *enabled), "expected live enabled {handle} in {expanded:?}");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":handle})).is_ok(), "{handle}");
    }

    // Collapse via named header handle: header target stays live while collapsed, body hides.
    click_handle(&mut h, &format!("{prefix}collapse"));
    assert!(h.state().views.active.board.pour_inspector.collapsed);
    let collapsed = list_handles(&mut h);
    assert!(
        collapsed.iter().any(|(name, enabled)| name == &collapse && *enabled),
        "collapse/expand header target must stay live while collapsed: {collapsed:?}"
    );
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":collapse})).is_ok());
    for hidden in [&overview, &row_a, &row_b, &close] {
        assert!(!collapsed.iter().any(|(name, _)| name == hidden), "{hidden} should be folded while collapsed");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":hidden})).is_err(), "{hidden} should not resolve while collapsed");
    }

    // Expand via the same live named header handle: body targets return.
    click_handle(&mut h, &collapse);
    assert!(!h.state().views.active.board.pour_inspector.collapsed);
    let reopened = list_handles(&mut h);
    assert!(reopened.contains(&(overview.clone(), false)));
    for handle in [&collapse, &row_a, &row_b, &close] {
        assert!(reopened.iter().any(|(name, enabled)| name == handle && *enabled), "expected {handle} after expand: {reopened:?}");
    }

    // Select each pour by named row handle and verify canvas highlight moves cleanly.
    click_handle(&mut h, &row_a);
    assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_a, layer: top }));
    let highlights_a = painted_pour_highlights(&h);
    assert_eq!(highlights_a.len(), 1);

    click_handle(&mut h, &row_b);
    assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), Some(PourKey { zone: zone_b, layer: top }));
    let highlights_b = painted_pour_highlights(&h);
    assert_eq!(highlights_b.len(), 1);
    assert!(highlights_b[0].center().x > highlights_a[0].center().x);

    assert!(list_handles(&mut h).contains(&(overview.clone(), true)));
    let zoom = h.state().views.active.camera.zoom();
    click_handle(&mut h, &overview);
    let center = h.state().views.active.camera.center();
    assert!(center.x_nm.abs_diff(31_000_000) < 100 && center.y_nm.abs_diff(10_000_000) < 100, "{center:?}");
    assert_eq!(h.state().views.active.camera.zoom(), zoom);

    // Close by named handle: closes panel, clears canvas highlight, removes all panel handles.
    click_handle(&mut h, &close);
    assert!(!h.state().views.active.board.pour_inspector.open);
    assert_eq!(h.state().views.active.board.pour_inspector.active_highlight(), None);
    assert!(painted_pour_highlights(&h).is_empty());
    assert!(list_handles(&mut h).is_empty());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":collapse})).is_err());

    // Board document, revision, undo history and dirty state remain completely untouched.
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.available("edit.undo"), undo_before);
    assert_eq!(h.state().files.dirty(&h.state().session), dirty_before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), docs_before);
}

/// The 3D workspace's Models panel starts hidden. **Check models** in the ribbon opens it and
/// checks the board on the background queue; the panel lists each footprint without a usable
/// body, marks the result stale after an edit, and collapses through the window command. Close
/// gives the space back to the canvas, and the ribbon reopens it with the last result without
/// checking again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn models_panel_opens_from_the_ribbon_checks_and_closes() {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600.0, 1000.0));
    crate::tests::resistor_with_board_at_origin(&mut h);
    let ctx = h.ctx.clone();
    {
        let app = h.state_mut();
        let symbol = app.session.project().unwrap().symbols()[0].id();
        let params = json!({"symbol":symbol,"definition":"header-1x02-254","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()});
        app.session.apply(pcbcraft_engine::PLACE_FOOTPRINT, &params).unwrap();
        app.place_render(&ctx, pcbcraft_chrome::workspace::Placement::Beside).unwrap();
        app.live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
        app.automation.observing = true;
    }
    h.run();
    let check = pcbcraft_chrome::render_workspace::CHECK_MODELS_HANDLE;
    let ribbon = "toolbar:Models:Check models";
    let open =
        |h: &Harness<'_, PcbApp>| h.state().inspect_render_state(h.state().views.active.render.as_ref().unwrap())["models_open"] == json!(true);
    let listed = |h: &mut Harness<'_, PcbApp>, handle: &str| command(h, "ui.at", json!({"window":0,"handle":handle})).is_ok();
    assert!(!open(&h), "the panel should start hidden");
    assert!(!listed(&mut h, check));
    assert!(listed(&mut h, ribbon), "the ribbon does not offer Check models");

    click_handle(&mut h, ribbon);
    assert!(open(&h));
    for _ in 0..200 {
        if h.query_by_label("R1  unbound").is_some() {
            break;
        }
        tick(&mut h);
    }
    assert!(h.query_by_label("R1  unbound").is_some(), "the check did not list the footprint");
    assert!(h.query_by_label_contains("Check again").is_some());
    assert!(listed(&mut h, check));
    assert!(h.query_by_label_contains("changed since").is_none());

    let app = h.state_mut();
    app.session
        .apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":10_000_000,"y_nm":0,"expected_revision":app.session.revision()}))
        .unwrap();
    h.run();
    assert!(h.query_by_label_contains("changed since").is_some(), "an edit did not mark the result stale");

    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_render_card", &json!({"view":view,"card":"models","collapsed":true})).unwrap();
    h.run();
    assert!(h.query_by_label_contains("Check again").is_none(), "the collapsed panel still shows its body");

    click_handle(&mut h, "panel:Models:close");
    assert!(!open(&h), "Close did not hide the panel");
    assert!(!listed(&mut h, check));
    assert!(!listed(&mut h, "panel:Models:close"));

    click_handle(&mut h, ribbon);
    assert!(open(&h), "the ribbon did not reopen the panel");
    // Reopening shows the kept result at once, still marked stale, without starting a check.
    assert!(h.query_by_label("R1  unbound").is_some(), "the reopened panel lost its result");
    assert!(h.query_by_label_contains("changed since").is_some());
    assert!(h.query_by_label_contains("models read").is_none(), "reopening started another check");
    assert!(h.query_by_label_contains("Check again").is_some());
}

/// The routing modifier pickers in Preferences → PCB Editor and the post-placement shortcut key
/// picker + Reset button in Preferences → Shortcuts publish live MCP targets for the selectors
/// and their options, keeping colliding modifier options disabled.
#[test]
fn routing_modifier_and_post_placement_shortcut_pickers_are_named_live_targets() {
    use crate::preferences::{CustomShortcut, PreferencesWindow, RouteClickModifier, ShortcutKey};

    let mut h = ready_board();
    h.set_size(egui::vec2(1400.0, 1000.0));

    // 1. Preferences → PCB Editor: select both routing click modifiers by live named handles.
    h.state_mut().dialog = crate::Dialog::Preferences(PreferencesWindow::at_pcb_editor(h.state().preferences.clone()));
    h.run();
    let routing_handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"preferences:routing:"})).unwrap();
    let routing_names: Vec<_> =
        routing_handles["handles"].as_array().unwrap().iter().filter_map(|e| e["name"].as_str().map(str::to_string)).collect();
    assert!(routing_names.contains(&"preferences:routing:continue_past_contact_modifier".to_string()), "{routing_names:?}");
    assert!(routing_names.contains(&"preferences:routing:remove_loops_modifier".to_string()), "{routing_names:?}");

    click_handle(&mut h, "preferences:routing:continue_past_contact_modifier");
    let continue_opts = command(&mut h, "ui.handles", json!({"window":0,"prefix":"preferences:routing:continue_past_contact_modifier:"})).unwrap();
    let continue_list: Vec<_> = continue_opts["handles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| Some((e["name"].as_str()?.to_string(), e["enabled"].as_bool()?)))
        .collect();
    assert!(continue_list.contains(&("preferences:routing:continue_past_contact_modifier:ctrl_alt".into(), true)), "{continue_list:?}");
    assert!(
        continue_list.contains(&("preferences:routing:continue_past_contact_modifier:alt_shift".into(), false)),
        "colliding loop-removal modifier must be published as disabled: {continue_list:?}"
    );
    click_handle(&mut h, "preferences:routing:continue_past_contact_modifier:ctrl_alt");

    click_handle(&mut h, "preferences:routing:remove_loops_modifier");
    let loop_opts = command(&mut h, "ui.handles", json!({"window":0,"prefix":"preferences:routing:remove_loops_modifier:"})).unwrap();
    let loop_list: Vec<_> =
        loop_opts["handles"].as_array().unwrap().iter().filter_map(|e| Some((e["name"].as_str()?.to_string(), e["enabled"].as_bool()?))).collect();
    assert!(loop_list.contains(&("preferences:routing:remove_loops_modifier:alt".into(), true)), "{loop_list:?}");
    assert!(
        loop_list.contains(&("preferences:routing:remove_loops_modifier:ctrl_alt".into(), false)),
        "newly chosen continue-past-contact modifier must now be disabled here: {loop_list:?}"
    );
    click_handle(&mut h, "preferences:routing:remove_loops_modifier:alt");
    click_handle(&mut h, "preferences:ok");
    assert_eq!(h.state().preferences.routing.continue_past_contact_modifier, RouteClickModifier::CtrlAlt);
    assert_eq!(h.state().preferences.routing.remove_loops_modifier, RouteClickModifier::Alt);

    // 2. Preferences → Shortcuts: change the post-placement shortcut key via live targets, then Reset.
    h.state_mut().dialog = crate::Dialog::Preferences(PreferencesWindow::at_shortcuts(h.state().preferences.clone(), &h.state().keymap));
    h.run();
    let reveal_shortcuts = |h: &mut Harness<'_, PcbApp>, handle: &str| {
        if command(h, "ui.at", json!({"window":0,"handle":handle})).is_ok() {
            return;
        }
        for _ in 0..30 {
            if command(h, "ui.at", json!({"window":0,"handle":handle})).is_ok() {
                return;
            }
            command(h, "ui.scroll", json!({"window":0,"target":{"x":780.0,"y":500.0},"delta_x":0,"delta_y":-180})).unwrap();
            assert_eq!(finish(h)["state"], "completed");
            h.run();
        }
        panic!("{handle} never came into view");
    };
    reveal_shortcuts(&mut h, "preferences:shortcuts:remove_loops_key");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"preferences:shortcuts:remove_loops_reset"})).is_ok());
    click_handle(&mut h, "preferences:shortcuts:remove_loops_key");
    click_handle(&mut h, "preferences:shortcuts:remove_loops_key:g");
    click_handle(&mut h, "preferences:ok");
    assert_eq!(h.state().preferences.routing.post_placement_shortcut.key, ShortcutKey::G);

    // Reopen Shortcuts and click Reset by named target.
    h.state_mut().dialog = crate::Dialog::Preferences(PreferencesWindow::at_shortcuts(h.state().preferences.clone(), &h.state().keymap));
    h.run();
    reveal_shortcuts(&mut h, "preferences:shortcuts:remove_loops_reset");
    click_handle(&mut h, "preferences:shortcuts:remove_loops_reset");
    click_handle(&mut h, "preferences:ok");
    assert_eq!(h.state().preferences.routing.post_placement_shortcut, CustomShortcut::default());
}

/// The ERC dialog's lone global label selector is a live target: named input opens it, picks a
/// severity and reruns through `erc_report:run_again`, and the new report carries that severity
/// and a navigable lone-label row without editing the project.
#[test]
fn named_erc_lone_label_severity_selector_reruns_with_the_chosen_level() {
    use pcbcraft_engine::{erc, net_labels};

    let mut h = ready();
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            net_labels::ADD,
            &json!({"sheet":sheet,"name":"SPARE","style":"global","x_nm":20_320_000,"y_nm":20_320_000,"expected_revision":revision}),
        )
        .unwrap();
    h.run();
    let rev = h.state().session.revision();
    let snapshot = h.state().session.snapshot().unwrap();

    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Electrical:ERC");
    assert!(matches!(h.state().dialog, crate::Dialog::NoConnects(_)));
    let ignored = h.state().session.erc_report().unwrap().0;
    assert_eq!(ignored.severities.lone_global_label, erc::Severity::Ignore);
    assert!(ignored.label_names().is_none_or(|report| report.findings.is_empty()));
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("erc_report:report:{rev}:label:0:show")})).is_err());

    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"erc_report:lone_global_label"})).unwrap();
    assert!(
        handles["handles"].as_array().unwrap().iter().any(|target| target["name"] == "erc_report:lone_global_label" && target["enabled"] == true),
        "{handles}"
    );
    click_handle(&mut h, "erc_report:lone_global_label");
    let choices = command(&mut h, "ui.handles", json!({"window":0,"prefix":"erc_report:lone_global_label:"})).unwrap();
    let names: Vec<&str> = choices["handles"].as_array().unwrap().iter().filter_map(|target| target["name"].as_str()).collect();
    for level in ["ignore", "warning", "error"] {
        let expected = format!("erc_report:lone_global_label:{level}");
        assert!(names.contains(&expected.as_str()), "missing {expected} in {names:?}");
    }
    click_handle(&mut h, "erc_report:lone_global_label:warning");
    assert!(std::sync::Arc::ptr_eq(&ignored, &h.state().session.erc_report().unwrap().0), "choosing a level alone must not replace the report");

    click_handle(&mut h, "erc_report:run_again");
    assert!(matches!(h.state().dialog, crate::Dialog::NoConnects(_)));
    let raised = h.state().session.erc_report().unwrap().0;
    assert_eq!(raised.severities.lone_global_label, erc::Severity::Warning);
    let lone = raised.label_names().unwrap();
    assert_eq!(lone.findings.len(), 1);
    assert_eq!(lone.findings[0].rule, erc::label_names::LONE_GLOBAL);
    assert_eq!(lone.findings[0].severity, "warning");
    let live_read = command(&mut h, erc::REPORT, json!({})).unwrap();
    assert_eq!(live_read["status"], "current");
    assert_eq!(live_read["erc_report"]["severities"]["lone_global_label"], "warning", "{live_read}");

    click_handle(&mut h, &format!("erc_report:report:{rev}:label:0:show"));
    assert!(matches!(h.state().dialog, crate::Dialog::None));
    assert!(h.state().views.active.schematic.selection.single_net_label().is_some());
    assert_eq!(h.state().session.revision(), rev);
    assert!(std::sync::Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}
