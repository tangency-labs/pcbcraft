use super::*;
use std::time::{Duration, Instant};

/// Original connector/header definitions exercise the complete host folder and catalog path.
#[allow(clippy::unwrap_used)]
pub(in crate::library_editors) fn fixture() -> (PcbApp, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workshop");
    let manifest = engine::new_library("workshop", "Workshop", "MIT OR Apache-2.0").unwrap();
    pcbcraft_storage::library::publishing::create(&root, &manifest).unwrap();
    // Publish the current drawing with its catalog provenance; workshop revisions are independent.
    let catalog = pcbcraft_engine::Session::default();
    let original = catalog.libraries().latest_symbol("basic-components", "connector").unwrap();
    let symbol = Item::edit_symbol(&original).unwrap();
    let footprint: pcbcraft_engine::board::definition::FootprintDefinition =
        serde_json::from_slice(include_bytes!("../../../../../libraries/basic-components/footprints/header-1x02-254.json")).unwrap();
    for mut item in [symbol, Item::edit_footprint(&footprint).unwrap()] {
        item.library = "workshop".into();
        // Keep the bundled revision as this workshop's published history (connector r4, header r3).
        let latest = item.revision - 1;
        let prepared = engine::prepare(Arc::new(item), &manifest, latest, None, true).unwrap();
        pcbcraft_storage::library::publishing::publish(&root, &prepared).unwrap();
    }
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    app.session.install_library_source("workshop-source", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "workshop-source".into(),
        path: root.to_str().unwrap().into(),
        name: "Workshop".into(),
        writable: true,
    });
    app.place_library_workspace(&Context::default(), pcbcraft_chrome::workspace::Placement::Here).unwrap();
    (app, temp)
}

/// A writable external registration of bundled content remains copy-only by library identity.
#[test]
fn reserved_external_libraries_are_not_publication_destinations() {
    let (mut app, _temp) = fixture();
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components"));
    app.session.install_library_source("external-basic", Arc::new(pcbcraft_storage::library::load(root).unwrap())).unwrap();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "external-basic".into(),
        path: root.to_str().unwrap().into(),
        name: "External basic".into(),
        writable: true,
    });
    assert!(app.writable_libraries().iter().all(|(source, _)| source != "external-basic"));
    assert!(app.inspect_library_destinations().as_array().unwrap().iter().all(|source| source["library"] != "basic-components"));
    let ctx = Context::default();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"external-basic","type":1,"item":"connector"})).unwrap();
    let before = app.session.snapshot().unwrap();
    assert!(app.edit_catalog_selection(&ctx, false).is_err());
    app.edit_catalog_selection(&ctx, true).unwrap();
    assert_eq!(app.library_editors.documents[&app.library_editors.active.unwrap()].session.snapshot().library, "user");
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}

/// Opening an older revision warns before writing, while Edit copy gets a separate identity.
#[test]
fn older_catalog_edit_requires_consent_and_copy_is_explicit() {
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop-source","type":1,"item":"connector"})).unwrap();
    app.edit_catalog_selection(&ctx, false).unwrap();
    let id = app.library_editors.active.unwrap();
    app.library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
    let path = app.library_sources.registered[0].path.clone();
    let manifest = pcbcraft_storage::library::publishing::read_manifest(std::path::Path::new(&path)).unwrap();
    let base = app.library_editors.documents[&id].session.published().unwrap().revision;
    let prepared = engine::prepare(app.library_editors.documents[&id].session.snapshot(), &manifest, base, Some(base), false).unwrap();
    pcbcraft_storage::library::publishing::publish(std::path::Path::new(&path), &prepared).unwrap();
    app.session.install_library_source("workshop-source", Arc::new(pcbcraft_storage::library::load(std::path::Path::new(&path)).unwrap())).unwrap();
    let before = app.library_editors.documents[&id].session.snapshot();
    assert!(app.publish_library_item(&ctx, id, 1, "workshop-source", false).unwrap_err().contains("intervening changes"));
    assert!(Arc::ptr_eq(&before, &app.library_editors.documents[&id].session.snapshot()));
    app.publish_library_item(&ctx, id, 1, "workshop-source", true).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.documents[&id].session.published().unwrap().revision, base + 2);
    app.copy_library_document(&ctx, id).unwrap();
    let copy = app.library_editors.active.unwrap();
    assert_ne!(copy, id);
    assert_ne!(app.library_editors.documents[&copy].session.snapshot().id, before.id);
    assert_eq!(app.library_editors.documents[&copy].session.snapshot().library, "user");
    assert!(app.library_editors.documents[&copy].session.published().is_none());
}

/// Wait only for the bounded test worker; a stuck or disconnected writer fails rather than hangs.
fn finish(app: &mut PcbApp, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.library_editors.publisher.busy() && Instant::now() < deadline {
        app.poll_library_publication(ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!app.library_editors.publisher.busy(), "publisher did not complete");
}

/// Live edits remain enabled during background publication, and later geometry stays unsaved.
#[test]
fn live_edit_during_publication_retains_later_draft_and_excludes_source_writes() {
    use pcbcraft_mcp::live::Editor;
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    let item = app.library_editors.documents[&id].session.snapshot();
    let inspected = crate::window_commands::inspect_editor(&app);
    assert_eq!(inspected["library_destinations"][0]["source"], "workshop-source");
    assert_eq!(inspected["library_destinations"][0]["library"], "workshop");
    assert!(inspected["library_destinations"][0].get("path").is_none());
    app.publish_library_item(&ctx, id, 0, "workshop-source", false).unwrap();
    let mut live = crate::live_control::LiveEditor { app: &mut app, ctx: &ctx };
    assert!(live.refusal("app.library_edit").is_none());
    assert!(live.refusal(sources::LOAD).is_some());
    assert!(live.refusal(sources::REMOVE).is_some());
    let action = json!({"operation":"metadata","name":"Later symbol","license":item.license,"source":item.source,"reference_prefix":item.reference_prefix,"default_value":item.default_value});
    pcbcraft_mcp::live::call_editor(
        &mut live,
        &json!({"method":"engine.execute","params":{"command":"app.library_edit","params":{"document":id,"expected_revision":0,"action":action}}}),
    )
    .unwrap();
    finish(&mut app, &ctx);
    let session = &app.library_editors.documents[&id].session;
    assert!(session.dirty());
    assert!(session.publication_dirty());
    assert_eq!(session.snapshot().name, "Later symbol");
    assert_eq!(session.snapshot().library, "workshop");
    assert_eq!(session.published().unwrap().revision, 1);
    assert_eq!(app.session.libraries().symbol("workshop", &item.id, 1).unwrap().name, "Custom symbol");
    app.publish_library_item(&ctx, id, 1, "workshop-source", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!app.library_editors.documents[&id].session.dirty());
    assert_eq!(app.session.libraries().symbol("workshop", &item.id, 2).unwrap().name, "Later symbol");
}

/// Choosing another collection is Save As: it publishes current edits without changing the
/// original library, then keeps the editor on its new address for subsequent ordinary saves.
#[test]
fn publish_to_different_library_and_new_item_in_same_library_are_explicit_copies() {
    for (kind, item_id, original_revision) in [(1, "connector", 4), (2, "header-1x02-254", 3)] {
        let (mut app, temp) = fixture();
        let ctx = Context::default();
        let view = app.views.active.id();
        app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop-source","type":kind,"item":item_id})).unwrap();
        let before = app.session.libraries().source_items("workshop-source").iter().find(|item| item.key.id == item_id).unwrap().inspect();
        app.edit_catalog_selection(&ctx, false).unwrap();
        let id = app.library_editors.active.unwrap();
        app.library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
        let destination = temp.path().join("team");
        let manifest = engine::new_library("team", "Team library", "MIT OR Apache-2.0").unwrap();
        let parsed = pcbcraft_storage::library::publishing::create(&destination, &manifest).unwrap();
        app.adopt_published_source("team-source", destination.to_str().unwrap(), app.session.libraries().generation(), Ok(Arc::new(parsed))).unwrap();
        app.publish_library_item(&ctx, id, 1, "team-source", false).unwrap();
        finish(&mut app, &ctx);
        let session = &app.library_editors.documents[&id].session;
        let copied = session.snapshot();
        assert_eq!(copied.library, "team");
        assert_ne!(copied.id, item_id);
        assert!(!session.dirty());
        // #618: the confirmation names the item, and the file is named after it, starting at r1.
        assert_eq!(app.library_editors.notice.as_deref(), Some(format!("Saved {} to the library.", copied.name).as_str()));
        let directory = if kind == 1 { "symbols" } else { "footprints" };
        let file = format!("{}-r1.json", pcbcraft_engine::library::file_names::slug(&copied.name));
        assert!(destination.join(directory).join(&file).is_file(), "{file} missing in {directory}");
        let original = app.session.libraries().source_items("workshop-source").iter().find(|item| item.key.id == item_id).unwrap();
        assert_eq!(original.inspect(), before);
        assert_eq!(original.key.revision, original_revision);
        let revision = session.revision();
        app.publish_library_item_as(&ctx, id, revision, "team-source", false, true).unwrap();
        finish(&mut app, &ctx);
        let session = &app.library_editors.documents[&id].session;
        assert_ne!(session.snapshot().id, copied.id);
        assert_eq!(session.snapshot().library, "team");
        assert!(app.session.libraries().source_items("team-source").iter().any(|item| item.key.id == copied.id));
    }
}

/// New library creation returns to the same Publish dialog with that collection selected.
#[test]
fn create_collection_from_publish_resumes_original_document_without_binding_early() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    app.begin_library_publish(id).unwrap();
    let Dialog::LibraryPublish(draft) = std::mem::replace(&mut app.dialog, Dialog::None) else { panic!("publish dialog missing") };
    let root = temp.path().join("new-collection");
    let manifest = engine::new_library("new-collection", "New collection", "MIT OR Apache-2.0").unwrap();
    let parsed = pcbcraft_storage::library::publishing::create(&root, &manifest).unwrap();
    let (send, receive) = mpsc::sync_channel(1);
    app.library_editors.publisher.pending = Some(receive);
    send.send(Event::Finished(Ok(Completion::Created {
        source: "new-collection-source".into(),
        path: root.to_str().unwrap().into(),
        parsed: Arc::new(parsed),
        generation: app.session.libraries().generation(),
        return_to: Some(Box::new(draft)),
    })))
    .unwrap();
    app.poll_library_publication(&ctx);
    let Dialog::LibraryPublish(draft) = &app.dialog else { panic!("publish dialog was not resumed") };
    assert_eq!(draft.document, id);
    assert_eq!(draft.source, "new-collection-source");
    assert!(app.library_editors.documents[&id].session.published().is_none());
    assert_eq!(app.library_publication_status(id).unwrap().0, "Publish to: New collection");
}

/// A completed collection picker waits for an existing close decision before resuming Publish.
#[test]
fn creation_resume_does_not_replace_another_dialog() {
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    app.begin_library_publish(id).unwrap();
    let Dialog::LibraryPublish(draft) = std::mem::replace(&mut app.dialog, Dialog::LibraryClose(Some(id))) else { panic!("missing publish dialog") };
    let (send, receive) = mpsc::sync_channel(1);
    app.library_editors.publisher.pending = Some(receive);
    send.send(Event::Finished(Ok(Completion::Cancelled(Some(Box::new(draft)))))).unwrap();
    app.poll_library_publication(&ctx);
    assert!(matches!(app.dialog,Dialog::LibraryClose(Some(owner)) if owner==id));
    assert!(app.library_editors.publisher.resume.is_some());
    app.dialog = Dialog::None;
    app.poll_library_publication(&ctx);
    assert!(matches!(app.dialog,Dialog::LibraryPublish(draft) if draft.document==id));
}

/// Real GUI and MCP commands retain connector/header identities across publish and fresh reopen.
#[test]
fn live_catalog_edit_publish_restart_and_reopen_preserves_item_and_project() {
    for (kind, item_id) in [(1, "connector"), (2, "header-1x02-254")] {
        let (mut app, _temp) = fixture();
        let ctx = Context::default();
        let view = app.views.active.id();
        let before = app.session.snapshot().unwrap();
        app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop-source","type":kind,"item":item_id})).unwrap();
        app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
        let id = app.library_editors.active.unwrap();
        assert!(!app.library_editors.documents[&id].session.dirty());
        let original = app.library_editors.documents[&id].session.snapshot();
        app.run_window_command(&ctx, "app.library_edit", &json!({"document":id,"expected_revision":0,"action":{"operation":"delete","objects":[3]}}))
            .unwrap();
        // Saving an editable draft is not publication and must not suppress the Publish action.
        let current = app.library_editors.documents[&id].session.snapshot();
        app.library_editors.documents.get_mut(&id).unwrap().session.mark_saved(current);
        assert!(app.library_editors.documents[&id].session.publication_dirty());
        app.run_window_command(&ctx, "app.library_publish", &json!({"document":id,"expected_revision":1,"source":"workshop-source"})).unwrap();
        let another = app.library_editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        finish(&mut app, &ctx);
        assert_eq!(app.library_editors.active, Some(another));
        let session = &app.library_editors.documents[&id].session;
        assert!(!session.dirty(), "{:?}", app.library_editors.notice);
        assert_eq!(session.published().unwrap().id, original.id);
        let published_revision = session.published().unwrap().revision;
        assert!(published_revision > original.revision);
        assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
        let path = app.library_sources.registered[0].path.clone();
        let source = pcbcraft_storage::library::load(std::path::Path::new(&path)).unwrap();
        let mut restarted = PcbApp::default();
        restarted.session.install_library_source("workshop-source", Arc::new(source)).unwrap();
        restarted.library_sources.registered = app.library_sources.registered.clone();
        restarted.place_library_workspace(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
        let view = restarted.views.active.id();
        restarted
            .run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop-source","type":kind,"item":item_id}))
            .unwrap();
        restarted.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
        let reopened = &restarted.library_editors.documents[&restarted.library_editors.active.unwrap()].session;
        assert_eq!(reopened.published().unwrap().revision, published_revision);
        assert_eq!(reopened.snapshot().id, original.id);
        assert!(
            restarted
                .session
                .libraries()
                .source_items("workshop-source")
                .iter()
                .any(|item| item.key.id == item_id && item.key.revision == original.revision)
        );
    }
}

/// A failed host write retains the original published address, undo history and changed draft.
#[test]
fn failed_publication_keeps_draft_and_stale_requests_cannot_publish() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop-source","type":1,"item":"connector"})).unwrap();
    app.edit_catalog_selection(&ctx, false).unwrap();
    let id = app.library_editors.active.unwrap();
    app.library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
    let before = app.library_editors.documents[&id].session.snapshot();
    assert!(app.publish_library_item(&ctx, id, 0, "workshop-source", false).is_err());
    std::fs::rename(temp.path().join("workshop"), temp.path().join("moved")).unwrap();
    app.publish_library_item(&ctx, id, 1, "workshop-source", false).unwrap();
    finish(&mut app, &ctx);
    let session = &app.library_editors.documents[&id].session;
    assert!(Arc::ptr_eq(&before, &session.snapshot()));
    assert!(session.dirty());
    assert!(session.can_undo());
    assert_eq!(session.published().unwrap().revision, 4);
    assert_eq!(pcbcraft_storage::library::load(&temp.path().join("moved")).unwrap().items().len(), 2);
}

/// Publication still saves its owner when only the catalog refresh fails; retry never duplicates it.
#[test]
fn successful_write_with_failed_refresh_is_saved_and_not_republished() {
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    let id = app.library_editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let item = app.library_editors.documents[&id].session.snapshot();
    let path = app.library_sources.registered[0].path.clone();
    let manifest = pcbcraft_storage::library::publishing::read_manifest(std::path::Path::new(&path)).unwrap();
    let prepared = engine::prepare(item, &manifest, 0, None, false).unwrap();
    pcbcraft_storage::library::publishing::publish(std::path::Path::new(&path), &prepared).unwrap();
    let (send, receive) = mpsc::sync_channel(1);
    app.library_editors.publisher.pending = Some(receive);
    send.send(Event::Finished(Ok(Completion::Published(
        Request {
            document: id,
            source: "workshop-source".into(),
            path,
            generation: app.session.libraries().generation(),
            prepared: Capture::Drawing(prepared),
        },
        Err("injected refresh failure".into()),
    ))))
    .unwrap();
    app.poll_library_publication(&ctx);
    assert!(!app.library_editors.documents[&id].session.dirty());
    assert!(app.library_editors.notice.as_ref().unwrap().contains("Refresh failed"));
    assert!(app.publish_library_item(&ctx, id, 0, "workshop-source", false).unwrap_err().contains("already published"));
}

/// Drop the worker after it sends the capture, before it reports whether the record was written.
fn disconnect_drawing_publisher(app: &mut PcbApp, ctx: &Context, id: u64, path: String, prepared: engine::Prepared) {
    let (send, receive) = mpsc::sync_channel(1);
    app.library_editors.publisher.pending = Some(receive);
    let request = Request {
        document: id,
        source: "workshop-source".into(),
        path,
        generation: app.session.libraries().generation(),
        prepared: Capture::Drawing(prepared),
    };
    assert!(send.send(Event::Prepared(request)).is_ok());
    app.poll_library_publication(ctx);
    drop(send);
    app.poll_library_publication(ctx);
    assert!(app.library_editors.publisher.recovery.is_some());
}

/// A disconnected writer retains exact retry bytes; verification adopts the existing record once.
#[test]
fn disconnected_worker_recovery_does_not_create_a_second_revision() {
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    let id = app.library_editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let draft = app.library_editors.documents[&id].session.snapshot();
    app.library_editors.documents.get_mut(&id).unwrap().session.mark_saved(draft);
    let path = app.library_sources.registered[0].path.clone();
    let manifest = pcbcraft_storage::library::publishing::read_manifest(std::path::Path::new(&path)).unwrap();
    let prepared = engine::prepare(app.library_editors.documents[&id].session.snapshot(), &manifest, 0, None, false).unwrap();
    pcbcraft_storage::library::publishing::publish(std::path::Path::new(&path), &prepared).unwrap();
    disconnect_drawing_publisher(&mut app, &ctx, id, path.clone(), prepared);
    assert!(!app.library_editors.documents[&id].session.dirty());
    assert!(app.library_editors.document_unsaved(id));
    assert!(app.library_editors.close(id, false).is_err());
    app.publish_library_item(&ctx, id, 0, "workshop-source", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!app.library_editors.documents[&id].session.dirty());
    assert_eq!(pcbcraft_storage::library::load(std::path::Path::new(&path)).unwrap().items().len(), 3);
}

/// Verification failures and unrelated creation failures cannot erase an uncertain Save As record.
/// Reopening its dialog offers Verify even though the original editor has no unpublished changes.
#[test]
fn uncertain_clean_copy_retains_recovery_until_verified_and_has_a_gui_retry() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    app.run_window_command(
        &ctx,
        "app.library_browse",
        &json!({"view":app.views.active.id().0,"source":"workshop-source","type":1,"item":"connector"}),
    )
    .unwrap();
    app.edit_catalog_selection(&ctx, false).unwrap();
    let id = app.library_editors.active.unwrap();
    assert!(!app.library_editors.documents[&id].session.publication_dirty());
    let path = app.library_sources.registered[0].path.clone();
    let manifest = pcbcraft_storage::library::publishing::read_manifest(std::path::Path::new(&path)).unwrap();
    let prepared = engine::prepare_copy(app.library_editors.documents[&id].session.snapshot(), &manifest).unwrap();
    pcbcraft_storage::library::publishing::publish(std::path::Path::new(&path), &prepared).unwrap();
    let copy_id = prepared.item().id.clone();
    app.library_editors.publisher.recovery = Some(Request {
        document: id,
        source: "workshop-source".into(),
        path: path.clone(),
        generation: app.session.libraries().generation(),
        prepared: Capture::Drawing(prepared),
    });
    std::fs::rename(&path, temp.path().join("temporarily-offline")).unwrap();
    app.publish_library_item(&ctx, id, 0, "workshop-source", false).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.publisher.unconfirmed(), Some(id));
    let (send, receive) = mpsc::sync_channel(1);
    app.library_editors.publisher.pending = Some(receive);
    send.send(Event::Finished(Err("Unrelated creation failed".into()))).unwrap();
    app.poll_library_publication(&ctx);
    assert_eq!(app.library_editors.publisher.unconfirmed(), Some(id));
    std::fs::rename(temp.path().join("temporarily-offline"), &path).unwrap();
    app.begin_library_publish(id).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1500., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_label("Verify publication");
    crate::tests::click(&mut h, "Verify publication");
    let ctx = h.ctx.clone();
    finish(h.state_mut(), &ctx);
    assert!(h.state().library_editors.publisher.recovery.is_none());
    assert_eq!(h.state().library_editors.documents[&id].session.snapshot().id, copy_id);
    assert_eq!(pcbcraft_storage::library::load(std::path::Path::new(&path)).unwrap().items().len(), 3);
}

/// The canvas and properties remain interactive while a publication worker owns its captured draft.
#[test]
fn gui_definition_selection_remains_enabled_during_publication() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    app.new_library_item(Kind::Symbol);
    let id = app.library_editors.active.unwrap();
    app.place_library_document(&ctx, id, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    let (_send, receive) = mpsc::sync_channel(1);
    app.library_editors.publisher.pending = Some(receive);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    crate::tests::click(&mut h, "Expand Browser");
    crate::tests::click(&mut h, "Pin 1 · 1");
    assert!(h.query_by_label("Length (mm)").is_some());
    assert!(h.state().library_editors.publisher.busy());
}

/// The Parts Library ribbon opens real authoring actions through shared controls in both themes.
#[test]
fn library_ribbon_new_item_and_publish_dialog_use_existing_workspace_host() {
    use egui_kittest::{Harness, kittest::Queryable};
    for theme in [crate::ThemeChoice::Dark, crate::ThemeChoice::Light] {
        let (mut app, _temp) = fixture();
        app.preferences.theme = theme;
        let view = app.views.active.id();
        app.run_window_command(
            &Context::default(),
            "app.library_browse",
            &json!({"view":view.0,"source":"workshop-source","type":1,"item":"connector"}),
        )
        .unwrap();
        let mut h =
            Harness::builder().with_size(egui::vec2(1500., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        crate::tests::click(&mut h, "New symbol");
        assert_eq!(h.state().library_editors.active_kind(), Some(Kind::Symbol));
        let id = h.state().library_editors.active.unwrap();
        assert_eq!(h.state().library_editors.documents[&id].publish_source.as_deref(), Some("workshop-source"));
        assert_eq!(h.state().library_publication_status(id).unwrap().0, "Publish to: Workshop");
        h.state_mut().begin_library_publish(id).unwrap();
        h.run();
        assert!(h.query_all_by_label("Publish Custom symbol").next().is_some());
        assert!(h.query_all_by_label("Publish").next().is_some());
        assert!(h.query_all_by_label("Item ID").next().is_none());
        assert!(h.query_all_by_label("Folder").next().is_none());
        crate::tests::click(&mut h, "Expand Details");
        assert!(h.query_all_by_label("Item ID").next().is_some());
        assert!(h.query_all_by_label("Folder").next().is_some());
        crate::tests::click(&mut h, "Collapse Details");
        crate::tests::click(&mut h, "Workshop");
        crate::tests::click(&mut h, "New library…");
        assert!(matches!(h.state().dialog, Dialog::NewLibrary(_)));
        crate::tests::click(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, Dialog::LibraryPublish(_)));
        crate::tests::click(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().library_editors.documents[&id].session.published().is_none());
    }
}

/// A publication that completes after a failed picker open replaces the shown open error, so
/// the Footprint Editor shows the publication result instead of the older error (#727). Every
/// completion except a cancellation marks its notice; a cancelled publication keeps the error.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn publication_result_replaces_a_shown_open_error_in_the_editor() {
    use egui_kittest::{Harness, kittest::Queryable};
    let open_error = "This is a published footprint, not an editable library item.";
    let mut app = PcbApp::default();
    app.library_editors.open(Item::new(Kind::Footprint).unwrap(), true).unwrap();
    app.run_window_command(&egui::Context::default(), "app.set_workspace", &serde_json::json!({"workspace": "footprint_editor"})).unwrap();
    let send = app.library_editors.files.stand_in();
    app.library_editors.open_target = Some(app.views.active.id());
    send.send(Err(open_error.into())).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    assert_eq!(h.state().message.as_deref(), Some(open_error));
    assert!(h.query_by_label_contains("published footprint").is_some());

    let publish = |h: &mut Harness<'_, PcbApp>, completion: Completion| {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        h.state_mut().library_editors.publisher.pending = Some(receive);
        send.send(Event::Finished(Ok(completion))).unwrap();
        h.run();
    };
    publish(&mut h, Completion::Cancelled(None));
    assert_eq!(h.state().message.as_deref(), Some(open_error));

    let refused = "Could not publish r2: the library folder is read-only.";
    publish(&mut h, Completion::NotWritten(refused.into()));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().library_editors.notice(), Some(refused));
    assert!(h.query_by_label_contains("Could not publish r2").is_some());
    assert!(h.query_by_label_contains("published footprint").is_none());
}

/// Build a GUI harness whose New library dialog targets an empty folder from Add library.
#[allow(clippy::unwrap_used)]
fn create_here_harness(folder: &std::path::Path) -> egui_kittest::Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    app.dialog = Dialog::NewLibrary(NewLibrary::in_folder(folder.to_str().unwrap().to_owned()));
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1500., 900.))
        .with_max_steps(64)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.state_mut().automation.observing = true;
    h.run();
    h
}

/// **Create library here** shows the chosen folder, publishes live targets for its fields and
/// actions, writes `library.json` into that folder itself (no subfolder) and registers it (#728).
#[test]
fn create_library_here_writes_into_the_chosen_folder_and_registers_it() {
    use egui_kittest::kittest::Queryable;
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("bench-parts");
    std::fs::create_dir(&folder).unwrap();
    let locator = folder.to_str().unwrap().to_owned();
    let mut h = create_here_harness(&folder);
    assert!(h.query_all_by_label("Folder").next().is_some());
    assert!(h.query_all_by_label("Choose folder…").next().is_none());
    let ctx = h.ctx.clone();
    for (prefix, handles) in [("new_native_library:", &["primary", "cancel"][..]), ("new_library:", &["name", "id", "license"][..])] {
        let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":prefix})).unwrap();
        for handle in handles {
            let name = format!("{prefix}{handle}");
            assert!(targets["handles"].as_array().unwrap().iter().any(|target| target["name"] == name.as_str()), "missing {name} in {targets}");
        }
    }
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    crate::tests::click(&mut h, "Create library here");
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.state().library_editors.publisher.busy() && Instant::now() < deadline {
        h.run();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!h.state().library_editors.publisher.busy(), "library creation did not complete");
    h.run();
    assert!(folder.join("library.json").is_file());
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    let app = h.state();
    assert!(matches!(app.dialog, Dialog::None));
    let registration = app.library_sources.registered.iter().find(|r| r.path == locator).expect("created folder was not registered");
    let catalog = app.session.libraries().inspect();
    assert!(catalog.as_array().unwrap().iter().any(|s| s["source"] == registration.source.as_str() && s["library"] == "bench-parts"));
}

/// Cancelling **Create library here** writes nothing and registers nothing (#728).
#[test]
fn cancelling_create_library_here_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("bench-parts");
    std::fs::create_dir(&folder).unwrap();
    let locator = folder.to_str().unwrap().to_owned();
    let mut h = create_here_harness(&folder);
    crate::tests::click(&mut h, "Cancel");
    h.run();
    let app = h.state();
    assert!(matches!(app.dialog, Dialog::None));
    assert!(!app.library_editors.publisher.busy());
    assert!(!app.library_sources.registered.iter().any(|r| r.path == locator));
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
}

/// With the saved registration list full, **Create library here** is refused before anything is
/// written: the chosen folder stays empty, so a retry in the same folder still works.
#[test]
fn create_library_with_a_full_registration_list_leaves_the_folder_empty() {
    use crate::native_sources::Registration;
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("bench-parts");
    std::fs::create_dir(&folder).unwrap();
    let locator = folder.to_str().unwrap().to_owned();
    let mut h = create_here_harness(&folder);
    {
        let sources = &mut h.state_mut().library_sources;
        // Large entries first, then tiny ones, so the slack left is smaller than any real registration.
        let big = format!("/libraries/{}", "x".repeat(240));
        for (prefix, path) in [("filler-", big.as_str()), ("t", "")] {
            for index in 0.. {
                let registration = Registration { source: format!("{prefix}{index}"), path: path.into(), name: String::new(), writable: true };
                if !sources.fits(&registration) {
                    break;
                }
                sources.registered.push(registration);
            }
        }
    }
    let before = h.state().library_sources.registered.len();
    crate::tests::click(&mut h, "Create library here");
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.state().library_editors.publisher.busy() && Instant::now() < deadline {
        h.run();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!h.state().library_editors.publisher.busy(), "library creation did not complete");
    h.run();
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "the chosen folder must stay empty");
    let app = h.state();
    assert_eq!(app.library_editors.notice(), Some(crate::native_sources::LIST_FULL_MESSAGE));
    assert_eq!(app.library_sources.registered.len(), before);
    assert!(!app.library_sources.registered.iter().any(|r| r.path == locator));
    assert!(!app.session.libraries().inspect().as_array().unwrap().iter().any(|s| s["library"] == "bench-parts"));
}

/// With the catalog's total-data budget spent, **Create library here** is refused before anything
/// is written: the chosen folder stays empty, so the library is not created and then orphaned by
/// the registration check.
#[test]
fn create_library_over_the_catalog_budget_leaves_the_folder_empty() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("bench-parts");
    std::fs::create_dir(&folder).unwrap();
    let mut h = create_here_harness(&folder);
    h.state_mut().session.set_library_budget_for_tests(0);
    crate::tests::click(&mut h, "Create library here");
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.state().library_editors.publisher.busy() && Instant::now() < deadline {
        h.run();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!h.state().library_editors.publisher.busy(), "library creation did not complete");
    h.run();
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "the chosen folder must stay empty");
    let app = h.state();
    assert!(!app.session.libraries().inspect().as_array().unwrap().iter().any(|s| s["library"] == "bench-parts"));
    let Dialog::NewLibrary(draft) = &app.dialog else { panic!("the New library form stays open with the refusal") };
    assert!(draft.error.as_deref().is_some_and(|error| error.contains("total library data")), "{:?}", draft.error);
}

/// Edit on an item that is already open shows that document: one document, the same session,
/// unsaved edit and revision kept, a notice instead of an error. The document limit does not
/// apply, because nothing new is opened. Driven through the live `app.library_catalog_edit`
/// command; the Item menu's Edit row has no named handle of its own.
#[test]
fn catalog_edit_of_an_open_item_switches_to_it_even_at_the_document_limit() {
    for (kind, item_id, noun) in [(1, "connector", "symbol"), (2, "header-1x02-254", "footprint")] {
        let (mut app, _temp) = fixture();
        let ctx = Context::default();
        let view = app.views.active.id();
        let browse = json!({"view":view.0,"source":"workshop-source","type":kind,"item":item_id});
        app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
        app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
        let id = app.library_editors.active.unwrap();
        app.library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
        let edited = app.library_editors.documents[&id].session.snapshot();
        let revision = app.library_editors.documents[&id].session.revision();
        // Another document takes the focus, then Edit is chosen again for the first item.
        let other = app.library_editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        assert_eq!(app.library_editors.active, Some(other));
        for _ in 0..2 {
            app.run_window_command(&ctx, "app.set_workspace", &json!({"view":view.0,"workspace":"library"})).unwrap();
            app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
            app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
            assert_eq!(app.library_editors.documents.len(), 2, "{noun}");
            assert_eq!(app.library_editors.active, Some(id), "{noun}");
            assert_eq!(app.views.active.definition, Some(id), "{noun}");
            assert_eq!(app.library_editors.documents[&id].session.revision(), revision, "{noun}");
            assert_eq!(app.library_editors.documents[&id].session.snapshot(), edited, "{noun}");
            assert!(app.library_editors.documents[&id].session.dirty(), "{noun}");
            assert_eq!(app.library_editors.notice(), Some(format!("Switched to the open {noun}; its edits were kept.").as_str()));
            assert_eq!(app.message, None);
            app.library_editors.focus(Some(other)).unwrap();
        }
        // At the four-document limit the switch still works.
        for _ in 0..2 {
            app.library_editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        }
        assert_eq!(app.library_editors.documents.len(), 4);
        app.run_window_command(&ctx, "app.set_workspace", &json!({"view":view.0,"workspace":"library"})).unwrap();
        app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
        app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
        assert_eq!(app.library_editors.active, Some(id), "{noun}");
        assert_eq!(app.library_editors.documents.len(), 4, "{noun}");
    }
}

/// When the open document was opened from an older revision than the one now selected, the
/// notice names the open revision so the person knows which one they are looking at.
#[test]
fn catalog_edit_of_an_open_item_names_its_open_revision_when_another_is_selected() {
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    let view = app.views.active.id();
    let browse = json!({"view":view.0,"source":"workshop-source","type":1,"item":"connector"});
    app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
    app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
    let id = app.library_editors.active.unwrap();
    let base = app.library_editors.documents[&id].session.published().unwrap().revision;
    // Another revision of the same item appears in the library while the document stays open.
    let path = app.library_sources.registered[0].path.clone();
    let path = std::path::Path::new(&path);
    let manifest = pcbcraft_storage::library::publishing::read_manifest(path).unwrap();
    let prepared = engine::prepare(app.library_editors.documents[&id].session.snapshot(), &manifest, base, Some(base), false).unwrap();
    pcbcraft_storage::library::publishing::publish(path, &prepared).unwrap();
    app.session.install_library_source("workshop-source", Arc::new(pcbcraft_storage::library::load(path).unwrap())).unwrap();
    app.run_window_command(&ctx, "app.set_workspace", &json!({"view":view.0,"workspace":"library"})).unwrap();
    app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
    assert_eq!(app.views.active.library.as_ref().unwrap().selected_key().unwrap().revision, base + 1);
    app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
    assert_eq!(app.library_editors.documents.len(), 1);
    assert_eq!(app.library_editors.notice(), Some(format!("Switched to the open symbol, open at revision {base}; its edits were kept.").as_str()));
}

/// Switching to an already open item through the live `app.library_catalog_edit` command
/// replaces a shown failed-open error with the switch notice instead of hiding behind it. An
/// unrelated shell message is kept, as for save, export and publication results.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn catalog_edit_switch_replaces_a_shown_open_error() {
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    let view = app.views.active.id();
    let browse = json!({"view":view.0,"source":"workshop-source","type":1,"item":"connector"});
    app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
    app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
    let switched = "Switched to the open symbol; its edits were kept.";
    let switch_again = |app: &mut PcbApp| {
        app.run_window_command(&ctx, "app.set_workspace", &json!({"view":view.0,"workspace":"library"})).unwrap();
        app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
        app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
        app.adopt_opened_library(&ctx);
    };

    // A picker open fails, and the shell shows its error.
    let open_error = "This is a published footprint, not an editable library item.";
    let send = app.library_editors.files.stand_in();
    app.library_editors.open_target = Some(view);
    send.send(Err(open_error.into())).unwrap();
    app.library_editors.poll();
    app.adopt_opened_library(&ctx);
    assert_eq!(app.message.as_deref(), Some(open_error));

    switch_again(&mut app);
    assert_eq!(app.message, None);
    assert_eq!(app.library_editors.notice(), Some(switched));

    app.message = Some("Unrelated problem".into());
    switch_again(&mut app);
    assert_eq!(app.message.as_deref(), Some("Unrelated problem"));
    assert_eq!(app.library_editors.notice(), Some(switched));
}

/// A conflicting catalog revision is refused even when its identity is already open: the live
/// `app.library_catalog_edit` command follows the disabled Edit in Parts Library and does not
/// switch to the open document, which keeps its edits and stays in the background.
#[test]
fn catalog_edit_refuses_a_conflicting_selection_whose_identity_is_open() {
    for (kind, item_id, noun) in [(1, "connector", "symbol"), (2, "header-1x02-254", "footprint")] {
        let (mut app, temp) = fixture();
        let ctx = Context::default();
        let view = app.views.active.id();
        let browse = json!({"view":view.0,"source":"workshop-source","type":kind,"item":item_id});
        app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
        app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap();
        let id = app.library_editors.active.unwrap();
        app.library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
        let edited = app.library_editors.documents[&id].session.snapshot();
        let base = app.library_editors.documents[&id].session.published().unwrap().revision;
        // A second source publishes different content under the same library, item and revision.
        let twin = temp.path().join("twin");
        let manifest = pcbcraft_storage::library::publishing::read_manifest(std::path::Path::new(&app.library_sources.registered[0].path)).unwrap();
        pcbcraft_storage::library::publishing::create(&twin, &manifest).unwrap();
        let mut item = (*edited).clone();
        item.revision = base;
        let prepared = engine::prepare(Arc::new(item), &manifest, base - 1, None, true).unwrap();
        pcbcraft_storage::library::publishing::publish(&twin, &prepared).unwrap();
        app.session.install_library_source("twin-source", Arc::new(pcbcraft_storage::library::load(&twin).unwrap())).unwrap();
        app.library_editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        app.run_window_command(&ctx, "app.set_workspace", &json!({"view":view.0,"workspace":"library"})).unwrap();
        app.run_window_command(&ctx, "app.library_browse", &browse).unwrap();
        let key = app.views.active.library.as_ref().unwrap().selected_key().unwrap().clone();
        assert_eq!(key.revision, base, "{noun}");
        assert!(app.session.libraries().conflicting(&key), "{noun}: the fixture must select a conflicting revision");
        let (active, shown) = (app.library_editors.active, app.views.active.definition);

        let refused = app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":view.0})).unwrap_err();
        assert!(refused.contains("conflicting revision"), "{noun}: {refused}");
        assert_eq!(app.library_editors.documents.len(), 2, "{noun}");
        assert_eq!((app.library_editors.active, app.views.active.definition), (active, shown), "{noun}: nothing is focused or shown");
        assert_ne!(app.views.active.definition, Some(id), "{noun}: the open document must not be shown");
        assert_eq!(app.library_editors.documents[&id].session.snapshot(), edited, "{noun}");
        assert_eq!(app.library_editors.notice(), None, "{noun}");
    }
}

/// A generated one-solid STEP box from the geometry crate's fixtures.
const BOX: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/box.step");

/// Import metadata for the box, as an agent passes it.
fn box_metadata() -> Value {
    json!({"name":"Box body","license":"CC0-1.0","redistribution":"allowed",
        "source":{"kind":"original","reference":"pcbcraft","locator":"geometry fixtures"}})
}

/// Run one live window command through the same MCP policy an agent uses.
fn live_command(app: &mut PcbApp, ctx: &Context, command: &str, params: Value) -> Result<Value, pcbcraft_mcp::Failure> {
    let request = json!({"method":"engine.execute","params":{"command":command,"params":params}});
    pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app, ctx }, &request)
}

/// A STEP file imported by path is read and checked on the publication worker, written as its
/// asset and then its r1 record, and the refreshed catalog lists it as a `model` item.
#[test]
fn model_import_by_path_publishes_the_asset_and_record_and_lists_the_model() {
    use sha2::{Digest, Sha256};
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let step = temp.path().join("box.STEP");
    std::fs::write(&step, BOX).unwrap();
    let params = json!({"source":"workshop-source","path":step,"metadata":box_metadata()});
    live_command(&mut app, &ctx, "app.library_import_model", params.clone()).unwrap();
    assert!(app.library_editors.publisher.busy());
    finish(&mut app, &ctx);
    let root = temp.path().join("workshop");
    let sha = format!("{:x}", Sha256::digest(BOX));
    assert_eq!(std::fs::read(root.join(format!("models/assets/{sha}.step"))).unwrap(), BOX);
    let record = std::fs::read_to_string(root.join("models/box-body-r1.json")).unwrap();
    assert!(record.contains(&sha), "{record}");
    assert_eq!(app.library_editors.notice.as_deref(), Some("Saved Box body to the library."));
    assert!(app.library_editors.publisher.recovery.is_none());
    let found = live_command(&mut app, &ctx, sources::SEARCH, json!({"query":"Box","kind":"model"})).unwrap();
    assert_eq!(found[0]["source"], "workshop-source", "{found}");
    assert_eq!(found[0]["key"], json!({"library":"workshop","kind":"model","id":"box-body","revision":1}), "{found}");
    // The same file and metadata again is refused by the shared engine rule before any worker
    // starts, and writes nothing.
    let error = live_command(&mut app, &ctx, "app.library_import_model", params).unwrap_err().to_string();
    assert!(error.contains("already exists"), "{error}");
    assert!(!app.library_editors.publisher.busy());
    assert_eq!(std::fs::read_dir(root.join("models")).unwrap().count(), 2);
}

/// Refusals before any worker starts: an unknown or read-only source, a relative path, and a
/// file that is not `.step`/`.stp`. A missing file and a file over 64 MiB are refused by the
/// worker without writing anything.
#[test]
fn model_import_refuses_bad_sources_paths_and_oversized_files() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    let run = |app: &mut PcbApp, source: &str, path: Value| {
        live_command(app, &ctx, "app.library_import_model", json!({"source":source,"path":path,"metadata":box_metadata()}))
    };
    let error = run(&mut app, "missing", json!(step)).unwrap_err();
    assert!(error.to_string().contains("writable"), "{error}");
    assert!(run(&mut app, "workshop-source", json!("box.step")).is_err());
    let text = temp.path().join("box.txt");
    std::fs::write(&text, BOX).unwrap();
    assert!(run(&mut app, "workshop-source", json!(text)).unwrap_err().to_string().contains(".step"));
    assert!(!app.library_editors.publisher.busy());

    run(&mut app, "workshop-source", json!(temp.path().join("absent.step"))).unwrap();
    finish(&mut app, &ctx);
    assert!(app.library_editors.notice.as_deref().unwrap_or_default().contains("absent.step"), "{:?}", app.library_editors.notice);
    let large = temp.path().join("large.stp");
    std::fs::File::create(&large).unwrap().set_len(pcbcraft_engine::library::parts::MAX_MODEL_BYTES + 1).unwrap();
    run(&mut app, "workshop-source", json!(large)).unwrap();
    finish(&mut app, &ctx);
    assert!(app.library_editors.notice.as_deref().unwrap_or_default().contains("64 MiB"), "{:?}", app.library_editors.notice);
    assert!(!temp.path().join("workshop/models").exists());
}

const CYLINDER: &[u8] = include_bytes!("../../../../geometry/tests/fixtures/step/cylinder.step");

/// Capture an import of `box.step` with `box_metadata()` into the workshop as if the worker
/// stopped after the asset or record could have become visible.
#[allow(clippy::unwrap_used)]
fn capture_box_import(app: &mut PcbApp, temp: &tempfile::TempDir) {
    use pcbcraft_engine::library::model_import;
    let root = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&root).unwrap();
    let destination = pcbcraft_storage::library::load(&root).unwrap();
    let metadata = model_import::Metadata::parse(&box_metadata()).unwrap();
    let prepared = model_import::prepare(BOX, &metadata, &destination, &manifest, 0, None, false).unwrap();
    let generation = app.session.libraries().generation();
    app.library_editors.publisher.recovery = Some(Request {
        document: 0,
        source: "workshop-source".into(),
        path: root.to_str().unwrap().to_owned(),
        generation,
        prepared: Capture::Model(Arc::new(prepared)),
    });
}

/// A second writable library, `bench`, registered as `bench-source`.
#[allow(clippy::unwrap_used)]
fn add_bench_library(app: &mut PcbApp, temp: &tempfile::TempDir) {
    let root = temp.path().join("bench");
    pcbcraft_storage::library::publishing::create(&root, &engine::new_library("bench", "Bench", "MIT").unwrap()).unwrap();
    app.session.install_library_source("bench-source", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "bench-source".into(),
        path: root.to_str().unwrap().into(),
        name: "Bench".into(),
        writable: true,
    });
}

fn cylinder_metadata() -> Value {
    json!({"name":"Pin cylinder","license":"MIT","redistribution":"unknown",
        "source":{"kind":"original","reference":"pcbcraft","locator":"geometry fixtures"}})
}

/// Model files written under a library's `models` folder, assets included.
fn model_files(temp: &tempfile::TempDir, library: &str) -> usize {
    walk(&temp.path().join(library).join("models"))
}
fn walk(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |entries| entries.flatten().map(|entry| if entry.path().is_dir() { walk(&entry.path()) } else { 1 }).sum())
}

/// While an uncertain model import is pending, an import of an entirely different model, the
/// same model to another library, or the same metadata with another file is refused with the
/// verify instruction. The captured model is not published by it and nothing is written.
#[test]
fn an_uncertain_model_import_refuses_a_different_import() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    add_bench_library(&mut app, &temp);
    capture_box_import(&mut app, &temp);
    let (boxed, cylinder) = (temp.path().join("box.step"), temp.path().join("cylinder.step"));
    std::fs::write(&boxed, BOX).unwrap();
    std::fs::write(&cylinder, CYLINDER).unwrap();
    for request in [
        json!({"source":"workshop-source","path":cylinder,"metadata":cylinder_metadata()}),
        json!({"source":"bench-source","path":boxed,"metadata":box_metadata()}),
    ] {
        let error = live_command(&mut app, &ctx, "app.library_import_model", request).unwrap_err().to_string();
        assert!(error.contains("app.library_verify_model_import") && error.contains("Box body"), "{error}");
        assert!(!app.library_editors.publisher.busy());
    }
    // The same metadata and destination with another file is refused once the worker reads it.
    live_command(&mut app, &ctx, "app.library_import_model", json!({"source":"workshop-source","path":cylinder,"metadata":box_metadata()})).unwrap();
    finish(&mut app, &ctx);
    let notice = app.library_editors.notice.clone().unwrap_or_default();
    assert!(notice.contains("app.library_verify_model_import"), "{notice}");
    assert!(app.library_editors.publisher.recovery.is_some());
    assert_eq!((model_files(&temp, "workshop"), model_files(&temp, "bench")), (0, 0));
}

/// Importing exactly the captured request again (same destination, file and metadata) retries
/// it: the captured r1 is verified and written once, never a second revision.
#[test]
fn retrying_the_captured_model_import_verifies_it() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    capture_box_import(&mut app, &temp);
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    live_command(&mut app, &ctx, "app.library_import_model", json!({"source":"workshop-source","path":step,"metadata":box_metadata()})).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.notice.as_deref(), Some("Saved Box body to the library."));
    assert!(app.library_editors.publisher.recovery.is_none());
    assert_eq!(model_files(&temp, "workshop"), 2);
    assert!(std::fs::read_to_string(temp.path().join("workshop/models/box-body-r1.json")).unwrap().contains("CC0-1.0"));
}

/// `app.library_verify_model_import` verifies the captured model deliberately; the import it
/// refused before then runs as asked. Without a model capture the command refuses.
#[test]
fn verifying_a_model_import_explicitly_keeps_the_new_import_available() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let error = live_command(&mut app, &ctx, "app.library_verify_model_import", json!({})).unwrap_err().to_string();
    assert!(error.contains("No 3D model import is unconfirmed"), "{error}");
    capture_box_import(&mut app, &temp);
    let cylinder = temp.path().join("cylinder.step");
    std::fs::write(&cylinder, CYLINDER).unwrap();
    let request = json!({"source":"workshop-source","path":cylinder,"metadata":cylinder_metadata()});
    assert!(live_command(&mut app, &ctx, "app.library_import_model", request.clone()).is_err());
    live_command(&mut app, &ctx, "app.library_verify_model_import", json!({})).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.notice.as_deref(), Some("Saved Box body to the library."));
    assert!(app.library_editors.publisher.recovery.is_none());
    live_command(&mut app, &ctx, "app.library_import_model", request).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.notice.as_deref(), Some("Saved Pin cylinder to the library."));
    assert!(std::fs::read_to_string(temp.path().join("workshop/models/pin-cylinder-r1.json")).unwrap().contains("MIT"));
    assert_eq!(model_files(&temp, "workshop"), 4);
}

/// Another document's uncertain publication refuses both a model import and the model verify.
#[test]
fn an_uncertain_drawing_publication_refuses_model_import_and_verify() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&temp.path().join("workshop")).unwrap();
    let drawing = engine::prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    capture_box_import(&mut app, &temp);
    let captured = app.library_editors.publisher.recovery.take().unwrap();
    app.library_editors.publisher.recovery = Some(Request { document: 7, prepared: Capture::Drawing(drawing), ..captured });
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    let error = live_command(&mut app, &ctx, "app.library_import_model", json!({"source":"workshop-source","path":step,"metadata":box_metadata()}));
    assert!(error.unwrap_err().to_string().contains("Verify the previous uncertain publication"));
    let error = live_command(&mut app, &ctx, "app.library_verify_model_import", json!({}));
    assert!(error.unwrap_err().to_string().contains("No 3D model import is unconfirmed"));
    assert!(!app.library_editors.publisher.busy());
}

/// "Review edits" in the close prompt verifies an uncertain 3D model import, which has no
/// document to show, instead of closing the prompt with the recovery left unresolved.
#[test]
fn reviewing_edits_verifies_an_uncertain_model_import() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    capture_box_import(&mut app, &temp);
    app.review_library_edits(&ctx, None);
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.notice.as_deref(), Some("Saved Box body to the library."));
    assert!(app.library_editors.publisher.recovery.is_none());
}

/// While a model import is unconfirmed, the ribbon's 3D model tool becomes the explicit verify
/// action instead of a file picker; once verified it imports again.
#[test]
fn gui_ribbon_verifies_an_unconfirmed_model_import() {
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop-source","type":0})).unwrap();
    capture_box_import(&mut app, &temp);
    let mut h = Harness::builder().with_size(egui::vec2(1500., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_label("Verify unconfirmed 3D model import").click();
    h.run();
    let ctx = h.ctx.clone();
    finish(h.state_mut(), &ctx);
    h.run();
    assert_eq!(h.state().library_editors.notice.as_deref(), Some("Saved Box body to the library."));
    assert!(!h.get_by_label("Import 3D model…").accesskit_node().is_disabled());
}

/// Deliver a finished publisher result as the worker would, then handle it.
#[allow(clippy::unwrap_used)]
fn complete_with(app: &mut PcbApp, ctx: &Context, completion: Completion) {
    let (send, receive) = mpsc::sync_channel(1);
    app.library_editors.publisher.pending = Some(receive);
    send.send(Event::Finished(Ok(completion))).unwrap();
    app.poll_library_publication(ctx);
}

/// The Parts Library ribbon offers Import 3D model… while a writable library exists. A picked
/// STEP file opens a form that names the destination library and the record metadata; Import
/// stays disabled until the licence and redistribution are stated, then runs the
/// `app.library_import_model` path, and the library's item list shows the model.
#[test]
fn gui_import_3d_model_from_a_picked_file_lists_the_model() {
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    let (mut app, temp) = fixture();
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    let ctx = Context::default();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop-source","type":0})).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1500., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    assert!(!h.get_by_label("Import 3D model…").accesskit_node().is_disabled());
    let ctx = h.ctx.clone();
    complete_with(h.state_mut(), &ctx, Completion::ModelPicked(step.clone()));
    h.run();
    h.get_by_label("Import 3D model");
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Name").value().as_deref(), Some("box"));
    assert!(h.get_by_role_and_label(egui::Role::Button, "Import").accesskit_node().is_disabled());
    h.get_by_role_and_label(egui::Role::TextInput, "License").click();
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "License").type_text("CC0-1.0");
    h.run();
    crate::tests::click(&mut h, "Redistribution");
    crate::tests::click(&mut h, "Allowed");
    assert!(!h.get_by_role_and_label(egui::Role::Button, "Import").accesskit_node().is_disabled());
    crate::tests::click(&mut h, "Import");
    finish(h.state_mut(), &ctx);
    h.run();
    assert_eq!(h.state().library_editors.notice.as_deref(), Some("Saved box to the library."));
    assert!(matches!(h.state().dialog, Dialog::None));
    let record = std::fs::read_to_string(temp.path().join("workshop/models/box-r1.json")).unwrap();
    assert!(record.contains("CC0-1.0") && record.contains("\"allowed\"") && record.contains("box.step"), "{record}");
    assert!(!record.contains(temp.path().to_str().unwrap()), "the record never stores the host path: {record}");
    h.get_by_label("3D model workshop/box r1");
}

/// A refused import keeps the form open with the reason, and Cancel closes it without writing.
#[test]
fn gui_import_3d_model_shows_refusals_in_the_form() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, temp) = fixture();
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    let ctx = Context::default();
    complete_with(&mut app, &ctx, Completion::ModelPicked(step));
    let mut h = Harness::builder().with_size(egui::vec2(1500., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "License").click();
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "License").type_text("CC0-1.0");
    h.run();
    crate::tests::click(&mut h, "Redistribution");
    crate::tests::click(&mut h, "Unknown");
    // A second operation is running, so the shared command refuses before any worker starts.
    let (_send, receive) = mpsc::sync_channel(1);
    h.state_mut().library_editors.publisher.pending = Some(receive);
    crate::tests::click(&mut h, "Import");
    h.get_by_label("Finish the current library operation first.");
    h.state_mut().library_editors.publisher.pending = None;
    crate::tests::click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!temp.path().join("workshop/models").exists());
}

/// A STEP file picked while another dialog is open waits for it to close instead of replacing it.
#[test]
fn a_picked_model_does_not_replace_another_dialog() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    app.dialog = Dialog::LibraryClose(None);
    complete_with(&mut app, &ctx, Completion::ModelPicked(temp.path().join("boîtier.step")));
    assert!(matches!(app.dialog, Dialog::LibraryClose(None)));
    app.dialog = Dialog::None;
    app.poll_library_publication(&ctx);
    assert!(matches!(&app.dialog, Dialog::ModelImport(draft) if draft.name == "boîtier" && draft.origin == "boîtier.step"));
}

/// A non-UTF-8 filename is escaped before rendering and refused on Import,
/// without depending on platform fonts to supply the replacement character.
#[cfg(unix)]
#[test]
fn gui_import_3d_model_refuses_a_non_utf8_path() {
    use egui_kittest::{Harness, kittest::Queryable};
    use std::os::unix::ffi::OsStrExt;
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let step = temp.path().join(std::ffi::OsStr::from_bytes(b"box\xff.step"));
    complete_with(&mut app, &ctx, Completion::ModelPicked(step.clone()));
    let Dialog::ModelImport(draft) = &app.dialog else { panic!("model import form missing") };
    assert_eq!(draft.path, step);
    assert_eq!(draft.name, r"box\xff");
    assert_eq!(draft.origin, r"box\xff.step");
    assert_eq!(model_path_text(draft.path.file_name()), r"box\xff.step");
    let mut h = Harness::builder().with_size(egui::vec2(1500., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "License").click();
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "License").type_text("CC0-1.0");
    h.run();
    crate::tests::click(&mut h, "Redistribution");
    crate::tests::click(&mut h, "Unknown");
    crate::tests::click(&mut h, "Import");
    h.get_by_label("Rename the file so its path is valid UTF-8, then pick it again.");
    assert!(matches!(h.state().dialog, Dialog::ModelImport(_)));
}

/// Opening a FIFO named like a STEP file returns at once instead of waiting for a writer, so a
/// picked special file cannot hold the publication worker.
#[cfg(target_os = "linux")]
#[test]
fn model_import_fifo_open_returns_without_a_writer() {
    use rustix::fs::{CWD, Mode, mkfifoat};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("model.step");
    mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || send.send(open_model_file(&path)).unwrap());
    let error = receive.recv_timeout(Duration::from_secs(5)).expect("opening a FIFO must not wait for a writer").unwrap_err();
    assert!(error.contains("not a regular file"), "{error}");
}

/// With no writable library registered there is nowhere to import to, so the tool is disabled.
#[test]
fn import_3d_model_needs_a_writable_library() {
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    let (mut app, _temp) = fixture();
    app.library_sources.registered.clear();
    let mut h = Harness::builder().with_size(egui::vec2(1500., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    assert!(h.get_by_label("Import 3D model…").accesskit_node().is_disabled());
}

/// The live editor's MCP command list offers `app.library_import_model` with the shared
/// metadata schema, and not the headless-only inline preparation.
#[test]
fn live_mcp_lists_the_model_import_with_its_metadata_schema() {
    let (mut app, _temp) = fixture();
    let ctx = Context::default();
    let request = json!({"method":"engine.commands"});
    let list = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: &mut app, ctx: &ctx }, &request).unwrap();
    let commands = list.as_array().unwrap();
    let import = commands.iter().find(|entry| entry["id"] == "app.library_import_model").expect("listed");
    assert_eq!(import["params"]["properties"]["metadata"]["required"], json!(["name", "license", "redistribution", "source"]), "{import}");
    assert!(!commands.iter().any(|entry| entry["id"] == sources::PREPARE_MODEL_IMPORT));
}

/// Imported models are a browser kind of their own: the library's tree has a 3D models node
/// that lists only models, and the Type filter offers 3D model.
#[test]
fn browser_lists_imported_models_under_their_own_node() {
    use egui_kittest::{Harness, kittest::Queryable};
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    live_command(&mut app, &ctx, "app.library_import_model", json!({"source":"workshop-source","path":step,"metadata":box_metadata()})).unwrap();
    finish(&mut app, &ctx);
    let view = app.views.active.id();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":"workshop-source","type":0})).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1500., 900.)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    crate::tests::click(&mut h, "Browser tree actions");
    crate::tests::click(&mut h, "Expand all branches");
    crate::tests::click(&mut h, "3D models in Workshop");
    h.get_by_label("3D model workshop/box-body r1");
    assert!(h.query_by_label("Symbol workshop/connector r4").is_none());
}

/// Publishing a STEP record and attaching it are distinct operations. Even a stale draft
/// leaves the imported model available without overwriting edits made during the file job.
#[test]
fn package_step_import_observes_draft_revision() {
    for (stale, disconnect) in [(false, None), (true, None), (false, Some(false)), (true, Some(false)), (false, Some(true))] {
        let (mut app, temp, id) = crate::part_documents::tests::fixture();
        let step = temp.path().join("box.step");
        std::fs::write(&step, BOX).unwrap();
        let ctx = Context::default();
        let before = app.session.revision();
        let revision = app.library_editors.parts[&id].session.revision();
        app.import_library_model(&ctx, &json!({"source":"workshop","path":step,"metadata":box_metadata()})).unwrap();
        app.library_editors.publisher.package = Some(PackageTarget { document: id, revision, package: Some("header".into()) });
        if let Some(disconnect) = disconnect {
            // Let the real write finish, then simulate losing its acknowledgement.
            let publisher = &mut app.library_editors.publisher;
            let events = publisher.pending.take().unwrap();
            let timeout = Duration::from_secs(5);
            let Event::Prepared(request) = events.recv_timeout(timeout).unwrap() else { panic!() };
            assert!(matches!(events.recv_timeout(timeout), Ok(Event::Finished(Ok(Completion::Published(..))))));
            let (tx, rx) = std::sync::mpsc::channel();
            publisher.pending = Some(rx);
            tx.send(Event::Prepared(request.clone())).unwrap();
            if !disconnect {
                tx.send(Event::Finished(Ok(Completion::Unconfirmed(request, "lost acknowledgement".into())))).unwrap();
            }
            drop(tx);
            finish(&mut app, &ctx);
            app.verify_model_import(&ctx).unwrap();
        }
        if stale {
            let mut record = app.library_editors.parts[&id].session.record().clone();
            let pcbcraft_engine::part_authoring::Record::Part(p) = &mut record else { panic!() };
            p.name = "Edited while importing".into();
            app.replace_part_document(id, revision, record).unwrap();
        }
        finish(&mut app, &ctx);
        let pcbcraft_engine::part_authoring::Record::Part(p) = app.library_editors.parts[&id].session.record() else { panic!() };
        let model = p.packages["header"].model.as_ref().and_then(|m| m.definition());
        assert_eq!(model.is_some(), !stale, "{:?}", app.library_editors.notice);
        assert!(app.session.libraries().source_items("workshop").iter().any(|i| i.model().is_some()));
        assert_eq!(app.session.revision(), before);
    }
}

pub(in crate::library_editors) const KICAD_SYMBOLS: &str = include_str!("../../../../kicad/tests/fixtures/symbols-kicad10.kicad_sym");

/// The KiCad symbol statuses of the last import, by symbol name.
#[allow(clippy::unwrap_used)]
fn kicad_statuses(app: &PcbApp) -> Vec<(String, String)> {
    let summary = app.library_editors.publisher.inspect()["kicad_import"]["symbols"].clone();
    summary.as_array().unwrap().iter().map(|symbol| (symbol["name"].as_str().unwrap().into(), symbol["status"].as_str().unwrap().into())).collect()
}

/// A dry run reports what an import would do and writes nothing. The import then publishes the
/// new symbols as r1 records the catalog lists, refuses an unknown name without stopping the
/// others, and importing the same symbol again reports it as already in the library.
#[test]
fn kicad_symbols_import_by_path_into_a_writable_library() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let file = temp.path().join("bench.kicad_sym");
    std::fs::write(&file, KICAD_SYMBOLS).unwrap();
    let pair = json!([{"name":"R_TEST"},{"name":"R_TEST_1K"},{"name":"NOT_THERE"}]);
    let root = temp.path().join("workshop");
    let files = || std::fs::read_dir(root.join("symbols")).unwrap().count();
    let before = files();

    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", json!({"source":"workshop-source","path":file,"symbols":pair,"dry_run":true}))
        .unwrap();
    finish(&mut app, &ctx);
    let want = |a: &str, b: &str| vec![("R_TEST".into(), a.into()), ("R_TEST_1K".into(), a.into()), ("NOT_THERE".into(), b.into())];
    assert_eq!(kicad_statuses(&app), want("new", "refused"));
    assert_eq!(files(), before);

    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", json!({"source":"workshop-source","path":file,"symbols":pair})).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(kicad_statuses(&app), want("imported", "refused"));
    assert_eq!(app.library_editors.notice.as_deref(), Some("KiCad symbols: 2 imported, 1 refused."));
    assert_eq!(files(), before + 2);
    let record: Value = serde_json::from_str(&std::fs::read_to_string(root.join("symbols/r-test-r1.json")).unwrap()).unwrap();
    assert_eq!(record["source"]["locator"], "bench.kicad_sym:R_TEST");
    let found = live_command(&mut app, &ctx, sources::SEARCH, json!({"query":"R_TEST_1K","kind":"symbol"})).unwrap();
    assert_eq!(found[0]["source"], "workshop-source", "{found}");

    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST"}]}))
        .unwrap();
    finish(&mut app, &ctx);
    assert_eq!(kicad_statuses(&app), vec![("R_TEST".into(), "available".into())]);
    assert_eq!(files(), before + 2);

    // Refused before a worker starts: a file that isn't a KiCad library, a read-only or unknown
    // destination, and symbols the schema doesn't allow.
    let run = |app: &mut PcbApp, params: Value| live_command(app, &ctx, "app.library_import_kicad_symbols", params).unwrap_err().to_string();
    let text = temp.path().join("bench.txt");
    assert!(run(&mut app, json!({"source":"workshop-source","path":text,"symbols":[{"name":"R_TEST"}]})).contains(".kicad_sym"));
    assert!(run(&mut app, json!({"source":"missing","path":file,"symbols":[{"name":"R_TEST"}]})).contains("writable"));
    assert!(run(&mut app, json!({"source":"workshop-source","path":file,"symbols":[]})).contains("symbols"));
    assert!(!app.library_editors.publisher.busy());
}

/// The KiCad fixture's symbol `name`, prepared for the `workshop` library under `root` and, when
/// `published`, published there, as a request an import captured before its write: what an
/// unconfirmed symbol leaves.
#[allow(clippy::unwrap_used, clippy::panic)]
fn kicad_request(app: &PcbApp, root: &std::path::Path, name: &str, published: bool) -> Request {
    use pcbcraft_engine::kicad_import::symbol_library::import::{KicadSymbolLibrary, publication};
    let manifest = pcbcraft_storage::library::publishing::read_manifest(root).unwrap();
    let library = KicadSymbolLibrary::packed(KICAD_SYMBOLS).unwrap();
    let choice = publication::Choice { name: name.into(), copy_as: None };
    let destination = pcbcraft_storage::library::load(root).unwrap();
    let outcomes = publication::prepare(&library, "bench.kicad_sym", &[choice], &destination, &Default::default(), &manifest).unwrap();
    let publication::Outcome::New(prepared) = outcomes[0].1.clone() else { panic!("not new") };
    if published {
        pcbcraft_storage::library::publishing::publish(root, &*prepared).unwrap();
    }
    Request {
        document: 0,
        source: "workshop-source".into(),
        path: root.to_str().unwrap().into(),
        generation: app.session.libraries().generation(),
        prepared: Capture::KicadSymbol(prepared),
    }
}

/// Another publisher fills the library after an import was prepared, so that only the first of
/// its two symbols still fits: neither is written, as if the import had been refused before.
#[test]
fn a_kicad_import_that_no_longer_fits_writes_nothing() {
    use pcbcraft_engine::kicad_import::symbol_library::import::{KicadSymbolLibrary, publication};
    use sources::{MAX_FILE_BYTES, MAX_SOURCE_BYTES};
    let (app, temp) = fixture();
    let root = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&root).unwrap();
    let kicad = KicadSymbolLibrary::packed(KICAD_SYMBOLS).unwrap();
    let choices = ["R_TEST", "R_TEST_1K"].map(|name| publication::Choice { name: name.into(), copy_as: None });
    let before = pcbcraft_storage::library::load(&root).unwrap();
    let outcomes = publication::prepare(&kicad, "bench.kicad_sym", &choices, &before, &Default::default(), &manifest).unwrap();
    let texts = outcomes.iter().map(|(_, outcome)| match outcome {
        publication::Outcome::New(prepared) => prepared.documents().values().next().unwrap().clone(),
        _ => panic!("not new"),
    });
    let texts: Vec<String> = texts.collect();

    // Valid symbols, padded so that exactly the first new symbol still fits.
    let mut fill = MAX_SOURCE_BYTES - before.size().1 - texts[0].len();
    for index in 0.. {
        // The last two share the rest, so that neither is smaller than a symbol.
        let size = if fill > 2 * MAX_FILE_BYTES { MAX_FILE_BYTES } else { fill.div_ceil(2).max(MAX_FILE_BYTES / 2) }.min(fill);
        let mut text = texts[0].replacen("\"id\": \"r-test\"", &format!("\"id\": \"fill-{index}\""), 1);
        text.push_str(&" ".repeat(size - text.len()));
        std::fs::write(root.join(format!("symbols/fill-{index}-r1.json")), text).unwrap();
        fill -= size;
        if fill == 0 {
            break;
        }
    }
    let full = pcbcraft_storage::library::load(&root).unwrap();
    assert!(full.problems().is_empty(), "{:?}", full.problems());
    assert_eq!(full.size().1 + texts[0].len(), MAX_SOURCE_BYTES);

    let path = root.to_str().unwrap().to_owned();
    let generation = app.session.libraries().generation();
    let target = KicadTarget { source: "workshop-source".into(), path, library: full.library().into(), generation, dry_run: false };
    let (send, _events) = mpsc::sync_channel(8);
    let Completion::KicadImported { symbols, refresh, unconfirmed, .. } = publish_kicad_symbols(target, outcomes, &send) else {
        panic!("not an import")
    };
    for symbol in &symbols {
        assert_eq!(symbol["status"], "not_written", "{symbol}");
        assert!(symbol["reason"].as_str().unwrap().contains("The new symbols take"), "{symbol}");
    }
    assert_eq!(symbols.len(), 2);
    assert!(refresh.is_none() && unconfirmed.is_none());
    assert_eq!(pcbcraft_storage::library::load(&root).unwrap().size(), full.size());
}

/// While a symbol of an import is unconfirmed, another import, even a dry run, only verifies
/// that symbol: it confirms the visible record without writing another, and other imports are
/// refused first.
#[test]
fn an_unconfirmed_kicad_symbol_is_verified_by_the_next_import() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let root = temp.path().join("workshop");
    app.library_editors.publisher.recovery = Some(kicad_request(&app, &root, "R_TEST", true));
    app.library_editors.publisher.kicad_import = Some(json!({"dry_run":false,"symbols":[{"name":"R_TEST","status":"unconfirmed"}]}));
    let files = std::fs::read_dir(root.join("symbols")).unwrap().count();
    let model = live_command(
        &mut app,
        &ctx,
        "app.library_import_model",
        json!({"source":"workshop-source","path":temp.path().join("x.step"),"metadata":box_metadata()}),
    );
    assert!(model.unwrap_err().to_string().contains("Verify"));

    let file = temp.path().join("bench.kicad_sym");
    std::fs::write(&file, KICAD_SYMBOLS).unwrap();
    live_command(
        &mut app,
        &ctx,
        "app.library_import_kicad_symbols",
        json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST_1K"}],"dry_run":true}),
    )
    .unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.notice.as_deref(), Some("Saved R_TEST to the library."));
    assert!(app.library_editors.publisher.recovery.is_none());
    assert!(app.library_editors.publisher.inspect()["kicad_import"].is_null());
    assert_eq!(std::fs::read_dir(root.join("symbols")).unwrap().count(), files);
}

/// An import that installs its own reloaded destination and leaves a symbol unconfirmed keeps it
/// verifiable: the next import confirms it without reporting the import's own refresh as a
/// change by another operation (review of #1471).
#[test]
fn an_unconfirmed_kicad_symbol_survives_its_own_import_refresh() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let root = temp.path().join("workshop");
    let request = kicad_request(&app, &root, "R_TEST", true);
    let started = app.session.libraries().generation();
    let library = request.prepared.reference().library;
    let target = KicadTarget { source: "workshop-source".into(), path: request.path.clone(), library, generation: started, dry_run: false };
    let refresh = pcbcraft_storage::library::load(&root).map(Arc::new);
    let symbols = vec![json!({"name":"R_TEST","status":"unconfirmed"})];
    let notice = app.finish_kicad_symbol_import(target, symbols, Some(refresh), Some((request, "Not confirmed".into())));
    assert!(!notice.contains("Refresh failed"), "{notice}");
    assert!(app.session.libraries().generation() > started);

    let file = temp.path().join("bench.kicad_sym");
    std::fs::write(&file, KICAD_SYMBOLS).unwrap();
    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST"}]}))
        .unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.library_editors.notice.as_deref(), Some("Saved R_TEST to the library."));
    assert!(app.library_editors.publisher.recovery.is_none());
}

/// The catalog remembers an imported symbol after its file is gone from the destination, and
/// a later import refuses that ID instead of writing its revision 1 again (review of #1471).
#[test]
fn a_kicad_import_refuses_an_id_the_catalog_remembers() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let root = temp.path().join("workshop");
    let file = temp.path().join("bench.kicad_sym");
    std::fs::write(&file, KICAD_SYMBOLS).unwrap();
    let import = json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST"}],"dry_run":true});
    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST"}]}))
        .unwrap();
    finish(&mut app, &ctx);
    assert_eq!(kicad_statuses(&app), vec![("R_TEST".into(), "imported".into())]);

    std::fs::remove_file(root.join("symbols/r-test-r1.json")).unwrap();
    let path = root.to_str().unwrap();
    let generation = app.session.libraries().generation();
    let reloaded = pcbcraft_storage::library::load(&root).map(Arc::new);
    app.adopt_published_source("workshop-source", path, generation, reloaded).unwrap();
    let loaded = app.session.libraries().inspect();
    let entry = loaded.as_array().unwrap().iter().find(|entry| entry["source"] == "workshop-source").unwrap();
    let library = entry["library"].as_str().unwrap().to_owned();
    assert_eq!(app.session.libraries().highest_revisions(&library, sources::Kind::Symbol).get("r-test"), Some(&1));

    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", import).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(kicad_statuses(&app), vec![("R_TEST".into(), "refused".into())]);
}

/// An unconfirmed KiCad symbol whose record never became visible is released by the next
/// import's verification without being written, and the reloaded destination lists what its
/// import saved before it (review of #1471).
#[test]
fn an_unwritten_kicad_symbol_is_released_without_writing() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let root = temp.path().join("workshop");
    // The import saved R_TEST_1K, then stopped after capturing R_TEST.
    kicad_request(&app, &root, "R_TEST_1K", true);
    app.library_editors.publisher.recovery = Some(kicad_request(&app, &root, "R_TEST", false));
    let files = std::fs::read_dir(root.join("symbols")).unwrap().count();

    let file = temp.path().join("bench.kicad_sym");
    std::fs::write(&file, KICAD_SYMBOLS).unwrap();
    let import = json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST"}]});
    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", import).unwrap();
    finish(&mut app, &ctx);
    let notice = app.library_editors.notice.clone().unwrap_or_default();
    assert!(notice.contains("R_TEST couldn't be confirmed and is no longer held") && notice.contains("Import KiCad symbols again"), "{notice}");
    assert!(app.library_editors.publisher.recovery.is_none());
    assert_eq!(std::fs::read_dir(root.join("symbols")).unwrap().count(), files);
    let found = live_command(&mut app, &ctx, sources::SEARCH, json!({"query":"R_TEST_1K","kind":"symbol"})).unwrap();
    assert_eq!(found[0]["source"], "workshop-source", "{found}");
}

/// A captured path that holds other bytes is never confirmed or replaced: the capture is
/// released and the file stays as it is, and later imports go ahead and publish new symbols
/// (review of #1471).
#[test]
fn a_kicad_capture_whose_path_holds_other_bytes_is_released() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let root = temp.path().join("workshop");
    let request = kicad_request(&app, &root, "R_TEST", false);
    let Capture::KicadSymbol(prepared) = &request.prepared else { panic!("not a KiCad capture") };
    let (path, text) = prepared.documents().iter().next().unwrap();
    let other = text.replace("\"R_TEST\"", "\"R_OTHER\"");
    assert_ne!(&other, text);
    std::fs::write(root.join(path), &other).unwrap();
    app.library_editors.publisher.recovery = Some(request.clone());

    let file = temp.path().join("bench.kicad_sym");
    std::fs::write(&file, KICAD_SYMBOLS).unwrap();
    let import = json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST"}]});
    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", import.clone()).unwrap();
    finish(&mut app, &ctx);
    assert!(app.library_editors.publisher.recovery.is_none());
    assert_eq!(std::fs::read_to_string(root.join(path)).unwrap(), other);
    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", import).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(kicad_statuses(&app), vec![("R_TEST".into(), "differs".into())]);
    let new = json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST_1K"}]});
    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", new).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(kicad_statuses(&app), vec![("R_TEST_1K".into(), "imported".into())]);
    assert!(root.join("symbols/r-test-1k-r1.json").is_file());
}

/// When the captured folder now holds another library, the capture is released without
/// writing, and the reload isn't installed in place of the registered library (review of
/// #1471).
#[test]
fn a_kicad_release_leaves_a_folder_holding_another_library_alone() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let root = temp.path().join("workshop");
    let library = |app: &PcbApp| {
        let loaded = app.session.libraries().inspect();
        loaded.as_array().unwrap().iter().find(|entry| entry["source"] == "workshop-source").unwrap()["library"].clone()
    };
    let before = library(&app);
    app.library_editors.publisher.recovery = Some(kicad_request(&app, &root, "R_TEST", false));
    let other = pcbcraft_engine::authoring::publishing::new_library("other", "Other", "MIT").unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    pcbcraft_storage::library::publishing::create(&root, &other).unwrap();

    let file = temp.path().join("bench.kicad_sym");
    std::fs::write(&file, KICAD_SYMBOLS).unwrap();
    let import = json!({"source":"workshop-source","path":file,"symbols":[{"name":"R_TEST"}]});
    live_command(&mut app, &ctx, "app.library_import_kicad_symbols", import).unwrap();
    finish(&mut app, &ctx);
    let notice = app.library_editors.notice.clone().unwrap_or_default();
    assert!(notice.contains("now holds another library"), "{notice}");
    assert!(app.library_editors.publisher.recovery.is_none());
    assert_eq!(library(&app), before);
    assert!(!root.join("symbols").exists() || std::fs::read_dir(root.join("symbols")).unwrap().count() == 0);
}

/// A publication's reload is offered for adoption only while the folder holds the publication's
/// library, whether after a write, a confirmation or a released KiCad capture (review of #1471).
#[test]
fn a_reload_is_refused_when_the_folder_holds_another_library() {
    let (app, temp) = fixture();
    let root = temp.path().join("workshop");
    let request = kicad_request(&app, &root, "R_TEST", false);
    let library = request.prepared.reference().library;
    assert_eq!(reload_library(&request.path, &library).unwrap().library(), library);
    let other = pcbcraft_engine::authoring::publishing::new_library("other", "Other", "MIT").unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    pcbcraft_storage::library::publishing::create(&root, &other).unwrap();
    let refused = reload_library(&request.path, &library).unwrap_err();
    assert!(refused.contains("now holds another library"), "{refused}");
    let Completion::Published(_, refresh) = refresh_publication(request) else { panic!("not a publication") };
    assert!(refresh.is_err());
}

/// A new revision of an existing model without `base_revision` is refused by the call itself,
/// naming `base_revision` and the revision it would become, and writes nothing; with
/// `base_revision` it imports r2.
#[test]
fn a_new_model_revision_without_base_revision_is_a_clear_error() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    let mut metadata = box_metadata();
    metadata["id"] = json!("box-body");
    live_command(&mut app, &ctx, "app.library_import_model", json!({"source":"workshop-source","path":step,"metadata":metadata})).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(model_files(&temp, "workshop"), 2);
    metadata["license"] = json!("MIT");
    let request = json!({"source":"workshop-source","path":step,"metadata":metadata});
    let error = live_command(&mut app, &ctx, "app.library_import_model", request.clone()).unwrap_err().to_string();
    assert!(error.contains("already has revision 1") && error.contains("`base_revision: 1`") && error.contains("revision 2"), "{error}");
    assert!(!app.library_editors.publisher.busy());
    assert_eq!(model_files(&temp, "workshop"), 2);
    let mut based = request;
    based["base_revision"] = json!(1);
    live_command(&mut app, &ctx, "app.library_import_model", based).unwrap();
    finish(&mut app, &ctx);
    assert!(temp.path().join("workshop/models/box-body-r2.json").is_file(), "{:?}", app.library_editors.notice);
}

/// With `wait: true`, the live reply to `app.library_import_model` is held until the import
/// finishes. It then carries the saved model's identity and digest, and a refusal comes back
/// as the request's error instead of only in the notice.
#[test]
fn waited_model_import_replies_with_the_saved_model_or_the_refusal() {
    use sha2::{Digest, Sha256};
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    let body = json!({"method":"engine.execute","params":{"command":"app.library_import_model",
        "params":{"source":"workshop-source","path":step,"metadata":box_metadata(),"wait":true}}});
    let answer = |app: &mut PcbApp, reply: std::sync::mpsc::Receiver<Value>| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            app.poll_remote_library_waits(&ctx);
            if let Ok(answer) = reply.try_recv() {
                return answer;
            }
            assert!(Instant::now() < deadline, "the waited import was never answered");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let (reply, _disconnect) = app.begin_test_live_request(&ctx, body.clone());
    assert!(reply.try_recv().is_err(), "the reply must wait for the import");
    let saved = answer(&mut app, reply);
    let import = &saved["result"]["model_import"];
    assert_eq!(import["state"], "saved", "{saved}");
    assert_eq!(import["model"]["source"], "workshop-source");
    assert_eq!(import["model"]["library"], "workshop");
    assert_eq!(import["model"]["id"], "box-body");
    assert_eq!(import["model"]["revision"], 1);
    assert_eq!(import["model"]["sha256"], format!("{:x}", Sha256::digest(BOX)));
    assert_eq!(import["notice"], "Saved Box body to the library.");
    assert!(!app.library_editors.publisher.busy());
    // The same file and metadata again is refused by the worker; the refusal is the error.
    let (reply, _disconnect) = app.begin_test_live_request(&ctx, body);
    let refused = answer(&mut app, reply);
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("already")), "{refused}");
    assert!(refused.get("result").is_none());
}

/// The only waiter of an import disconnects and the window stays hidden: the request is answered
/// `no_reply` (outcome unknown), not `cancelled`, and the import still finishes on the unpainted
/// passes a hidden window gets, saving the model and clearing `publication.busy` so later library
/// commands are admitted (review of #1819).
#[test]
fn disconnected_waited_import_finishes_on_a_hidden_window() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    let body = json!({"method":"engine.execute","params":{"command":"app.library_import_model",
        "params":{"source":"workshop-source","path":step,"metadata":box_metadata(),"wait":true}}});
    let (reply, disconnect) = app.begin_test_live_request(&ctx, body);
    assert!(app.library_editors.publisher.busy(), "the import started");
    disconnect();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut answer = None;
    while app.library_editors.publisher.busy() || answer.is_none() {
        assert!(Instant::now() < deadline, "the import never finished on unpainted passes: {answer:?}");
        // Only the logic pass runs: no painted frame polls the publication.
        let now = app.autosave.now();
        app.native_project_tick(&ctx, now);
        if let Ok(reply) = reply.try_recv() {
            answer = Some(reply);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let answer = answer.unwrap();
    assert_eq!(answer["code"], "no_reply", "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("may still save the model"), "{answer}");
    assert_eq!(app.library_editors.notice.as_deref(), Some("Saved Box body to the library."));
    assert!(temp.path().join("workshop/models/box-body-r1.json").is_file());
    assert!(!app.library_editors.publisher.busy());
}

/// A retry targets the captured folder even if the caller now selects a writable alternative.
#[test]
fn failed_refresh_blocks_drawing_recovery() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    add_bench_library(&mut app, &temp);
    let id = app.library_editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let root = temp.path().join("workshop");
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&root).unwrap();
    let prepared = engine::prepare(app.library_editors.documents[&id].session.snapshot(), &manifest, 0, None, false).unwrap();
    let record = root.join(prepared.documents().keys().next().unwrap());
    disconnect_drawing_publisher(&mut app, &ctx, id, root.to_str().unwrap().into(), prepared);
    app.refresh_test_folder(&ctx, true);
    app.publish_library_item(&ctx, id, 0, "bench-source", false).unwrap();
    finish(&mut app, &ctx);
    assert!(!record.exists());
    assert_eq!(app.library_editors.publisher.unconfirmed(), Some(id));
    assert!(!app.library_mutation_busy());
    app.refresh_test_folder(&ctx, false);
    app.publish_library_item(&ctx, id, 0, "workshop-source", false).unwrap();
    finish(&mut app, &ctx);
    assert!(record.is_file());
    assert_eq!(app.session.libraries().source_items("workshop-source").len(), 3);
    assert!(app.library_editors.publisher.recovery.is_none());
}

/// Both model commands leave the asset and record absent until the source reloads.
#[test]
fn failed_refresh_blocks_model_recovery() {
    let (mut app, temp) = fixture();
    let ctx = Context::default();
    capture_box_import(&mut app, &temp);
    let step = temp.path().join("box.step");
    std::fs::write(&step, BOX).unwrap();
    app.refresh_test_folder(&ctx, true);
    let import = json!({"source":"workshop-source","path":step,"metadata":box_metadata()});
    for (command, params) in [("app.library_import_model", import), ("app.library_verify_model_import", json!({}))] {
        live_command(&mut app, &ctx, command, params).unwrap();
        finish(&mut app, &ctx);
        assert_eq!(model_files(&temp, "workshop"), 0, "{command}");
        assert_eq!(app.library_editors.publisher.unconfirmed(), Some(0));
    }
    app.refresh_test_folder(&ctx, false);
    app.verify_model_import(&ctx).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(model_files(&temp, "workshop"), 2);
    assert!(app.library_editors.publisher.recovery.is_none());
}
