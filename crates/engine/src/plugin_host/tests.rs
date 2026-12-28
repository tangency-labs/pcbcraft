//! Drive the shared trait directly: no guest or runtime participates in these checks.

use super::*;
use crate::{
    SessionScope, assert_same_content,
    edits::{CommittedEdit, EditObserver},
    library, persistence,
};

const HASH: &str = "approved-package-hash";

fn open() -> Arc<Mutex<Session>> {
    let mut session = Session::default();
    session.execute("project.new", &json!({})).unwrap();
    // Start with a fresh history, like opening an existing design.
    session.open_snapshot(session.snapshot().unwrap());
    Arc::new(Mutex::new(session))
}

fn host(live: &Arc<Mutex<Session>>) -> SessionHost {
    SessionHost::new(Arc::clone(live), HASH, Arc::default(), |_| {})
}

/// Include both stacks: an aborted transaction must not even discard pending redo.
struct Before {
    project: Arc<Project>,
    revision: u64,
    undo: usize,
    redo: usize,
}

impl Before {
    fn capture(live: &Mutex<Session>) -> Self {
        let session = live.lock().unwrap();
        Self { project: session.snapshot().unwrap(), revision: session.revision(), undo: session.undo.len(), redo: session.redo.len() }
    }

    fn unchanged(&self, live: &Mutex<Session>) {
        let after = Self::capture(live);
        assert!(Arc::ptr_eq(&after.project, &self.project));
        assert_eq!((after.revision, after.undo, after.redo), (self.revision, self.undo, self.redo));
    }
}

fn rename(host: &mut impl PluginHost) {
    host.run_command("project.rename", &json!({"name":"Guest"})).unwrap();
}

fn resistor(revision: u64) -> Value {
    json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision})
}

#[test]
fn catalog_is_exactly_the_runnable_contracts() {
    use crate::board::track::tests::{copper_layers, route, routed_fixture, view};
    // A board with one track gives the board commands something to edit.
    let mut routed = routed_fixture();
    let layer = copper_layers(&routed)[0];
    let end = |x_nm| crate::schematic::Point { x_nm, y_nm: 30_000_000 };
    route(&mut routed, layer, &[end(0), end(2_000_000)]).unwrap();
    let track = view(&routed).tracks()[0].id;
    let symbols = routed.project().unwrap().symbols().len();
    let live = Arc::new(Mutex::new(routed));
    let mut host = host(&live);
    let catalog = host.command_catalog();
    assert_eq!(catalog.iter().map(|schema| schema.name.as_str()).collect::<Vec<_>>(), COMMANDS);
    host.begin_transaction().unwrap();
    let revision = live.lock().unwrap().revision();
    let mut token = Value::Null;
    for schema in catalog {
        let id = schema.name.as_str();
        assert!(!crate::replaces_project(id) && !crate::headless_only(id));
        assert_eq!(schema.input_schema, command(id).unwrap().to_json()["params"]);
        assert_eq!(schema.output_schema, json!({}));
        assert_eq!(schema.group, None);
        let (effect, args) = match id {
            INSPECT_SHEET | annotation::PREVIEW => (Effect::Read, json!({})),
            "project.rename" => (Effect::Edit, json!({"name":"Guest"})),
            PLACE_SYMBOL => (Effect::Edit, resistor(revision + 1)),
            annotation::APPLY => (Effect::Edit, json!({"token":token})),
            SET_PROPERTY => {
                let revision = host.transaction.as_ref().unwrap().scratch.revision();
                (Effect::Edit, json!({"ids":[track],"property":"width_nm","value":400_000,"expected_revision":revision}))
            }
            _ => (Effect::Open, Value::Null), // No unreviewed additions.
        };
        assert_ne!(effect, Effect::Open);
        assert_eq!(schema.effect, effect);
        let result = host.run_command(id, &args).unwrap();
        if id == annotation::PREVIEW {
            token = result["token"].clone();
        }
    }
    host.commit_transaction().unwrap();
    let live = live.lock().unwrap();
    assert_eq!(live.project().unwrap().symbols().len(), symbols + 1);
    assert_eq!(view(&live).tracks()[0].width_nm, 400_000);
}

#[test]
fn unlisted_commands_never_reach_dispatch_and_poison_prior_edits() {
    let live = open();
    let before = Before::capture(&live);
    let mut host = host(&live);
    for id in [
        "project.new",
        "project.import_kicad_schematic",
        "edit.undo",
        "edit.redo",
        "library.load_source",
        "library.remove_source",
        "library.check",
        "library.prepare_model_import",
        "schematic.capture_block",
        "schematic.insert_block",
        "pcb.preview_relation",
        "pcb.apply_relation_preview",
        "pcb.preview_board_setup",
        "schematic.run_erc",
        "schematic.erc_report",
        "view.fit",
        "window.new",
        "arrangement.save",
        "app.quit",
        "file.save",
        "ui.open",
        "plugin.run",
        "unknown",
    ] {
        host.begin_transaction().unwrap();
        rename(&mut host);
        let snapshot = host.transaction.as_ref().unwrap().scratch.snapshot().unwrap();
        assert!(matches!(host.run_command(id, &json!({})), Err(HostError::PermissionDenied { .. })), "{id}");
        assert!(Arc::ptr_eq(&snapshot, &host.transaction.as_ref().unwrap().scratch.snapshot().unwrap()));
        assert!(host.run_command(INSPECT_SHEET, &json!({})).is_err());
        assert!(host.commit_transaction().is_err());
        before.unchanged(&live);
    }
}

#[test]
fn isolated_sheet_is_not_a_live_session() {
    let live = open();
    let before = Before::capture(&live);
    let projection = live.lock().unwrap().sheet_projection(PLACE_SYMBOL, &resistor(before.revision)).unwrap();
    let isolated = Arc::new(Mutex::new(projection));
    let mut host = host(&isolated);
    assert!(host.begin_transaction().unwrap_err().to_string().contains("isolated sheet"));
    before.unchanged(&live);
}

#[test]
fn next_run_starts_without_the_callers_review_state() {
    let live = open();
    let token = live.lock().unwrap().execute(annotation::PREVIEW, &json!({})).unwrap()["token"].clone();
    let mut host = host(&live);
    host.begin_transaction().unwrap();
    let scratch = &host.transaction.as_ref().unwrap().scratch;
    assert!(scratch.update_plan.is_none());
    assert!(scratch.setup_preview.is_none());
    assert!(scratch.erc.is_none());
    assert!(scratch.annotation_preview.is_none());
    let error = host.run_command(annotation::APPLY, &json!({"token":token})).unwrap_err();
    assert!(error.to_string().contains("unknown or replaced annotation preview"));
    host.rollback_transaction().unwrap();
    live.lock().unwrap().execute(annotation::APPLY, &json!({"token":token})).unwrap();
}

#[test]
fn adoption_independently_refuses_replacement() {
    let live = open();
    let before = Before::capture(&live);
    let mut host = host(&live);
    host.begin_transaction().unwrap();
    let scratch = &mut host.transaction.as_mut().unwrap().scratch;
    scratch.execute("project.new", &json!({})).unwrap();
    assert_ne!(before.project.id(), scratch.project().unwrap().id());
    assert!(host.commit_transaction().unwrap_err().to_string().contains("cannot replace"));
    before.unchanged(&live);
}

#[derive(Debug, Default)]
struct Recovery(Mutex<Vec<CommittedEdit>>);

impl EditObserver for Recovery {
    fn opened(&self, _: Arc<Project>) {}
    fn committed(&self, edit: CommittedEdit) {
        self.0.lock().unwrap().push(edit);
    }
}

#[test]
fn two_edits_are_one_history_entry_and_one_recovery_snapshot() {
    let live = open();
    let recovery = Arc::new(Recovery::default());
    live.lock().unwrap().observe_edits(Some(recovery.clone()));
    let before = Before::capture(&live);
    let mut host = host(&live);
    host.begin_transaction().unwrap();
    let first = host.run_command(PLACE_SYMBOL, &resistor(before.revision)).unwrap();
    let second = host.run_command("project.rename", &json!({"name":"Guest"})).unwrap();
    let observed = second["revision"].as_u64().unwrap();
    assert!(observed > first["revision"].as_u64().unwrap());
    before.unchanged(&live);
    assert!(recovery.0.lock().unwrap().is_empty());
    host.commit_transaction().unwrap();
    assert!(host.commit_transaction().is_err());
    let mut session = live.lock().unwrap();
    assert_eq!(session.revision(), observed);
    let adopted = session.snapshot().unwrap();
    assert_eq!(adopted.name, "Guest");
    assert_eq!(adopted.symbols().len(), 1);
    assert!(matches!(session.undo.as_slice(), [crate::HistoryEntry::Project(..)]));
    {
        let records = recovery.0.lock().unwrap();
        assert_eq!(records.len(), 1);
        let edit = &records[0];
        assert_eq!(edit.command, "plugin.run");
        assert_eq!(edit.params, json!({"package_hash":HASH}));
        assert_eq!(edit.revision, session.revision());
        assert!(Arc::ptr_eq(&edit.project, &adopted));
        let documents = persistence::encode_documents(adopted.clone()).unwrap();
        let reopened = persistence::decode_documents(&documents).unwrap();
        assert!(reopened.same_document(&adopted));
        assert_eq!(reopened.name, "Guest");
        assert_eq!(reopened.symbols().len(), 1);
        assert_same_content(&adopted, &reopened);
        assert_eq!(persistence::encode_documents(reopened).unwrap(), documents);
    }
    session.execute("edit.undo", &json!({})).unwrap();
    assert_same_content(&before.project, &session.snapshot().unwrap());
    assert_eq!((session.undo.len(), session.redo.len()), (0, 1));
    session.execute("edit.redo", &json!({})).unwrap();
    assert_same_content(&adopted, &session.snapshot().unwrap());
    assert_eq!((session.undo.len(), session.redo.len()), (1, 0));
}

#[test]
fn committed_revision_stays_at_or_above_observed_scratch_revisions() {
    let live = open();
    let mut host = host(&live);

    // One-edit path keeps live.revision() + 1.
    let single_base = live.lock().unwrap().revision();
    host.begin_transaction().unwrap();
    let single = host.run_command("project.rename", &json!({"name":"Once"})).unwrap();
    assert_eq!(single["revision"].as_u64(), Some(single_base + 1));
    host.commit_transaction().unwrap();
    assert_eq!(live.lock().unwrap().revision(), single_base + 1);

    // Multi-edit run without object ID allocation still advances to the highest observed revision.
    let multi_base = live.lock().unwrap().revision();
    host.begin_transaction().unwrap();
    let first = host.run_command("project.rename", &json!({"name":"First"})).unwrap()["revision"].as_u64().unwrap();
    let second = host.run_command("project.rename", &json!({"name":"Second"})).unwrap()["revision"].as_u64().unwrap();
    assert_eq!(first, multi_base + 1);
    assert_eq!(second, multi_base + 2);
    assert_eq!(host.transaction.as_ref().unwrap().scratch.snapshot().unwrap().highest_id(), 0);
    host.commit_transaction().unwrap();
    assert_eq!(live.lock().unwrap().revision(), second);

    // A subsequent live edit gets a fresh revision strictly above every revision the plugin saw.
    let after = live.lock().unwrap().execute("project.rename", &json!({"name":"After"})).unwrap()["revision"].as_u64().unwrap();
    assert_eq!(after, second + 1);
    assert!(after > first && after > second);
    assert!(host.outcome.committed);
    assert_eq!(host.outcome.revision, second);
}

#[test]
fn invalid_edit_poison_survives_nested_begin_and_preserves_redo() {
    let live = open();
    {
        let mut session = live.lock().unwrap();
        session.execute("project.rename", &json!({"name":"Human"})).unwrap();
        session.execute("edit.undo", &json!({})).unwrap();
    }
    let before = Before::capture(&live);
    assert_eq!(before.redo, 1);
    let mut host = host(&live);
    assert!(host.run_command(INSPECT_SHEET, &json!({})).is_err());
    host.begin_transaction().unwrap();
    rename(&mut host);
    let error = host.run_command("project.rename", &json!({})).unwrap_err();
    assert!(error.to_string().contains("invalid_params"));
    assert!(host.begin_transaction().is_err());
    assert!(host.commit_transaction().is_err());
    host.rollback_transaction().unwrap();
    before.unchanged(&live);
}

#[test]
fn read_only_scope_and_preview_tokens_are_transaction_local() {
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(open().lock().unwrap().snapshot().unwrap());
    let live = Arc::new(Mutex::new(reader));
    let before = Before::capture(&live);
    let mut host = host(&live);
    host.begin_transaction().unwrap();
    host.run_command(INSPECT_SHEET, &json!({})).unwrap();
    host.run_command(annotation::PREVIEW, &json!({})).unwrap();
    host.commit_transaction().unwrap();
    before.unchanged(&live);
    assert!(live.lock().unwrap().annotation_preview.is_none());
    host.begin_transaction().unwrap();
    let error = host.run_command("project.rename", &json!({"name":"Forbidden"})).unwrap_err();
    assert!(error.to_string().contains("out_of_scope"));
    assert!(host.commit_transaction().is_err());
    before.unchanged(&live);
}

#[test]
fn annotation_token_expires_on_commit_or_rollback() {
    let live = open();
    let before = Before::capture(&live);
    let mut host = host(&live);
    for rollback in [false, true] {
        host.begin_transaction().unwrap();
        let preview = host.run_command(annotation::PREVIEW, &json!({})).unwrap();
        if rollback {
            host.rollback_transaction().unwrap();
        } else {
            host.commit_transaction().unwrap();
        }
        host.begin_transaction().unwrap();
        let error = host.run_command(annotation::APPLY, &json!({"token":preview["token"]})).unwrap_err();
        assert!(error.to_string().contains("unknown or replaced annotation preview"));
        assert!(host.commit_transaction().is_err());
        before.unchanged(&live);
    }
}

fn stale(change: impl FnOnce(&mut Session)) {
    let live = open();
    let mut host = host(&live);
    host.begin_transaction().unwrap();
    rename(&mut host);
    change(&mut live.lock().unwrap());
    let after_change = Before::capture(&live);
    assert!(matches!(host.commit_transaction(), Err(HostError::StaleRevision { .. })));
    after_change.unchanged(&live);
}

#[test]
fn live_edits_and_even_reopening_the_same_arc_make_adoption_stale() {
    stale(|live| {
        live.execute("project.rename", &json!({"name":"Human"})).unwrap();
    });
    stale(|live| {
        let original = live.snapshot().unwrap();
        let revision = live.revision();
        live.open_snapshot(original.clone());
        assert!(Arc::ptr_eq(&original, &live.snapshot().unwrap()));
        assert_ne!(live.revision(), revision);
    });
}

#[test]
fn closing_the_project_mid_run_is_stale_and_leaves_it_closed() {
    let live = open();
    let mut host = host(&live);
    host.begin_transaction().unwrap();
    rename(&mut host);
    live.lock().unwrap().close_project();
    let revision = live.lock().unwrap().revision();
    let Err(HostError::StaleRevision { expected, actual }) = host.commit_transaction() else {
        panic!("closing the project must make adoption stale");
    };
    assert_ne!(expected.revision, actual.revision);
    assert_eq!(actual, DesignToken { document_id: CLOSED.into(), revision: revision.to_string() });
    // The token stays valid for the wire contract (1 to 128 printable characters per part).
    let wire = serde_json::to_value(&actual).unwrap();
    assert_eq!(serde_json::from_value::<DesignToken>(wire).unwrap(), actual);
    let session = live.lock().unwrap();
    assert!(session.project().is_none());
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, 0, 0));
}

#[test]
fn only_snapshot_replacing_saves_invalidate_adoption() {
    stale(|live| {
        let original = live.snapshot().unwrap();
        let revision = live.revision();
        let saved = Arc::new(original.renamed("Saved").unwrap());
        assert!(live.adopt_saved_metadata(&original, &saved));
        assert_eq!(live.revision(), revision);
        assert!(Arc::ptr_eq(&saved, &live.snapshot().unwrap()));
    });
    let live = open();
    let mut host = host(&live);
    host.begin_transaction().unwrap();
    rename(&mut host);
    {
        let mut session = live.lock().unwrap();
        let original = session.snapshot().unwrap();
        session.adopt_saved_metadata(&original, &original);
        assert!(Arc::ptr_eq(&original, &session.snapshot().unwrap()));
    }
    host.commit_transaction().unwrap();
    assert_eq!(live.lock().unwrap().project().unwrap().name, "Guest");
}

#[test]
fn check_both_generation_and_cache_identity() {
    stale(|live| {
        let generation = live.libraries.generation();
        let revision = live.revision();
        live.set_builtin_library_enabled("power", false).unwrap();
        assert_ne!(live.libraries.generation(), generation);
        assert_eq!(live.revision(), revision);
    });
    stale(|live| {
        let old = live.libraries.clone();
        live.libraries = Arc::new(library::sources::Catalog::bundled());
        assert_eq!(old.generation(), live.libraries.generation());
        assert!(!Arc::ptr_eq(&old.cache_identity(), &live.libraries.cache_identity()));
    });
}

#[test]
fn custom_library_placement_resolves_the_same_definition() {
    let live = open();
    let mut session = live.lock().unwrap();
    let (_, mut documents) = library::bundled_documents().find(|(id, _)| *id == "power").unwrap();
    let mut manifest: Value = serde_json::from_str(&documents["library.json"]).unwrap();
    manifest["id"] = json!("custom-rails");
    documents.insert("library.json".into(), manifest.to_string());
    documents.retain(|path, _| path == "library.json" || path == "symbols/gnd.json");
    session.execute(library::sources::LOAD, &json!({"source":"custom","documents":documents})).unwrap();
    let definition = session.libraries.latest_symbol("custom-rails", "gnd").unwrap();
    let mut args = json!({"library":"custom-rails","definition":"gnd","definition_revision":definition.revision(),
        "definition_digest":library::sources::symbol_digest(&definition).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":session.revision()});
    session.execute(PLACE_SYMBOL, &args).unwrap();
    let outside = session.project().unwrap().symbols()[0].definition.clone();
    session.execute("edit.undo", &json!({})).unwrap();
    args["expected_revision"] = json!(session.revision());
    drop(session);
    let mut host = host(&live);
    host.begin_transaction().unwrap();
    assert!(Arc::ptr_eq(&host.transaction.as_ref().unwrap().scratch.libraries, &live.lock().unwrap().libraries));
    host.run_command(PLACE_SYMBOL, &args).unwrap();
    host.commit_transaction().unwrap();
    let session = live.lock().unwrap();
    let inside = &session.project().unwrap().symbols()[0].definition;
    assert_eq!(library::sources::symbol_digest(inside).unwrap(), library::sources::symbol_digest(&outside).unwrap());
}

#[test]
fn cancellation_rolls_back_and_also_guards_commit() {
    let live = open();
    let before = Before::capture(&live);
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut host = SessionHost::new(Arc::clone(&live), HASH, cancelled.clone(), |_| {});
    for rollback in [true, false] {
        cancelled.store(false, Ordering::Release);
        host.begin_transaction().unwrap();
        assert!(!host.is_cancelled());
        rename(&mut host);
        cancelled.store(true, Ordering::Release);
        assert!(host.is_cancelled());
        if rollback {
            host.rollback_transaction().unwrap();
        } else {
            assert!(matches!(host.commit_transaction(), Err(HostError::Cancelled)));
        }
        before.unchanged(&live);
    }
}

#[test]
fn design_token_tracks_committed_state_and_open_identity() {
    let live = Arc::new(Mutex::new(Session::default()));
    let mut host = host(&live);
    assert!(host.design_token().unwrap().is_none());
    assert!(host.begin_transaction().is_err());
    live.lock().unwrap().execute("project.new", &json!({})).unwrap();
    let original = host.design_token().unwrap().unwrap();
    host.begin_transaction().unwrap();
    rename(&mut host);
    assert_eq!(host.design_token().unwrap().unwrap(), original);
    host.commit_transaction().unwrap();
    let edited = host.design_token().unwrap().unwrap();
    assert_eq!(edited.document_id, original.document_id);
    assert_ne!(edited.revision, original.revision);
    {
        let mut session = live.lock().unwrap();
        let snapshot = session.snapshot().unwrap();
        assert_eq!(edited.document_id, format!("{}:{}", snapshot.id(), session.history_root_revision()));
        assert_eq!(edited.revision, session.revision().to_string());
        session.open_snapshot(snapshot);
    }
    assert_ne!(host.design_token().unwrap().unwrap().document_id, original.document_id);
}

#[test]
fn control_is_forwarded_and_usage_survives_commit() {
    let live = open();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_live = Arc::clone(&live);
    let sink_events = Arc::clone(&events);
    let mut host = SessionHost::new(Arc::clone(&live), HASH, Arc::default(), move |event: Event<'_>| {
        assert!(sink_live.try_lock().is_ok());
        sink_events.lock().unwrap().push(format!("{event:?}"));
    });
    host.begin_transaction().unwrap();
    host.log("start");
    host.log_level(LogLevel::Warn, "warning");
    host.progress(0.5, "halfway");
    rename(&mut host);
    let usage = RunUsage {
        fuel_consumed: 1,
        fuel_limit: 2,
        host_calls: 3,
        host_calls_limit: 4,
        memory_peak_bytes: 5,
        memory_limit_bytes: 6,
        running_ms: 7,
        deadline_ms: 8,
    };
    host.run_usage(usage);
    host.commit_transaction().unwrap();
    let report = host.report();
    assert_eq!(report.usage, Some(usage));
    assert!(report.begin + report.commands + report.commit > Duration::ZERO);
    host.begin_transaction().unwrap();
    assert!(host.report().usage.is_none());
    host.rollback_transaction().unwrap();
    drop(host);
    assert_eq!(*events.lock().unwrap(), ["Log(Info, \"start\")", "Log(Warn, \"warning\")", "Progress(0.5, \"halfway\")"]);
}

#[test]
fn session_host_is_owned_and_send() {
    fn assert_host<H: PluginHost + Send + 'static>() {}
    assert_host::<SessionHost>();
    let live = open();
    let host = SessionHost::new(Arc::clone(&live), String::from(HASH), Arc::default(), |_| {});
    let returned = std::thread::spawn(move || {
        let mut host = host;
        host.begin_transaction().unwrap();
        rename(&mut host);
        host.commit_transaction().unwrap();
        host
    })
    .join()
    .unwrap();
    assert!(returned.report().usage.is_none());
    let session = live.lock().unwrap();
    assert_eq!(session.project().unwrap().name, "Guest");
    assert_eq!(session.undo.len(), 1);
}

#[test]
fn no_file_groups_storage_or_interactive_authority() {
    let live = open();
    let mut host = host(&live);
    assert!(host.granted_folders().is_empty());
    assert!(host.granted_input_folders().is_empty());
    assert!(host.granted_command_groups().is_empty());
    assert!(host.open_form("form", &json!({})).is_err());
    assert!(host.storage_put_blob("file", &[], false, false).is_err());
    assert!(host.storage_get_blob(None, "file", 0, 1).is_err());
    assert!(host.storage_get_document(None, 0, 1).is_err());
    assert!(host.user_storage_get("key").is_err());
    assert!(host.user_storage_set("key", &Value::Null).is_err());
    assert!(host.user_storage_remove("key").is_err());
    assert!(host.user_storage_list().is_err());
}

#[test]
fn adopt_forwards_model_not_embedded_warnings_for_commit_and_dry_run() {
    use crate::library::{
        parts::{BOUND_PART_FORMAT, ModelRecord, Reference},
        sources::{LOAD, part_digest},
    };

    for (redistribution, expected_reason) in [("not_allowed", "redistribution: not_allowed"), ("allowed", "bytes are unavailable:")] {
        let mut part: Value = serde_json::from_str(include_str!("../../../../examples/native-parts/parts/resistor.json")).unwrap();
        part["format"] = json!(BOUND_PART_FORMAT);
        part["packages"]["0603"]["model"] = json!({
            "kind": "library",
            "definition": {"library": "parts-demo", "id": "resistor-body", "revision": 1},
            "alignment": {"rotation_mdeg": {"x": 0, "y": 0, "z": 90000}}
        });
        let record: ModelRecord = serde_json::from_value(json!({
            "format": "pcbcraft-model/1",
            "library": "parts-demo",
            "id": "resistor-body",
            "revision": 1,
            "name": "Resistor body",
            "license": "CC0-1.0",
            "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
            "redistribution": redistribution,
            "geometry": {"kind": "step", "sha256": "ab".repeat(32), "size_bytes": 10}
        }))
        .unwrap();
        let documents = json!({
            "library.json": include_str!("../../../../examples/native-parts/library.json"),
            "symbols/resistor.json": include_str!("../../../../examples/native-parts/symbols/resistor.json"),
            "footprints/resistor-0603.json": include_str!("../../../../examples/native-parts/footprints/resistor-0603.json"),
            "categories/resistor.json": include_str!("../../../../examples/native-parts/categories/resistor.json"),
            "manufacturer-parts/test-resistor.json": include_str!("../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json"),
            "parts/resistor.json": part.to_string(),
            "models/resistor-body.json": record.encode().unwrap(),
        });

        let mut session = Session::default();
        session.execute("project.new", &json!({"create_board": true})).unwrap();
        session.execute(LOAD, &json!({"source": "demo", "documents": documents})).unwrap();
        let rev = session.revision();
        session.execute("project.set_model_storage", &json!({"default": "embed", "expected_revision": rev})).unwrap();
        let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
        let digest = part_digest(session.libraries().resolve_part(&reference).unwrap());
        let live = Arc::new(Mutex::new(session));

        let stage_part_and_rename = |host: &mut SessionHost| {
            host.begin_transaction().unwrap();
            {
                let tx = host.transaction.as_mut().unwrap();
                let scratch_rev = tx.scratch.revision();
                tx.scratch
                    .execute_without_inspection(
                        crate::part_instances::PLACE_PART,
                        &json!({
                            "library": "parts-demo",
                            "definition": "resistor",
                            "definition_revision": 1,
                            "definition_digest": digest,
                            "x_nm": 0,
                            "y_nm": 0,
                            "expected_revision": scratch_rev
                        }),
                    )
                    .unwrap();
                tx.record_scratch_model_refusals();
            }
            host.run_command("project.rename", &json!({"name": "AfterModelPlace"})).unwrap();
        };

        // 1. Dry-run preview reports the warning without touching the live session.
        let before = Before::capture(&live);
        let mut dry = host(&live);
        dry.dry_run = true;
        stage_part_and_rename(&mut dry);
        dry.commit_transaction().unwrap();
        assert!(!dry.outcome.committed);
        assert_eq!(dry.outcome.warnings.len(), 1, "{:?}", dry.outcome.warnings);
        assert_eq!(dry.outcome.warnings[0]["code"], "model_not_embedded");
        assert!(dry.outcome.warnings[0]["reason"].as_str().unwrap().starts_with(expected_reason), "{:?}", dry.outcome.warnings);
        assert!(live.lock().unwrap().model_notices().is_empty());
        before.unchanged(&live);

        // 2. Cancelled commit leaves live session, notices, and model_refusals clean.
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut aborting = SessionHost::new(Arc::clone(&live), HASH, cancelled.clone(), |_| {});
        stage_part_and_rename(&mut aborting);
        cancelled.store(true, Ordering::Release);
        assert!(matches!(aborting.commit_transaction(), Err(HostError::Cancelled)));
        assert!(live.lock().unwrap().model_notices().is_empty());
        assert!(live.lock().unwrap().model_refusals.lock().unwrap().is_empty());
        before.unchanged(&live);

        // 3. Real commit carries the exact refusal reason through to both outcome.warnings and live.model_notices().
        let mut real = host(&live);
        stage_part_and_rename(&mut real);
        real.commit_transaction().unwrap();
        assert!(real.outcome.committed);
        assert_eq!(real.outcome.warnings.len(), 1, "{:?}", real.outcome.warnings);
        assert_eq!(real.outcome.warnings[0]["code"], "model_not_embedded");
        assert_eq!(real.outcome.warnings[0]["model"], json!({"library": "parts-demo", "id": "resistor-body", "revision": 1}));
        assert!(real.outcome.warnings[0]["reason"].as_str().unwrap().starts_with(expected_reason), "{:?}", real.outcome.warnings);
        assert_eq!(live.lock().unwrap().model_notices(), real.outcome.warnings.as_slice());
    }
}
