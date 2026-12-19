use super::*;
use pcbcraft_engine::{
    Session,
    persistence::{decode_documents, encode_documents},
    schematic::GRID_NM,
};
use pcbcraft_storage::recovery::{EditJournal, new_entry_id};
use serde_json::json;
use std::path::Path;

/// Prepare a command-generated entry without starting a worker or touching real recovery data.
fn entry(store: &Path) -> String {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Recovered"})).unwrap();
    let project = session.snapshot().unwrap();
    let id = new_entry_id(&project);
    drop(EditJournal::create(store, &id, encode_documents(project).unwrap()).unwrap());
    id
}

/// Deliver a successful worker reply deterministically; the UI still runs its ordinary
/// revision, file-job and dismissal checks before adopting it.
fn completed_replay(app: &mut PcbApp, store: &Path, id: &str, cancelled: bool) {
    let (send, reply) = mpsc::channel();
    send.send(prepare_open(store, id)).unwrap();
    app.recovery.job = Some(Job::Recover { reply, revision: app.session.revision(), cancelled });
}

/// Wait on the real desktop worker, then deliver its completed result to normal polling.
fn completed<T>(reply: Reply<T>) -> Reply<T> {
    let result = reply.recv_timeout(Duration::from_secs(2)).unwrap();
    let (send, ready) = mpsc::channel();
    assert!(send.send(result).is_ok());
    ready
}

/// Desktop listing by project UUID returns only that project's recovery entry.
#[test]
fn desktop_recovery_list_dispatch_filters_by_project() {
    let ctx = egui::Context::default();
    let store = tempfile::tempdir().unwrap();
    let id = entry(store.path());
    entry(store.path());
    let mut app = PcbApp { home: true, ..PcbApp::default() };
    app.recovery.dir = Some(store.path().to_owned());
    app.recovery.dispatch(&ctx, "project.recovery_list", Some(&id[..36]), app.session.revision()).unwrap();
    let Some(Job::List(reply)) = app.recovery.job.take() else { panic!("Expected list worker") };
    app.recovery.job = Some(Job::List(completed(reply)));
    app.poll_startup_recovery(&ctx);
    assert_eq!(app.recovery.entries.len(), 1);
    assert_eq!(app.recovery.entries[0].id, id);
}

/// Desktop recovery opens a dirty copy with no save location and retains the source entry.
#[test]
fn desktop_recover_dispatch_opens_an_unsaved_copy() {
    let ctx = egui::Context::default();
    let store = tempfile::tempdir().unwrap();
    let id = entry(store.path());
    let mut app = PcbApp { home: true, dialog: Dialog::Recovery, ..PcbApp::default() };
    app.recovery.dir = Some(store.path().to_owned());
    app.dispatch_recovery(&ctx, "project.recover", &id);
    let Some(Job::Recover { reply, revision, cancelled }) = app.recovery.job.take() else { panic!("Expected recover worker") };
    app.recovery.job = Some(Job::Recover { reply: completed(reply), revision, cancelled });
    app.poll_startup_recovery(&ctx);
    assert_eq!(app.session.project().unwrap().name, "Recovered");
    assert!(app.files.dirty(&app.session));
    assert!(!app.files.has_location(&app.session));
    assert!(store.path().join(format!("{id}.pc")).is_file());
}

/// Desktop discard refuses a different confirmation and removes only the confirmed entry.
#[test]
fn desktop_recovery_discard_dispatch_requires_matching_confirmation() {
    let ctx = egui::Context::default();
    let store = tempfile::tempdir().unwrap();
    let id = entry(store.path());
    let other = entry(store.path());
    let mut app = PcbApp { home: true, dialog: Dialog::Recovery, ..PcbApp::default() };
    app.recovery.dir = Some(store.path().to_owned());
    app.recovery.confirm = Some(other.clone());
    let revision = app.session.revision();
    assert_eq!(
        app.recovery.dispatch(&ctx, "project.recovery_discard", Some(&id), revision).unwrap_err(),
        "Confirm this recovery entry before discarding it."
    );
    assert!(store.path().join(format!("{id}.pc")).is_file());
    app.recovery.confirm = Some(id.clone());
    app.dispatch_recovery(&ctx, "project.recovery_discard", &id);
    let Some(Job::Discard(reply)) = app.recovery.job.take() else { panic!("Expected discard worker") };
    app.recovery.job = Some(Job::Discard(completed(reply)));
    app.poll_startup_recovery(&ctx);
    let Some(Job::List(reply)) = app.recovery.job.take() else { panic!("Expected refresh after discard") };
    app.recovery.job = Some(Job::List(completed(reply)));
    app.poll_startup_recovery(&ctx);
    assert!(!store.path().join(format!("{id}.pc")).exists());
    assert_eq!(app.recovery.entries.len(), 1);
    assert_eq!(app.recovery.entries[0].id, other);
}

/// A worker's discard refusal stays visible through automatic refresh, which relists the intact entry.
#[test]
fn desktop_discard_failure_remains_visible_after_refresh() {
    let ctx = egui::Context::default();
    let store = tempfile::tempdir().unwrap();
    let id = entry(store.path());
    let (held, _) = offer::recover(store.path(), &id).unwrap();
    let mut app = PcbApp { home: true, dialog: Dialog::Recovery, ..PcbApp::default() };
    app.recovery.dir = Some(store.path().to_owned());
    app.recovery.confirm = Some(id.clone());
    app.dispatch_recovery(&ctx, "project.recovery_discard", &id);
    let Some(Job::Discard(reply)) = app.recovery.job.take() else { panic!("Expected discard worker") };
    let reply = completed(reply);
    drop(held); // The automatic refresh can now list the entry whose deletion was refused.
    app.recovery.job = Some(Job::Discard(reply));
    app.poll_startup_recovery(&ctx);
    let notice = app.recovery.error.clone().expect("Discard failure should survive refresh startup");
    assert!(notice.starts_with("Could not discard the entire entry:"));
    assert!(notice.contains("busy or no longer available"));
    let Some(Job::List(reply)) = app.recovery.job.take() else { panic!("Expected refresh after failed discard") };
    app.recovery.job = Some(Job::List(completed(reply)));
    app.poll_startup_recovery(&ctx);
    assert_eq!(app.recovery.error.as_deref(), Some(notice.as_str()));
    assert_eq!(app.recovery.entries.len(), 1);
    assert_eq!(app.recovery.entries[0].id, id);
    assert!(store.path().join(format!("{id}.pc")).is_file());
}

/// The desktop adopts as dirty, with no original destination. Cancelling Save As does not
/// erase the source; an ordinary successful Save As permits its removal.
#[test]
fn recovered_project_stays_unsaved_until_save_as_finishes() {
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir().unwrap();
    let id = entry(temp.path());
    let mut app = PcbApp { home: true, dialog: Dialog::Recovery, ..PcbApp::default() };
    completed_replay(&mut app, temp.path(), &id, false);
    app.poll_startup_recovery(&ctx);
    assert!(!app.home);
    assert!(app.files.dirty(&app.session));
    assert!(!app.files.has_location(&app.session));
    assert!(temp.path().join(format!("{id}.pc")).exists());
    assert!(offer::discard(temp.path(), &id).unwrap_err().contains("busy or no longer available"));
    app.files.use_stand_in();
    for error in [None, Some("Cannot write the destination")] {
        app.save_project_file(None, &ctx);
        app.files.end_stand_in(error);
        app.project_file_tick(&ctx);
        assert!(app.files.dirty(&app.session));
        assert!(offer::discard(temp.path(), &id).unwrap_err().contains("busy or no longer available"));
    }
    app.save_project_file(None, &ctx);
    app.files.finish_stand_in(temp.path().join("Recovered project"));
    app.project_file_tick(&ctx);
    assert!(!app.files.dirty(&app.session));
    if let Some(reply) = app.recovery.cleanup.take() {
        reply.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    }
    assert!(!temp.path().join(format!("{id}.pc")).exists());
    assert!(!temp.path().join(format!("{id}.journal")).exists());
}

/// A save of an older captured state must retain the recovery claim until the current
/// session actually reaches disk, even though the first publication succeeded.
#[test]
fn stale_success_keeps_recovery_claim_until_current_save() {
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir().unwrap();
    let id = entry(temp.path());
    let mut app = PcbApp { home: true, dialog: Dialog::Recovery, ..PcbApp::default() };
    completed_replay(&mut app, temp.path(), &id, false);
    app.poll_startup_recovery(&ctx);
    app.files.use_stand_in();
    let path = temp.path().join("Saved copy");
    app.save_project_file(None, &ctx);
    app.session.apply("project.rename", &json!({"name":"Newer edit"})).unwrap();
    app.files.finish_stand_in(path.clone());
    app.project_file_tick(&ctx);
    assert_eq!(pcbcraft_storage::open(&path).unwrap().name, "Recovered");
    assert!(app.files.dirty(&app.session));
    assert!(app.recovery.cleanup.is_none());
    assert!(offer::discard(temp.path(), &id).unwrap_err().contains("busy or no longer available"));

    app.save_project_file(None, &ctx);
    app.files.finish_stand_in(path.clone());
    app.project_file_tick(&ctx);
    assert_eq!(pcbcraft_storage::open(&path).unwrap().name, "Newer edit");
    assert!(!app.files.dirty(&app.session));
    if let Some(reply) = app.recovery.cleanup.take() {
        reply.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    }
    assert!(!temp.path().join(format!("{id}.pc")).exists());
}

/// Thousands of available entries must not create thousands of widget rows on a short host.
/// Bound work by count and verify that another page gets different, entry-stable IDs.
#[test]
fn recovery_list_paints_at_most_six_rows_in_a_short_viewport() {
    let ctx = egui::Context::default();
    let entries: Vec<_> = (0..8192).map(|i| Entry { id: format!("entry-{i}"), project_id: None, modified_unix_seconds: None }).collect();
    let paint = |page| {
        let mut rows = Vec::new();
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 160.0))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            rows.clear();
            paint_page(ui, &entries, page, |ui, entry| {
                let button = controls::button(ui, "Recover");
                rows.push((entry.id.clone(), button.id));
            });
        });
        output.textures_delta.clear();
        rows
    };
    let first = paint(0);
    assert_eq!(first.len(), 6);
    assert_eq!(first, paint(0));
    let last = paint(8191 / PAGE_SIZE);
    assert!(!last.is_empty() && last.len() <= 6);
    assert_eq!(last.last().unwrap().0, "entry-8191");
    assert!(first.iter().all(|(_, id)| last.iter().all(|(_, other)| other != id)));
}

/// With a prepared reply already queued, one UI poll adopts the large project and
/// initializes its revision, view and unsaved state without waiting for another reply.
#[test]
fn prepared_recovery_adopts_large_project_in_one_poll() {
    let ctx = egui::Context::default();
    let temp = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    const SHEETS: usize = 8;
    const LABELS_PER_SHEET: i64 = 128;
    const FOOTPRINTS: i64 = 128;
    session.apply("project.new", &json!({"name":"Large recovery", "create_board":true})).unwrap();
    session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2, "expected_revision":session.revision()})).unwrap();
    for index in 1..SHEETS {
        session.apply("sheet.create", &json!({"name":format!("Sheet {}", index + 1), "expected_revision":session.revision()})).unwrap();
    }
    let targets: Vec<_> = session.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    assert_eq!(targets.len(), SHEETS);
    for target in &targets {
        for i in 0..LABELS_PER_SHEET {
            session
                .apply(
                    "schematic.place_net_label",
                    &json!({
                        "sheet":target.id(), "name":format!("N{i}"), "style":"local", "x_nm":i * GRID_NM, "y_nm":0,
                        "expected_revision":session.revision(),
                    }),
                )
                .unwrap();
        }
    }
    let sheet = targets[0];
    for i in 0..FOOTPRINTS {
        let (x, y) = (i % 16 * 20_000_000, i / 16 * 20_000_000);
        session
            .apply(
                pcbcraft_engine::PLACE_SYMBOL,
                &json!({
                    "sheet":sheet.id(), "definition":"resistor", "x_nm":5 * i * GRID_NM, "y_nm":20 * GRID_NM,
                    "expected_revision":session.revision(),
                }),
            )
            .unwrap();
        let symbol = session.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().id();
        session
            .apply(
                pcbcraft_engine::PLACE_FOOTPRINT,
                &json!({
                    "sheet":sheet.id(), "symbol":symbol, "definition":"resistor-0402", "mapping":{"1":"1", "2":"2"},
                    "x_nm":x, "y_nm":y,
                    "expected_revision":session.revision(),
                }),
            )
            .unwrap();
    }
    let check_fixture = |project: &pcbcraft_engine::Project| {
        assert_eq!(project.sheets().len(), SHEETS);
        for sheet in &targets {
            assert_eq!(project.for_sheet(*sheet).unwrap().net_labels().len(), LABELS_PER_SHEET as usize);
        }
        assert_eq!(project.boards().next().unwrap().footprint_ids().len(), FOOTPRINTS as usize);
    };
    let documents = encode_documents(session.snapshot().unwrap()).unwrap();
    let round_trip = decode_documents(&documents).unwrap();
    check_fixture(&round_trip);
    let id = new_entry_id(&round_trip);
    drop(EditJournal::create(temp.path(), &id, documents).unwrap());
    let mut ordinary = Session::default();
    ordinary.open_snapshot(round_trip);
    let mut app = PcbApp { home: true, dialog: Dialog::Recovery, ..PcbApp::default() };
    app.views.active.workspace = crate::editor_view::Workspace::Board;
    completed_replay(&mut app, temp.path(), &id, false);
    assert!(app.recovery.job.is_some());
    assert!(app.session.project().is_none());
    app.poll_startup_recovery(&ctx);
    assert!(app.recovery.job.is_none(), "a single poll consumes the queued reply");
    assert!(!app.home);
    assert!(matches!(app.dialog, Dialog::None));
    assert_eq!(app.session.revision(), ordinary.revision());
    let adopted = app.session.project().unwrap();
    check_fixture(adopted);
    let target = app.views.active.board.target.unwrap();
    assert_eq!(adopted.board_view(target).unwrap().footprint_ids().len(), FOOTPRINTS as usize);
    assert!(app.views.active.board.selection.is_empty());
    assert!(app.views.active.board.reference.selected.is_none());
    assert!(app.files.dirty(&app.session));
    assert!(app.recovery.source.is_some());
}

/// Dismissal or a project that opened first must not adopt or delete a worker's result.
#[test]
fn cancelled_or_stale_replay_keeps_original_recovery() {
    let ctx = egui::Context::default();
    for cancelled in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let id = entry(temp.path());
        let mut app = PcbApp { home: true, dialog: Dialog::Recovery, ..PcbApp::default() };
        completed_replay(&mut app, temp.path(), &id, cancelled);
        if !cancelled {
            app.session.apply("project.new", &json!({"name":"Opened first"})).unwrap();
        }
        app.poll_startup_recovery(&ctx);
        assert_eq!(app.session.project().map(|project| project.name.as_str()), if cancelled { None } else { Some("Opened first") });
        assert_eq!(offer::list(temp.path(), None).unwrap()[0].id, id);
    }
}

/// Reopening from Home clears a prior error notice once listing succeeds, and triggers a fresh
/// scan once an in-flight cancelled replay finishes and drops its claim.
#[test]
fn home_reopen_clears_prior_error_and_refreshes_after_cancelled_replay() {
    let ctx = egui::Context::default();
    let store = tempfile::tempdir().unwrap();
    let id = entry(store.path());
    let mut app = PcbApp { home: true, dialog: Dialog::None, ..PcbApp::default() };
    app.recovery.dir = Some(store.path().to_owned());
    app.recovery.error = Some("Recovery entries are being opened or removed. Refresh to try again.".into());

    app.open_recovery_offer(&ctx);
    assert!(matches!(app.dialog, Dialog::Recovery));
    assert!(app.recovery.error.is_none());
    let Some(Job::List(reply)) = app.recovery.job.take() else { panic!("Expected list worker on Home reopen") };
    app.recovery.job = Some(Job::List(completed(reply)));
    app.poll_startup_recovery(&ctx);
    assert!(app.recovery.error.is_none());
    assert_eq!(app.recovery.entries.len(), 1);
    assert_eq!(app.recovery.entries[0].id, id);

    let added = entry(store.path());
    app.dialog = Dialog::None;
    app.recovery.error = Some("Could not recover this entry: stale".into());
    completed_replay(&mut app, store.path(), &id, true);

    app.open_recovery_offer(&ctx);
    assert!(matches!(app.dialog, Dialog::Recovery));
    assert!(app.recovery.error.is_none());
    assert!(matches!(app.recovery.job, Some(Job::Recover { cancelled: true, .. })));

    app.poll_startup_recovery(&ctx);
    assert!(app.session.project().is_none());
    let Some(Job::List(reply)) = app.recovery.job.take() else { panic!("Expected refresh after cancelled replay") };
    app.recovery.job = Some(Job::List(completed(reply)));
    app.poll_startup_recovery(&ctx);
    assert!(app.recovery.error.is_none());
    let listed: Vec<_> = app.recovery.entries.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(listed.len(), 2);
    assert!(listed.contains(&id.as_str()));
    assert!(listed.contains(&added.as_str()));
}

/// If the initial startup scan completes while Preferences or a file picker blocks Home,
/// keep the offer pending until the user returns to an empty Home, then show it once.
#[test]
fn startup_auto_offer_stays_pending_while_home_is_blocked() {
    let ctx = egui::Context::default();
    let store = tempfile::tempdir().unwrap();
    let id = entry(store.path());

    // Case 1: Preferences dialog open while initial scan completes.
    let mut app = PcbApp { home: true, ..PcbApp::default() };
    app.dialog = Dialog::Preferences(crate::preferences::PreferencesWindow::new(app.preferences.clone(), &app.keymap));
    app.recovery = Startup::start(Some(store.path().to_owned()), &ctx);
    app.recovery.wait_for_job();
    app.poll_startup_recovery(&ctx);
    assert!(matches!(app.dialog, Dialog::Preferences(_)));
    assert_eq!(app.recovery.entries.len(), 1);
    assert_eq!(app.recovery.entries[0].id, id);
    assert_eq!(app.recovery.auto_offer, AutoOffer::Ready);

    // Closing Preferences returns to an unblocked empty Home and shows the offer once.
    app.dialog = Dialog::None;
    app.poll_startup_recovery(&ctx);
    assert!(matches!(app.dialog, Dialog::Recovery));
    assert_eq!(app.recovery.auto_offer, AutoOffer::Done);

    // Dismissing the offer does not re-open it on later polls.
    app.dialog = Dialog::None;
    app.poll_startup_recovery(&ctx);
    assert!(matches!(app.dialog, Dialog::None));

    // Case 2: File picker open (`files.busy()`) while initial scan completes, then cancelled.
    let mut app = PcbApp { home: true, ..PcbApp::default() };
    let cancel_picker = app.files.stall_open_picker(&ctx, app.session.revision());
    assert!(app.files.busy());
    app.recovery = Startup::start(Some(store.path().to_owned()), &ctx);
    app.recovery.wait_for_job();
    app.project_file_tick(&ctx);
    assert!(matches!(app.dialog, Dialog::None));
    assert_eq!(app.recovery.auto_offer, AutoOffer::Ready);

    assert!(cancel_picker());
    app.project_file_tick(&ctx);
    assert!(matches!(app.dialog, Dialog::Recovery));
    assert_eq!(app.recovery.auto_offer, AutoOffer::Done);
}

/// Clear the pending startup offer when the initial scan finds nothing to show, when the user
/// opens recovery manually, or when a project is opened before Home unblocks.
#[test]
fn startup_auto_offer_clears_on_empty_scan_manual_open_or_opened_project() {
    let ctx = egui::Context::default();

    // Empty store clears the pending offer when the initial scan finishes.
    let empty_store = tempfile::tempdir().unwrap();
    let mut app = PcbApp { home: true, ..PcbApp::default() };
    app.dialog = Dialog::Preferences(crate::preferences::PreferencesWindow::new(app.preferences.clone(), &app.keymap));
    app.recovery = Startup::start(Some(empty_store.path().to_owned()), &ctx);
    app.recovery.wait_for_job();
    app.poll_startup_recovery(&ctx);
    assert_eq!(app.recovery.auto_offer, AutoOffer::Done);
    app.dialog = Dialog::None;
    app.poll_startup_recovery(&ctx);
    assert!(matches!(app.dialog, Dialog::None));

    // Manual recovery open clears the pending offer even while the initial scan is still running.
    let store = tempfile::tempdir().unwrap();
    entry(store.path());
    let mut app = PcbApp { home: true, ..PcbApp::default() };
    app.recovery = Startup::start(Some(store.path().to_owned()), &ctx);
    app.open_recovery_offer(&ctx);
    assert!(matches!(app.dialog, Dialog::Recovery));
    assert_eq!(app.recovery.auto_offer, AutoOffer::Done);
    app.dialog = Dialog::None;
    app.recovery.wait_for_job();
    app.poll_startup_recovery(&ctx);
    assert!(matches!(app.dialog, Dialog::None));

    // Opening a project clears a pending offer so closing that project later never pops up a stale scan.
    let mut app = PcbApp { home: true, ..PcbApp::default() };
    app.dialog = Dialog::Preferences(crate::preferences::PreferencesWindow::new(app.preferences.clone(), &app.keymap));
    app.recovery = Startup::start(Some(store.path().to_owned()), &ctx);
    app.recovery.wait_for_job();
    app.poll_startup_recovery(&ctx);
    assert_eq!(app.recovery.auto_offer, AutoOffer::Ready);
    app.dialog = Dialog::None;
    app.home = false;
    app.session.apply("project.new", &json!({"name":"Opened"})).unwrap();
    app.poll_startup_recovery(&ctx);
    assert_eq!(app.recovery.auto_offer, AutoOffer::Done);
    app.session.close_project();
    app.home = true;
    app.poll_startup_recovery(&ctx);
    assert!(matches!(app.dialog, Dialog::None));
}
