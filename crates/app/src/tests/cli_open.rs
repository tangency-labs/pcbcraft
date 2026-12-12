//! The desktop command line opens a project at startup through the ordinary native file
//! worker. No picker and no click are involved: the first frames start the job, the ordinary
//! completion path enters the editor on success, and a failed open leaves Home usable.

use super::recent_projects::finish_file;
use super::*;

/// File completion depends on the adopted result, even when unrelated background work keeps
/// requesting frames beyond the harness's idle budget.
#[test]
fn startup_file_completion_does_not_wait_for_unrelated_repaints() {
    let (_copy, project_json) = dual_led_copy();
    let mut h = Harness::builder().with_max_steps(4).with_size(egui::vec2(1000.0, 700.0)).build_ui_state(
        |ui, app: &mut PcbApp| {
            app.frame(ui);
            ui.ctx().request_repaint();
        },
        PcbApp::default().with_startup_project(project_json),
    );
    h.step();
    finish_file(&mut h);
    assert_eq!(h.state().session.project().unwrap().name, "Dual LED · transistor flasher");
    assert!(!h.state().files.busy());
    assert!(!h.state().home);
    assert!(!h.state().startup_open_pending);
    assert!(h.state().startup_reports.is_empty());
    assert!(!h.state().files.dirty(&h.state().session));
}

/// A project path named at startup opens without a native picker, in both the project folder
/// and the `project.json` entry point spellings. The completed open enters the editor, leaves
/// the project clean, and is remembered in desktop history like a recent-project reopen.
#[test]
fn a_startup_path_opens_the_project_without_a_picker() {
    for entry_point in [false, true] {
        let (_copy, project_json) = dual_led_copy();
        let path = if entry_point { project_json } else { project_json.parent().unwrap().to_owned() };
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| PcbApp::new(cc).with_startup_project(path.clone()));
        h.step();
        finish_file(&mut h);
        assert_eq!(h.state().session.project().unwrap().name, "Dual LED · transistor flasher");
        assert!(!h.state().home, "the opened project replaces Home");
        assert!(h.state().message.is_none());
        assert!(!h.state().startup_open_pending, "the completed startup open consumed its terminal-report flag");
        assert!(!h.state().files.dirty(&h.state().session));
        assert_eq!(h.state().files.recent.entries().len(), 1, "the startup open is remembered like a recents open");
    }
}

#[test]
fn startup_live_mcp_serves_the_opened_project_and_the_dialog_revokes_it() {
    use pcbcraft_mcp::{Backend, live::Remote};
    use std::time::{Duration, Instant};

    let (copy, project) = dual_led_copy();
    let connection = copy.path().join("editor.json");
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| {
        let mut app = PcbApp::new(cc).with_startup_project(project.clone());
        app.set_startup_live_mcp(connection.clone());
        app
    });
    h.step();
    finish_file(&mut h);
    assert!(h.state().session.project().is_some());
    assert!(connection.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(connection.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }

    let mut remote = Remote::from_connection_file(&connection).unwrap();
    let (send, replies) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        threads.spawn(|| send.send(remote.call("project.inspect", json!({}))).unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        let project = loop {
            h.step();
            if let Ok(result) = replies.try_recv() {
                break result.unwrap();
            }
            assert!(Instant::now() < deadline, "the live editor did not answer");
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(project["project"], h.state().session.inspect()["project"]);
    });

    h.state_mut().dialog = Dialog::LocalMcp { error: None, copied: false };
    // Lay out the dialog and process the click without waiting for the listener's repaints.
    h.run_steps(2);
    h.get_by_label("Disable connection").click();
    h.step();
    assert!(h.state().live_control.is_none());
    assert!(!connection.exists());
    assert!(remote.call("project.inspect", json!({})).is_err());
}

#[test]
fn startup_live_mcp_preserves_an_existing_file_and_keeps_the_connection_off() {
    let dir = tempfile::tempdir().unwrap();
    let connection = dir.path().join("editor.json");
    std::fs::write(&connection, "existing file").unwrap();
    let mut h = harness();
    h.state_mut().set_startup_live_mcp(connection.clone());
    h.run();
    assert!(h.state().live_control.is_none());
    assert_eq!(std::fs::read_to_string(connection).unwrap(), "existing file");
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Could not start the local MCP connection")));
    assert_eq!(h.state().startup_reports.len(), 1);
}

/// A board first shown after the schematic uses its own canvas to fit off-origin geometry.
#[test]
fn a_startup_project_fits_pcb_layout_when_first_shown() {
    use pcbcraft_engine::{board::setup::LayerPurpose, schematic::Point};

    fn click_until(h: &mut Harness<'_, PcbApp>, label: &str, ready: impl Fn(&Harness<'_, PcbApp>) -> bool) {
        h.get_by_label(label).click();
        // Other work can keep requesting frames after the view has switched.
        for _ in 0..16 {
            h.step();
            if ready(h) {
                return;
            }
        }
        panic!("{label}: workspace did not reach the expected state");
    }

    fn board_painted(h: &Harness<'_, PcbApp>) -> bool {
        let views = &h.state().views;
        views.hosts[&views.main]
            .layout
            .visible_views()
            .iter()
            .filter_map(|id| views.view(*id))
            .any(|view| view.workspace == Workspace::Board && view.camera.painted_rect().is_some())
    }

    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc");
    let mut session = pcbcraft_engine::Session::default();
    session.open_snapshot(pcbcraft_storage::preview(&fixture).unwrap());
    let project = session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let layer = board.layers().iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(0, 0), (120_000_000, 0), (120_000_000, 104_000_000), (0, 104_000_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    session
        .apply(
            pcbcraft_engine::ADD_DRAWING,
            &json!({"layer":layer,"points":corners.map(|p| json!({"x_nm":p.x_nm,"y_nm":p.y_nm})),
                "closed":true,"expected_revision":session.revision()}),
        )
        .unwrap();
    let archive = pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap();

    for choice in ["PCB Layout", "Open PCB Layout beside current view"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.pc");
        std::fs::write(&path, &archive).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1500., 900.)).build_eframe(|cc| PcbApp::new(cc).with_startup_project(path.clone()));
        h.step();
        finish_file(&mut h);
        assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
        if choice != "PCB Layout" {
            // A saved schematic arrangement can still be waiting for its first PCB paint.
            let saved = serde_json::to_vec(&h.state().arrangement_snapshot().unwrap()).unwrap();
            let app = h.state_mut();
            app.views.restore_state(&serde_json::from_slice(&saved).unwrap(), &app.session).unwrap();
            h.step();
        }
        click_until(&mut h, "Choose workspace", |h| h.query_by_label(choice).is_some());
        click_until(&mut h, choice, board_painted);
        let views = &h.state().views;
        let pcb = views.hosts[&views.main]
            .layout
            .visible_views()
            .iter()
            .filter_map(|id| views.view(*id))
            .find(|view| view.workspace == Workspace::Board)
            .unwrap();
        let camera = &pcb.camera;
        let rect = camera.painted_rect().unwrap();
        for corner in corners {
            let point = camera.screen(corner, rect);
            assert!(rect.shrink(6.).contains(point), "{choice}: outline corner {point:?} is outside {rect:?}");
        }
        if choice == "PCB Layout" {
            h.state_mut().views.active.camera.center_on(corners[0]);
            let camera = h.state().views.active.camera.saved_state();
            click_until(&mut h, "Choose workspace", |h| h.query_by_label("Schematic").is_some());
            click_until(&mut h, "Schematic", |h| h.state().views.active.workspace == Workspace::Schematic);
            click_until(&mut h, "Choose workspace", |h| h.query_by_label("PCB Layout").is_some());
            click_until(&mut h, "PCB Layout", |h| h.state().views.active.workspace == Workspace::Board && board_painted(h));
            assert_eq!(h.state().views.active.camera.saved_state(), camera);
        }
        assert!(!h.state().files.dirty(&h.state().session));
    }
}

/// A startup open of a path the loader refuses reports the ordinary open error in the status
/// bar, keeps the app on Home with no project loaded, and leaves Home's actions working.
#[test]
fn a_failed_startup_open_keeps_home_usable() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("gone");
    let connection = dir.path().join("editor.json");
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| {
        let mut app = PcbApp::new(cc).with_startup_project(missing.clone());
        app.set_startup_live_mcp(connection.clone());
        app
    });
    h.step();
    finish_file(&mut h);
    assert!(h.state().home, "a failed startup open keeps Home");
    assert!(h.state().session.project().is_none());
    assert!(h.state().live_control.is_none());
    assert!(!connection.exists());
    assert!(!h.state().startup_open_pending, "the failed startup open consumed its terminal-report flag once");
    let message = h.state().message.clone().unwrap();
    assert!(message.contains("Could not open") && message.contains(&missing.display().to_string()), "status error: {message}");
    // Handle the click without requiring the editor to settle within the idle frame budget.
    queue_click(&mut h, "New Schematic");
    h.step();
    assert!(h.state().session.project().is_some());
    assert!(!h.state().home);
}

/// A startup open whose worker cannot start has no later poll result to report: the setup
/// failure prints the same line once to the launching terminal, reports in the status bar,
/// and must not arm a report the poll can never deliver.
#[test]
fn a_startup_setup_failure_prints_once_to_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let fault = "Could not start opening the project: injected";
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| {
        let mut app = PcbApp::new(cc).with_startup_project(dir.path().join("gone"));
        app.files.open_setup_fault = Some(fault.to_owned());
        app
    });
    h.run();
    let state = h.state();
    assert!(state.home, "a setup failure keeps Home");
    assert_eq!(state.message.as_deref(), Some(fault), "the setup failure reports in the status bar");
    assert!(!state.startup_open_pending, "a setup failure must not wait for a poll result");
    assert_eq!(state.startup_reports.len(), 1, "the setup failure prints once to the terminal");
    assert_eq!(state.startup_reports[0], fault, "the printed line matches the status error");
}

/// The command line names paths relative to the launching directory: `.`, a bare `project.json`
/// and a bare `.pc` name must resolve to an absolute target with a parent and a name before the
/// ordinary open runs. An absolute path keeps its spelling.
#[test]
fn a_startup_path_resolves_before_the_open() {
    for spelling in [".", "./", "project.json", "board.pc"] {
        let resolved = PcbApp::resolve_startup_path(spelling.into());
        assert!(resolved.is_absolute(), "{spelling} resolves to an absolute path");
        assert!(resolved.file_name().is_some(), "{spelling} keeps a file name");
        assert!(resolved.parent().is_some_and(|parent| parent.exists()), "{spelling} keeps an existing parent");
    }
    let dir = tempfile::tempdir().unwrap();
    let absolute = dir.path().join("project.json");
    assert_eq!(PcbApp::resolve_startup_path(absolute.clone()), absolute, "an absolute path keeps its spelling");
}

/// Parent-directory lookup and archive loading both complete through the native worker.
/// Each case owns its fixture; no process-wide current-directory change races other tests.
#[test]
fn parent_directory_and_unicode_archive_startup_paths_open() {
    for archive in [false, true] {
        let (_copy, project_json) = dual_led_copy();
        let root = project_json.parent().unwrap();
        let path = if archive {
            let path = root.join("board with spaces — 電路.pc");
            let project = pcbcraft_storage::open(&project_json).unwrap();
            std::fs::write(&path, pcbcraft_engine::persistence::encode_packed(project).unwrap()).unwrap();
            path
        } else {
            std::fs::create_dir(root.join("child")).unwrap();
            root.join("child").join("..")
        };
        // Unix preserves `..` lexically. A first-frame canonicalize would resolve it here;
        // Windows' lexical GetFullPathNameW is allowed to remove it without disk lookup.
        #[cfg(unix)]
        if !archive {
            assert_eq!(PcbApp::resolve_startup_path(path.clone()).as_os_str(), path.as_os_str());
        }
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| PcbApp::new(cc).with_startup_project(path));
        h.step();
        finish_file(&mut h);
        assert_eq!(h.state().session.project().unwrap().name, "Dual LED · transistor flasher");
        assert!(!h.state().home);
        assert!(!h.state().startup_open_pending);
        assert!(h.state().startup_reports.is_empty());
        assert!(!h.state().files.dirty(&h.state().session));
    }
}

/// Drive, UNC and extended-length roots resolve lexically even when no share is reachable.
/// These tests deliberately stop before opening a remote path.
#[cfg(windows)]
#[test]
fn windows_startup_roots_do_not_need_a_filesystem_lookup() {
    for spelling in [r"C:\", r"\\pcbcraft-unreachable\share\", r"\\?\C:\", r"\\?\UNC\pcbcraft-unreachable\share\"] {
        let path = std::path::PathBuf::from(spelling);
        assert_eq!(PcbApp::resolve_startup_path(path.clone()), path);
    }
    let resolved = PcbApp::resolve_startup_path(r"C:board with spaces.pc".into());
    assert!(resolved.is_absolute());
    assert_eq!(resolved.file_name().unwrap(), "board with spaces.pc");
}

/// The resolved startup path reaches the ordinary open: `.` no longer fails as a nameless
/// project file. The launching directory holds no project, so the open reports its own error.
#[test]
fn a_relative_startup_path_reaches_the_open_resolved() {
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| PcbApp::new(cc).with_startup_project(".".into()));
    h.step();
    finish_file(&mut h);
    let message = h.state().message.clone().unwrap_or_default();
    assert!(!message.contains("Project file has no name"), "a relative startup path resolves before the open: {message}");
    assert!(!h.state().startup_open_pending);
}

/// Abandoning a stalled startup open clears its terminal-report arming: the abandon returns no
/// poll result, so a later ordinary open failure must not print as a startup failure. A refused
/// abandon leaves the arming alone.
#[test]
fn an_abandoned_startup_open_clears_the_terminal_report() {
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| PcbApp::new(cc));
    let revision = h.state().session.revision();
    let _late = h.state_mut().files.stall("open", Some("/stalled/project"), revision);
    h.state_mut().startup_open_pending = true;
    assert!(h.state_mut().stop_waiting_for_file(Some(u64::MAX)).is_err());
    assert!(h.state().files.busy(), "a stale job ID preserves the running open");
    assert!(h.state().startup_open_pending, "a stale job ID preserves the startup arming");
    h.state_mut().stop_waiting_for_file(None).unwrap();
    assert!(!h.state().startup_open_pending, "an abandoned startup open clears the arming");
    assert!(h.state().startup_reports.is_empty(), "abandoning prints nothing to the terminal");
    h.state_mut().report_startup_open(Some(&project_files::Update::Error("Could not open later".to_owned())));
    assert!(h.state().startup_reports.is_empty(), "a later open failure is not reported as a startup failure");
    h.state_mut().startup_open_pending = true;
    assert!(h.state_mut().stop_waiting_for_file(None).unwrap_err().contains("No file operation"));
    assert!(h.state().startup_open_pending, "a refused abandon leaves the arming alone");
}

/// The terminal-report arming must survive every frame whose file poll has no result yet:
/// the worker cannot finish in the frame that starts it, and its result usually lands
/// between frames, so no harness step can catch that window reliably. It is driven at the
/// frame seam instead: result-free frames leave the arming intact, and the first result of
/// any kind consumes it exactly once. The earlier shape consumed the arming on the starting
/// frame itself, so the error never reached the launching terminal; that regression lands
/// here, not on worker timing.
#[test]
fn the_terminal_report_survives_frames_without_a_file_result() {
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| PcbApp::new(cc));
    let app = h.state_mut();
    app.startup_open_pending = true;
    for _ in 0..4 {
        app.report_startup_open(None);
        assert!(app.startup_open_pending, "a frame whose poll has no result yet must leave the arming intact");
    }
    app.report_startup_open(Some(&project_files::Update::Message("Saved".to_owned())));
    assert!(!app.startup_open_pending, "a message result consumes the arming");
    app.report_startup_open(Some(&project_files::Update::Error("Could not open".to_owned())));
    assert!(!app.startup_open_pending, "the report happens once; a later error finds the arming already spent");
    assert!(app.startup_reports.is_empty(), "a later error after an ordinary message is not a startup failure");
    app.startup_open_pending = true;
    app.report_startup_open(Some(&project_files::Update::Error("Startup failed".to_owned())));
    app.report_startup_open(Some(&project_files::Update::Error("Later failed".to_owned())));
    assert_eq!(app.startup_reports.len(), 1, "the failed result prints once to the terminal");
    assert_eq!(app.startup_reports[0], "Startup failed");
    app.startup_open_pending = true;
    app.report_startup_open(Some(&project_files::Update::Opened));
    assert!(!app.startup_open_pending, "an opened result consumes the arming too");
}

/// A command-line target whose final component is a symlink to a project folder or `.pc`
/// archive opens as its target would, and history records the resolved target. The ordinary
/// loader resolves only the parent and refuses the final symlink.
#[cfg(unix)]
#[test]
fn symlinked_folder_and_archive_startup_targets_open() {
    for archive in [false, true] {
        let (_copy, project_json) = dual_led_copy();
        let root = pcbcraft_storage::plain_path_if_equivalent(project_json.parent().unwrap().canonicalize().unwrap());
        let target = if archive {
            let path = root.parent().unwrap().join("board.pc");
            let project = pcbcraft_storage::open(&project_json).unwrap();
            std::fs::write(&path, pcbcraft_engine::persistence::encode_packed(project).unwrap()).unwrap();
            path
        } else {
            root.clone()
        };
        let link = root.parent().unwrap().join(if archive { "link.pc" } else { "link" });
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| PcbApp::new(cc).with_startup_project(link));
        h.step();
        finish_file(&mut h);
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        assert_eq!(h.state().session.project().unwrap().name, "Dual LED · transistor flasher");
        assert!(!h.state().home);
        assert!(!h.state().startup_open_pending);
        assert!(h.state().startup_reports.is_empty());
        assert_eq!(h.state().files.recent.entries()[0].path, target, "history records the resolved target");
    }
}

/// The editor can name the location of the open copy, so two folders of the same project are
/// distinguishable. Untitled projects and another document have no location; unsaved edits keep
/// the path because the document identity does not change.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_open_project_reports_its_location_for_display() {
    let (_copy, project_json) = dual_led_copy();
    let root = project_json.parent().unwrap().to_owned();
    let expected = pcbcraft_storage::plain_path_if_equivalent(root.canonicalize().unwrap());
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| PcbApp::new(cc).with_startup_project(root.clone()));
    h.run();
    finish_file(&mut h);
    assert_eq!(h.state().session.project().unwrap().name, "Dual LED · transistor flasher");
    {
        let state = h.state();
        assert_eq!(state.files.location(&state.session).as_deref(), Some(expected.to_str().unwrap()));
        assert!(state.files.has_location(&state.session));
        assert!(state.files.arrangement_location(&state.session).is_some());
    }

    // An unsaved edit keeps document identity, so the path stays visible for the copy.
    h.state_mut().session.apply("project.rename", &serde_json::json!({"name":"Renamed copy"})).unwrap();
    {
        let state = h.state();
        assert!(state.files.dirty(&state.session), "the rename is unsaved");
        assert_eq!(state.files.location(&state.session).as_deref(), Some(expected.to_str().unwrap()));
    }

    // A new, unsaved project has no file location even though a project is open.
    h.state_mut().session.apply("project.new", &serde_json::json!({})).unwrap();
    let state = h.state();
    assert_eq!(state.files.location(&state.session), None);
    assert!(!state.files.has_location(&state.session));
}

/// The status bar escapes non-ASCII path characters into ASCII `\u{...}` escapes so a CJK path
/// cannot fail to rasterise in the fixed UI font, while the recorded location stays untouched.
#[test]
fn a_unicode_path_is_escaped_only_for_status_display() {
    assert_eq!(super::status_path("/tmp/電路/board.pc"), "/tmp/\\u{96fb}\\u{8def}/board.pc");
    assert_eq!(super::status_path("/tmp/plain/board.pc"), "/tmp/plain/board.pc");
}

/// Two different paths must never collapse to the same display text: differently encoded
/// characters stay distinct, and an ASCII `\u{...}` sequence in a literal path is doubled.
#[test]
fn unicode_paths_stay_distinguishable_in_the_status_display() {
    let tokyo = super::status_path("/projects/東京/board.pc");
    let osaka = super::status_path("/projects/大阪/board.pc");
    let literal = super::status_path("/projects/\\u{6771}/board.pc");
    assert_ne!(tokyo, osaka, "the escape must keep different Unicode folders apart");
    assert!(tokyo.is_ascii() && osaka.is_ascii(), "the fixed UI font receives ASCII escapes");
    assert_eq!(tokyo, "/projects/\\u{6771}\\u{4eac}/board.pc");
    assert_eq!(osaka, "/projects/\\u{5927}\\u{962a}/board.pc");
    assert_eq!(literal, "/projects/\\\\u{6771}/board.pc");
    assert_ne!(tokyo, literal, "a literal escape sequence must not collide with an encoded character");
}
