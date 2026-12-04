//! Real editor interactions, queue authority and authenticated MCP discovery.
use super::*;
use egui_kittest::{Harness, kittest::Queryable};

#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
mod native_detached;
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
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"toolbar:Connect:Bus"})).unwrap_err().contains("disabled"));
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"toolbar:Connect:Wire"}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Wire { .. })));
    command(&mut h, "ui.key", json!({"window":0,"key":"Escape"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert!(h.state().views.active.schematic.tool.is_none());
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
        app.dialog = crate::Dialog::Preferences(crate::preferences::PreferencesWindow::at_shortcuts(app.preferences));
    }),
    ("new_library", |h| h.state_mut().dialog = crate::Dialog::NewLibrary(Default::default())),
    ("report_issue", |h| h.state_mut().open_report()),
    ("component_table", |h| h.state_mut().open_component_table()),
    ("no_connect_check", |h| h.state_mut().inspect_no_connects()),
    ("sheet", |h| {
        let app = h.state_mut();
        app.begin_sheet_edit(app.views.active.id(), pcbcraft_engine::sheets::CREATE_SHEET, None);
    }),
    ("text", |h| h.state_mut().begin_text()),
    ("net_label", |h| h.state_mut().begin_net_label(pcbcraft_engine::net_labels::Style::Local)),
    ("kicad_import", |h| h.state_mut().dialog = crate::Dialog::KiCadImport(crate::kicad_import_ui::Status::Failed("Unreadable file".into()))),
    ("rules", |h| h.state_mut().begin_rules()),
    ("board_rules", |h| h.state_mut().begin_board_rules()),
    ("annotate", |h| {
        let app = h.state_mut();
        app.begin_annotation(app.views.active.id()).unwrap();
    }),
    ("board_update", |h| {
        let app = h.state_mut();
        app.begin_board_update(app.views.active.id()).unwrap();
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

/// Wait for a named click's accepted UI pass before inspecting or sending more input.
fn click_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    command(h, "ui.click", json!({"window":0,"target":{"handle":handle}})).unwrap();
    assert_eq!(finish(h)["state"], "completed");
    h.run();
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
                assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"toolbar:Route:menu:Pair"})).unwrap_err().contains("disabled"));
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

/// A selected straight track can be checked and located through named controls. Removing
/// derived pours at the same revision disables the old finding and yields unavailable evidence.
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

    // Changing the analytic method must revoke the old marker immediately, not wait for a
    // new job. The next click reuses the exact reference layer and net, never edits the board.
    click_handle(&mut h, "reference_copper:method");
    click_handle(&mut h, "reference_copper:method:finished_material");
    let state = h.state();
    assert!(state.views.active.board.reference_check.location(&state.session, target, selection).is_none());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    let mut finished_request = request.clone();
    finished_request["method"] = json!("finished_material");
    let finished = execute(&mut h, CHECK, finished_request);
    let geometry = &finished["reference_copper"]["references"][0]["geometry"];
    assert_eq!(geometry["method"], "projected_track_capsule_finished_material", "{finished}");
    assert_eq!(geometry["fill_basis"], "ready", "{finished}");
    assert_eq!(geometry["state"], "uncovered", "{finished}");
    click_handle(&mut h, "reference_copper:check");
    let deadline = Instant::now() + Duration::from_secs(5);
    while command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err() {
        assert!(Instant::now() < deadline, "Finished copper result did not expose a range");
        tick(&mut h);
        std::thread::yield_now();
    }
    click_handle(&mut h, &locate);
    let state = h.state();
    let marker = state.views.active.board.reference_check.location(&state.session, target, selection).unwrap();
    assert_eq!(json!(marker.bounds_nm), geometry["findings"][0]["bounds_nm"]);
    assert_eq!(state.session.revision(), revision);
    assert_eq!(encode_documents(state.session.snapshot().unwrap()).unwrap(), before);
    h.get_by_label("Modeled finished copper only. Return connections are not checked.");

    // Keep the finished-material method and the selected track active through unfill.
    execute(&mut h, UNFILL_ZONES, json!({"board":board}));
    let state = h.state();
    assert!(state.views.active.board.reference_check.open);
    assert_eq!(state.views.active.board.tracks.selected, [track].into());
    assert!(state.views.active.board.reference_check.location(&state.session, target, selection).is_none());
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    let unfilled = execute(&mut h, CHECK, request.clone());
    assert_eq!(unfilled["reference_copper"]["references"][0]["status"], "unavailable");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click_handle(&mut h, "reference_copper:method");
    click_handle(&mut h, "reference_copper:method:zone_fill");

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

/// Properties distinguishes a successful pour with no retained copper from Remove pours.
/// A policy edit also retires its old witness while the same track stays selected.
#[test]
fn named_zone_policy_reports_empty_ready_fill_and_retires_reference_witness() {
    use pcbcraft_engine::{
        ADD_TRACKS, REFILL_ZONES, UNFILL_ZONES,
        board::{
            fill::RemovalReason,
            reference_check::CHECK,
            zones::{Options, SET_ZONE},
        },
        persistence::encode_documents,
    };

    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 1050.));
    let project = h.state().session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let zone = view.zones()[0].id;
    let remove_unconnected = Options { remove_unconnected_islands: true, ..view.zones()[0].options.clone() };
    let (front, net) = (view.zones()[0].layer, view.zones()[0].net);
    let back = view.setup().unwrap().copper_stack().last().unwrap().layer;
    let edit = |h: &mut Harness<'_, PcbApp>, id, mut params: Value| {
        if !matches!(id, REFILL_ZONES | UNFILL_ZONES) {
            params["expected_revision"] = json!(h.state().session.revision());
        }
        h.state_mut().session.execute(id, &params).unwrap()
    };
    let points = [[-3_000_000, -3_000_000], [3_000_000, -3_000_000], [3_000_000, -1_000_000], [-3_000_000, -1_000_000]]
        .map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}));
    edit(&mut h, SET_ZONE, json!({"board":target.board,"zone":zone,"points":points}));
    edit(
        &mut h,
        ADD_TRACKS,
        json!({"board":target.board,"layer":back,"width_nm":250000,
        "points":[{"x_nm":-1_000_000,"y_nm":-2_000_000},{"x_nm":1_000_000,"y_nm":-2_000_000}]}),
    );
    let track = h.state().session.project().unwrap().board_view(target).unwrap().tracks()[0].id;
    let select_zone = |h: &mut Harness<'_, PcbApp>| {
        let view = &mut h.state_mut().views.active.board;
        view.tracks.selected.clear();
        view.zones.selected = Some(zone.to_string());
        view.properties_collapsed = false;
        h.run();
    };
    let select_track = |h: &mut Harness<'_, PcbApp>| {
        let view = &mut h.state_mut().views.active.board;
        view.zones.selected = None;
        view.tracks.selected = [track].into();
        h.run();
    };
    let ready = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().board_view(target).unwrap().filled_zones().unwrap().unwrap();
    let refill = |h: &mut Harness<'_, PcbApp>| {
        edit(h, REFILL_ZONES, json!({"board":target.board}));
        h.run();
    };
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    refill(&mut h);
    select_zone(&mut h);
    h.get_by_label("Filled copper");
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let request = json!({"board":target.board,"track":track,"references":{"above":{"layer":front,"net":net}}});
    let retained = edit(&mut h, CHECK, request.clone());
    let geometry = &retained["reference_copper"]["references"][0]["geometry"];
    assert_eq!(geometry["state"], "covered", "{retained}");
    let [group] = geometry["matching"].as_array().unwrap().as_slice() else { panic!("one floating group: {retained}") };
    assert_eq!(json!(zone), group["zone"]);
    let section = format!("reference_copper:matching:{front}");
    let id = group["component"]["floating"].as_u64().unwrap();
    let witness = format!("{section}:zone-only:{id}");
    let select_check = |h: &mut Harness<'_, PcbApp>| {
        click_handle(h, "reference_copper:check");
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.state().views.active.board.reference_check.pending() {
            assert!(Instant::now() < deadline, "Reference check did not finish");
            tick(h);
            std::thread::yield_now();
        }
    };
    select_track(&mut h);
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    click_handle(&mut h, "reference_copper:layer");
    click_handle(&mut h, &format!("reference_copper:layer:{front}"));
    click_handle(&mut h, "reference_copper:net");
    click_handle(&mut h, &format!("reference_copper:net:{net}"));
    select_check(&mut h);
    click_handle(&mut h, &section);
    h.get_by_label("Zone-only groups have no modeled pad, track, via or arc copper.");
    assert!(h.query_by_label("Copper groups include modeled pad, track, via or arc copper.").is_none());
    h.get_by_label("Finished connectivity is not verified.");
    h.get_by_role_and_label(egui::accesskit::Role::Button, &format!("Show zone-only group {id} overlap"));
    click_handle(&mut h, &witness);
    let location = |h: &Harness<'_, PcbApp>| {
        let selection = Some(crate::board_reference_check::Selection::Track { id: track, layer: back });
        h.state().views.active.board.reference_check.location(&h.state().session, target, selection)
    };
    assert_eq!(json!(location(&h).unwrap().bounds_nm), group["bounds_nm"]);

    // Exercise the Properties control with the zone selected, as a user would.
    select_zone(&mut h);
    let toggle = format!("zone_properties:{}:{zone}:remove_unconnected_islands", h.state().views.active.id().0);
    click_handle(&mut h, &toggle);
    assert_eq!(h.state().session.revision(), revision + 1);
    refill(&mut h);
    let fill = ready(&h);
    let record = fill.zones.iter().find(|row| row.id == zone).unwrap();
    assert!(record.islands.is_empty());
    let [removed] = record.removed.as_slice() else { panic!("one removed island: {:?}", record.removed) };
    assert_eq!(removed.reason, RemovalReason::Unconnected);
    h.get_by_label("No retained copper");

    select_track(&mut h);
    assert!(location(&h).is_none());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":section})).is_err());
    select_check(&mut h);
    let no_fill = edit(&mut h, CHECK, request.clone());
    let geometry = &no_fill["reference_copper"]["references"][0]["geometry"];
    assert_eq!(geometry["state"], "uncovered", "{no_fill}");
    let findings = geometry["findings"].as_array().unwrap();
    let index = findings.iter().position(|finding| finding["kind"] == "no_zone_fill").unwrap();
    let gap = format!("reference_copper:locate:{front}:{index}");
    click_handle(&mut h, &gap);
    let marker = location(&h).unwrap();
    assert_eq!(marker.marker, crate::board_reference_check::Marker::Finding);
    assert_eq!(json!(marker.bounds_nm), findings[index]["bounds_nm"]);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":section})).is_err());
    let removed_generation = no_fill["reference_copper"]["fill_generation"].as_u64().unwrap();
    assert_eq!(h.state().session.revision(), revision + 1);

    // Keep the selected route and active locator. Hold only fill computation so the real
    // app-bar Undo and its automatic refill exercise both Pending and Ready in order.
    h.state_mut().views.active.board.fills.pause_queue = true;
    click_handle(&mut h, "button:Undo");
    assert_eq!(h.state().session.revision(), revision + 2);
    assert!(h.state().views.active.board.reference_check.open);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    let retired = |h: &mut Harness<'_, PcbApp>| {
        assert!(location(h).is_none());
        for handle in [&gap, &section] {
            assert!(command(h, "ui.at", json!({"window":0,"handle":handle})).is_err());
        }
    };
    retired(&mut h);
    h.get_by_label("The board or fill changed. Check again before using the result.");
    let captured_pending = edit(&mut h, CHECK, request.clone());
    assert_eq!(captured_pending["reference_copper"]["references"][0]["status"], "pending");
    assert!(captured_pending["reference_copper"]["fill_generation"].is_null());
    select_check(&mut h);
    let pending_copy = captured_pending["reference_copper"]["references"][0]["reason"].as_str().unwrap();
    h.get_by_label(pending_copy);
    retired(&mut h);

    h.state_mut().views.active.board.fills.pause_queue = false;
    h.run();
    let restored = edit(&mut h, CHECK, request);
    assert_ne!(restored["reference_copper"]["fill_generation"].as_u64().unwrap(), removed_generation);
    assert_eq!(restored["reference_copper"]["references"], retained["reference_copper"]["references"]);
    h.get_by_label(pending_copy); // The earlier check remains an observation, not a subscription.
    retired(&mut h);
    select_check(&mut h);
    h.get_by_label("Retained zone fill spans the whole projection.");
    assert!(h.query_by_label(pending_copy).is_none());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":gap})).is_err());
    if command(&mut h, "ui.at", json!({"window":0,"handle":witness})).is_err() {
        click_handle(&mut h, &section);
    }
    click_handle(&mut h, &witness);
    let marker = location(&h).unwrap();
    assert_eq!(marker.marker, crate::board_reference_check::Marker::MaterialWitness);
    assert_eq!(json!(marker.bounds_nm), group["bounds_nm"]);
    assert_eq!(marker.zone, Some(zone));
    assert_eq!(h.state().session.revision(), revision + 2);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);

    // Repeat the Properties policy edit via the shared command without switching selection.
    // Before rendering, only the source change can invalidate the just-located witness.
    edit(&mut h, SET_ZONE, json!({"board":target.board,"zone":zone,"options":remove_unconnected}));
    let state = h.state();
    let board = state.session.project().unwrap().board_view(target).unwrap();
    assert_eq!(
        PcbApp::reference_check_selection(&state.views.active.board, board),
        Some(crate::board_reference_check::Selection::Track { id: track, layer: back })
    );
    assert_eq!(state.session.revision(), revision + 3);
    assert!(location(&h).is_none());
    h.run();
    retired(&mut h);
    h.get_by_label("The board or fill changed. Check again before using the result.");

    // Restore the retained fill to finish the Properties comparison with Remove pours.
    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    refill(&mut h);
    click_handle(&mut h, "reference_copper:close");
    select_zone(&mut h);
    h.get_by_label("Filled copper");
    edit(&mut h, UNFILL_ZONES, json!({"board":target.board}));
    h.run();
    h.get_by_label("Unfilled");
    assert_eq!(h.state().session.revision(), revision + 4);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Zone Properties reports removed islands separately when the same successful pour retains copper.
#[test]
fn named_zone_policy_reports_one_removed_island_with_retained_copper() {
    use pcbcraft_engine::{
        REFILL_ZONES,
        board::{
            fill::INSPECT_FILL,
            zones::{ADD_ZONE, Connection, Options, SET_ZONE},
        },
        net_labels,
        persistence::encode_documents,
    };

    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 1050.));
    let project = h.state().session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let (zone, front) = (view.zones()[0].id, view.zones()[0].layer);
    let edit = |h: &mut Harness<'_, PcbApp>, id, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().session.execute(id, &params).unwrap()
    };
    let rectangle =
        |left, right, top, bottom| [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}));
    let added = edit(&mut h, net_labels::ADD, json!({"name":"DIVIDER","style":"global","x_nm":-50_000_000,"y_nm":0}));
    let divider = &added["project"]["net_registry"]["nets"].as_array().unwrap().iter().find(|net| net["name"] == "DIVIDER").unwrap()["id"];
    // Exclude the left pad, then cut across the zone so only the right island has a same-net pad.
    edit(&mut h, SET_ZONE, json!({"board":target.board,"zone":zone,"points":rectangle(2_000_000,13_000_000,-2_000_000,2_000_000)}));
    edit(
        &mut h,
        ADD_ZONE,
        json!({"board":target.board,"layer":front,"net":divider,"points":rectangle(4_000_000,6_000_000,-3_000_000,3_000_000),
            "options":Options { priority: 10, connection: Connection::Solid, ..Options::default() }}),
    );
    let refill = |h: &mut Harness<'_, PcbApp>| {
        h.state_mut().session.execute(REFILL_ZONES, &json!({"board":target.board})).unwrap();
        h.run();
    };
    let inspect = |h: &mut Harness<'_, PcbApp>| {
        let status = command(h, INSPECT_FILL, json!({"board":target.board})).unwrap();
        assert_eq!(status["revision"], json!(h.state().session.revision()));
        let fill = &status["zone_fill"]["result"];
        assert_eq!(fill["state"], "ready", "{status}");
        fill["zones"].as_array().unwrap().iter().find(|row| row["id"] == json!(zone)).unwrap().clone()
    };
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    let board = &mut h.state_mut().views.active.board;
    board.zones.selected = Some(zone.to_string());
    board.properties_collapsed = false;
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    refill(&mut h);
    let ordinary = inspect(&mut h);
    assert_eq!(ordinary["islands"], 2, "{ordinary}");
    assert_eq!(ordinary["removed"], json!([]), "{ordinary}");
    h.get_by_label("Filled copper");
    assert!(h.query_by_label("1 island removed").is_none());
    assert_eq!(h.state().session.revision(), revision);

    let toggle = format!("zone_properties:{}:{zone}:remove_unconnected_islands", h.state().views.active.id().0);
    click_handle(&mut h, &toggle);
    assert_eq!(h.state().session.revision(), revision + 1);
    let edited = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    refill(&mut h);
    let mixed = inspect(&mut h);
    assert_eq!(mixed["islands"], 1, "{mixed}");
    let [removed] = mixed["removed"].as_array().unwrap().as_slice() else { panic!("expected one removed island: {mixed}") };
    assert_eq!(removed["reason"], "unconnected", "{mixed}");
    h.get_by_label("Filled copper");
    h.get_by_label("1 island removed");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), edited);

    h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
    refill(&mut h);
    assert_eq!(inspect(&mut h), ordinary);
    h.get_by_label("Filled copper");
    assert!(h.query_by_label("1 island removed").is_none());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Two retained islands from one authored zone give two local witnesses. When both become
/// wrong-net findings under another expected net, both actions must still be distinguishable.
#[test]
fn named_reference_distinguishes_two_islands_of_one_zone() {
    use pcbcraft_engine::{
        ADD_TRACKS, REFILL_ZONES, UNFILL_ZONES,
        board::{
            reference_check::CHECK,
            zones::{ADD_ZONE, SET_ZONE},
        },
        net_labels,
        persistence::encode_documents,
    };

    let mut h = crate::tests::fill_harness();
    h.set_size(egui::vec2(1600., 1100.));
    let project = h.state().session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let ground_zone = view.zones()[0].id;
    let (front, ground) = (view.zones()[0].layer, view.zones()[0].net);
    let back = view.setup().unwrap().copper_stack().last().unwrap().layer;
    let edit = |h: &mut Harness<'_, PcbApp>, id, mut params: Value| {
        if !matches!(id, REFILL_ZONES | UNFILL_ZONES) {
            params["expected_revision"] = json!(h.state().session.revision());
        }
        h.state_mut().session.execute(id, &params).unwrap()
    };
    let rectangle =
        |left, right, top, bottom| [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x_nm, y_nm]| json!({"x_nm":x_nm,"y_nm":y_nm}));
    let new_net = edit(&mut h, net_labels::ADD, json!({"name":"DIVIDER","style":"global","x_nm":-50_000_000,"y_nm":0}));
    let divider = new_net["project"]["net_registry"]["nets"].as_array().unwrap().iter().find(|net| net["name"] == "DIVIDER").unwrap()["id"]
        .as_str()
        .unwrap()
        .parse::<uuid::Uuid>()
        .unwrap();
    edit(&mut h, SET_ZONE, json!({"board":target.board,"zone":ground_zone,"points":rectangle(-3_000_000,3_000_000,-2_800_000,-1_200_000)}));
    edit(
        &mut h,
        ADD_ZONE,
        json!({"board":target.board,"layer":front,"net":divider,
        "points":rectangle(-400_000,400_000,-3_300_000,-700_000),"options":{"priority":10,"connection":"solid","thermal_gap_nm":300_000,"spoke_width_nm":300_000,"min_island_area_nm2":0,"remove_unconnected_islands":false}}),
    );
    edit(
        &mut h,
        ADD_TRACKS,
        json!({"board":target.board,"layer":back,"width_nm":250_000,
        "points":[{"x_nm":-2_000_000,"y_nm":-2_000_000},{"x_nm":2_000_000,"y_nm":-2_000_000}]}),
    );
    edit(&mut h, REFILL_ZONES, json!({"board":target.board}));
    let view = h.state().session.project().unwrap().board_view(target).unwrap();
    let track = view.tracks()[0].id;
    let ground_name = view.reference_net_names().find(|row| row.id == ground).unwrap().name.to_owned();
    let fill = view.filled_zones().unwrap().unwrap();
    assert_eq!(fill.zones.iter().find(|row| row.id == ground_zone).unwrap().islands.len(), 2);
    let report = |h: &mut Harness<'_, PcbApp>, net| {
        let report = edit(h, CHECK, json!({"board":target.board,"track":track,"references":{"above":{"layer":front,"net":net}}}));
        let geometry = report["reference_copper"]["references"][0]["geometry"].clone();
        assert_eq!(geometry["state"], "uncovered", "{report}");
        geometry
    };
    let matched = report(&mut h, ground);
    let foreign = report(&mut h, divider);
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.state_mut().views.active.board.tracks.selected = [track].into();
    h.run();
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    click_handle(&mut h, "reference_copper:layer");
    click_handle(&mut h, &format!("reference_copper:layer:{front}"));
    let choose = |h: &mut Harness<'_, PcbApp>, net| {
        click_handle(h, "reference_copper:net");
        click_handle(h, &format!("reference_copper:net:{net}"));
        click_handle(h, "reference_copper:check");
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.state().views.active.board.reference_check.pending() {
            assert!(Instant::now() < deadline, "Reference check did not finish");
            tick(h);
            std::thread::yield_now();
        }
    };
    choose(&mut h, ground);
    assert!(h.query_by_label("Reveal DIVIDER zone").is_some(), "an unambiguous single range keeps its label");
    let section = format!("reference_copper:matching:{front}");
    click_handle(&mut h, &section);
    let [a, b] = matched["matching"].as_array().unwrap().as_slice() else { panic!("expected two distinct groups: {matched}") };
    assert_ne!(a["component"], b["component"]);
    let selection = Some(crate::board_reference_check::Selection::Track { id: track, layer: back });
    let location = |h: &Harness<'_, PcbApp>| h.state().views.active.board.reference_check.location(&h.state().session, target, selection);
    let locate = |h: &mut Harness<'_, PcbApp>, handle: &str, bounds: &Value| {
        h.state_mut().views.active.board.set_layer(&front.to_string(), false, Some(false));
        h.run();
        click_handle(h, handle);
        let marker = location(h).unwrap();
        assert_eq!(json!(marker.bounds_nm), *bounds);
        assert_eq!(marker.zone, Some(ground_zone));
        assert_eq!(marker.layer, front);
        assert!(!h.state().views.active.board.hidden_layers.contains(&front.to_string()));
        assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
        marker.marker
    };
    for group in [a, b] {
        assert_eq!(group["zone"], json!(ground_zone));
        let id = group["component"]["floating"].as_u64().unwrap();
        assert_eq!(locate(&mut h, &format!("{section}:zone-only:{id}"), &group["bounds_nm"]), crate::board_reference_check::Marker::MaterialWitness);
    }
    choose(&mut h, divider);
    let findings: Vec<_> = foreign["findings"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(_, f)| f["kind"] == "wrong_net" && f["zone"] == json!(ground_zone))
        .collect();
    let [(i, left), (j, right)] = findings.as_slice() else { panic!("expected two wrong-net findings from the same outline: {foreign}") };
    assert_ne!(left["bounds_nm"], right["bounds_nm"]);
    for (index, finding) in [(*i, *left), (*j, *right)] {
        let handle = format!("reference_copper:locate:{front}:{index}");
        assert_eq!(locate(&mut h, &handle, &finding["bounds_nm"]), crate::board_reference_check::Marker::Finding);
    }
    for range in [1, 2] {
        let label = format!("Reveal {ground_name} zone · range {range} of 2");
        assert!(h.query_by_label(&label).is_some(), "same-zone findings must have distinguishable labels");
        assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("button:{label}")})).is_ok());
    }
    edit(&mut h, UNFILL_ZONES, json!({"board":target.board}));
    assert!(location(&h).is_none());
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":format!("reference_copper:locate:{front}:{i}")})).is_err());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Build the four-layer transition through authored commands, including an accepted signal-net
/// route and two retained reference zones. The nominated via is not on either signal leg.
fn transition_fixture(session: &mut pcbcraft_engine::Session) -> (uuid::Uuid, uuid::Uuid, uuid::Uuid, uuid::Uuid) {
    use pcbcraft_engine::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL, REFILL_ZONES,
        SET_BOARD_SETUP, SET_FOOTPRINT_TRANSFORM, board::zones::ADD_ZONE, net_labels, nets,
    };
    let edit = |session: &mut pcbcraft_engine::Session, id, mut params: Value| {
        if id != REFILL_ZONES {
            params["expected_revision"] = json!(session.revision());
        }
        session.execute(id, &params).unwrap_or_else(|error| panic!("{id}: {error}"))
    };
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    let rectangle = |x0, y0, x1, y1| [point(x0, y0), point(x1, y0), point(x1, y1), point(x0, y1)];
    let project = session.inspect()["project"].clone();
    let board = &project["boards"][0]["id"];
    let sheet = &project["sheets"][0]["id"];
    let scope = json!({"kind":"board","id":board});
    edit(session, INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":4}));
    let setup = session.inspect()["project"]["board"]["setup"].clone();
    let layers: Vec<_> =
        setup["stackup"]["strata"].as_array().unwrap().iter().filter(|row| row["kind"] == "copper").map(|row| &row["layer"]).collect();
    let [front, plane_a, plane_b, back] = layers.as_slice() else { panic!("four copper layers expected") };
    let outline = &setup["layers"].as_array().unwrap().iter().find(|row| row["purpose"] == "outline").unwrap()["id"];
    edit(session, ADD_DRAWING, json!({"board":board,"layer":outline,"points":rectangle(0, 0, 30_000_000, 20_000_000),"closed":true}));
    for (index, (x, y, pth)) in
        [(5_000_000, 10_000_000, false), (25_000_000, 10_000_000, false), (7_000_000, 12_000_000, true)].into_iter().enumerate()
    {
        edit(session, PLACE_SYMBOL, json!({"sheet":sheet,"definition":"resistor","x_nm":0,"y_nm":index as i64 * 12_700_000}));
        let current = session.inspect();
        let reference = format!("R{}", index + 1);
        let symbol = current["project"]["schematic"]["symbols"].as_array().unwrap().iter().find(|symbol| symbol["reference"] == reference).unwrap();
        let center_x = x + if index == 1 {
            525_000
        } else if pth {
            -1_270_000
        } else {
            -525_000
        };
        edit(
            session,
            PLACE_FOOTPRINT,
            json!({"board":board,"sheet":sheet,"symbol":symbol["id"],"definition":if pth { "header-1x02-254" } else { "resistor-0402" },"mapping":{"1":"2","2":"1"},"x_nm":center_x,"y_nm":y}),
        );
        if index == 1 {
            let placed = session.inspect();
            let footprint =
                placed["project"]["board"]["footprints"].as_array().unwrap().iter().find(|fp| fp["component"] == symbol["component_id"]).unwrap();
            edit(
                session,
                SET_FOOTPRINT_TRANSFORM,
                json!({"board":board,"footprint":footprint["id"],"x_nm":center_x,"y_nm":y,"rotation":0,"side":"back"}),
            );
        }
        let pin = symbol["pins"].as_array().unwrap().iter().find(|pin| pin["number"] == "1").unwrap();
        edit(
            session,
            net_labels::ADD,
            json!({"sheet":sheet,"style":"local","name":if pth { "GND" } else { "SIG" },"x_nm":pin["x_nm"],"y_nm":pin["y_nm"]}),
        );
        if index != 0 {
            edit(session, nets::PROMOTE, json!({"board":board,"sheet":sheet,"anchor":{"symbol":symbol["id"],"terminal":"1"}}));
        }
    }
    let net_state = session.inspect();
    let gnd = &net_state["project"]["net_registry"]["nets"].as_array().unwrap().iter().find(|net| net["name"] == "GND").unwrap()["id"];
    edit(session, INITIALIZE_UPDATE_BASELINE, json!({"board":board}));
    let signal_at = point(15_000_000, 10_000_000);
    let nominee_at = point(15_000_000, 11_500_000);
    edit(
        session,
        ADD_TRACKS,
        json!({"board":board,"layer":front,"points":[point(5_000_000,10_000_000),signal_at,point(25_000_000,10_000_000)],"width_nm":250_000,"layer_changes":[{"at":1,"layer":back}],"via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    for (layer, points) in
        [(plane_a, rectangle(4_000_000, 9_000_000, 23_000_000, 13_000_000)), (plane_b, rectangle(12_000_000, 7_000_000, 27_000_000, 13_000_000))]
    {
        edit(
            session,
            ADD_ZONE,
            json!({"board":board,"layer":layer,"net":gnd,"points":points,"options":{"connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,"min_island_area_nm2":0,"remove_unconnected_islands":false}}),
        );
    }
    let net_target = json!({"kind":"persistent","project":project["id"],"scope":scope,"net":gnd});
    edit(session, ADD_VIA, json!({"board":board,"at":nominee_at,"target":net_target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let profile = uuid::Uuid::from_u128(1);
    edit(
        session,
        SET_BOARD_SETUP,
        json!({"board":board,"setup":setup,"reference_intent":{"profiles":[{"id":profile,"name":"Signal references","signals":[{"signal_layer":front,"below":{"layer":plane_a,"net":gnd}},{"signal_layer":back,"above":{"layer":plane_b,"net":gnd}}]}]}}),
    );
    edit(session, REFILL_ZONES, json!({"board":board}));
    let state = session.inspect();
    let via_at = |at| {
        serde_json::from_value(state["project"]["boards"][0]["vias"].as_array().unwrap().iter().find(|via| via["at"] == at).unwrap()["id"].clone())
            .unwrap()
    };
    (serde_json::from_value(board.clone()).unwrap(), profile, via_at(signal_at), via_at(nominee_at))
}

/// Open a packed board in a fresh editor, reveal an actual wrong-net outline, and repair
/// it through ordinary Properties. Auto-pour must not silently refresh the reference report.
#[test]
fn cold_reference_reveal_repairs_wrong_net_zone_through_properties() {
    use pcbcraft_engine::{
        ADD_TRACKS, Session,
        board::{
            reference_check::CHECK,
            zones::{ADD_ZONE, Connection, Options, SET_ZONE},
        },
        net_labels, nets,
        persistence::{encode_documents, encode_packed},
    };

    let mut source = Session::default();
    source.execute("project.new", &json!({"name":"Reference zone repair","create_board":true})).unwrap();
    let (board, profile, _, _) = transition_fixture(&mut source);
    let target = source.project().unwrap().board_target().unwrap();
    let view = source.project().unwrap().board_view(target).unwrap();
    let front = view.setup().unwrap().copper_stack().next().unwrap().layer;
    let reference = view.reference_intent().profile(profile).unwrap().signal(front).unwrap().below.unwrap();
    let ground = view.zones().iter().find(|zone| zone.layer == reference.layer).unwrap().clone();
    let edit = |s: &mut Session, id, mut params: Value| {
        params["expected_revision"] = json!(s.revision());
        s.execute(id, &params).unwrap();
    };
    edit(&mut source, net_labels::ADD, json!({"style":"local","name":"VCC","x_nm":30000000,"y_nm":30000000}));
    let label = source.project().unwrap().net_labels().last().unwrap().object_id();
    edit(&mut source, nets::PROMOTE, json!({"anchor":{"net_label":label}}));
    let nets = source.project().unwrap().inspect_net_registry().unwrap();
    let net = nets["nets"].as_array().unwrap().iter().find(|row| row["name"] == "VCC").unwrap()["id"].clone();
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    edit(&mut source, SET_ZONE, json!({"board":board,"zone":ground.id,"options":Options {priority:1,..ground.options}}));
    edit(&mut source, ADD_TRACKS, json!({"board":board,"layer":front,"width_nm":250000,"points":[point(8000000,10700000),point(12000000,10700000)]}));
    edit(
        &mut source,
        ADD_ZONE,
        json!({"board":board,"layer":reference.layer,"net":net,
        "points":[point(9500000,2000000),point(10750000,2000000),point(10750000,18000000),point(9500000,18000000)],
        "options":Options{connection:Connection::Solid,priority:10,..Options::default()}}),
    );
    let snapshot = source.snapshot().unwrap();
    let view = snapshot.board_view(target).unwrap();
    let zone = view.zones().iter().find(|zone| json!(zone.net) == net).unwrap().id;
    let track = view.tracks().iter().find(|track| track.layer == front && track.start.y_nm == 10700000).unwrap().id;
    let original = encode_documents(snapshot.clone()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = pcbcraft_storage::plain_path_if_equivalent(dir.path().canonicalize().unwrap()).join("reference-split.pc");
    let archive = encode_packed(snapshot).unwrap();
    std::fs::write(&path, &archive).unwrap();

    let mut h = crate::tests::startup_harness();
    h.set_size(egui::vec2(1600., 1050.));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    command(&mut h, "file.open", json!({"path":path})).unwrap();
    let wait = |h: &mut Harness<'_, PcbApp>, condition: &dyn Fn(&PcbApp) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition(h.state()) {
            assert!(Instant::now() < deadline, "editor operation did not finish");
            tick(h);
            std::thread::yield_now();
        }
        h.run();
    };
    wait(&mut h, &|app| !app.files.busy());
    assert_eq!(h.state().files.inspect(&h.state().session)["last"]["status"], "succeeded");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    let view = h.state().views.active.id().0;
    command(&mut h, "view.set_workspace", json!({"view":view,"workspace":"board"})).unwrap();
    h.run();
    let view = h.state().views.active.id().0;
    let opening = h.state().session.history_root_revision();
    let revision = h.state().session.revision();
    let pick = |h: &mut Harness<'_, PcbApp>, x, y| {
        let at = project(h, view, x, y).unwrap();
        assert_eq!(at["uncovered"], true, "{at}");
        command(h, "ui.click", json!({"window":0,"layout":at["layout"],"target":{"x":at["x"],"y":at["y"]}})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        h.run();
    };
    let fresh = |app: &PcbApp| app.session.project().unwrap().board_view(target).unwrap().completed_zone_fill().is_some();
    wait(&mut h, &fresh);
    let see_reference = format!("board_layer:{view}:{}:visibility", reference.layer);
    click_handle(&mut h, &see_reference);
    assert!(h.state().views.active.board.hidden_layers.contains(&reference.layer.to_string()));
    pick(&mut h, 9000000, 10700000);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    click_handle(&mut h, "reference_copper:profile");
    click_handle(&mut h, &format!("reference_copper:profile:{profile}"));
    let check = |h: &mut Harness<'_, PcbApp>| {
        click_handle(h, "reference_copper:check");
        wait(h, &|app| !app.views.active.board.reference_check.pending());
    };
    let oracle = |h: &mut Harness<'_, PcbApp>| {
        let revision = h.state().session.revision();
        command(h, CHECK, json!({"board":board,"track":track,"profile":profile,"expected_revision":revision})).unwrap()["reference_copper"].clone()
    };
    check(&mut h);
    let before = oracle(&mut h);
    let row = &before["references"][0];
    assert_eq!(row["reference"], json!(reference));
    assert_eq!(row["geometry"]["state"], "uncovered", "{before}");
    let findings = row["geometry"]["findings"].as_array().unwrap();
    let wrong = findings.iter().position(|f| f["kind"] == "wrong_net" && f["zone"] == json!(zone)).unwrap();
    let locate = format!("reference_copper:locate:{}:{wrong}", reference.layer);
    h.get_by_label("Reveal VCC zone");
    click_handle(&mut h, &locate);
    let location = |app: &PcbApp| {
        let view = &app.views.active.board;
        let board = app.session.project().unwrap().board_view(target).unwrap();
        view.reference_check.location(&app.session, target, PcbApp::reference_check_selection(view, board))
    };
    let marker = location(h.state()).unwrap();
    assert_eq!(marker.zone, Some(zone));
    assert_eq!(json!(marker.bounds_nm), findings[wrong]["bounds_nm"]);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    assert!(!h.state().views.active.board.hidden_layers.contains(&reference.layer.to_string()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    // Pick the far edge, not an edge adjacent to the local gap. A witness-only zoom
    // cannot expose this editable outline without additional camera movement.
    let far_edge = (10_125_000, 2_000_000);
    pick(&mut h, far_edge.0, far_edge.1);
    assert!(h.state().views.active.board.zones.selection().contains(&zone));
    let priority = format!("zone_properties:{view}:{zone}:priority");
    replace_named_text(&mut h, &priority, "0");
    assert_eq!(h.state().session.revision(), revision);
    command(&mut h, "ui.key", json!({"window":0,"key":"Enter"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.history_root_revision(), opening);
    wait(&mut h, &fresh);
    // Compare authored documents to the result of precisely one ordinary zone change.
    let mut expected = Session::default();
    expected.open_snapshot(source.snapshot().unwrap());
    let mut options = expected.project().unwrap().board_view(target).unwrap().zones().iter().find(|row| row.id == zone).unwrap().options.clone();
    options.priority = 0;
    edit(&mut expected, SET_ZONE, json!({"board":board,"zone":zone,"options":options}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), encode_documents(expected.snapshot().unwrap()).unwrap());
    pick(&mut h, 9000000, 10700000);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    assert!(location(h.state()).is_none());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    h.get_by_label("The board or fill changed. Check again before using the result.");
    check(&mut h);
    h.get_by_label("Retained zone fill spans the whole projection.");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    let after = oracle(&mut h);
    assert_eq!(after["profile"], json!(profile));
    assert_eq!(after["references"][0]["reference"], json!(reference));
    assert_eq!(after["references"][0]["geometry"]["state"], "covered", "{after}");
    assert_ne!(before["fill_generation"], after["fill_generation"]);
    click_handle(&mut h, "button:Undo");
    wait(&mut h, &fresh);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), original);
    assert!(location(h.state()).is_none());
    check(&mut h);
    h.get_by_label("Reveal VCC zone");
    assert_eq!(oracle(&mut h)["references"], before["references"]);
    assert_eq!(std::fs::read(&path).unwrap(), archive);
}

/// One representative per side is not a complete component comparison if an advisory
/// scan ran out of work. A real fill must preserve Covered independently of that summary.
#[test]
fn named_reference_two_sides_withhold_group_summary_on_incomplete_evidence() {
    use pcbcraft_engine::{
        ADD_DRAWING, ADD_TRACKS, ADD_VIA, REFILL_ZONES, SET_BOARD_SETUP,
        board::{
            reference_check::CHECK,
            setup::LayerPurpose,
            zones::{ADD_ZONE, Connection, Options},
        },
        persistence::encode_documents,
    };
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600., 1050.));
    let mut s = pcbcraft_engine::Session::default();
    s.execute("project.new", &json!({"create_board":true})).unwrap();
    let target = s.project().unwrap().board_target().unwrap();
    let board = target.board;
    let profile = uuid::Uuid::from_u128(0x2644);
    let point = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
    let rect = |x, y, w| [point(x, y), point(x + w, y), point(x + w, y + w), point(x, y + w)];
    let edit = |s: &mut pcbcraft_engine::Session, command, mut params: Value| {
        if command != REFILL_ZONES {
            params["expected_revision"] = json!(s.revision());
        }
        s.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
    };
    edit(&mut s, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"board":board,"copper_layers":4}));
    edit(&mut s, pcbcraft_engine::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":0,"y_nm":0}));
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let net: uuid::Uuid =
        serde_json::from_value(registry["nets"].as_array().unwrap().iter().find(|row| row["name"] == "GND").unwrap()["id"].clone()).unwrap();
    let current = s.project().unwrap().board_view(target).unwrap();
    let outline = current.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let setup = current.setup().unwrap().clone();
    let [above, signal, below, _]: [uuid::Uuid; 4] = setup.copper_stack().map(|copper| copper.layer).collect::<Vec<_>>().try_into().unwrap();
    edit(&mut s, ADD_DRAWING, json!({"board":board,"layer":outline,"closed":true,"points":rect(-2000000,-2000000,23000000)}));
    edit(&mut s, ADD_TRACKS, json!({"board":board,"layer":signal,"width_nm":250000,"points":[point(6000000,6000000),point(18000000,18000000)]}));
    let track = s.project().unwrap().board_view(target).unwrap().tracks().iter().find(|track| track.start.y_nm == 6000000).unwrap().id;
    let options = Options { connection: Connection::Solid, ..Options::default() };
    let belt = [point(4_000_000, 3_000_000), point(19_400_000, 18_400_000), point(18_400_000, 19_400_000), point(3_000_000, 4_000_000)];
    for layer in [above, below] {
        edit(&mut s, ADD_ZONE, json!({"board":board,"layer":layer,"net":net,"options":options,"points":belt}));
    }
    edit(
        &mut s,
        SET_BOARD_SETUP,
        json!({"board":board,"setup":setup,"reference_intent":{"profiles":[{"id":profile,"name":"Diagonal references","signals":[{"signal_layer":signal,"above":{"layer":above,"net":net},"below":{"layer":below,"net":net}}]}]}}),
    );
    let add_island = |s: &mut pcbcraft_engine::Session, i: i64| {
        let x = 6_500_000 + i % 8 * 400_000;
        let y = 13_000_000 + i / 8 * 500_000;
        edit(s, ADD_ZONE, json!({"board":board,"layer":below,"net":net,"options":options,"points":rect(x,y,150000)}));
    };
    for i in 0..32 {
        add_island(&mut s, i);
    }
    let via_target = json!({"kind":"persistent","project":target.project,"scope":{"kind":"board","id":board},"net":net});
    h.state_mut().session.open_snapshot(s.snapshot().unwrap());
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let view = h.state().views.active.id().0;
    command(&mut h, "view.set_workspace", json!({"view":view,"workspace":"board"})).unwrap();
    h.run();
    let view = h.state().views.active.id().0;
    click_handle(&mut h, &format!("board_layer:{view}:{signal}:activate"));
    let at = project(&mut h, view, 12_000_000, 12_000_000).unwrap();
    assert_eq!(at["uncovered"], true, "{at}");
    command(&mut h, "ui.click", json!({"window":0,"layout":at["layout"],"target":{"x":at["x"],"y":at["y"]}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    click_handle(&mut h, "reference_copper:profile");
    click_handle(&mut h, &format!("reference_copper:profile:{profile}"));
    let check = |h: &mut Harness<'_, PcbApp>| {
        edit(&mut h.state_mut().session, REFILL_ZONES, json!({"board":board}));
        h.run();
        click_handle(h, "reference_copper:check");
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.state().views.active.board.reference_check.pending() {
            assert!(Instant::now() < deadline, "Check did not finish");
            tick(h);
            std::thread::yield_now();
        }
        h.run();
        let revision = h.state().session.revision();
        let report =
            command(h, CHECK, json!({"board":board,"track":track,"profile":profile,"expected_revision":revision})).unwrap()["reference_copper"]
                .clone();
        assert_eq!(report["profile"], json!(profile));
        assert!(report["fill_generation"].is_u64());
        let rows = report["references"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (row, (side, layer)) in rows.iter().zip([("above", above), ("below", below)]) {
            assert_eq!(row["side"], side);
            assert_eq!(row["reference"], json!({"layer":layer,"net":net}));
            assert_eq!(row["geometry"]["method"], "projected_track_capsule_zone_fill");
            assert_eq!(row["geometry"]["state"], "covered", "{report}");
            assert_eq!(row["geometry"]["matching"].as_array().unwrap().len(), 1);
        }
        report
    };
    let same = "Same modeled fill group on both sides. Finished connectivity is not verified.";
    let different = "Different modeled fill groups. Finished connectivity is not verified.";
    let omitted = "Some findings or matching groups were omitted.";
    let disconnected = check(&mut h);
    h.get_by_label(different);
    assert_ne!(
        disconnected["references"][0]["geometry"]["matching"][0]["component"],
        disconnected["references"][1]["geometry"]["matching"][0]["component"]
    );
    edit(
        &mut h.state_mut().session,
        ADD_VIA,
        json!({"board":board,"at":point(4_500_000,4_500_000),"via_diameter_nm":600000,"via_drill_nm":300000,"target":via_target}),
    );
    let common = check(&mut h);
    h.get_by_label(same);
    assert!(h.query_by_label(omitted).is_none());
    let first = &common["references"][0];
    let second = &common["references"][1];
    assert_eq!(first["geometry"]["matching"][0]["component"], second["geometry"]["matching"][0]["component"]);
    assert_eq!(second["geometry"]["evidence_truncated"], false);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    add_island(&mut h.state_mut().session, 32);
    h.run();
    h.get_by_label("The board or fill changed. Check again before using the result.");
    assert!(h.query_by_label(same).is_none());
    let truncated = check(&mut h);
    assert_ne!(truncated["fill_generation"], common["fill_generation"]);
    assert_eq!(&truncated["references"][0], first);
    let mut expected = second.clone();
    expected["geometry"]["evidence_truncated"] = json!(true);
    assert_eq!(truncated["references"][1], expected);
    assert!(h.query_by_label(same).is_none() && h.query_by_label(different).is_none());
    h.get_by_label(omitted);
    let witness = &expected["geometry"]["matching"][0];
    let group = witness["component"]["copper"].as_u64().unwrap();
    let section = format!("reference_copper:matching:{below}");
    click_handle(&mut h, &section);
    click_handle(&mut h, &format!("{section}:copper:{group}"));
    let app = h.state();
    let state = &app.views.active.board;
    let board_view = app.session.project().unwrap().board_view(target).unwrap();
    let marker = state.reference_check.location(&app.session, target, PcbApp::reference_check_selection(state, board_view)).unwrap();
    assert_eq!(marker.layer, below);
    assert_eq!(json!(marker.zone), witness["zone"]);
    assert_eq!(json!(marker.bounds_nm), witness["bounds_nm"]);
    click_handle(&mut h, "button:Undo");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    assert_eq!(check(&mut h)["references"], common["references"]);
    h.get_by_label(same);
}

/// A physical layer rename changes its title, not its saved default, profile binding or copper.
/// A current locator nevertheless requires a check against the new authored revision.
#[test]
fn named_reference_layer_rename_preserves_profile_and_rechecks_current_fill() {
    use pcbcraft_engine::{SET_BOARD_SETUP, board::reference_check::CHECK, persistence::encode_documents};

    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600., 1050.));
    h.state_mut().run("project.new", &json!({"name":"Layer identity control","create_board":true}));
    let (board, profile, _, _) = transition_fixture(&mut h.state_mut().session);
    let snapshot = h.state().session.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let view = snapshot.board_view(target).unwrap();
    let signal_layer = view.setup().unwrap().copper_stack().next().unwrap().layer;
    let track = view.tracks().iter().find(|track| track.layer == signal_layer).unwrap().id;
    let reference = view.reference_intent().profile(profile).unwrap().signal(signal_layer).unwrap().below.unwrap();
    let mut intent = json!(view.reference_intent());
    intent["plane_defaults"] = json!([reference]);
    let app = h.state_mut();
    let setup = app.session.inspect()["project"]["board"]["setup"].clone();
    let base_name = setup["layers"].as_array().unwrap().iter().find(|row| row["id"] == json!(reference.layer)).unwrap()["name"].as_str().unwrap();
    let renamed = "Ground reference inner";
    app.session
        .execute(SET_BOARD_SETUP, &json!({"board":board,"setup":setup,"reference_intent":intent,"expected_revision":app.session.revision()}))
        .unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let view_id = h.state().views.active.id().0;
    command(&mut h, "view.set_workspace", json!({"view":view_id,"workspace":"board"})).unwrap();
    h.state_mut().browser.open = false;
    h.run();
    let view_id = h.state().views.active.id().0;
    let at = project(&mut h, view_id, 9_000_000, 10_000_000).unwrap();
    assert_eq!(at["uncovered"], true, "{at}");
    command(&mut h, "ui.click", json!({"window":0,"layout":at["layout"],"target":{"x":at["x"],"y":at["y"]}})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    click_handle(&mut h, "reference_copper:profile");
    click_handle(&mut h, &format!("reference_copper:profile:{profile}"));

    let oracle = |h: &mut Harness<'_, PcbApp>| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = h.state().session.zone_fill_status(target).unwrap();
            let state = &status["zone_fill"]["result"]["state"];
            if state == "ready" {
                break;
            }
            assert!(state == "pending" && Instant::now() < deadline, "{status}");
            tick(h);
            std::thread::yield_now();
        }
        let revision = h.state().session.revision();
        command(h, CHECK, json!({"board":board,"track":track,"profile":profile,"expected_revision":revision})).unwrap()["reference_copper"].clone()
    };
    let locate = format!("reference_copper:locate:{}:0", reference.layer);
    let location = |h: &Harness<'_, PcbApp>| {
        let app = h.state();
        let state = &app.views.active.board;
        let board = app.session.project().unwrap().board_view(target).unwrap();
        state.reference_check.location(&app.session, target, PcbApp::reference_check_selection(state, board))
    };
    let click_check_and_locate = |h: &mut Harness<'_, PcbApp>, name: &str, expected: &Value| {
        click_handle(h, "reference_copper:check");
        let deadline = Instant::now() + Duration::from_secs(5);
        while command(h, "ui.at", json!({"window":0,"handle":locate})).is_err() {
            assert!(Instant::now() < deadline, "Reference locator was not published");
            tick(h);
            std::thread::yield_now();
        }
        h.get_by_label(&format!("Below · {name}"));
        h.get_by_label("Expected net: GND");
        click_handle(h, &locate);
        let marker = location(h).unwrap();
        assert_eq!(marker.layer, reference.layer);
        assert_eq!(json!(marker.bounds_nm), expected["references"][0]["geometry"]["findings"][0]["bounds_nm"]);
        assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    };
    let before = oracle(&mut h);
    assert_eq!(before["profile"], json!(profile));
    assert_eq!(before["references"][0]["reference"], json!(reference));
    assert_eq!(before["references"][0]["geometry"]["findings"][0]["kind"], "missing_expected");
    click_check_and_locate(&mut h, base_name, &before);
    let revision = h.state().session.revision();
    let opening = h.state().session.history_root_revision();
    let fill_before = h.state().session.zone_fill_status(target).unwrap()["zone_fill"]["result"].clone();
    assert!(fill_before["zones"].as_array().unwrap().iter().any(|zone| zone["layer"] == json!(reference.layer) && zone["islands"] == 1));
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click_handle(&mut h, &format!("board_layers:{view_id}:setup"));
    replace_named_text(&mut h, &format!("board_setup:layer:{}:name", reference.layer), renamed);
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    click_handle(&mut h, "button:Apply board setup");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.history_root_revision(), opening);
    assert_eq!(h.state().views.active.id().0, view_id);
    assert!(h.state().views.active.board.reference_check.open);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    assert!(location(&h).is_none() && command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    h.get_by_label("The board or fill changed. Check again before using the result.");

    let updated = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let path = snapshot.board_document_path().unwrap();
    assert_eq!(bytes.keys().collect::<Vec<_>>(), updated.keys().collect::<Vec<_>>());
    assert_eq!(bytes.keys().filter(|key| bytes[*key] != updated[*key]).collect::<Vec<_>>(), [&path]);
    let mut old_board: Value = serde_json::from_slice(&bytes[&path]).unwrap();
    let new_board: Value = serde_json::from_slice(&updated[&path]).unwrap();
    let layer = old_board["setup"]["layers"].as_array_mut().unwrap().iter_mut().find(|row| row["id"] == json!(reference.layer)).unwrap();
    assert_eq!(layer["name"], base_name);
    layer["name"] = json!(renamed);
    assert_eq!(new_board, old_board, "a name-only edit must preserve all authored identity and copper");
    let after = oracle(&mut h);
    assert_ne!(after["fill_generation"].as_u64().unwrap(), before["fill_generation"].as_u64().unwrap());
    assert_eq!(h.state().session.zone_fill_status(target).unwrap()["zone_fill"]["result"], fill_before);
    assert_eq!(after["references"], before["references"]);
    assert!(location(&h).is_none() && command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    click_check_and_locate(&mut h, renamed, &after);
    assert!(h.query_by_label(&format!("Below · {base_name}")).is_none());
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), updated);

    click_handle(&mut h, "button:Undo");
    assert_eq!(h.state().session.revision(), revision + 2);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    assert!(location(&h).is_none());
    let restored = oracle(&mut h);
    assert_eq!(restored["references"], before["references"]);
    click_check_and_locate(&mut h, base_name, &restored);
}

/// Named native input selects a saved profile and explicit return via, locates engine evidence,
/// preserves edit selection, and revokes its marker on a different selection or the same-revision unfill.
#[test]
fn named_reference_transition_uses_the_selected_vias_and_current_fill() {
    use pcbcraft_engine::{UNFILL_ZONES, board::reference_check::transition::CHECK, persistence::encode_documents, schematic::Point};

    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600., 1050.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    assert!(h.state().message.is_none());
    let (board, profile, signal, nominee) = transition_fixture(&mut h.state_mut().session);
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let request = json!({"board":board,"signal_via":signal,"return_via":nominee,"profile":profile,"expected_revision":revision});
    let expected = h.state_mut().session.execute(CHECK, &request).unwrap();
    let contact = &expected["reference_transition"]["return_contact"];
    assert_eq!(contact["status"], "direct_both", "{expected}");
    let side = &contact["sides"][0];
    let layer = side["reference"]["layer"].as_str().unwrap();
    let locate = format!("reference_copper:transition:return:locate:{}:{}:{layer}", side["track"].as_str().unwrap(), side["side"].as_str().unwrap());

    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_workspace", &json!({"view":view,"workspace":"board"})).unwrap();
    h.state_mut().browser.open = false;
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let camera = &mut h.state_mut().views.active.camera;
    camera.center_on(Point { x_nm: 15_000_000, y_nm: 10_000_000 });
    camera.set_zoom(1.);
    h.state_mut().views.active.board.set_layer(layer, false, Some(false));
    h.run();
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    // Opening Layout can switch document tabs; project through the now-visible board view.
    let view = h.state().views.active.id().0;
    let select = |h: &mut Harness<'_, PcbApp>, y_nm, via| {
        let projected = project(h, view, 15_000_000, y_nm).unwrap();
        assert_eq!(projected["uncovered"], true, "{projected}");
        command(h, "ui.click", json!({"window":0,"layout":projected["layout"],"target":{"x":projected["x"],"y":projected["y"]}})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        h.run();
        assert_eq!(h.state().views.active.board.tracks.selected, [via].into());
    };
    select(&mut h, 11_500_000, nominee);
    let nominate = format!("reference_copper:transition:return:nominate:{nominee}");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"reference_copper:transition:"})).unwrap();
    assert!(handles["handles"].as_array().unwrap().iter().any(|entry| entry["name"] == nominate && entry["enabled"] == true), "{handles}");
    click_handle(&mut h, &nominate);
    select(&mut h, 10_000_000, signal);
    let picker = "reference_copper:transition:profile";
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"reference_copper:check"})).unwrap_err().contains("disabled"));
    click_handle(&mut h, picker);
    click_handle(&mut h, &format!("{picker}:{profile}"));
    let check_and_locate = |h: &mut Harness<'_, PcbApp>| {
        click_handle(h, "reference_copper:check");
        let deadline = Instant::now() + Duration::from_secs(5);
        while command(h, "ui.at", json!({"window":0,"handle":locate})).is_err() {
            assert!(Instant::now() < deadline, "Transition result did not expose expected contact location");
            tick(h);
            std::thread::yield_now();
        }
        click_handle(h, &locate);
    };
    check_and_locate(&mut h);
    h.get_by_label("Two straight end contacts found in ordinary routed copper.");
    h.get_by_label("Filled-zone branches and full signal topology were not checked.");
    h.get_by_label("Net-assignment source: accepted board. Terminal continuity was not checked.");
    assert!(h.query_by_label("Signal net (schematic name or UUID): SIG").is_some(), "cold transition must resolve the captured signal name");
    assert_eq!(h.query_all_by_label("Expected net: GND").count(), 2, "both cold transition legs must use their captured reference name");
    let location = |h: &Harness<'_, PcbApp>| {
        let state = h.state();
        let view = &state.views.active;
        let target = view.board.target.unwrap();
        let board = state.session.project().unwrap().board_view(target).unwrap();
        view.board.reference_check.location(&state.session, target, PcbApp::reference_check_selection(&view.board, board))
    };
    let marker = location(&h).unwrap();
    assert_eq!(json!(marker.bounds_nm), side["contact"]["bounds_nm"]);
    assert_eq!(json!(marker.zone), side["piece"]["zone"]);
    assert_eq!(marker.layer.to_string(), layer);
    let view = &h.state().views.active;
    assert!(!view.board.hidden_layers.contains(layer));
    assert!(view.camera.shows(crate::board_canvas::reference_range_rect(&view.camera, egui::Rect::ZERO, marker.bounds_nm)));
    assert_eq!(view.board.tracks.selected, [signal].into());

    click_handle(&mut h, "reference_copper:transition:return:clear");
    assert!(location(&h).is_none());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    select(&mut h, 11_500_000, nominee);
    click_handle(&mut h, &nominate);
    select(&mut h, 10_000_000, signal);
    check_and_locate(&mut h);
    assert!(location(&h).is_some());
    select(&mut h, 11_500_000, nominee);
    assert!(location(&h).is_none());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    select(&mut h, 10_000_000, signal);
    check_and_locate(&mut h);
    h.state_mut().session.execute(UNFILL_ZONES, &json!({"board":board})).unwrap();
    assert!(location(&h).is_none());
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Real native file replacement drops a located result even when the new file preserves all
/// geometry and UUIDs. The renamed profile must be selected and checked against the fresh fill.
#[test]
fn named_reference_profile_rechecks_after_opening_renamed_native_copy() {
    use pcbcraft_engine::{
        REFILL_ZONES, SET_BOARD_SETUP,
        board::reference_check::CHECK,
        persistence::{decode_packed, encode_documents},
    };

    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600., 1050.));
    h.state_mut().run("project.new", &json!({"name":"Reference opening control","create_board":true}));
    let (board, profile, _, _) = transition_fixture(&mut h.state_mut().session);
    let snapshot = h.state().session.snapshot().unwrap();
    let target = snapshot.board_target().unwrap();
    let view = snapshot.board_view(target).unwrap();
    let front = view.setup().unwrap().copper_stack().next().unwrap().layer;
    let track = view.tracks().iter().find(|track| track.layer == front).unwrap().id;
    let reference = view.reference_intent().profile(profile).unwrap().signal(front).unwrap().below.unwrap();
    let original = "Signal references";
    let renamed = "Renamed signal references";
    let setup = json!(view.setup().unwrap());
    let mut renamed_intent = json!(view.reference_intent());
    renamed_intent["profiles"][0]["name"] = json!(renamed);

    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    let dir = tempfile::tempdir().unwrap();
    let base = pcbcraft_storage::plain_path_if_equivalent(dir.path().canonicalize().unwrap());
    let a = base.join("reference-original.pc");
    let b = base.join("reference-renamed.pc");
    let file = |h: &mut Harness<'_, PcbApp>, cmd, path: &std::path::Path| {
        let params = if cmd == "file.open" { json!({"path":path}) } else { json!({"path":path,"format":"archive"}) };
        let started = command(h, cmd, params).unwrap();
        let operation = &started["file"]["operation"];
        assert!(operation["id"].is_u64(), "{started}");
        let deadline = Instant::now() + Duration::from_secs(10);
        while h.state().files.busy() {
            assert!(Instant::now() < deadline, "file operation did not finish");
            tick(h);
            std::thread::yield_now();
        }
        h.run();
        let status = h.state().files.inspect(&h.state().session);
        assert_eq!(status["last"]["id"], operation["id"]);
        assert_eq!(status["last"]["status"], "succeeded", "{status}");
        assert_eq!(status["location"]["path"], json!(path));
    };
    file(&mut h, "file.save_as", &a);
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .execute(SET_BOARD_SETUP, &json!({"board":board,"setup":setup,"reference_intent":renamed_intent,"expected_revision":revision}))
        .unwrap();
    file(&mut h, "file.save_as", &b);
    let archive_a = std::fs::read(&a).unwrap();
    let archive_b = std::fs::read(&b).unwrap();
    let doc_a = decode_packed(&archive_a).unwrap().documents;
    let doc_b = decode_packed(&archive_b).unwrap().documents;
    let board_path = snapshot.board_document_path().unwrap();
    let changed: Vec<_> = doc_a.keys().filter(|path| doc_a[*path] != doc_b[*path]).collect();
    assert_eq!(changed, [&board_path]);
    let normalized = std::str::from_utf8(&doc_b[&board_path]).unwrap().replace(renamed, original);
    assert_eq!(normalized.as_bytes(), doc_a[&board_path]);

    let locate = format!("reference_copper:locate:{}:0", reference.layer);
    let selection = Some(crate::board_reference_check::Selection::Track { id: track, layer: front });
    let location = |h: &Harness<'_, PcbApp>| h.state().views.active.board.reference_check.location(&h.state().session, target, selection);
    let check = |h: &mut Harness<'_, PcbApp>, name| {
        h.state_mut().session.execute(REFILL_ZONES, &json!({"board":board})).unwrap();
        let revision = h.state().session.revision();
        let report =
            h.state_mut().session.execute(CHECK, &json!({"board":board,"track":track,"profile":profile,"expected_revision":revision})).unwrap();
        let row = &report["reference_copper"]["references"][0];
        assert_eq!(row["geometry"]["state"], "uncovered", "{report}");
        assert_eq!(row["geometry"]["findings"][0]["kind"], "missing_expected");
        let id = h.state().views.active.id().0;
        command(h, "view.set_workspace", json!({"view":id,"workspace":"board"})).unwrap();
        h.state_mut().browser.open = false;
        h.run();
        let id = h.state().views.active.id().0;
        let at = project(h, id, 9_000_000, 10_000_000).unwrap();
        assert_eq!(at["uncovered"], true, "{at}");
        command(h, "ui.click", json!({"window":0,"layout":at["layout"],"target":{"x":at["x"],"y":at["y"]}})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        h.run();
        assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
        click_handle(h, "tab:Analyze");
        click_handle(h, "toolbar:Checks:Reference copper");
        assert!(location(h).is_none() && command(h, "ui.at", json!({"window":0,"handle":locate})).is_err());
        assert!(command(h, "ui.at", json!({"window":0,"handle":"reference_copper:check"})).unwrap_err().contains("disabled"));
        let picker = "reference_copper:profile";
        click_handle(h, picker);
        h.get_by_label(name);
        click_handle(h, &format!("{picker}:{profile}"));
        click_handle(h, "reference_copper:check");
        let deadline = Instant::now() + Duration::from_secs(5);
        while command(h, "ui.at", json!({"window":0,"handle":locate})).is_err() {
            assert!(Instant::now() < deadline, "fresh result did not expose the gap");
            tick(h);
            std::thread::yield_now();
        }
        click_handle(h, &locate);
        assert_eq!(json!(location(h).unwrap().bounds_nm), row["geometry"]["findings"][0]["bounds_nm"]);
        assert_eq!(h.state().session.revision(), revision);
        row.clone()
    };

    file(&mut h, "file.open", &a);
    let before = check(&mut h, original);
    let opening = h.state().session.history_root_revision();
    file(&mut h, "file.open", &b);
    assert_ne!(h.state().session.history_root_revision(), opening);
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    assert!(location(&h).is_none());
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":locate})).is_err());
    assert_eq!(before, check(&mut h, renamed));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), doc_b);
    assert_eq!(std::fs::read(a).unwrap(), archive_a);
    assert_eq!(std::fs::read(b).unwrap(), archive_b);
}

/// All prefix matches are actionable, and a real split invalidates even a still-active UUID.
#[test]
fn named_reference_net_picker_reaches_every_match_and_revalidates_lineage() {
    use pcbcraft_engine::{ADD_TRACKS, CONNECT_PINS, DELETE_WIRE, INITIALIZE_BOARD_SETUP, MOVE_TRACKS, PLACE_SYMBOL, net_labels};

    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1600., 850.));
    let edit = |h: &mut Harness<'_, PcbApp>, command, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().session.execute(command, &params).unwrap();
    };
    h.state_mut().run("project.new", &json!({"create_board":true}));
    assert!(h.state().message.is_none());
    edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    for i in 0..4 {
        edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":i*25_400_000,"y_nm":0}));
    }
    let (pins, at) = {
        let symbols = h.state().session.project().unwrap().symbols();
        let pins = symbols.iter().map(|symbol| json!({"symbol":symbol.id(),"terminal":"1"})).collect::<Vec<_>>();
        (pins, symbols[0].pins()[0])
    };
    edit(&mut h, CONNECT_PINS, json!({"from":pins[0],"to":pins[1]}));
    edit(&mut h, CONNECT_PINS, json!({"from":pins[1],"to":pins[2]}));
    let middle = h.state().session.project().unwrap().wires().last().unwrap().id();
    edit(&mut h, CONNECT_PINS, json!({"from":pins[2],"to":pins[3]}));
    edit(&mut h, net_labels::ADD, json!({"name":"GND","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let gnd_label = h.state().session.project().unwrap().net_labels()[0].object_id();
    for (i, suffix) in ('A'..='L').enumerate() {
        edit(&mut h, net_labels::ADD, json!({"name":format!("GND_{suffix}"),"style":"global","x_nm":i as i64*2_540_000,"y_nm":25_400_000}));
    }
    let (board, front, back, nets) = {
        let project = h.state().session.project().unwrap();
        let view = project.boards().next().unwrap();
        let mut layers = view.setup().unwrap().copper_stack();
        let nets = view.reference_net_names().map(|row| (row.id, row.name.to_owned())).collect::<Vec<_>>();
        (view.target.board, layers.next().unwrap().layer, layers.next().unwrap().layer, nets)
    };
    assert_eq!(nets.len(), 13);
    let gnd = nets.iter().find(|(_, name)| name == "GND").unwrap().0;
    let gnd_row = format!("reference_copper:net:{gnd}");
    edit(&mut h, ADD_TRACKS, json!({"board":board,"layer":back,"width_nm":250000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":3000000,"y_nm":0}]}));
    let track = h.state().session.project().unwrap().boards().next().unwrap().tracks()[0].id;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.views.active.switch(crate::editor_view::Workspace::Board, &app.session);
    app.views.active.board.tracks.selected.insert(track);
    app.live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    app.automation.observing = true;
    h.run();
    click_handle(&mut h, "tab:Analyze");
    click_handle(&mut h, "toolbar:Checks:Reference copper");
    click_handle(&mut h, "reference_copper:layer");
    click_handle(&mut h, &format!("reference_copper:layer:{front}"));

    let key = |h: &mut Harness<'_, PcbApp>, key| {
        command(h, "ui.key", json!({"window":0,"key":key})).unwrap();
        assert_eq!(finish(h)["state"], "completed");
        h.run();
    };
    let page = |h: &mut Harness<'_, PcbApp>| -> std::collections::BTreeSet<String> {
        command(h, "ui.handles", json!({"window":0,"prefix":"reference_copper:net:"})).unwrap()["handles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| {
                let name = row["name"].as_str()?;
                uuid::Uuid::parse_str(name.strip_prefix("reference_copper:net:")?).ok()?;
                row["enabled"].as_bool().filter(|enabled| *enabled).map(|_| name.to_owned())
            })
            .collect()
    };
    let before = h.state().session.snapshot().unwrap();
    click_handle(&mut h, "reference_copper:net");
    click_handle(&mut h, "reference_copper:net:search");
    command(&mut h, "ui.text", json!({"window":0,"text":"gNd"})).unwrap();
    assert_eq!(finish(&mut h)["state"], "completed");
    h.run();
    let first = page(&mut h);
    assert_eq!(first.len(), 12);
    click_handle(&mut h, "reference_copper:net:next");
    let last = page(&mut h);
    assert_eq!(last.len(), 1);
    assert_eq!(
        first.union(&last).cloned().collect::<std::collections::BTreeSet<_>>(),
        nets.iter().map(|(id, _)| format!("reference_copper:net:{id}")).collect()
    );
    click_handle(&mut h, "reference_copper:net:previous");
    click_handle(&mut h, "reference_copper:net:search");
    key(&mut h, "ArrowUp");
    assert_eq!(page(&mut h), last, "keyboard reaches the row beyond the first page");
    key(&mut h, "Enter");
    assert!(page(&mut h).is_empty(), "keyboard accepts and closes the menu");
    let last_name = &nets.last().unwrap().1;
    assert!(h.query_by_label(last_name.as_str()).is_some(), "keyboard did not choose {last_name}");
    key(&mut h, "Enter"); // The accepted menu returns focus to its trigger.
    if !page(&mut h).contains(&gnd_row) {
        click_handle(&mut h, "reference_copper:net:previous");
    }
    click_handle(&mut h, &gnd_row);
    assert!(page(&mut h).is_empty(), "pointer accepts and closes the menu");
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "temporary choices do not publish an edit");

    edit(&mut h, MOVE_TRACKS, json!({"board":board,"tracks":[track],"dx_nm":0,"dy_nm":500000}));
    h.run();
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"reference_copper:check"})).is_ok());
    edit(&mut h, net_labels::SET, json!({"id":gnd_label,"name":"RETURN","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
    h.run();
    assert!(h.query_by_label("RETURN").is_some(), "rename did not keep the exact active selection");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"reference_copper:check"})).is_ok());

    edit(&mut h, DELETE_WIRE, json!({"wire":middle}));
    h.run();
    assert_eq!(h.state().session.project().unwrap().zone_net_state(gnd), "active", "fixture must split with a surviving UUID");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":"reference_copper:check"})).unwrap_err().contains("disabled"));
    assert!(h.query_by_label("Choose expected net…").is_some());
    click_handle(&mut h, "reference_copper:net");
    if !page(&mut h).contains(&gnd_row) {
        click_handle(&mut h, "reference_copper:net:next");
    }
    click_handle(&mut h, &gnd_row);
    assert!(
        command(&mut h, "ui.at", json!({"window":0,"handle":"reference_copper:check"})).is_ok(),
        "explicit reselection accepts the current branch"
    );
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
