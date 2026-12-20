#![allow(clippy::unwrap_used)]
use super::*;
use egui_kittest::{Harness, kittest::Queryable as _};
use pcbcraft_engine::selection::Selection;
use std::sync::Arc;

const COMMAND: &str = "app.library_edit_selected";

/// Apply one project command at the current revision.
fn edit(app: &mut PcbApp, command: &str, mut params: Value) {
    params["expected_revision"] = json!(app.session.revision());
    app.session.apply(command, &params).unwrap();
}

/// Place the latest revision of a library symbol and return its project ID.
fn place(app: &mut PcbApp, library: &str, id: &str, x_nm: i64) -> String {
    let definition = app.session.libraries().latest_symbol(library, id).unwrap();
    let digest = sources::symbol_digest(&definition).unwrap();
    edit(
        app,
        pcbcraft_engine::PLACE_SYMBOL,
        json!({"library":library,"definition":id,"definition_revision":definition.revision(),"definition_digest":digest,"x_nm":x_nm,"y_nm":0}),
    );
    app.session.project().unwrap().symbols().last().unwrap().id()
}

/// A schematic pane with the writable workshop connector and a read-only built-in resistor
/// placed, plus the connector's workshop footprint on the board.
fn fixture() -> (PcbApp, tempfile::TempDir, String, String) {
    let (mut app, temp) = super::super::publishing::tests::fixture();
    let view = app.views.active.id();
    app.run_window_command(&Context::default(), "view.set_workspace", &json!({"view":view.0,"workspace":"schematic"})).unwrap();
    let connector = place(&mut app, "workshop", "connector", 0);
    let resistor = place(&mut app, "basic-components", "resistor", 25_400_000);
    let project = app.session.project().unwrap();
    let component = project.component(project.symbol(&connector).unwrap()).unwrap().id();
    let footprint = app.session.libraries().source_items("workshop-source").iter().find(|item| item.key.kind == sources::Kind::Footprint).unwrap();
    let (id, revision) = (footprint.key.id.clone(), footprint.key.revision);
    edit(&mut app, pcbcraft_engine::board::identity::CREATE_BOARD, json!({}));
    edit(
        &mut app,
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        json!({"component":component,"library":"workshop","definition":id,"definition_revision":revision,"mapping":{"1":"1","2":"2"}}),
    );
    edit(&mut app, pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    app.home = false;
    (app, temp, connector, resistor)
}

/// The panes visible in the main window, in layout order; tabs behind them are left out.
fn panes(app: &PcbApp) -> Vec<ViewId> {
    app.views.hosts[&app.views.main].layout.visible_views()
}

fn run(app: &mut PcbApp, view: ViewId, kind: &str) -> Result<(), String> {
    app.run_window_command(&Context::default(), COMMAND, &json!({"view":view.0,"kind":kind}))
}

/// The pinned symbol opens beside the schematic with its workshop as destination and leaves the
/// project untouched. Asking again shows the open document with its edit kept (#1310).
#[test]
fn symbol_opens_beside_the_schematic_and_switches_when_open() {
    let (mut app, _temp, connector, _) = fixture();
    let schematic = app.views.active.id();
    app.select(Selection::one_symbol(connector.clone()));
    let project = app.session.snapshot().unwrap();
    let pinned = project.symbol(&connector).unwrap().definition.revision();
    run(&mut app, schematic, "symbol").unwrap();

    let views = panes(&app);
    assert_eq!(views.len(), 2, "the editor opens in a split");
    assert!(app.views.view(schematic).unwrap().definition.is_none(), "the schematic stays visible");
    let id = app.library_editors.active.unwrap();
    let doc = &app.library_editors.documents[&id];
    assert_eq!(doc.session.published().unwrap().revision, pinned);
    assert_eq!(doc.session.snapshot().library, "workshop");
    assert_eq!(doc.publish_source.as_deref(), Some("workshop-source"));
    assert_eq!(app.library_editors.notice(), Some(publish_hint(sources::Kind::Symbol).as_str()));
    assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &project), "the project does not change");
    // The document remembers the part it came from, for the editor line, Publish and live clients.
    let reference = project.reference(project.symbol(&connector).unwrap());
    assert!(!reference.is_empty());
    let (origin, source) = app.library_editors.origin(id).unwrap();
    assert_eq!((origin.reference.as_str(), origin.key.revision, source), (reference.as_str(), pinned, Some("workshop-source")));
    let opened =
        app.library_editors.inspect()["documents"].as_array().unwrap().iter().find(|doc| doc["document"] == id).unwrap()["opened_from"].clone();
    assert_eq!(opened, json!({"reference":reference,"library":"workshop","id":origin.key.id,"revision":pinned}));

    app.library_editors.edit(id, 0, Action::Delete { objects: vec![3] }).unwrap();
    let edited = app.library_editors.documents[&id].session.snapshot();
    run(&mut app, schematic, "symbol").unwrap();
    assert_eq!(panes(&app), views, "an open item is shown, not opened twice");
    assert_eq!(app.library_editors.documents.len(), 1);
    assert_eq!(app.library_editors.documents[&id].session.snapshot(), edited);
    assert!(app.library_editors.notice().unwrap().contains("its edits were kept"));
}

/// Publish the built-in resistor drawing into the workshop and place it.
fn second_symbol(app: &mut PcbApp) -> String {
    use pcbcraft_engine::authoring::publishing as engine;
    let original = app.session.libraries().latest_symbol("basic-components", "resistor").unwrap();
    let mut item = Item::edit_symbol(&original).unwrap();
    item.library = "workshop".into();
    let latest = item.revision - 1;
    let root = std::path::PathBuf::from(&app.library_sources.registered[0].path);
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&root).unwrap();
    let prepared = engine::prepare(Arc::new(item), &manifest, latest, None, true).unwrap();
    pcbcraft_storage::library::publishing::publish(&root, &prepared).unwrap();
    app.session.install_library_source("workshop-source", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();
    place(app, "workshop", "resistor", 50_800_000)
}

/// One editor pane serves every placed part, as KiCad's single editor window does. An unchanged
/// document is closed when the next part replaces it; a changed one keeps its edits, stays open
/// and is named in the notice (#1310).
#[test]
fn the_next_part_replaces_the_one_in_the_editor_pane() {
    let (mut app, _temp, connector, _) = fixture();
    let resistor = second_symbol(&mut app);
    let schematic = app.views.active.id();
    let open = |app: &mut PcbApp, id: &str| {
        app.views.view_mut(schematic).unwrap().schematic.selection = Selection::one_symbol(id.to_owned());
        run(app, schematic, "symbol").unwrap();
        assert_eq!(panes(app).len(), 2, "the schematic and one editor");
        assert!(panes(app).contains(&schematic));
        app.library_editors.active.unwrap()
    };
    // More switches than the four-document limit: unchanged documents do not pile up.
    for _ in 0..5 {
        open(&mut app, &connector);
        open(&mut app, &resistor);
        assert_eq!(app.library_editors.documents.len(), 1);
    }
    let changed = open(&mut app, &connector);
    app.library_editors.edit(changed, 0, Action::Delete { objects: vec![3] }).unwrap();
    let edited = app.library_editors.documents[&changed].session.snapshot();
    let other = open(&mut app, &resistor);
    assert_ne!(other, changed);
    assert_eq!(app.library_editors.documents[&changed].session.snapshot(), edited);
    assert_eq!(app.library_editors.notice(), Some(format!("{} keeps its unpublished changes and stays open under Documents.", edited.name).as_str()));
    assert_eq!(open(&mut app, &connector), changed, "the changed document comes back");
    assert_eq!(app.library_editors.documents[&changed].session.snapshot(), edited);
}

/// Opening a placed part beside an editor that still shows its untouched starter replaces the
/// starter without a question. An edited starter is work to keep, so it asks.
#[test]
fn a_placed_item_replaces_an_untouched_starter_without_asking() {
    let ctx = Context::default();
    for edited in [false, true] {
        let (mut app, _temp, connector, _) = fixture();
        let schematic = app.views.active.id();
        app.enter_workspace(&ctx, "symbol_editor", pcbcraft_chrome::workspace::Placement::Beside).unwrap();
        let starter = app.library_editors.active.unwrap();
        assert_eq!(panes(&app).len(), 2);
        if edited {
            app.library_editors.edit(starter, 0, Action::Delete { objects: vec![1] }).unwrap();
        }
        app.request_placed_library_item(&ctx, schematic, Placed::Symbol(connector)).unwrap();
        assert_eq!(matches!(app.dialog, Dialog::LibraryReplace(_)), edited);
        assert_eq!(app.library_editors.documents.contains_key(&starter), edited);
    }
}

/// Replacing a changed item from the window asks first. Cancel keeps the pane, Keep open keeps
/// the changes, Discard drops them, and an unchanged item is replaced without a question.
#[test]
fn replacing_a_changed_item_asks_first() {
    let (mut app, _temp, connector, _) = fixture();
    let resistor = second_symbol(&mut app);
    let schematic = app.views.active.id();
    let ctx = Context::default();
    app.request_placed_library_item(&ctx, schematic, Placed::Symbol(resistor.clone())).unwrap();
    app.request_placed_library_item(&ctx, schematic, Placed::Symbol(connector.clone())).unwrap();
    assert!(matches!(app.dialog, Dialog::None), "an unchanged item needs no decision");
    let changed = app.library_editors.active.unwrap();
    app.library_editors.edit(changed, 0, Action::Delete { objects: vec![3] }).unwrap();
    let edited = app.library_editors.documents[&changed].session.snapshot();

    app.automation.observing = true;
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ask = |h: &mut Harness<'_, PcbApp>, id: &str| {
        h.state_mut().request_placed_library_item(&ctx, schematic, Placed::Symbol(id.to_owned())).unwrap();
        h.run();
    };
    ask(&mut h, &resistor);
    assert!(matches!(h.state().dialog, Dialog::LibraryReplace(_)));
    assert_eq!(h.state().library_editors.documents.len(), 1, "nothing opens before the answer");
    for part in ["keep", "discard", "cancel"] {
        assert_eq!(enabled(&mut h, &format!("library_replace:{part}")), Some(true), "{part}");
    }
    crate::tests::click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().library_editors.documents.keys().copied().collect::<Vec<_>>(), [changed]);

    ask(&mut h, &resistor);
    crate::tests::click(&mut h, "Keep open");
    assert_eq!(panes(h.state()).len(), 2);
    assert_eq!(h.state().library_editors.documents.len(), 2);
    assert_eq!(h.state().library_editors.documents[&changed].session.snapshot(), edited);

    ask(&mut h, &connector);
    assert_eq!(h.state().library_editors.active, Some(changed), "the unchanged resistor gives way without a question");
    ask(&mut h, &resistor);
    crate::tests::click(&mut h, "Discard changes");
    assert!(!h.state().library_editors.documents.contains_key(&changed));
    assert_eq!(h.state().library_editors.documents.len(), 1);
    assert_eq!(panes(h.state()).len(), 2);
}

/// Fill the symbol and footprint limit of four with unpublished drawings no pane shows.
fn fill_documents(app: &mut PcbApp) {
    while app.library_editors.documents.len() < 4 {
        app.library_editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    }
}

/// With four documents open, an unchanged or discarded one gives its place to the next part.
/// Keeping a changed one is refused at the limit, with the pane and its changes as they were.
#[test]
fn the_replaced_item_frees_its_place_in_the_document_limit() {
    let (mut app, _temp, connector, _) = fixture();
    let resistor = second_symbol(&mut app);
    let schematic = app.views.active.id();
    let ctx = Context::default();
    app.edit_placed_library_item(&ctx, schematic, &Placed::Symbol(resistor.clone())).unwrap();
    fill_documents(&mut app);
    app.edit_placed_library_item(&ctx, schematic, &Placed::Symbol(connector)).unwrap();
    assert_eq!(app.library_editors.documents.len(), 4, "the unchanged resistor made room");

    let changed = app.library_editors.active.unwrap();
    app.library_editors.edit(changed, 0, Action::Delete { objects: vec![3] }).unwrap();
    let edited = app.library_editors.documents[&changed].session.snapshot();
    let error = app.edit_placed_library_item(&ctx, schematic, &Placed::Symbol(resistor.clone())).unwrap_err();
    assert!(error.contains("maximum four"), "{error}");
    assert_eq!(app.library_editors.documents[&changed].session.snapshot(), edited);
    assert!(app.shown_in_a_pane(changed));

    app.show_placed_library_item(&ctx, schematic, &Placed::Symbol(resistor), Some(changed)).unwrap();
    assert!(!app.library_editors.documents.contains_key(&changed));
    assert_eq!((app.library_editors.documents.len(), panes(&app).len()), (4, 2));
}

/// Discard drops only the document the question named. When another changed document took the
/// pane while the question was open, as a live client can do, the app asks about that one.
#[test]
fn discard_asks_again_when_the_pane_changed_meanwhile() {
    let (mut app, _temp, connector, _) = fixture();
    let resistor = second_symbol(&mut app);
    let schematic = app.views.active.id();
    let ctx = Context::default();
    app.edit_placed_library_item(&ctx, schematic, &Placed::Symbol(connector)).unwrap();
    let asked = app.library_editors.active.unwrap();
    app.library_editors.edit(asked, 0, Action::Delete { objects: vec![3] }).unwrap();

    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.state_mut().request_placed_library_item(&ctx, schematic, Placed::Symbol(resistor)).unwrap();
    let app = h.state_mut();
    let (pane, _) = app.definition_pane_beside(schematic).unwrap();
    let other = app.library_editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    app.views.view_mut(pane).unwrap().definition = Some(other);
    h.run();
    crate::tests::click(&mut h, "Discard changes");
    assert!(matches!(&h.state().dialog, Dialog::LibraryReplace(request) if request.document == other), "the question names the new document");
    assert_eq!(h.state().library_editors.documents.keys().copied().collect::<Vec<_>>(), [asked, other], "nothing was dropped");
}

/// A newer library revision does not replace the one the project pins.
#[test]
fn the_pinned_revision_opens_when_the_library_has_a_newer_one() {
    use pcbcraft_engine::authoring::publishing as engine;
    let (mut app, _temp, connector, _) = fixture();
    let pinned = app.session.project().unwrap().symbol(&connector).unwrap().definition.revision();
    let definition = app.session.libraries().symbol("workshop", "connector", pinned).unwrap();
    let mut session = Session::new(Item::edit_symbol(&definition).unwrap(), true).unwrap();
    session.execute(0, Action::Delete { objects: vec![3] }).unwrap();
    let root = std::path::PathBuf::from(&app.library_sources.registered[0].path);
    let manifest = pcbcraft_storage::library::publishing::read_manifest(&root).unwrap();
    let prepared = engine::prepare(session.snapshot(), &manifest, pinned, Some(pinned), false).unwrap();
    pcbcraft_storage::library::publishing::publish(&root, &prepared).unwrap();
    app.session.install_library_source("workshop-source", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();
    assert_eq!(app.session.libraries().latest_symbol("workshop", "connector").unwrap().revision(), pinned + 1);

    let view = app.views.active.id();
    app.select(Selection::one_symbol(connector));
    run(&mut app, view, "symbol").unwrap();
    let doc = &app.library_editors.documents[&app.library_editors.active.unwrap()];
    assert_eq!(doc.session.published().unwrap().revision, pinned);
}

/// The footprint path is addressed by the placement's board and opens beside the PCB.
#[test]
fn footprint_opens_beside_the_board() {
    let (mut app, _temp, ..) = fixture();
    let ctx = Context::default();
    let view = app.views.active.id();
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":view.0,"workspace":"board"})).unwrap();
    let view = app.views.active.id();
    let project = app.session.snapshot().unwrap();
    let footprint = project.boards().next().unwrap().footprints().next().unwrap().id.clone();
    assert!(run(&mut app, view, "footprint").unwrap_err().contains("Select one footprint"));
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":view.0,"footprints":[footprint]})).unwrap();
    let missing = app.placed_library_item(view, &Placed::Footprint("track-1".into())).unwrap_err();
    assert!(missing.contains("Select one footprint"), "{missing}");
    run(&mut app, view, "footprint").unwrap();
    assert_eq!(panes(&app).len(), 2);
    assert!(app.views.view(view).unwrap().definition.is_none(), "the PCB stays visible");
    let doc = &app.library_editors.documents[&app.library_editors.active.unwrap()];
    assert_eq!((doc.session.snapshot().kind, doc.publish_source.as_deref()), (Kind::Footprint, Some("workshop-source")));
    assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &project));
}

/// Every refusal names its reason, opens no document and leaves the panes alone.
#[test]
fn refusals_name_the_reason_and_change_nothing() {
    let (mut app, _temp, connector, resistor) = fixture();
    let view = app.views.active.id();
    let before = panes(&app);
    let refuse = |app: &mut PcbApp, kind: &str, reason: &str| {
        let error = run(app, view, kind).unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert!(app.library_editors.documents.is_empty());
        assert_eq!(panes(app), before);
    };
    app.select(Selection::default());
    refuse(&mut app, "symbol", "Select one symbol");
    refuse(&mut app, "footprint", "Choose a PCB pane");
    let mut both = Selection::one_symbol(connector.clone());
    both.symbols.insert(resistor.clone());
    app.select(both);
    refuse(&mut app, "symbol", "Select one symbol");
    app.select(Selection::one_symbol(resistor));
    refuse(&mut app, "symbol", "read-only");
    app.select(Selection::one_symbol(connector));
    app.library_sources.registered[0].writable = false;
    refuse(&mut app, "symbol", "read-only");
    app.session.apply(sources::REMOVE, &json!({"source":"workshop-source"})).unwrap();
    refuse(&mut app, "symbol", "No loaded library has workshop/connector");
    let local = Key { library: "project-demo".into(), kind: sources::Kind::Symbol, id: "r".into(), revision: 1 };
    assert!(app.library_access().editable_source(&local, |_| true).unwrap_err().contains("only in the project"));
}

/// Right-click a canvas position with the secondary button.
fn context_click(h: &mut Harness<'_, PcbApp>, pos: egui::Pos2) {
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
        h.run();
    }
}

/// Whether the live target ending in `suffix` is enabled, or `None` when it is not published.
fn enabled(h: &mut Harness<'_, PcbApp>, suffix: &str) -> Option<bool> {
    let ctx = h.ctx.clone();
    let handles = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0})).unwrap();
    let found = handles["handles"].as_array().unwrap().iter().find(|item| item["name"].as_str().unwrap().ends_with(suffix))?;
    found["enabled"].as_bool()
}

/// The schematic menu offers the action for an editable symbol and shows it disabled for a
/// read-only one, both as live targets. Symbol properties publishes the same action.
#[test]
fn schematic_menu_and_properties_publish_the_action() {
    let (mut app, _temp, connector, resistor) = fixture();
    app.automation.observing = true;
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let at = |h: &Harness<'_, PcbApp>, id: &str| {
        let view = &h.state().views.active;
        let project = view.snapshot(&h.state().session).unwrap();
        view.camera.screen(project.symbol(id).unwrap().position, h.get_by_label("Schematic canvas").rect())
    };
    let pos = at(&h, &resistor);
    context_click(&mut h, pos);
    assert_eq!(enabled(&mut h, ":Edit Library Symbol…"), Some(false), "a read-only source disables the row");
    h.key_press(egui::Key::Escape);
    h.run();

    h.state_mut().select(Selection::one_symbol(connector.clone()));
    h.state_mut().edit_selected(crate::SymbolAction::EditFields);
    h.run();
    crate::tests::click(&mut h, "Library");
    assert_eq!(enabled(&mut h, ":edit_library"), Some(true));
    h.key_press(egui::Key::Escape);
    h.run();

    let pos = at(&h, &connector);
    context_click(&mut h, pos);
    assert_eq!(enabled(&mut h, ":Edit Library Symbol…"), Some(true));
    crate::tests::click(&mut h, "Edit Library Symbol…");
    h.run();
    assert_eq!(panes(h.state()).len(), 2);
    assert!(h.state().library_editors.active.is_some());
}

/// The PCB menu offers the action on a footprint, also when the click lands on its pad, and
/// refuses it while several footprints are selected.
#[test]
fn board_menu_publishes_the_action() {
    let (mut app, _temp, ..) = fixture();
    let view = app.views.active.id();
    app.run_window_command(&Context::default(), "view.set_workspace", &json!({"view":view.0,"workspace":"board"})).unwrap();
    app.automation.observing = true;
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let project = h.state().session.snapshot().unwrap();
    let board = project.boards().next().unwrap();
    let pad = board.footprints().next().unwrap().pads[0].center;
    let pos = h.state().views.active.camera.screen(pad, h.get_by_label("PCB canvas").rect());
    context_click(&mut h, pos);
    assert_eq!(enabled(&mut h, ":Edit Library Footprint…"), Some(true));
    crate::tests::click(&mut h, "Edit Library Footprint…");
    h.run();
    assert_eq!(panes(h.state()).len(), 2);
    let editors = &h.state().library_editors;
    assert_eq!(editors.documents[&editors.active.unwrap()].session.snapshot().kind, Kind::Footprint);
    assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &project));
}

/// Show the PCB in the fixture's pane and return the pane with the placed footprint's ID.
fn board_pane(app: &mut PcbApp) -> (ViewId, String) {
    let view = app.views.active.id();
    app.run_window_command(&Context::default(), "view.set_workspace", &json!({"view":view.0,"workspace":"board"})).unwrap();
    let project = app.session.snapshot().unwrap();
    let footprint = project.boards().next().unwrap().footprints().next().unwrap().id.clone();
    (app.views.active.id(), footprint)
}

/// A library can be registered again with other content under the revision the project pins. Its
/// content is not what the project shows, so neither kind opens.
#[test]
fn a_pinned_revision_with_other_content_is_refused() {
    let (mut app, _temp, connector, _) = fixture();
    let root = std::path::PathBuf::from(&app.library_sources.registered[0].path);
    let mut changed = 0;
    for folder in ["symbols", "footprints"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let mut document: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            document["name"] = json!("Other content");
            std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
            changed += 1;
        }
    }
    assert!(changed >= 2);
    app.session.apply(sources::REMOVE, &json!({"source":"workshop-source"})).unwrap();
    app.session.install_library_source("workshop-source", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();

    let schematic = app.views.active.id();
    let error = app.placed_library_item(schematic, &Placed::Symbol(connector)).unwrap_err();
    assert!(error.contains("differs from the one in the project"), "{error}");
    let (board, footprint) = board_pane(&mut app);
    let error = app.placed_library_item(board, &Placed::Footprint(footprint)).unwrap_err();
    assert!(error.contains("differs from the one in the project"), "{error}");
}

/// One part selected together with anything else is still several objects: its menu shows the
/// row disabled, and the live command refuses.
#[test]
fn a_part_selected_with_other_objects_is_refused() {
    let (mut app, _temp, connector, _) = fixture();
    let sheet = app.session.project().unwrap().sheets().next().unwrap().target.id().to_owned();
    edit(&mut app, "schematic.place_text", json!({"sheet":sheet,"text":"Note","x_nm":-25_400_000,"y_nm":0}));
    let text = app.session.project().unwrap().texts()[0].object_id();
    let schematic = app.views.active.id();
    let mut mixed = Selection::one_symbol(connector.clone());
    mixed.texts.insert(text);
    app.select(mixed);
    assert!(run(&mut app, schematic, "symbol").unwrap_err().contains("Select one symbol"));
    app.automation.observing = true;
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let view = &h.state().views.active;
    let at = view.snapshot(&h.state().session).unwrap().symbol(&connector).unwrap().position;
    let pos = view.camera.screen(at, h.get_by_label("Schematic canvas").rect());
    context_click(&mut h, pos);
    assert_eq!(h.state().views.active.schematic.selection.len(), 2, "the group keeps both objects");
    assert_eq!(enabled(&mut h, ":Edit Library Symbol…"), Some(false));

    let (mut app, _temp, ..) = fixture();
    let (board, footprint) = board_pane(&mut app);
    let state = &mut app.views.view_mut(board).unwrap().board;
    state.selection = [footprint].into();
    state.tracks.selected = [uuid::Uuid::from_u128(1)].into();
    assert!(run(&mut app, board, "footprint").unwrap_err().contains("Select one footprint"));
    app.views.view_mut(board).unwrap().board.tracks.selected.clear();
    run(&mut app, board, "footprint").unwrap();
}

/// A value typed in the same frame as the click on the library button stays in Properties: the
/// button was drawn enabled before the field committed it.
#[test]
fn a_value_typed_with_the_click_keeps_footprint_properties_open() {
    let (mut app, _temp, ..) = fixture();
    let (_, footprint) = board_pane(&mut app);
    app.open_board_properties(crate::board_canvas::PropertiesTarget::Footprint(footprint));
    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    crate::tests::click(&mut h, "Footprint rotation");
    h.run();
    // Both reach one frame. A pointer press would take the focus before the text arrives; an
    // assistive-technology click leaves the field focused.
    h.input_mut().events.push(egui::Event::Text("90".into()));
    h.get_by_label("Edit library footprint…").click_accesskit();
    h.step();
    assert!(matches!(h.state().dialog, Dialog::BoardProperties(_)), "Properties keeps the typed value");
    assert!(h.state().library_editors.documents.is_empty());
    h.run();
    assert!(h.query_by_label("Apply or cancel the pending change first.").is_some());
}

/// The editor line names the destination and that the placed part stays as it is; the Publish
/// sentence adds who can use the revision and that the part keeps its own. A symbol also says
/// what Updates accepts. A document under another identity is no longer this item's.
#[test]
fn origin_texts_name_the_destination_and_the_kept_revision() {
    let key = |kind| Key { library: "workshop".into(), kind, id: "connector".into(), revision: 4 };
    let symbol = Origin { reference: "J1".into(), key: key(sources::Kind::Symbol) };
    assert_eq!(symbol.editor_line("Workshop"), "Library symbol · Publish writes to Workshop, not to J1 in this project");
    let effect = symbol.publish_effect("Workshop");
    assert!(
        effect.starts_with("Projects that load Workshop can use the new revision. J1 in this project keeps the revision it pins until"),
        "{effect}"
    );
    for text in [effect, publish_hint(sources::Kind::Symbol)] {
        assert!(text.contains("accepts only a new drawing, name or default value"), "{text}");
        assert!(text.contains("Pins must keep their connection points and names. It refuses"), "{text}");
        assert!(text.contains("refuses any other change, and redrawn symbols of generic parts"), "{text}");
    }
    let footprint = Origin { reference: String::new(), key: key(sources::Kind::Footprint) };
    assert_eq!(footprint.editor_line("Workshop"), "Library footprint · Publish writes to Workshop, not to the placed part in this project");
    assert!(!footprint.publish_effect("Workshop").contains("new drawing"));
    assert!(symbol.edits("workshop", "connector"));
    assert!(!symbol.edits("workshop", "connector-copy") && !symbol.edits("user", "connector"));
}

/// Opened from a placed symbol, the editor shows where Publish writes above the canvas, and the
/// Publish dialog says who can use the new revision (#1437 review).
#[test]
fn library_item_opened_from_a_placed_part_names_its_destination() {
    let (mut app, _temp, connector, _) = fixture();
    let schematic = app.views.active.id();
    app.select(Selection::one_symbol(connector.clone()));
    run(&mut app, schematic, "symbol").unwrap();
    let id = app.library_editors.active.unwrap();
    let project = app.session.snapshot().unwrap();
    let reference = project.reference(project.symbol(&connector).unwrap());
    let line = format!("Library symbol · Publish writes to Workshop, not to {reference} in this project");

    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    assert!(h.query_by_label(&line).is_some(), "the editor names the destination");
    h.state_mut().begin_library_publish(id).unwrap();
    h.run();
    assert!(h.query_by_label_contains("Projects that load Workshop can use the new revision.").is_some(), "Publish names who sees it");
}

/// A draft of the same item read from a file has no published revision and no destination. The
/// action reuses it, suggests the library as its destination without binding it, and the editor
/// still names where Publish writes (#1437 review).
#[test]
fn a_reused_unbound_draft_still_names_its_destination() {
    let (mut app, _temp, connector, _) = fixture();
    let schematic = app.views.active.id();
    let definition = app.session.libraries().latest_symbol("workshop", "connector").unwrap();
    let draft = app.library_editors.open(Item::edit_symbol(&definition).unwrap(), true).unwrap();
    assert!(app.library_editors.published_drawing(draft).is_none(), "the draft has no published revision");
    app.select(Selection::one_symbol(connector.clone()));
    run(&mut app, schematic, "symbol").unwrap();
    assert_eq!(app.library_editors.active, Some(draft), "the open draft is reused");
    assert!(app.library_editors.documents[&draft].session.published().is_none(), "its identity stays unbound");
    assert_eq!(app.library_editors.documents[&draft].publish_source.as_deref(), Some("workshop-source"));
    let project = app.session.snapshot().unwrap();
    let reference = project.reference(project.symbol(&connector).unwrap());
    let line = format!("Library symbol · Publish writes to Workshop, not to {reference} in this project");

    let mut h = Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    assert!(h.query_by_label(&line).is_some(), "the editor names the destination");
}
