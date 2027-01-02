use super::*;
use crate::{
    ASSIGN_FOOTPRINT, CONNECT_PINS, CommandError, PLACE_SYMBOL, Session,
    authoring::{
        Item as Draft, Kind as DraftKind,
        publishing::{new_library, prepare},
    },
    library::sources::{APPLY_ADOPTION, AVAILABLE_REVISIONS, Documents, LOAD, NativeSource, PREVIEW_ADOPTION, REMOVE, symbol_digest},
    persistence::{decode_documents, encode_documents},
};
use std::sync::{Arc, atomic::AtomicBool};

struct AdoptionState {
    project: Arc<crate::Project>,
    revision: u64,
    undo: Vec<crate::HistoryEntry>,
    redo: Vec<crate::HistoryEntry>,
    review: Option<Arc<adopt::Preview>>,
}

impl AdoptionState {
    fn capture(session: &Session) -> Self {
        Self {
            project: session.snapshot().unwrap(),
            revision: session.revision(),
            undo: session.undo.clone(),
            redo: session.redo.clone(),
            review: session.adoption_preview.clone(),
        }
    }

    /// A refusal must preserve snapshot and review identity, the edit revision and both history stacks.
    fn assert_unchanged(&self, session: &Session) {
        assert!(Arc::ptr_eq(&self.project, &session.snapshot().unwrap()));
        assert_eq!(self.revision, session.revision());
        for (before, now) in [(&self.undo, &session.undo), (&self.redo, &session.redo)] {
            assert_eq!(before.len(), now.len());
            assert!(before.iter().zip(now).all(|(a, b)| a.same_entry(b)));
        }
        match (&self.review, &session.adoption_preview) {
            (Some(a), Some(b)) => assert!(Arc::ptr_eq(a, b)),
            (None, None) => (),
            _ => panic!("pending review changed"),
        }
    }
}

/// Load `documents` as a Git-backed source with deterministic commit/snapshot metadata,
/// extending any prior revision history already recorded for `id`.
pub(super) fn install_git(session: &mut Session, id: &str, documents: &Documents, commit: &str) {
    use crate::library::sources::{GitOrigin, NativeSource};
    let mut source = NativeSource::load(documents).unwrap();
    source.set_git_origin(GitOrigin {
        origin: "https://example.invalid/native.git".into(),
        commit: commit.repeat(40),
        folder: String::new(),
        snapshot_sha256: commit.repeat(64),
    });
    let previous = session.libraries().sources.get(id).map(|old| old.git_history.clone()).unwrap_or_default();
    source.extend_git_history(previous).unwrap();
    session.install_library_source(id, Arc::new(source)).unwrap();
}

pub(super) fn assert_git_revision(session: &Session, kind: &str, revision: u32, commit: &str) {
    let bytes = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&bytes).unwrap()).unwrap(), bytes);
    let local: Value = serde_json::from_slice(&bytes["library/project-items.json"]).unwrap();
    let pins: Vec<_> = local["git_pins"].as_array().unwrap().iter().filter(|p| p["key"]["kind"] == kind).collect();
    assert_eq!(pins.len(), 1, "{pins:?}");
    assert_eq!(pins[0]["key"]["revision"], revision);
    assert_eq!(pins[0]["repository"]["commit"], commit.repeat(40));
    assert_eq!(pins[0]["repository"]["origin"], "https://example.invalid/native.git");
}

#[test]
fn git_adoption_replaces_symbol_and_part_provenance() {
    let (mut session, documents, key) = fixture(2);
    install_git(&mut session, "demo", &documents, "a");
    place(&mut session, &key);
    assert_git_revision(&session, "symbol", 1, "a");
    install_git(&mut session, "demo", &documents, "b");
    let id = session.project().unwrap().components().next().unwrap().id();
    adopt(&mut session, &[id]);
    assert_git_revision(&session, "symbol", 2, "b");

    let (mut session, mut documents, _, mut part) = pinned_part_fixture();
    part.name = "Updated title".into();
    part.revision = 2;
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    install_git(&mut session, "demo", &documents, "b");
    let id = session.project().unwrap().components().next().unwrap().id();
    adopt(&mut session, &[id]);
    assert_git_revision(&session, "part", 2, "b");
}

/// Publish independent synthetic symbols through the native authoring encoder.
fn symbols(last: u32) -> (Documents, Key) {
    let manifest = new_library("revision-demo", "Revision demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut draft = first.item().as_ref().clone();
    draft.name = "Later drawing".into();
    draft.default_value = "New library default".into();
    let later = prepare(Arc::new(draft), &manifest, 1, Some(1), false).unwrap();
    let mut documents = first.documents().clone();
    // Publication reserves headroom for future edits. Source reading has no such authoring
    // restriction; exercise its full revision range with an independently encoded record.
    let mut native: Value = serde_json::from_str(later.documents().values().next().unwrap()).unwrap();
    native["revision"] = json!(last);
    documents.insert(format!("symbols/later-r{last}.json"), native.to_string());
    documents.insert("library.json".into(), manifest);
    let symbol = first.item().symbol().unwrap();
    (documents, Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: 1 })
}

/// Project pins are created only by the ordinary exact-digest placement command.
fn place(session: &mut Session, key: &Key) {
    let symbol = session.libraries().item(key).unwrap().symbol().unwrap();
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"library":key.library,"definition":key.id,"definition_revision":key.revision,
        "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Source loading is separate from authored project state, including in a boardless project.
fn fixture(last: u32) -> (Session, Documents, Key) {
    let (documents, key) = symbols(last);
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    (session, documents, key)
}

/// Exactly the two old instances are listed; current instances retain their pins. Querying
/// preserves bytes, snapshot ownership, revision, source generation and both history directions.
#[test]
fn available_revisions_lists_exactly_two_of_three_without_editing() {
    let (mut session, _, mut key) = fixture(2);
    place(&mut session, &key);
    place(&mut session, &key);
    key.revision = 2;
    place(&mut session, &key);
    session.apply("project.rename", &json!({"name":"Temporary name"})).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let before = session.snapshot().unwrap();
    let inspection = session.inspect();
    let bytes = encode_documents(before.clone()).unwrap();
    let catalog_generation = session.libraries().generation();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let instances: Vec<_> = before.components().map(|instance| instance.id()).collect();
    assert_eq!(report["outdated_instances"], json!(&instances[..2]));
    assert_eq!(report["instances"].as_array().unwrap().len(), 3);
    for row in &report["instances"].as_array().unwrap()[..2] {
        assert_eq!(row["items"][0]["status"], "Update available");
        assert_eq!(row["items"][0]["pinned"]["revision"], 1);
        assert_eq!(row["items"][0]["latest"]["revision"], 2);
        assert_eq!(row["items"][0]["latest_digest"].as_str().unwrap().len(), 64);
        assert!(row["items"][0]["diagnostic"].is_null());
    }
    assert_eq!(report["instances"][2]["items"][0]["status"], "Matches source");
    assert_eq!(report["revision"], session.revision());
    assert_eq!(report["project"], json!(before.id()));
    assert!(report["board"].is_null());
    assert_eq!(session.inspect(), inspection);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.libraries().generation(), catalog_generation);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    session.apply(AVAILABLE_REVISIONS, &Value::Null).unwrap();
    assert_eq!(session.inspect(), inspection);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.inspect()["project"]["name"], "Temporary name");
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
}

/// Keep a selected batch in one history step; its pins and unit drawings survive offline Save.
#[test]
fn adoption_updates_selected_symbol_text_in_one_undo_step() {
    let (mut session, _, mut key) = fixture(2);
    place(&mut session, &key);
    place(&mut session, &key);
    key.revision = 2;
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let ids: Vec<_> = before.components().take(2).map(|component| component.id()).collect();
    let revision = session.revision();
    let params = json!({"instances":ids,"expected_revision":revision});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["changes"].as_array().unwrap().len(), 2);
    assert_eq!(preview["changes"][0]["fields"][0]["after"], "Later drawing");
    assert_eq!(preview["changes"][0]["drawing_changed"], false);
    assert_eq!(preview["changes"][0]["fields"][1]["after"], "New library default");
    let mut apply = params;
    apply["preview"] = preview["preview"].clone();
    let applied = session.execute(APPLY_ADOPTION, &apply).unwrap();
    assert_eq!(applied["changes"], preview["changes"]);
    assert_eq!(applied["applied"], true);
    assert_eq!(session.revision(), revision + 1);
    let after = session.snapshot().unwrap();
    for (old, new) in before.components().zip(after.components()) {
        assert_eq!(old.id(), new.id());
        assert_eq!(old.value(), new.value());
        assert_eq!(old.reference(), new.reference());
        assert_eq!(new.definition.revision(), 2);
    }
    for (old, new) in before.symbols().iter().zip(after.symbols()) {
        assert_eq!(old.position, new.position);
        assert_eq!(new.definition.revision(), 2);
    }
    let saved = encode_documents(after).unwrap();
    let offline = decode_documents(&saved).unwrap();
    assert!(offline.components().all(|instance| instance.definition.revision() == 2));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// A mixed selection with an ineligible component cannot update even its first valid member.
#[test]
fn adoption_refuses_entire_batch_when_any_selected_root_cannot_advance() {
    let (mut session, _, mut key) = fixture(2);
    place(&mut session, &key);
    key.revision = 2;
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let ids: Vec<_> = before.components().map(|component| component.id()).collect();
    let revision = session.revision();
    let inspection = session.inspect();
    let mut params = json!({"instances":ids,"expected_revision":revision});
    assert!(session.execute(PREVIEW_ADOPTION, &params).unwrap_err().to_string().contains("Matches source"));
    let review = session.execute(PREVIEW_ADOPTION, &json!({"instances":[ids[0]],"expected_revision":revision})).unwrap();
    params["preview"] = review["preview"].clone();
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("selected instances changed after review"));
    assert_eq!(session.inspect(), inspection);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An intervening edit defeats both the old expected revision and an attempted restamp.
#[test]
fn adoption_refuses_stale_project_preview_even_when_expected_revision_is_restamped() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let instance = session.project().unwrap().components().next().unwrap().id();
    let mut params = json!({"instances":[instance],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    session.apply("project.rename", &json!({"name":"New name after preview"})).unwrap();
    let current = session.snapshot().unwrap();
    let state = AdoptionState::capture(&session);
    assert!(matches!(session.execute(APPLY_ADOPTION, &params), Err(CommandError::StaleRevision { .. })));
    state.assert_unchanged(&session);
    params["expected_revision"] = json!(session.revision());
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("project changed after review"));
    state.assert_unchanged(&session);
    assert!(Arc::ptr_eq(&current, &session.snapshot().unwrap()));
}

/// A first named save adopts a new project snapshot without advancing the edit revision.
#[test]
fn adoption_refuses_preview_after_saved_name_adoption_at_the_same_revision() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let original = session.snapshot().unwrap();
    let instance = original.components().next().unwrap().id();
    let revision = session.revision();
    let mut params = json!({"instances":[instance],"expected_revision":revision});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    let saved = Arc::new(original.renamed("Named on disk").unwrap());
    assert!(session.adopt_saved_metadata(&original, &saved));
    assert_eq!(session.revision(), revision);
    let state = AdoptionState::capture(&session);
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("project changed after review"));
    state.assert_unchanged(&session);
    assert!(Arc::ptr_eq(&saved, &session.snapshot().unwrap()));
}

/// A new review replaces the previous confirmation even when all reviewed inputs match.
/// A successful apply consumes the latest confirmation.
#[test]
fn adoption_uses_only_the_latest_unspent_preview() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let revision = session.revision();
    let mut params = json!({"instances":[instance],"expected_revision":revision});
    let first = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    let latest = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(first["changes"], latest["changes"]);
    assert_ne!(first["preview"], latest["preview"]);
    params["preview"] = first["preview"].clone();
    let state = AdoptionState::capture(&session);
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("different or superseded"));
    state.assert_unchanged(&session);
    params["preview"] = latest["preview"].clone();
    let result = session.execute(APPLY_ADOPTION, &params).unwrap();
    assert_eq!(result["changes"], latest["changes"]);
    assert_eq!(session.revision(), revision + 1);
    let state = AdoptionState::capture(&session);
    params["expected_revision"] = json!(session.revision());
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("no review is pending"));
    state.assert_unchanged(&session);
}

/// A source change need not edit the project to invalidate its reviewed exact pins.
#[test]
fn adoption_refuses_stale_catalog_generation_without_changing_the_project() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let mut params = json!({"instances":[instance],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    assert_eq!(session.revision(), preview["revision"].as_u64().unwrap());
    let state = AdoptionState::capture(&session);
    assert!(session.execute(APPLY_ADOPTION, &params).unwrap_err().to_string().contains("library sources changed after review"));
    state.assert_unchanged(&session);
}

/// A newer review or an equal-revision save invalidates detached results before the grant.
#[test]
fn prepared_adoption_rechecks_review_and_same_revision_snapshot_before_grant() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let base = session.snapshot().unwrap();
    let id = base.components().next().unwrap().id();
    let mut params = json!({"instances":[id],"expected_revision":session.revision()});
    let reviewed = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = reviewed["preview"].clone();
    let cancel = AtomicBool::new(false);
    let stale_apply = session.prepare_library_adoption(APPLY_ADOPTION, params.clone()).unwrap().run(&cancel).ok().unwrap();
    params.as_object_mut().unwrap().remove("preview");
    session.execute(PREVIEW_ADOPTION, &params).unwrap();
    let state = AdoptionState::capture(&session);
    let grant = || -> Result<(), CommandError> { panic!("stale preparation must not request a commit grant") };
    assert!(session.commit_library_adoption(stale_apply, grant).unwrap_err().to_string().contains("review changed during preparation"));
    state.assert_unchanged(&session);
    let stale_preview = session.prepare_library_adoption(PREVIEW_ADOPTION, params).unwrap().run(&cancel).ok().unwrap();
    let saved = Arc::new(base.renamed("New save name").unwrap());
    assert!(session.adopt_saved_metadata(&base, &saved));
    let state = AdoptionState::capture(&session);
    assert!(session.commit_library_adoption(stale_preview, grant).unwrap_err().to_string().contains("project changed during preparation"));
    state.assert_unchanged(&session);
}

/// Build the maximum supported schematic directly so setup doesn't perform thousands of unrelated
/// transactions. Check both a tiny selection in that project and the command's 4096-instance bound.
#[test]
fn prepared_adoption_handles_max_selection_in_a_large_project() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let mut project = session.project().unwrap().clone();
    let part = project.components().next().unwrap().clone();
    let drawing = project.symbols()[0].clone();
    let component_count = crate::schematic::MAX_SYMBOLS;
    let selected = 4096;
    let mut placements = Vec::with_capacity(component_count);
    let mut components = BTreeMap::new();
    for index in 0..component_count {
        let number = index + 1;
        let mut part = part.clone();
        part.ordinal = 2 * u64::try_from(number).unwrap();
        part.reference_number = number;
        part.reference = format!("U{number}");
        let mut placement = drawing.clone();
        placement.component = part.ordinal;
        placement.ordinal = part.ordinal + 1;
        placement.position.x_nm = 10_000_000 + i64::try_from(index % 100).unwrap() * 1_000_000;
        placement.position.y_nm = 10_000_000 + i64::try_from(index / 100).unwrap() * 1_000_000;
        components.insert(part.ordinal, part);
        placements.push(placement);
    }
    project.components = Arc::new(components);
    project.sheet_mut().symbols = Arc::new(placements);
    session.open_snapshot(Arc::new(project));
    let state = AdoptionState::capture(&session);
    let ids: Vec<_> = state.project.components().take(selected).map(|c| c.id()).collect();
    let mut params = json!({"instances":ids,"expected_revision":session.revision()});
    let canceled = AtomicBool::new(true);
    let pending = session.prepare_library_adoption(PREVIEW_ADOPTION, params.clone()).unwrap();
    assert!(matches!(pending.run(&canceled), Err(CommandError::Unavailable(_))));
    state.assert_unchanged(&session);
    let one = json!({"instances":[ids[0]],"expected_revision":session.revision()});
    let small_review = session.execute(PREVIEW_ADOPTION, &one).unwrap();
    assert_eq!(small_review["changes"].as_array().unwrap().len(), 1);
    let timed = std::time::Instant::now();
    let review = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    eprintln!("adoption preview: {component_count} components, {selected} selected, {:?}", timed.elapsed());
    assert_eq!(review["changes"].as_array().unwrap().len(), selected);
    params["preview"] = review["preview"].clone();
    // Require a suspension inside candidate inventory, not an earlier preparation yield.
    let state_at_apply = AdoptionState::capture(&session);
    let cancel = AtomicBool::new(false);
    let mut in_progress = session.prepare_library_adoption(APPLY_ADOPTION, params.clone()).unwrap().into_preparation();
    while !in_progress.checking_candidate_pins() {
        assert!(in_progress.step(1024, &cancel).is_pending());
    }
    // Resume past the first checkpoint and require another within the same pass.
    assert!(in_progress.step(8, &cancel).is_pending());
    assert!(in_progress.checking_candidate_pins());
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(in_progress.step(1, &cancel), std::task::Poll::Ready(Err(CommandError::Unavailable(_)))));
    state_at_apply.assert_unchanged(&session);
    let timed = std::time::Instant::now();
    let applied = session.execute(APPLY_ADOPTION, &params).unwrap();
    eprintln!("adoption apply: {component_count} components, {selected} selected, {:?}", timed.elapsed());
    assert_eq!(applied["changes"], review["changes"]);
    let project = session.project().unwrap();
    assert_eq!(project.components().filter(|c| c.definition.revision() == 2).count(), selected);
    assert_eq!(project.symbols().iter().filter(|p| p.definition.revision() == 2).count(), selected);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &state.project));
}

/// Compare the narrowly allowed edit with ordinary edit preparation on a wired schematic.
#[test]
fn adoption_keeps_electrical_identity_and_unchanged_board_inputs() {
    let (documents, key) = symbols(2);
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    place(&mut session, &key);
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":25_400_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let drawings = session.project().unwrap().symbols();
    let from = json!({"symbol":drawings[0].id(),"terminal":"1"});
    let to = json!({"symbol":drawings[1].id(),"terminal":"1"});
    session.apply(crate::CONNECT_PINS, &json!({"from":from,"to":to,"expected_revision":session.revision()})).unwrap();
    let before = session.snapshot().unwrap();
    let project = before.as_ref();
    let instances: Vec<_> =
        project.components().filter(|component| component.definition.library == key.library).map(|component| component.id()).collect();
    let mut params = json!({"instances":instances,"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    let report = session.execute(APPLY_ADOPTION, &params).unwrap();
    let after = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&before.board, &after.board));
    assert!(Arc::ptr_eq(&before.units, &after.units));
    assert!(Arc::ptr_eq(&before.schematic_packages, &after.schematic_packages));
    assert!(Arc::ptr_eq(&before.net_registry, &after.net_registry));
    assert!(Arc::ptr_eq(&before.part_group_memberships, &after.part_group_memberships));
    assert_eq!(before.numeric_id_high_water, after.numeric_id_high_water);
    let old_nets = before.netlist().unwrap().netlist;
    let new_nets = after.netlist().unwrap().netlist;
    assert!(!old_nets.nets.is_empty());
    assert_eq!(old_nets.nets, new_nets.nets);
    assert_eq!(old_nets.unconnected, new_nets.unconnected);
    assert_eq!(report["revision"], preview["revision"].as_u64().unwrap() + 1);
    let adopted_bytes = encode_documents(after.clone()).unwrap();
    let (general, _) = Session::prepare_change_from_snapshot(
        Some(&before),
        preview["revision"].as_u64().unwrap(),
        false,
        crate::board::relations::RelationStage::Outer,
        after.as_ref().clone(),
        crate::Project::reconcile_nets,
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(encode_documents(Arc::new(general)).unwrap(), adopted_bytes);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&after, &session.snapshot().unwrap()));
}

/// A skipped revision remains visible even when the intervening revision has no note.
#[test]
fn adoption_shares_ordered_publisher_notes_and_explains_refusals() {
    use crate::library::revision_change::{Change, Reason};
    for refused in [false, true] {
        let (mut session, mut documents, key) = fixture(3);
        place(&mut session, &key);
        place(&mut session, &key);
        let mut native: Value = serde_json::from_str(&documents["symbols/later-r3.json"]).unwrap();
        for revision in [4, 2] {
            native["revision"] = json!(revision);
            if refused && revision == 4 {
                native["reference_prefix"] = json!("ZZ");
            }
            let change = Change { reason: Reason::ErrorFix, note: format!("Correction {revision}") };
            documents.insert(format!("symbols/release-r{revision}.pcrelease.json"), change.encode_record(&native.to_string()).unwrap());
        }
        session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
        session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
        let before = session.snapshot().unwrap();
        let ids: Vec<_> = before.components().map(|instance| instance.id()).collect();
        let mut params = json!({"instances":ids,"expected_revision":session.revision()});
        let result = session.execute(PREVIEW_ADOPTION, &params);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        if refused {
            let message = result.unwrap_err().to_string();
            assert!(message.contains("changes the reference prefix"), "{message}");
            assert!(message.contains("Publisher note r4 — Error fix: Correction 4"), "{message}");
            continue;
        }
        let preview = result.unwrap();
        assert_eq!(preview["changes"][0]["history"], 0);
        assert_eq!(preview["changes"][1]["history"], 0);
        assert_eq!(
            preview["publisher_notes"],
            json!([[{"revision":2,"reason":"error_fix","note":"Correction 2"},{"revision":4,"reason":"error_fix","note":"Correction 4"}]])
        );
        params["preview"] = preview["preview"].clone();
        let result = session.execute(APPLY_ADOPTION, &params).unwrap();
        assert_eq!(result["publisher_notes"], preview["publisher_notes"]);
    }
}

/// Paging is global, not per target. Combining corresponding slots must reproduce the full pane
/// review, and neither a continuation nor a bad cursor may supersede its confirmation.
#[test]
fn adoption_note_pages_share_one_review_across_targets() {
    use crate::library::revision_change::{Change, Reason};
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for source in ["alpha", "beta"] {
        let (mut documents, key) = symbols(2);
        let mut native: Value = serde_json::from_str(&documents.remove("symbols/later-r2.json").unwrap()).unwrap();
        for revision in 2..=514 {
            native["revision"] = json!(revision);
            let change = Change { reason: Reason::Other, note: format!("{source} r{revision}") };
            documents.insert(format!("symbols/r{revision}.pcrelease.json"), change.encode_record(&native.to_string()).unwrap());
        }
        session.execute(LOAD, &json!({"source":source,"documents":documents})).unwrap();
        place(&mut session, &key);
    }
    let ids: Vec<_> = session.snapshot().unwrap().components().map(|instance| instance.id()).collect();
    let mut params = json!({"instances":ids,"expected_revision":session.revision()});
    let job = session.prepare_library_adoption(PREVIEW_ADOPTION, params.clone()).unwrap();
    let pane = job.with_full_publisher_notes().run(&AtomicBool::new(false)).unwrap();
    let first = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(first["note_count"], 1026);
    assert_eq!(first["next_note_offset"], 1024);
    let state = AdoptionState::capture(&session);
    params["note_offset"] = first["next_note_offset"].clone();
    assert!(session.execute(PREVIEW_ADOPTION, &params).is_err());
    params.as_object_mut().unwrap().remove("note_offset");
    params["preview"] = first["preview"].clone();
    assert!(session.execute(PREVIEW_ADOPTION, &params).is_err());
    params["note_offset"] = first["next_note_offset"].clone();
    let last = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(last["preview"], first["preview"]);
    assert!(last.get("next_note_offset").is_none());
    for slot in 0..2 {
        let mut combined = first["publisher_notes"][slot].as_array().unwrap().clone();
        combined.extend_from_slice(last["publisher_notes"][slot].as_array().unwrap());
        assert_eq!(combined.len(), 513);
        assert_eq!(Value::Array(combined), pane.report()["publisher_notes"][slot]);
    }
    // A paged Apply summarizes the adopted targets in their original slots, not page one.
    params.as_object_mut().unwrap().remove("note_offset");
    let apply = session.prepare_library_adoption(APPLY_ADOPTION, params.clone()).unwrap().run(&AtomicBool::new(false)).unwrap();
    assert_eq!(apply.report()["target_note_count"], 2);
    assert_eq!(apply.report()["note_count"], 1026);
    for slot in 0..2 {
        assert_eq!(apply.report()["publisher_notes"][slot], json!([pane.report()["publisher_notes"][slot][512]]));
    }
    params["note_offset"] = json!(1026);
    assert!(session.execute(PREVIEW_ADOPTION, &params).unwrap_err().to_string().contains("outside"));
    params["note_offset"] = json!(1024);
    session.execute(REMOVE, &json!({"source":"beta"})).unwrap();
    assert!(session.execute(PREVIEW_ADOPTION, &params).unwrap_err().to_string().contains("library sources changed"));
    state.assert_unchanged(&session);
}

/// A change reason is read from the exact loaded revision and included in its adoption review.
#[test]
fn adoption_preview_reports_change_reason_from_the_exact_revision() {
    use crate::library::revision_change::{Change, Reason};
    let (mut session, mut documents, key) = fixture(2);
    place(&mut session, &key);
    let native = documents.remove("symbols/later-r2.json").unwrap();
    let change = Change { reason: Reason::ErrorFix, note: "Correct the symbol title".into() };
    documents.insert("symbols/later-r2.pcrelease.json".into(), change.encode_record(&native).unwrap());
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let preview = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap();
    assert!(preview["changes"][0].get("change").is_none(), "{preview}");
    assert_eq!(preview["changes"][0]["history"], 0);
    assert_eq!(preview["publisher_notes"], json!([[{"revision": 2, "reason": change.reason, "note": change.note}]]));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    let mut other = documents;
    let change = Change { reason: Reason::Customer, note: "A conflicting reason at the same pin".into() };
    other.insert("symbols/later-r2.pcrelease.json".into(), change.encode_record(&native).unwrap());
    session.execute(LOAD, &json!({"source":"other","documents":other})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["instances"][0]["items"][0]["status"], "Conflict");
}

/// Replacing only a note, only a reason, or removing the wrapper under the same registration
/// quarantines the exact candidate and refuses both a new review and a previously reviewed apply.
/// Compare across valid omissions, an unchanged reappearance, and a per-file parse failure too.
#[test]
fn same_registration_metadata_refresh_refuses_adoption_without_editing() {
    use crate::library::revision_change::{Change, Reason};
    let original = Change { reason: Reason::ErrorFix, note: "Correct the symbol title".into() };
    let changed_note = Change { reason: original.reason, note: "Retitle the symbol".into() };
    let changed_reason = Change { reason: Reason::Customer, note: original.note.clone() };
    let cases = [(Some(false), Some(changed_note.clone())), (Some(true), Some(changed_note)), (None, Some(changed_reason)), (None, None)];
    for (malformed_gap, replaced) in cases {
        let (mut documents, key) = symbols(2);
        let native = documents.remove("symbols/later-r2.json").unwrap();
        let wrapped = "symbols/later-r2.pcrelease.json";
        documents.insert(wrapped.into(), original.encode_record(&native).unwrap());
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
        place(&mut session, &key);
        session.apply("project.rename", &json!({"name":"Pending redo"})).unwrap();
        let redo = session.snapshot().unwrap();
        session.apply("edit.undo", &Value::Null).unwrap();
        let before = session.snapshot().unwrap();
        let inspection = session.inspect();
        let revision = session.revision();
        let instance = before.components().next().unwrap().id();
        let params = json!({"instances":[instance],"expected_revision":revision});
        let expected_notes = json!([[{"revision": 2, "reason": original.reason, "note": original.note}]]);
        let review = session.execute(PREVIEW_ADOPTION, &params).unwrap();
        assert!(review["changes"][0].get("change").is_none(), "{review}");
        assert_eq!(review["publisher_notes"], expected_notes);

        if let Some(malformed) = malformed_gap {
            let unchanged = documents.remove(wrapped).unwrap();
            if malformed {
                documents.insert(wrapped.into(), "not a native item".into());
            }
            session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
            assert!(
                matches!(session.execute(PREVIEW_ADOPTION, &params), Err(CommandError::InvalidParams(message)) if message.contains("Matches source"))
            );
            if !malformed {
                // Reappearance alone is allowed. Omit it again before sending divergent text.
                documents.insert(wrapped.into(), unchanged);
                session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
                let reopened = session.execute(PREVIEW_ADOPTION, &params).unwrap();
                assert!(reopened["changes"][0].get("change").is_none(), "{reopened}");
                assert_eq!(reopened["publisher_notes"], expected_notes);
                documents.remove(wrapped);
                session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
            }
        }
        documents.remove(wrapped);
        if let Some(change) = replaced {
            documents.insert(wrapped.into(), change.encode_record(&native).unwrap());
        } else {
            documents.insert("symbols/later-r2.json".into(), native);
        }
        session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
        let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
        let item = &report["instances"][0]["items"][0];
        assert_eq!(item["status"], "Conflict");
        assert_eq!(item["latest"]["revision"], 2);
        assert!(item["latest_digest"].is_null());
        let mut apply = params.clone();
        apply["preview"] = review["preview"].clone();
        let stale = session.execute(APPLY_ADOPTION, &apply).unwrap_err();
        assert!(stale.to_string().contains("Stale library adoption preview"), "{stale}");
        let conflict = session.execute(PREVIEW_ADOPTION, &params).unwrap_err();
        assert!(conflict.to_string().contains("Conflicting Symbol"), "{conflict}");
        assert_eq!(session.revision(), revision);
        assert_eq!(session.inspect(), inspection);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        session.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&redo, &session.snapshot().unwrap()));
        session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// Missing, unavailable and older-only sources are unknown, not evidence of being current;
/// removing a source and reopening offline cannot manufacture an update.
#[test]
fn available_revisions_reports_unknown_sources_and_older_only_content() {
    let (mut session, documents, mut key) = fixture(2);
    key.revision = 2;
    place(&mut session, &key);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.mark_library_unavailable("demo");
    let unknown = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(unknown["instances"][0]["items"][0]["status"], "Source unavailable");
    assert!(unknown["instances"][0]["items"][0]["latest"].is_null());
    assert_eq!(unknown["outdated_instances"], json!([]));
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    let mut older = documents;
    older.retain(|path, _| !path.contains("-r2."));
    session.execute(LOAD, &json!({"source":"older","documents":older})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["instances"][0]["items"][0]["status"], "Source unavailable");
    assert_eq!(report["instances"][0]["items"][0]["latest"]["revision"], 1);
    assert_eq!(report["outdated_instances"], json!([]));
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let report = reopened.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["instances"][0]["items"][0]["status"], "Source unavailable");
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
}

/// A newer revision remains discoverable when the exact pin is absent from loaded sources.
#[test]
fn available_revisions_finds_newer_candidates_without_the_pinned_source() {
    let (mut session, mut documents, key) = fixture(2);
    place(&mut session, &key);
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    documents.retain(|path, _| !path.contains("-r1."));
    session.execute(LOAD, &json!({"source":"newer-only","documents":documents})).unwrap();
    let missing = session.libraries().item(&key).unwrap_err();
    assert_eq!(missing, format!("Unavailable Symbol {}/{} r1.", key.library, key.id));
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let instance = session.project().unwrap().components().next().unwrap().id();
    assert_eq!(report["outdated_instances"], json!([instance]));
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["pinned"], json!(key));
    assert_eq!(row["status"], "Update available");
    assert_eq!(row["latest"]["revision"], 2);
    assert_eq!(row["latest_digest"].as_str().unwrap().len(), 64);
    assert!(row["diagnostic"].is_null());
}

/// A quarantined newest revision cannot fall back to an older valid update. Conflicting
/// pinned content likewise never advertises safe availability under an immutable address.
#[test]
fn available_revisions_preserves_conflicts_without_latest_fallback() {
    let (mut session, documents, key) = fixture(3);
    place(&mut session, &key);
    let mut middle = documents.clone();
    let path = middle.keys().find(|path| path.contains("-r3.")).unwrap().clone();
    let mut symbol: Value = serde_json::from_str(&middle.remove(&path).unwrap()).unwrap();
    symbol["revision"] = json!(2);
    middle.insert("symbols/middle-r2.json".into(), symbol.to_string());
    session.execute(LOAD, &json!({"source":"middle","documents":middle})).unwrap();
    let mut changed = documents.clone();
    let path = changed.keys().find(|path| path.contains("-r3.")).unwrap().clone();
    let mut symbol: Value = serde_json::from_str(&changed[&path]).unwrap();
    symbol["name"] = json!("Conflicting drawing");
    changed.insert(path, symbol.to_string());
    session.execute(LOAD, &json!({"source":"conflict","documents":changed})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([]));
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["status"], "Conflict");
    assert_eq!(row["latest"]["revision"], 3);
    assert!(row["latest_digest"].is_null());
    assert!(row["diagnostic"].as_str().unwrap().contains("Conflicting Symbol"));
    session.execute(REMOVE, &json!({"source":"conflict"})).unwrap();
    let mut changed = documents;
    let path = changed.keys().find(|path| path.contains("-r1.")).unwrap().clone();
    let mut symbol: Value = serde_json::from_str(&changed[&path]).unwrap();
    symbol["name"] = json!("Conflicting pin");
    changed.insert(path, symbol.to_string());
    session.execute(LOAD, &json!({"source":"pin-conflict","documents":changed})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["status"], "Conflict");
    assert_eq!(row["pinned"]["revision"], 1);
    assert_eq!(row["latest"]["revision"], 3);
    assert_eq!(row["diagnostic"], "Pinned content conflicts with its loaded immutable address.");
    assert_eq!(report["outdated_instances"], json!([]));
}

/// Pin an owning part using an exact, attributed symbol from a registered source.
fn pinned_part_fixture() -> (Session, Documents, Key, PartDefinition) {
    pinned_part_fixture_on(1)
}

/// Like [`pinned_part_fixture`], with the part naming the given revision of the fixture symbol.
fn pinned_part_fixture_on(symbol_revision: u32) -> (Session, Documents, Key, PartDefinition) {
    use crate::{library::sources::part_digest, part_instances::PLACE_PART};

    let (mut session, mut documents, key) = fixture(2);
    let part = PartDefinition::read(
        &json!({"format":"pcbcraft-part/1","library":key.library,"id":"owned-part","revision":1,
        "name":"Pinned owning part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Revision query test","locator":"synthetic-native-record"},
        "symbol":{"library":key.library,"id":key.id,"revision":symbol_revision},"packages":{}})
        .to_string(),
    )
    .unwrap();
    documents.insert("parts/owned-r1.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let digest = part_digest(session.libraries().resolve_part(&part.reference()).unwrap());
    session
        .apply(
            PLACE_PART,
            &json!({"library":key.library,"definition":part.id,"definition_revision":1,
        "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    (session, documents, key, part)
}

/// A text-only generic update preserves its exact symbol dependency and instance values.
#[test]
fn adoption_advances_generic_part_name_with_the_exact_same_dependencies() {
    let (mut session, mut documents, _, mut part) = pinned_part_fixture();
    part.name = "New generic title".into();
    part.revision = 2;
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let old = before.components().next().unwrap();
    let mut params = json!({"instances":[old.id()],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"][0]["fields"][0]["after"], part.name);
    params["preview"] = preview["preview"].clone();
    session.execute(APPLY_ADOPTION, &params).unwrap();
    let after = session.snapshot().unwrap();
    let new = after.components().next().unwrap();
    assert!(Arc::ptr_eq(&old.definition, &new.definition));
    assert_eq!(old.value(), new.value());
    assert_eq!(new.part.as_ref().unwrap().resolved.definition.revision, 2);
}

/// Review the intervening publisher notes for a native part, then update just one of two
/// instances. The project pins the part, not its release record, across history and offline saves.
#[test]
fn noted_part_history_is_reviewed_but_not_saved_with_the_selected_instance() {
    use crate::{
        library::revision_change::{Change, Reason},
        library::sources::part_digest,
        part_instances::PLACE_PART,
    };

    let (mut session, mut documents, _, mut part) = pinned_part_fixture();
    let digest = part_digest(session.libraries().resolve_part(&part.reference()).unwrap());
    session
        .apply(
            PLACE_PART,
            &json!({
                "library":part.library,"definition":part.id,"definition_revision":1,"definition_digest":digest,
                "x_nm":25_400_000,"y_nm":0,"expected_revision":session.revision()
            }),
        )
        .unwrap();
    for revision in [4, 2, 3] {
        part.revision = revision;
        part.name = format!("New title {revision}");
        let change = Change { reason: Reason::Customer, note: format!("Publisher request {revision}") };
        documents.insert(format!("parts/owned-r{revision}.pcrelease.json"), change.encode_record(&part.encode().unwrap()).unwrap());
    }
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let ids: Vec<_> = before.components().map(|instance| instance.id()).collect();
    let available = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(available["outdated_instances"], json!(ids));
    let mut params = json!({"instances":[ids[0]],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    let expected: Vec<_> = (2..=4).map(|r| json!({"revision":r,"reason":"customer","note":format!("Publisher request {r}")})).collect();
    assert_eq!(preview["publisher_notes"], json!([expected]));
    params["preview"] = preview["preview"].clone();
    let applied = session.execute(APPLY_ADOPTION, &params).unwrap();
    assert_eq!(applied["publisher_notes"], preview["publisher_notes"]);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(!saved.values().any(|bytes| String::from_utf8_lossy(bytes).contains("Publisher request")));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    let mut offline = Session::default();
    offline.open_snapshot(decode_documents(&saved).unwrap());
    let reopened = offline.snapshot().unwrap();
    let revisions: Vec<_> = reopened.components().map(|instance| instance.part.as_ref().unwrap().resolved.definition.revision).collect();
    assert_eq!(revisions, [4, 1]);
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}

/// The example resistor with integrated pin leads, so its pins carry an appearance of their own.
fn resistor() -> Value {
    let raw = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-library/symbols/resistor.json"));
    let mut symbol: Value = serde_json::from_str(raw).unwrap();
    symbol["format"] = json!("pcbcraft-symbol/4");
    for (pin, orientation) in ["right", "left"].into_iter().enumerate() {
        symbol["terminals"][pin]["name"] = json!(["IN", "OUT"][pin]);
        symbol["units"][0]["pins"][pin]["appearance"] = json!({"orientation":orientation,"length_nm":1_905_000,"style":"line",
            "show_name":true,"show_number":true,"name_height_nm":1_000_000,"number_height_nm":800_000});
    }
    symbol
}

/// Place `count` copies of [`resistor`] at revision 2, with `edit`'s result loaded as revision 3.
/// Returns the session and the instance IDs.
fn redrawn(count: i64, edit: impl FnOnce(&mut Value)) -> (Session, Vec<String>) {
    redrawn_from(|_| {}, count, edit)
}

/// Like [`redrawn`], with `prepare_first` applied to both revisions before `edit`.
fn redrawn_from(prepare_first: impl FnOnce(&mut Value), count: i64, edit: impl FnOnce(&mut Value)) -> (Session, Vec<String>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let mut first = resistor();
    prepare_first(&mut first);
    let mut later = first.clone();
    later["revision"] = json!(3);
    edit(&mut later);
    let manifest = new_library("shape-demo", "Shape demo", "MIT OR Apache-2.0").unwrap();
    let docs = Documents::from([
        ("library.json".into(), manifest),
        ("symbols/r2.json".into(), first.to_string()),
        ("symbols/r3.json".into(), later.to_string()),
    ]);
    session.execute(LOAD, &json!({"source":"shape-demo","documents":docs})).unwrap();
    let symbol = session.libraries().symbol("shape-demo", "resistor", 2).unwrap();
    for index in 0..count {
        session
            .apply(
                PLACE_SYMBOL,
                &json!({"library":"shape-demo","definition":"resistor","definition_revision":2,
                "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":index * 25_400_000,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    let instances = session.snapshot().unwrap().components().map(|instance| instance.id()).collect();
    (session, instances)
}

/// Preview and apply an update for `instances`, returning the reviewed changes.
fn adopt(session: &mut Session, instances: &[String]) -> Value {
    let mut params = json!({"instances":instances,"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    let applied = session.execute(APPLY_ADOPTION, &params).unwrap();
    assert_eq!(applied["changes"], preview["changes"]);
    preview["changes"].clone()
}

/// A redrawn body reaches one wired instance, in a newer symbol format: its wire, position and
/// terminals stay, the other instance keeps its drawing, and Undo and Save restore exact bytes.
#[test]
fn adoption_takes_a_redrawn_symbol_and_keeps_its_wiring() {
    let (mut session, instances) = redrawn(2, |later| {
        later["format"] = json!("pcbcraft-symbol/8");
        later["units"][0]["drawing"][2]["points_nm"][1][1] = json!(-2_000_000);
    });
    let symbols: Vec<_> = session.snapshot().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let changes = adopt(&mut session, &instances[..1]);
    assert_eq!(changes[0]["drawing_changed"], true);
    assert_eq!(changes[0]["fields"], json!([]));
    let after = session.snapshot().unwrap();
    assert_eq!(after.symbols()[0].definition.revision(), 3);
    assert_ne!(after.symbols()[0].unit_definition().drawing, before.symbols()[0].unit_definition().drawing);
    assert_eq!(after.symbols()[0].pins(), before.symbols()[0].pins());
    assert_eq!(after.symbols()[1], before.symbols()[1]);
    assert_eq!(after.wires(), before.wires());
    let (old, new) = (before.netlist().unwrap(), after.netlist().unwrap());
    assert_eq!(new.netlist.nets, old.netlist.nets);
    assert_eq!(new.netlist.nets.len(), 1);
    assert_eq!(new.findings, old.findings);
    let saved = encode_documents(after).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// Moving a pin's name text, or marking it as inverted, changes only how the pin is drawn.
#[test]
fn adoption_takes_a_changed_pin_appearance() {
    let (mut session, instances) = redrawn(1, |later| {
        later["units"][0]["pins"][0]["appearance"]["name_offset_nm"] = json!(500_000);
        later["units"][0]["pins"][1]["appearance"]["style"] = json!("inverted");
    });
    assert_eq!(adopt(&mut session, &instances)[0]["drawing_changed"], true);
    assert_eq!(session.snapshot().unwrap().symbols()[0].definition.revision(), 3);
}

/// Every placed unit of the part takes the new definition, and a pin that moves only in a later
/// unit is still noticed, although the part's own terminal table keeps its first position.
#[test]
fn adoption_checks_and_updates_every_placed_unit() {
    let second_unit = |symbol: &mut Value| {
        let mut unit = symbol["units"][0].clone();
        unit["id"] = json!("second");
        unit["pins"].as_array_mut().unwrap().remove(0);
        symbol["units"].as_array_mut().unwrap().push(unit);
    };
    let (mut session, instances) = redrawn_from(second_unit, 1, |later| later["units"][1]["drawing"][0]["to_nm"][0] = json!(-3_000_000));
    session
        .apply(
            crate::PLACE_UNIT,
            &json!({"component":instances[0],"unit":"second","x_nm":0,"y_nm":25_400_000,"expected_revision":session.revision()}),
        )
        .unwrap();
    assert_eq!(adopt(&mut session, &instances)[0]["drawing_changed"], true);
    let project = session.snapshot().unwrap();
    assert_eq!(project.symbols().len(), 2);
    assert!(project.symbols().iter().all(|symbol| symbol.definition.revision() == 3));
    assert_eq!(project.symbols()[1].unit_definition().unit_id(), "second");

    let (mut session, instances) = redrawn_from(second_unit, 1, |later| later["units"][1]["pins"][0]["at_nm"] = json!([5_080_000, 1_270_000]));
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
    assert!(error.to_string().contains("pin 2 moves to another connection point"), "{error}");
}

/// A symbol that becomes a power symbol would name its net globally, so it is refused.
#[test]
fn adoption_refuses_a_changed_power_behavior() {
    let one_pin = |symbol: &mut Value| {
        symbol["terminals"].as_array_mut().unwrap().truncate(1);
        symbol["terminals"][0]["electrical_type"] = json!("power_in");
        symbol["units"][0]["pins"].as_array_mut().unwrap().truncate(1);
    };
    let (mut session, instances) = redrawn_from(one_pin, 1, |later| later["behavior"] = json!({"type":"power","terminal":"1"}));
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
    assert!(error.to_string().contains("the power behavior changes"), "{error}");
}

/// Two alternate functions for the first terminal, in the given order.
fn alternates(symbol: &mut Value, names: &[&str]) {
    symbol["format"] = json!("pcbcraft-symbol/5");
    symbol["terminals"][0]["alternates"] = names.iter().map(|name| json!({"name":name,"electrical_type":"output"})).collect();
}

/// Alternate functions are found by name: another order is accepted and keeps the chosen one,
/// while a missing or retyped function is refused.
#[test]
fn adoption_compares_alternate_functions_by_name() {
    let (mut session, instances) = redrawn_from(|symbol| alternates(symbol, &["SDA", "TX"]), 1, |later| alternates(later, &["TX", "SDA"]));
    let part = session.snapshot().unwrap().symbols()[0].component_id();
    session
        .apply(crate::pin_functions::SET, &json!({"target":{"part":part,"terminal":"1"},"function":"TX","expected_revision":session.revision()}))
        .unwrap();
    adopt(&mut session, &instances);
    let project = session.snapshot().unwrap();
    let part = project.components().next().unwrap();
    assert_eq!(part.definition.revision(), 3);
    assert_eq!(project.effective_pin(part, &part.definition.pins()[0]).0, Some("TX"));

    let removed = |later: &mut Value| alternates(later, &["SDA"]);
    let retyped = |later: &mut Value| later["terminals"][0]["alternates"][1]["electrical_type"] = json!("input");
    for edit in [&removed as &dyn Fn(&mut Value), &retyped] {
        let (mut session, instances) = redrawn_from(|symbol| alternates(symbol, &["SDA", "TX"]), 1, edit);
        let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
        assert!(error.to_string().contains("pin 1 changes its alternate functions"), "{error}");
    }
}

/// Anything a wire, the netlist or ERC relies on is refused with its reason, and so is metadata
/// outside this update. Neither leaves a partial edit.
#[test]
fn adoption_refuses_changed_connections_and_metadata() {
    type Edit = fn(&mut Value);
    let cases: [(&str, Edit); 9] = [
        ("pin 1 moves to another connection point", |later| later["units"][0]["pins"][0]["at_nm"] = json!([-5_080_000, 1_270_000])),
        ("pin 2 changes its electrical type", |later| later["terminals"][1]["electrical_type"] = json!("output")),
        ("pin 1 changes its alternate functions", |later| {
            later["format"] = json!("pcbcraft-symbol/5");
            later["terminals"][0]["alternates"] = json!([{"name":"CLK","electrical_type":"input"}]);
        }),
        ("pins are added, removed, renumbered or reordered", |later| {
            later["terminals"].as_array_mut().unwrap().push(json!({"id":"3","electrical_type":"passive"}));
            let mut pin = later["units"][0]["pins"][0].clone();
            pin["terminal"] = json!("3");
            pin["at_nm"] = json!([-5_080_000, 2_540_000]);
            later["units"][0]["pins"].as_array_mut().unwrap().push(pin);
        }),
        ("units are added, removed, renamed or reordered", |later| later["units"][0]["id"] = json!("other")),
        ("changes pin names;", |later| later["terminals"][0]["name"] = json!("A")),
        ("changes the reference prefix;", |later| later["reference_prefix"] = json!("X")),
        ("changes the simulation model;", |later| {
            later["format"] = json!("pcbcraft-symbol/10");
            later["simulation"] = json!({"model":"resistor","terminals":["1","2"]});
        }),
        ("changes the attribution;", |later| {
            later["format"] = json!("pcbcraft-symbol/9");
            later["source"] = json!({"kind":"datasheet","reference":"example","locator":"page 2"});
        }),
    ];
    for (reason, edit) in cases {
        let (mut session, instances) = redrawn(1, edit);
        let before = session.snapshot().unwrap();
        let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
        assert!(error.to_string().contains(reason), "{reason}: {error}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// Append unit `id` to a [`resistor`] revision. It shows `terminal` with the first unit's first
/// pin geometry; a terminal not yet in the table joins it after the existing ones.
fn append_unit(symbol: &mut Value, id: &str, terminal: &str) {
    let mut unit = symbol["units"][0].clone();
    unit["id"] = json!(id);
    let mut pin = unit["pins"][0].clone();
    pin["terminal"] = json!(terminal);
    unit["pins"] = json!([pin]);
    symbol["units"].as_array_mut().unwrap().push(unit);
    let terminals = symbol["terminals"].as_array_mut().unwrap();
    if !terminals.iter().any(|known| known["id"] == terminal) {
        terminals.push(json!({"id":terminal,"electrical_type":"passive"}));
    }
}

/// The parts and units the netlist reports as not placed.
fn unplaced_units(project: &crate::Project) -> Vec<(Value, Value)> {
    let findings = project.netlist().unwrap().findings;
    findings.iter().filter(|finding| finding["kind"] == "unplaced_unit").map(|finding| (finding["part"].clone(), finding["unit"].clone())).collect()
}

/// Load a two-pad footprint from its own source and assign it to `instance`, mapping both
/// [`resistor`] terminals.
fn assign_footprint(session: &mut Session, instance: &str) {
    let manifest = new_library("pad-demo", "Pad demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
    let mut documents = first.documents().clone();
    documents.insert("library.json".into(), manifest);
    session.execute(LOAD, &json!({"source":"pad-demo","documents":documents})).unwrap();
    let footprint = first.item().footprint().unwrap();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":instance,"library":footprint.library,"definition":footprint.id,
                "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
}

/// Check adoption history before placing the new unit: placement allocates IDs whose high-water
/// mark survives Undo. Reopen without sources, save unchanged and place the unit on its owner.
fn check_additive_history_and_placement(session: &mut Session, before: Arc<crate::Project>, instance: &str) {
    let original = encode_documents(before).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);

    let mut offline = Session::default();
    offline.open_snapshot(decode_documents(&saved).unwrap());
    let reopened = offline.snapshot().unwrap();
    assert_eq!(unplaced_units(&reopened), [(json!(instance), json!("unit-b"))]);
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    offline
        .apply(crate::PLACE_UNIT, &json!({"component":instance,"unit":"unit-b","x_nm":0,"y_nm":25_400_000,"expected_revision":offline.revision()}))
        .unwrap();
    let placed = offline.snapshot().unwrap();
    assert_eq!(placed.components().count(), 2);
    assert_eq!(placed.symbols().len(), 3);
    assert_eq!(placed.symbols()[2].component, placed.symbols()[0].component);
    assert!(unplaced_units(&placed).is_empty());
}

/// A symbol without a footprint takes a revision that appends a unit with a new, named
/// terminal. The preview lists both; the placed unit keeps its position and wire, the other
/// instance keeps its original revision, the new unit starts unplaced and can then be placed,
/// and Undo/Redo restore exact bytes.
#[test]
fn adoption_appends_a_unit_and_terminal_to_a_symbol_without_footprint() {
    let (mut session, instances) = redrawn(2, |later| {
        append_unit(later, "unit-b", "3");
        later["terminals"][2]["name"] = json!("SENSE");
    });
    let symbols: Vec<_> = session.snapshot().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    assert!(unplaced_units(&before).is_empty());
    let changes = adopt(&mut session, &instances[..1]);
    assert_eq!(changes[0]["added_units"], json!(["unit-b"]));
    assert_eq!(changes[0]["added_terminals"], json!(["3"]));
    assert_eq!(changes[0]["drawing_changed"], false);
    assert_eq!(changes[0]["fields"], json!([]));
    let after = session.snapshot().unwrap();
    assert_eq!(after.symbols().len(), 2);
    assert_eq!(after.symbols()[0].definition.revision(), 3);
    assert_eq!(after.symbols()[0].definition.units().len(), 2);
    assert_eq!(after.symbols()[0].unit_definition().unit_id(), "main");
    assert_eq!(after.symbols()[0].pins(), before.symbols()[0].pins());
    assert_eq!(after.symbols()[1], before.symbols()[1]);
    assert_eq!(after.wires(), before.wires());
    assert_eq!(after.netlist().unwrap().netlist.nets, before.netlist().unwrap().netlist.nets);
    assert_eq!(unplaced_units(&after), [(json!(instances[0]), json!("unit-b"))]);
    check_additive_history_and_placement(&mut session, before, &instances[0]);
}

/// With a footprint assigned, an appended unit that shows only existing terminals is taken and
/// the assignment and board stay as they are; one that brings new terminal(s) is refused,
/// naming them, without any edit.
#[test]
fn adoption_with_a_footprint_takes_only_units_that_show_existing_terminals() {
    let (mut session, instances) = redrawn(1, |later| append_unit(later, "unit-b", "2"));
    assign_footprint(&mut session, &instances[0]);
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let changes = adopt(&mut session, &instances);
    assert_eq!(changes[0]["added_units"], json!(["unit-b"]));
    assert_eq!(changes[0]["added_terminals"], json!([]));
    let after = session.snapshot().unwrap();
    assert_eq!(after.symbols()[0].definition.revision(), 3);
    assert_eq!(after.effective_package_assignments(), before.effective_package_assignments());
    assert!(Arc::ptr_eq(&before.board, &after.board));
    assert!(Arc::ptr_eq(&before.schematic_packages, &after.schematic_packages));
    assert_eq!(unplaced_units(&after), [(json!(instances[0]), json!("unit-b"))]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);

    let (mut session, instances) = redrawn(1, |later| append_unit(later, "unit-b", "3"));
    assign_footprint(&mut session, &instances[0]);
    let state = AdoptionState::capture(&session);
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    assert!(error.to_string().contains("adds terminal 3, but the assigned footprint maps no pad to it"), "{error}");
    state.assert_unchanged(&session);

    let (mut session, instances) = redrawn(1, |later| {
        append_unit(later, "unit-b", "3");
        append_unit(later, "unit-c", "4");
    });
    assign_footprint(&mut session, &instances[0]);
    let state = AdoptionState::capture(&session);
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    assert!(error.to_string().contains("adds terminals 3, 4, but the assigned footprint maps no pad to them"), "{error}");
    state.assert_unchanged(&session);
}

/// Place the built-in footprint directly on the first symbol, without a package assignment or
/// an accepted baseline. On reopen its mapping must match the schematic itself.
fn place_direct_footprint(session: &mut Session, definition: &str) {
    let project = session.snapshot().unwrap();
    let board = project.board_target().unwrap().board;
    let symbol = project.symbols()[0].id();
    session
        .apply(
            crate::PLACE_FOOTPRINT,
            &json!({"board":board,"symbol":symbol,"definition":definition,"pin_1_pad":1,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let placed = session.snapshot().unwrap();
    assert!(placed.package_assignments().is_empty());
    assert!(placed.board.baseline.is_none());
}

/// Both a marker and a physical footprint constrain the symbol even without an assignment.
#[test]
fn adoption_checks_direct_footprints_before_adding_symbol_terminals() {
    for definition in ["generic-through-hole-2", "resistor-0402"] {
        let (mut session, instances) = redrawn(1, |later| append_unit(later, "unit-b", "3"));
        session.apply("pcb.create_board", &json!({"expected_revision":session.revision()})).unwrap();
        place_direct_footprint(&mut session, definition);
        let state = AdoptionState::capture(&session);
        let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
        assert!(error.to_string().contains("adds terminal 3"), "{definition}: {error}");
        state.assert_unchanged(&session);

        let (mut session, instances) = redrawn(1, |later| append_unit(later, "unit-b", "2"));
        session.apply("pcb.create_board", &json!({"expected_revision":session.revision()})).unwrap();
        place_direct_footprint(&mut session, definition);
        let before = session.snapshot().unwrap();
        let changes = adopt(&mut session, &instances);
        assert_eq!(changes[0]["added_terminals"], json!([]));
        let after = session.snapshot().unwrap();
        assert_eq!(after.board.footprints(), before.board.footprints());
        let saved = encode_documents(after).unwrap();
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    }
}

/// Appending a unit never excuses another connection or pin-name change: each is refused with
/// its existing reason and leaves no edit.
#[test]
fn adoption_refuses_appended_units_that_change_existing_connections() {
    type Edit = fn(&mut Value);
    let cases: [(&str, Edit); 5] = [
        ("units are added, removed, renamed or reordered", |later| {
            append_unit(later, "unit-b", "2");
            later["units"].as_array_mut().unwrap().swap(0, 1);
        }),
        ("unit main shows different pins", |later| {
            append_unit(later, "unit-b", "3");
            let mut pin = later["units"][0]["pins"][0].clone();
            pin["terminal"] = json!("3");
            pin["at_nm"] = json!([-5_080_000, 2_540_000]);
            later["units"][0]["pins"].as_array_mut().unwrap().push(pin);
        }),
        ("pins are added, removed, renumbered or reordered", |later| {
            append_unit(later, "unit-b", "3");
            later["terminals"].as_array_mut().unwrap().swap(1, 2);
        }),
        ("pins are added, removed, renumbered or reordered", |later| {
            append_unit(later, "unit-b", "3");
            later["terminals"].as_array_mut().unwrap().remove(1);
            later["units"][0]["pins"].as_array_mut().unwrap().remove(1);
        }),
        ("changes pin names;", |later| {
            append_unit(later, "unit-b", "3");
            later["terminals"][0]["name"] = json!("A");
        }),
    ];
    for (reason, edit) in cases {
        let (mut session, instances) = redrawn(1, edit);
        let state = AdoptionState::capture(&session);
        let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
        assert!(error.to_string().contains(reason), "{reason}: {error}");
        state.assert_unchanged(&session);
    }
}

/// An update that appends nothing still lists both additions, empty.
#[test]
fn adoption_lists_no_additions_for_a_redrawn_symbol() {
    let (mut session, instances) = redrawn(1, |later| later["units"][0]["drawing"][2]["points_nm"][1][1] = json!(-2_000_000));
    let changes = adopt(&mut session, &instances);
    assert_eq!((&changes[0]["added_units"], &changes[0]["added_terminals"]), (&json!([]), &json!([])));
}

/// A project opened from an older file format, which cannot hold this symbol format itself,
/// still saves and reopens after taking the redrawn symbol.
#[test]
fn adoption_of_a_newer_symbol_format_survives_saving_a_legacy_project() {
    let (session, instances) = redrawn(1, |later| {
        later["format"] = json!("pcbcraft-symbol/8");
        later["units"][0]["drawing"][0]["to_nm"][0] = json!(-3_000_000);
    });
    let mut historical = Project::clone(&crate::persistence::diagnostic_snapshot(session.snapshot().unwrap()));
    historical.layout = None;
    historical.numeric_id_high_water = None;
    Arc::make_mut(&mut historical.board).ownership = crate::board::identity::Ownership::Legacy;
    let documents = crate::persistence::historical_documents(Arc::new(historical), "pcbcraft-project/6");
    let mut session = Session { libraries: session.libraries.clone(), ..Default::default() };
    session.open_snapshot(decode_documents(&documents).unwrap());
    assert!(session.project().unwrap().layout.is_none());
    adopt(&mut session, &instances);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.symbols()[0].definition.revision(), 3);
}

/// A replacement can resolve normally in the catalog but conflict with a saved dependency.
/// Neither an equal owner nor a newer owner (with its exact old source absent) hides this.
#[test]
fn available_revisions_checks_shared_dependency_content_after_source_replacement() {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture();
    let snapshot = session.snapshot().unwrap();
    let saved = encode_documents(snapshot.clone()).unwrap();
    let instance = snapshot.components().next().unwrap().id();
    let symbol_path = documents.keys().find(|path| path.starts_with("symbols/") && path.contains("-r1.")).unwrap().clone();
    let original_symbol = documents[&symbol_path].clone();
    let mut changed: Value = serde_json::from_str(&original_symbol).unwrap();
    changed["name"] = json!("Different content at the same address");
    documents.insert(symbol_path.clone(), changed.to_string());

    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    for revision in [1, 2] {
        if revision == 2 {
            session.execute(REMOVE, &json!({"source":"replacement"})).unwrap();
            documents.remove("parts/owned-r1.json");
            part.revision = 2;
            documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
        }
        session.execute(LOAD, &json!({"source":"replacement","documents":documents})).unwrap();
        assert!(!session.libraries().conflicting(&key));
        assert!(session.libraries().resolve_part(&part.reference()).is_ok());
        let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
        let row = &report["instances"][0]["items"][0];
        assert_eq!(row["status"], "Conflict");
        assert_eq!(row["pinned"]["revision"], 1);
        assert_eq!(row["latest"]["revision"], revision);
        assert!(row["latest_digest"].is_null());
        assert_eq!(row["diagnostic"], format!("Pinned Symbol {}/{} r1 conflicts with its loaded immutable address.", key.library, key.id));
        assert_eq!(report["outdated_instances"], json!([]));
    }

    session.execute(REMOVE, &json!({"source":"replacement"})).unwrap();
    documents.insert(symbol_path, original_symbol);
    session.execute(LOAD, &json!({"source":"clean-newer-only","documents":documents})).unwrap();
    let old_owner = crate::library::parts::Reference { revision: 1, ..part.reference() };
    assert_eq!(session.libraries().resolve_part(&old_owner).unwrap_err(), format!("Unavailable Part {}/{} r1.", key.library, part.id));
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["status"], "Update available");
    assert_eq!(row["latest"]["revision"], 2);
    assert_eq!(row["latest_digest"].as_str().unwrap().len(), 64);
    assert!(row["diagnostic"].is_null());
    assert_eq!(report["outdated_instances"], json!([instance]));
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(snapshot).unwrap(), saved);
}

/// A quarantined pin remains the first diagnostic even when the newest part cannot resolve.
#[test]
fn available_revisions_keeps_pin_conflict_and_latest_failure_without_fallback() {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture();
    let before = session.snapshot().unwrap();
    let mut changed_pin = part.clone();
    changed_pin.name = "Conflicting owning part".into();
    documents.insert("parts/owned-r1.json".into(), changed_pin.encode().unwrap());
    part.revision = 2;
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    let middle = part.reference();
    part.revision = 3;
    part.symbol.as_mut().unwrap().revision = 99;
    documents.insert("parts/owned-r3.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"conflict","documents":documents})).unwrap();
    let pin = Key { library: key.library.clone(), kind: Kind::Part, id: part.id.clone(), revision: 1 };
    assert!(session.libraries().conflicting(&pin));
    assert!(session.libraries().resolve_part(&middle).is_ok());
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let row = &report["instances"][0]["items"][0];
    assert_eq!(row["status"], "Conflict");
    assert_eq!(row["pinned"], json!(pin));
    assert_eq!(row["latest"]["revision"], 3);
    assert!(row["latest_digest"].is_null());
    assert_eq!(
        row["diagnostic"],
        format!("Pinned content conflicts with its loaded immutable address. Unavailable Symbol {}/{} r99.", key.library, key.id)
    );
    assert_eq!(report["outdated_instances"], json!([]));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Revision comparison includes the u32 boundary and never wraps to an older address.
#[test]
fn available_revisions_handles_maximum_revision_and_identity_neighbors() {
    let (mut session, mut documents, mut key) = fixture(u32::MAX);
    place(&mut session, &key);
    key.revision = u32::MAX;
    place(&mut session, &key);
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"].as_array().unwrap().len(), 1);
    assert_eq!(report["instances"][0]["items"][0]["latest"]["revision"], u32::MAX);
    assert_eq!(report["instances"][1]["items"][0]["status"], "Matches source");
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    for text in documents.values_mut().filter(|text| text.contains("pcbcraft-symbol/")) {
        let mut symbol: Value = serde_json::from_str(text).unwrap();
        symbol["id"] = json!("neighbor");
        *text = symbol.to_string();
    }
    session.execute(LOAD, &json!({"source":"neighbors","documents":documents})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([]));
    assert!(report["instances"][0]["items"][0]["latest"].is_null());
}

/// Standalone assignments report their footprint independently of the symbol, before a
/// board exists, using the same pin and mapping accepted by the shared assignment command.
#[test]
fn available_revisions_includes_standalone_footprint_choices() {
    let (mut session, mut documents, key) = fixture(2);
    let manifest = documents["library.json"].clone();
    let first = prepare(Arc::new(Draft::new(DraftKind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
    let mut later = first.item().as_ref().clone();
    later.name = "Later package".into();
    let second = prepare(Arc::new(later), &manifest, 1, Some(1), false).unwrap();
    documents.extend(first.documents().clone());
    documents.extend(second.documents().clone());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let mut current = key;
    current.revision = 2;
    place(&mut session, &current);
    let instance = session.project().unwrap().components().next().unwrap().id();
    let footprint = first.item().footprint().unwrap();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":instance,"library":footprint.library,"definition":footprint.id,
        "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([instance]));
    let items = report["instances"][0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["pinned"], json!(current));
    assert_eq!(items[0]["status"], "Matches source");
    assert_eq!(items[1]["pinned"], json!({"library":footprint.library,"kind":"footprint","id":footprint.id,"revision":1}));
    assert_eq!(items[1]["status"], "Update available");
}

/// Native parts update as owning records: later drawings alone are not independent updates.
/// The highest unresolved dependency graph is surfaced, never replaced by an older candidate.
#[test]
fn available_revisions_uses_owning_parts_and_surfaces_unresolved_latest() {
    use crate::{
        library::{
            parts::{PartDefinition, Reference},
            sources::part_digest,
        },
        part_instances::PLACE_PART,
    };
    let (mut session, mut documents, key) = fixture(2);
    let mut part = PartDefinition::read(
        &json!({"format":"pcbcraft-part/1","library":key.library,"id":"owned-part","revision":1,
        "name":"Owned part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Revision query test","locator":"synthetic-native-record"},
        "symbol":{"library":key.library,"id":key.id,"revision":1},"packages":{}})
        .to_string(),
    )
    .unwrap();
    documents.insert("parts/owned-r1.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let reference = Reference { library: key.library.clone(), id: part.id.clone(), revision: 1 };
    let digest = part_digest(session.libraries().resolve_part(&reference).unwrap());
    session
        .apply(
            PLACE_PART,
            &json!({"library":key.library,"definition":part.id,"definition_revision":1,
        "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let current = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(current["outdated_instances"], json!([]));
    assert_eq!(current["instances"][0]["items"].as_array().unwrap().len(), 1);
    assert_eq!(current["instances"][0]["items"][0]["pinned"]["kind"], "part");
    assert_eq!(current["instances"][0]["items"][0]["status"], "Matches source");
    part.revision = 2;
    part.name = "Later owning part".into();
    part.symbol.as_mut().unwrap().revision = 2;
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([before.components().next().unwrap().id()]));
    assert_eq!(report["instances"][0]["items"][0]["latest"]["revision"], 2);
    part.revision = 3;
    part.symbol.as_mut().unwrap().revision = 99;
    documents.insert("parts/owned-r3.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let unresolved = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let item = &unresolved["instances"][0]["items"][0];
    assert_eq!(item["status"], "Unresolved");
    assert_eq!(item["latest"]["revision"], 3);
    assert!(item["latest_digest"].is_null());
    assert!(item["diagnostic"].as_str().unwrap().contains("99"));
    assert_eq!(unresolved["outdated_instances"], json!([]));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An unresolved highest part stays Unresolved even when it equals or predates the pin.
#[test]
fn available_revisions_surfaces_unresolved_equal_and_older_latest() {
    use crate::{
        library::{parts::PartDefinition, sources::part_digest},
        part_instances::PLACE_PART,
    };
    for pinned_revision in [1, 2] {
        let (mut session, mut documents, key) = fixture(2);
        let mut part = PartDefinition::read(
            &json!({"format":"pcbcraft-part/1","library":key.library,"id":"owned-part","revision":pinned_revision,
            "name":"Pinned owning part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Revision query test","locator":"synthetic-native-record"},
            "symbol":{"library":key.library,"id":key.id,"revision":1},"packages":{}})
            .to_string(),
        )
        .unwrap();
        documents.insert(format!("parts/owned-r{pinned_revision}.json"), part.encode().unwrap());
        session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
        let digest = part_digest(session.libraries().resolve_part(&part.reference()).unwrap());
        session
            .apply(
                PLACE_PART,
                &json!({"library":key.library,"definition":part.id,"definition_revision":pinned_revision,
                "definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let before = session.snapshot().unwrap();
        part.revision = 1;
        let unresolved =
            Documents::from([("library.json".into(), documents["library.json"].clone()), ("parts/owned-r1.json".into(), part.encode().unwrap())]);
        session.execute(LOAD, &json!({"source":"demo","documents":unresolved})).unwrap();
        let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
        let row = &report["instances"][0]["items"][0];
        assert_eq!(row["pinned"]["revision"], pinned_revision);
        assert_eq!(row["latest"]["revision"], 1);
        assert_eq!(row["status"], "Unresolved");
        assert!(row["latest_digest"].is_null());
        assert_eq!(row["diagnostic"], format!("Unavailable Symbol {}/{} r1.", key.library, key.id));
        assert_eq!(report["outdated_instances"], json!([]));
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
}

/// Neighboring kinds and libraries cannot match a pin with the same item ID.
#[test]
fn available_revisions_keeps_identity_namespaces_separate() {
    let (mut session, documents, key) = fixture(2);
    place(&mut session, &key);
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    let manifest = documents["library.json"].clone();
    let mut footprint = Draft::new(DraftKind::Footprint).unwrap();
    footprint.id = key.id.clone();
    let mut neighbors = prepare(Arc::new(footprint), &manifest, 100, None, true).unwrap().documents().clone();
    neighbors.insert("library.json".into(), manifest);
    session.execute(LOAD, &json!({"source":"kind-neighbor","documents":neighbors})).unwrap();
    let mut other_library = documents.clone();
    let mut manifest: Value = serde_json::from_str(&other_library["library.json"]).unwrap();
    manifest["id"] = json!("other-library");
    other_library.insert("library.json".into(), manifest.to_string());
    session.execute(LOAD, &json!({"source":"library-neighbor","documents":other_library})).unwrap();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert!(report["instances"][0]["items"][0]["latest"].is_null());
    assert_eq!(report["outdated_instances"], json!([]));
    // Project-only is deliberate, not inferred from absence. Exercise the existing
    // classifier with an original local record, independent of source registrations.
    let original = super::super::NativeSource::load(&documents).unwrap();
    let mut local = original.items().iter().find(|item| item.key == key).unwrap().clone();
    local.key.library = "project-query-test".into();
    let local = inspect_revision(&Inventory::default(), &local, session.libraries());
    assert_eq!(local["status"], "Project-only");
    assert!(local["latest"].is_null());
}

/// No-project and malformed command parameters fail for the named reason without edits;
/// an empty project has no invented instance or source-current claims.
#[test]
fn available_revisions_validates_command_inputs_and_empty_projects() {
    let mut session = Session::default();
    assert!(!session.available(AVAILABLE_REVISIONS));
    let error = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(_)));
    assert!(error.to_string().contains("no project is open"));
    session.apply("project.new", &json!({})).unwrap();
    assert!(session.available(AVAILABLE_REVISIONS));
    let before = session.inspect();
    for params in [json!({"unexpected":true}), json!([]), json!(1), json!("bad")] {
        let error = session.execute(AVAILABLE_REVISIONS, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)));
        assert!(error.to_string().contains("parameter"), "{error}");
        assert_eq!(session.inspect(), before);
    }
    let report = session.execute(AVAILABLE_REVISIONS, &Value::Null).unwrap();
    assert_eq!(report["instances"], json!([]));
    assert_eq!(report["outdated_instances"], json!([]));
}

/// A real confirmation goes stale when a newer candidate loads at the same project revision:
/// Apply refuses it and leaves the snapshot, its saved bytes and both history directions alone.
#[test]
fn adoption_refuses_a_real_preview_after_a_newer_candidate_loads() {
    let (mut session, documents, key) = fixture(2);
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let instance = before.components().next().unwrap().id();
    let revision = session.revision();
    let mut params = json!({"instances":[instance],"expected_revision":revision});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"][0]["to"]["revision"], 2);
    // Reload the same source with a third revision: the project revision does not move.
    let mut newer = documents.clone();
    let mut third: Value = serde_json::from_str(&newer["symbols/later-r2.json"]).unwrap();
    third["revision"] = json!(3);
    third["name"] = json!("Third drawing");
    newer.insert("symbols/later-r3.json".into(), third.to_string());
    session.execute(LOAD, &json!({"source":"demo","documents":newer})).unwrap();
    assert_eq!(session.revision(), revision);
    let (undo, redo) = (session.undo.len(), session.redo.len());
    params["preview"] = preview["preview"].clone();
    let error = session.execute(APPLY_ADOPTION, &params).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)));
    assert!(error.to_string().contains("library sources changed after review"), "{error}");
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), (undo, redo));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    params.as_object_mut().unwrap().remove("preview");
    let fresh = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(fresh["changes"][0]["to"]["revision"], 3);
    assert_ne!(fresh["preview"], preview["preview"]);
}

/// Adopting one of two instances leaves the other on its original revision, also after Save,
/// reopen and a fresh query; Undo restores both.
#[test]
fn adoption_of_one_instance_keeps_the_other_on_its_original_revision() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    place(&mut session, &key);
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let ids: Vec<_> = before.components().map(|component| component.id()).collect();
    let mut params = json!({"instances":[ids[0]],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"].as_array().unwrap().len(), 1);
    params["preview"] = preview["preview"].clone();
    session.execute(APPLY_ADOPTION, &params).unwrap();
    let revisions = |project: &Project| project.components().map(|component| component.definition.revision()).collect::<Vec<_>>();
    assert_eq!(revisions(&session.snapshot().unwrap()), [2, 1]);
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([ids[1]]));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(revisions(&reopened.snapshot().unwrap()), [2, 1]);
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// A part revision that only names a redrawn revision of its own symbol advances the part and
/// replaces the drawing of the instance and its placement, keeping their terminals. Saving
/// round-trips, and one Undo restores the original bytes.
#[test]
fn adoption_advances_a_generic_part_to_its_redrawn_symbol() {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture();
    part.revision = 2;
    part.symbol = Some(Reference { library: key.library.clone(), id: key.id.clone(), revision: 2 });
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let instance = before.components().next().unwrap().id();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([instance]));
    let changes = adopt(&mut session, &[instance]);
    assert_eq!(
        changes[0]["fields"],
        json!([{"field":"symbol_name","before":"Custom symbol","after":"Later drawing"},
            {"field":"default_value","before":"Custom part","after":"New library default"}])
    );
    let after = session.snapshot().unwrap();
    let new = after.components().next().unwrap();
    let resolved = &new.part.as_ref().unwrap().resolved;
    assert_eq!(resolved.definition.revision, 2);
    assert_eq!(new.definition.revision(), 2);
    assert_eq!(new.definition, *resolved.symbol.as_ref().unwrap());
    assert_eq!(after.symbols()[0].definition.revision(), 2);
    assert_eq!(after.symbols()[0].pins(), before.symbols()[0].pins());
    let saved = encode_documents(after).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// Publish part revision 2 of [`pinned_part_fixture`] after `edit`, which may also add symbol
/// documents, and return why its adoption is refused. The project must stay untouched.
fn refused_part_update(edit: impl FnOnce(&mut Documents, &Key, &mut PartDefinition)) -> String {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture();
    part.revision = 2;
    edit(&mut documents, &key, &mut part);
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap_err();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    error.to_string()
}

/// A copy of the fixture's second symbol revision, changed by `edit`, as a native document.
fn symbol_document(documents: &Documents, edit: impl FnOnce(&mut Value)) -> String {
    let mut symbol: Value = serde_json::from_str(&documents["symbols/later-r2.json"]).unwrap();
    edit(&mut symbol);
    symbol.to_string()
}

/// Why part revision 2 is refused when it names symbol revision 3, a copy of revision 2
/// changed by `edit`.
fn refused_symbol_revision(edit: impl FnOnce(&mut Value)) -> String {
    refused_part_update(|documents, key, part| {
        let symbol = symbol_document(documents, |symbol| {
            symbol["revision"] = json!(3);
            edit(symbol);
        });
        documents.insert("symbols/later-r3.json".into(), symbol);
        part.symbol = Some(Reference { library: key.library.clone(), id: key.id.clone(), revision: 3 });
    })
}

/// Replace the first occurrence of `from` in the symbol's JSON text, which must contain it.
fn replace_first(symbol: &mut Value, from: &str, to: &str) {
    let text = symbol.to_string();
    assert!(text.contains(from), "{from} is not in {text}");
    *symbol = serde_json::from_str(&text.replacen(from, to, 1)).unwrap();
}

/// A part revision may only redraw its own symbol: a different or removed symbol, a symbol
/// change that a symbol-only update refuses, or any other part change is refused whole.
#[test]
fn adoption_refuses_a_generic_part_whose_symbol_is_not_only_redrawn() {
    let error = refused_part_update(|documents, key, part| {
        let other = symbol_document(documents, |symbol| symbol["id"] = json!("other-symbol"));
        documents.insert("symbols/other.json".into(), other);
        part.symbol = Some(Reference { library: key.library.clone(), id: "other-symbol".into(), revision: 2 });
    });
    assert!(error.contains("replaces the part's symbol with a different one"), "{error}");

    let error = refused_part_update(|_, _, part| {
        part.format = "pcbcraft-part/2".into();
        part.symbol = None;
    });
    assert!(error.contains("adds or removes the part's symbol"), "{error}");

    let error = refused_symbol_revision(|symbol| symbol["reference_prefix"] = json!("Q"));
    assert!(error.contains("changes the reference prefix"), "{error}");
    let error = refused_symbol_revision(|symbol| replace_first(symbol, "\"passive\"", "\"input\""));
    assert!(error.contains("changes connections"), "{error}");
    let error = refused_symbol_revision(|symbol| replace_first(symbol, "\"IN\"", "\"VIN\""));
    assert!(error.contains("changes pin names"), "{error}");

    let error = refused_part_update(|_, key, part| {
        part.symbol = Some(Reference { library: key.library.clone(), id: key.id.clone(), revision: 2 });
        part.license = "MIT".into();
    });
    assert!(error.contains("changes part semantics or exact dependencies"), "{error}");
}

/// A part revision may not take its symbol back to an older revision, even a compatible one.
#[test]
fn adoption_refuses_a_generic_part_whose_symbol_goes_back_a_revision() {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture_on(2);
    part.revision = 2;
    part.symbol = Some(Reference { library: key.library.clone(), id: key.id.clone(), revision: 1 });
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap_err();
    assert!(error.to_string().contains("returns the part's symbol to an older revision"), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// The reviewed preview binds the redrawn symbol's content: another compatible drawing at the
/// same address, loaded after the preview through a new registration, makes Apply refuse.
#[test]
fn adoption_of_a_part_refuses_a_different_drawing_loaded_after_the_preview() {
    let (mut session, mut documents, key, mut part) = pinned_part_fixture();
    let drawn = |documents: &Documents, corner: &str| symbol_document(documents, |symbol| replace_first(symbol, "-2540000", corner));
    let first = drawn(&documents, "-3810000");
    let second = drawn(&documents, "-3048000");
    documents.insert("symbols/later-r2.json".into(), first);
    part.revision = 2;
    part.symbol = Some(Reference { library: key.library.clone(), id: key.id.clone(), revision: 2 });
    documents.insert("parts/owned-r2.json".into(), part.encode().unwrap());
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let mut params = json!({"instances":[instance],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"][0]["drawing_changed"], true);
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    documents.insert("symbols/later-r2.json".into(), second);
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    params["preview"] = preview["preview"].clone();
    let error = session.execute(APPLY_ADOPTION, &params).unwrap_err();
    assert!(error.to_string().contains("no longer matches the reviewed changes"), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An orderable selection pins the old generic part, so even a name-only update is refused.
#[test]
fn adoption_refuses_an_instance_with_a_manufacturer_selection() {
    use crate::{
        library::sources::{manufacturer_digest, part_digest},
        part_instances::PLACE_PART,
    };
    let mut documents: Documents = [
        ("library.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/library.json"))),
        ("symbols/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/symbols/resistor.json"))),
        (
            "footprints/resistor-0603.json",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/footprints/resistor-0603.json")),
        ),
        ("categories/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/categories/resistor.json"))),
        ("parts/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/parts/resistor.json"))),
        (
            "manufacturer-parts/test-resistor-100m.json",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
        ),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect();
    let mut part: Value = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    part["revision"] = json!(2);
    part["name"] = json!("Renamed generic resistor");
    documents.insert("parts/resistor-r2.json".into(), part.to_string());
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = part_digest(session.libraries().resolve_part(&reference).unwrap());
    let record = session.libraries().manufacturers_for(&reference).pop().unwrap();
    session
        .apply(
            PLACE_PART,
            &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":digest,
        "manufacturer":record.reference(),"manufacturer_digest":manufacturer_digest(&record),"x_nm":0,"y_nm":0,
        "expected_revision":session.revision()}),
        )
        .unwrap();
    let before = session.snapshot().unwrap();
    let instance = before.components().next().unwrap();
    assert!(instance.part.as_ref().unwrap().manufacturer.is_some());
    let instance = instance.id();
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([instance]));
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap_err();
    assert!(error.to_string().contains("orderable selection names the old exact generic part revision"), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// Footprint document derived from the example 0603 package with `pad_count` pads (at least 2).
fn multipad_footprint(library: &str, id: &str, revision: u32, pad_count: usize) -> String {
    let raw = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/footprints/resistor-0603.json"));
    let mut fp: Value = serde_json::from_str(raw).unwrap();
    fp["library"] = json!(library);
    fp["id"] = json!(id);
    fp["revision"] = json!(revision);
    fp["name"] = json!(format!("Package {id}"));
    let template = fp["pads"][0].clone();
    let pads = fp["pads"].as_array_mut().unwrap();
    for index in 3..=pad_count {
        let mut extra = template.clone();
        extra["number"] = json!(index.to_string());
        extra["center"] = json!({"x_nm": 0, "y_nm": (index as i64 - 2) * 2_000_000});
        pads.push(extra);
    }
    fp.to_string()
}

/// Multi-package native part fixture: two variants (`soic` with 3 pads, `qfn` with 4 pads) where
/// pads 3 and 4 start explicitly unconnected. A null package leaves the choice open.
fn multipackage_part_fixture(create_board: bool, count: i64, package: Option<&str>) -> (Session, Documents, Value, PartDefinition, Vec<String>) {
    use crate::{library::sources::part_digest, part_instances::PLACE_PART};

    let library = "part-units";
    let mut sym = resistor();
    sym["id"] = json!("divider");
    sym["revision"] = json!(1);
    let manifest = new_library(library, "Part units demo", "MIT OR Apache-2.0").unwrap();
    let part = PartDefinition::read(
        &json!({
            "format": "pcbcraft-part/1",
            "library": library,
            "id": "divider-part",
            "revision": 1,
            "name": "Divider part",
            "license": "MIT OR Apache-2.0",
            "source": {"kind": "original", "reference": "Additive unit test", "locator": "synthetic-native-part"},
            "symbol": {"library": library, "id": "divider", "revision": 1},
            "packages": {
                "soic": {
                    "name": "SOIC-3",
                    "footprint": {"library": library, "id": "pkg3", "revision": 1},
                    "mapping": {"1": ["1"], "2": ["2"]},
                    "unconnected_pads": ["3"]
                },
                "qfn": {
                    "name": "QFN-4",
                    "footprint": {"library": library, "id": "pkg4", "revision": 1},
                    "mapping": {"1": ["1"], "2": ["2"]},
                    "unconnected_pads": ["3", "4"]
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let documents = Documents::from([
        ("library.json".into(), manifest),
        ("symbols/divider-r1.json".into(), sym.to_string()),
        ("footprints/pkg3-r1.json".into(), multipad_footprint(library, "pkg3", 1, 3)),
        ("footprints/pkg4-r1.json".into(), multipad_footprint(library, "pkg4", 1, 4)),
        ("parts/divider-r1.json".into(), part.encode().unwrap()),
    ]);
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": create_board})).unwrap();
    session.execute(LOAD, &json!({"source": library, "documents": documents})).unwrap();
    let digest = part_digest(session.libraries().resolve_part(&part.reference()).unwrap());
    for index in 0..count {
        session
            .apply(
                PLACE_PART,
                &json!({
                    "library": library,
                    "definition": part.id,
                    "definition_revision": 1,
                    "definition_digest": digest,
                    "package": package,
                    "x_nm": index * 25_400_000,
                    "y_nm": 0,
                    "expected_revision": session.revision()
                }),
            )
            .unwrap();
    }
    let instances = session.snapshot().unwrap().components().map(|instance| instance.id()).collect();
    (session, documents, sym, part, instances)
}

/// A native part revision that appends a unit and a new terminal maps that terminal onto a
/// previously explicitly unconnected pad in every package variant. Only the selected instance
/// updates; existing units keep placement and wires, the added unit starts unplaced and can be
/// placed onto the same part, offline save/reopen stays byte-stable, and Undo/Redo restore bytes.
#[test]
fn adoption_appends_a_unit_and_terminal_to_a_native_part_and_maps_unconnected_pads() {
    let (mut session, mut documents, mut sym_r2, mut part_r2, instances) = multipackage_part_fixture(false, 2, Some("soic"));
    let symbols: Vec<_> = session.snapshot().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":session.revision()}),
        )
        .unwrap();
    sym_r2["revision"] = json!(2);
    append_unit(&mut sym_r2, "unit-b", "3");
    sym_r2["terminals"][2]["name"] = json!("SENSE");
    part_r2.revision = 2;
    part_r2.symbol = Some(Reference { library: "part-units".into(), id: "divider".into(), revision: 2 });
    let soic = part_r2.packages.get_mut("soic").unwrap();
    soic.mapping.insert("3".into(), vec!["3".into()]);
    soic.unconnected_pads.clear();
    let qfn = part_r2.packages.get_mut("qfn").unwrap();
    qfn.mapping.insert("3".into(), vec!["4".into()]);
    qfn.unconnected_pads = vec!["3".into()];
    documents.insert("symbols/divider-r2.json".into(), sym_r2.to_string());
    documents.insert("parts/divider-r2.json".into(), part_r2.encode().unwrap());
    session.execute(LOAD, &json!({"source": "part-units", "documents": documents})).unwrap();

    let before = session.snapshot().unwrap();
    assert!(unplaced_units(&before).is_empty());
    let available = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(available["outdated_instances"], json!(instances));
    let changes = adopt(&mut session, &instances[..1]);
    assert_eq!(changes[0]["added_units"], json!(["unit-b"]));
    assert_eq!(changes[0]["added_terminals"], json!(["3"]));
    assert_eq!(changes[0]["drawing_changed"], false);
    assert!(changes[0]["symbol_digest"].as_str().is_some());

    let after = session.snapshot().unwrap();
    let first_id = after.symbols()[0].component;
    let first = after.components.get(&first_id).unwrap();
    let second_id = after.symbols()[1].component;
    let second = after.components.get(&second_id).unwrap();
    assert_eq!(first.part.as_ref().unwrap().resolved.definition.revision, 2);
    assert_eq!(first.definition.revision(), 2);
    assert_eq!(second.part.as_ref().unwrap().resolved.definition.revision, 1);
    assert_eq!(second.definition.revision(), 1);
    assert_eq!(after.symbols().len(), 2);
    assert_eq!(after.symbols()[0].pins(), before.symbols()[0].pins());
    assert_eq!(after.symbols()[1], before.symbols()[1]);
    assert_eq!(after.wires(), before.wires());
    let first_assignment = &after.schematic_packages.assignments[&first_id];
    assert_eq!(first_assignment.mapping["3"].pads(), ["3"]);
    assert!(first_assignment.unconnected_pads.is_empty());
    assert_eq!(after.schematic_packages.assignments[&second_id].unconnected_pads, ["3"]);
    assert_eq!(unplaced_units(&after), [(json!(instances[0]), json!("unit-b"))]);
    check_additive_history_and_placement(&mut session, before, &instances[0]);
}

/// A direct placement cannot inherit a mapping from an unselected package. Another instance
/// with neither a placement nor a package can still adopt the fully mapped revision. When the
/// board has no accepted baseline, initializing it with Use current state captures the direct
/// placement (including a two-pad marker) before selecting a package and adopting the revision.
#[test]
fn adoption_checks_direct_footprints_before_adding_native_terminals() {
    use crate::{
        board::update::{APPLY_UPDATE, INITIALIZE_BASELINE, PREVIEW_UPDATE},
        part_instances::SET_PART,
    };

    for definition in ["generic-through-hole-2", "resistor-0402"] {
        let (mut session, documents, symbol, part, instances) = multipackage_part_fixture(true, 2, None);
        place_direct_footprint(&mut session, definition);
        load_mapped_revision(&mut session, documents, symbol, part);
        let state = AdoptionState::capture(&session);
        let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":instances,"expected_revision":session.revision()})).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("adds terminal 3") && message.contains("Use current state") && message.contains("choose a package"),
            "{definition}: {message}"
        );
        state.assert_unchanged(&session);

        let changes = adopt(&mut session, &instances[1..]);
        assert_eq!(changes[0]["added_terminals"], json!(["3"]));
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

        // Full recovery for a single placed native part with no package or baseline:
        // selecting a different physical package first is refused until the baseline is initialized.
        let (mut session, documents, symbol, part, instances) = multipackage_part_fixture(true, 1, None);
        place_direct_footprint(&mut session, definition);
        load_mapped_revision(&mut session, documents, symbol, part);
        let select_err =
            session.apply(SET_PART, &json!({"component": instances[0], "package": "soic", "expected_revision": session.revision()})).unwrap_err();
        assert!(select_err.to_string().contains("requires a reviewed board update"), "{definition}: {select_err}");

        session.apply(INITIALIZE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();
        let err = session.execute(PREVIEW_ADOPTION, &json!({"instances": instances, "expected_revision": session.revision()})).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("adds terminal 3") && msg.contains("Choose a package first.") && !msg.contains("Use current state"),
            "{definition}: {msg}"
        );

        session.apply(SET_PART, &json!({"component": instances[0], "package": "soic", "expected_revision": session.revision()})).unwrap();
        let adopted = adopt(&mut session, &instances);
        assert_eq!(adopted[0]["added_terminals"], json!(["3"]));
        let update = session.execute(PREVIEW_UPDATE, &json!({"expected_revision": session.revision()})).unwrap()["board_update_preview"].clone();
        session.apply(APPLY_UPDATE, &json!({"plan_token": update["plan_token"], "expected_revision": session.revision()})).unwrap();
        let reconciled = session.snapshot().unwrap();
        assert_eq!(reconciled.board.footprints()[0].definition, "pkg3");
        assert_eq!(reconciled.board.footprints()[0].mapping.as_ref().unwrap()["3"].pads(), ["3"]);
        assert!(reconciled.board.footprints()[0].unconnected_pads.is_empty());
        let saved = encode_documents(reconciled).unwrap();
        assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    }
}

/// Load the revision that maps new terminal 3 to the spare third pad of both packages.
fn load_mapped_revision(session: &mut Session, mut documents: Documents, mut symbol: Value, mut part: PartDefinition) {
    symbol["revision"] = json!(2);
    append_unit(&mut symbol, "unit-b", "3");
    part.revision = 2;
    part.symbol = Some(Reference { library: "part-units".into(), id: "divider".into(), revision: 2 });
    for pkg in part.packages.values_mut() {
        pkg.mapping.insert("3".into(), vec!["3".into()]);
        pkg.unconnected_pads.retain(|pad| pad != "3");
    }
    documents.insert("symbols/divider-r2.json".into(), symbol.to_string());
    documents.insert("parts/divider-r2.json".into(), part.encode().unwrap());
    session.execute(LOAD, &json!({"source": "part-units", "documents": documents})).unwrap();
}

/// A two-terminal substitute works without a Base manufacturer selection. Adding a terminal
/// must not break it, but a pre-existing package mismatch is not a new adoption failure.
#[test]
fn adoption_refuses_only_newly_broken_assembly_substitutions() {
    use crate::{
        board::assembly::variants::{CREATE_VARIANT, SET_VARIANT_SUBSTITUTION},
        library::sources::part_digest,
        part_instances::SET_PART,
    };

    let (mut session, mut documents, symbol, part, instances) = multipackage_part_fixture(false, 2, Some("soic"));
    let mut alternate = part.clone();
    alternate.id = "alternate".into();
    documents.insert("parts/alternate-r1.json".into(), alternate.encode().unwrap());
    load_mapped_revision(&mut session, documents, symbol, part);
    let variant = "00000000-0000-4000-8000-000000000042";
    session.apply(CREATE_VARIANT, &json!({"variant": variant, "name": "Lite", "expected_revision": session.revision()})).unwrap();
    let digest = part_digest(session.libraries().resolve_part(&alternate.reference()).unwrap());
    session
        .apply(
            SET_VARIANT_SUBSTITUTION,
            &json!({
                "variant": variant, "component": instances[1], "expected_revision": session.revision(),
                "substitute": {
                    "library": "part-units", "definition": "alternate", "definition_revision": 1,
                    "definition_digest": digest, "package": "soic"
                }
            }),
        )
        .unwrap();
    let state = AdoptionState::capture(&session);
    state.project.export_variant("Lite").unwrap();
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances": instances, "expected_revision": session.revision()})).unwrap_err();
    let message = error.to_string();
    for detail in [instances[1].as_str(), "Lite", "terminal 3", SET_VARIANT_SUBSTITUTION, "substitute: null"] {
        assert!(message.contains(detail), "{message}");
    }
    assert!(!message.contains("Clear or update"), "{message}");
    state.assert_unchanged(&session);

    // Clearing the substitution lets the same batch adoption succeed, and Lite stays exportable.
    session
        .apply(
            SET_VARIANT_SUBSTITUTION,
            &json!({"variant": variant, "component": instances[1], "substitute": Value::Null, "expected_revision": session.revision()}),
        )
        .unwrap();
    let cleared = adopt(&mut session, &instances);
    assert_eq!(cleared[0]["added_terminals"], json!(["3"]));
    assert_eq!(cleared[1]["added_terminals"], json!(["3"]));
    session.project().unwrap().export_variant("Lite").unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();

    // Updating just the other instance leaves Lite usable.
    adopt(&mut session, &instances[..1]);
    session.project().unwrap().export_variant("Lite").unwrap();

    // Switching Base to QFN makes the SOIC substitute incompatible even before adoption.
    session.apply(SET_PART, &json!({"component": instances[1], "package": "qfn", "expected_revision": session.revision()})).unwrap();
    assert!(session.project().unwrap().export_variant("Lite").unwrap_err().to_string().contains("package:"));
    let changes = adopt(&mut session, &instances[1..]);
    assert_eq!(changes[0]["added_terminals"], json!(["3"]));
}

/// On an initialized board with an accepted baseline, adopting a native part revision that adds a
/// terminal updates desired package intent (`board.assignments`) without silently mutating the
/// placed footprint; `pcb.preview_update` / `pcb.apply_update` then reconciles the new pin map.
#[test]
fn adoption_native_part_with_initialized_board_updates_desired_assignment_without_mutating_placed_footprint() {
    use crate::board::{
        assignment::PLACE_ASSIGNED_FOOTPRINT,
        update::{APPLY_UPDATE, PREVIEW_UPDATE},
    };

    let (mut session, documents, symbol, part, instances) = multipackage_part_fixture(true, 1, Some("soic"));
    let preview = session.execute(PREVIEW_UPDATE, &json!({"expected_revision": session.revision()})).unwrap()["board_update_preview"].clone();
    session.apply(APPLY_UPDATE, &json!({"plan_token": preview["plan_token"], "expected_revision": session.revision()})).unwrap();
    session
        .apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component": instances[0], "x_nm": 5_000_000, "y_nm": 5_000_000, "expected_revision": session.revision()}),
        )
        .unwrap();

    load_mapped_revision(&mut session, documents, symbol, part);

    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let comp_id = before.symbols()[0].component;
    let changes = adopt(&mut session, &instances);
    assert_eq!(changes[0]["added_units"], json!(["unit-b"]));
    assert_eq!(changes[0]["added_terminals"], json!(["3"]));

    let after = session.snapshot().unwrap();
    // Accepted board geometry stays untouched until Update PCB runs.
    assert_eq!(after.board.footprints(), before.board.footprints());
    assert_eq!(after.board.baseline, before.board.baseline);
    assert_eq!(after.board.footprints()[0].unconnected_pads, ["3"]);
    // Desired package assignment carries the new pin-to-pad map and flags a pending board update.
    let desired = &after.board.assignments[&comp_id];
    assert_eq!(desired.mapping["3"].pads(), ["3"]);
    assert!(desired.unconnected_pads.is_empty());
    assert!(desired.pending_update(&after));
    let saved = encode_documents(after.clone()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    // Explicit schematic-to-board reconciliation applies the new pin map to the placed footprint.
    let update = session.execute(PREVIEW_UPDATE, &json!({"expected_revision": session.revision()})).unwrap()["board_update_preview"].clone();
    session.apply(APPLY_UPDATE, &json!({"plan_token": update["plan_token"], "expected_revision": session.revision()})).unwrap();
    let reconciled = session.snapshot().unwrap();
    assert_eq!(reconciled.board.footprints()[0].mapping.as_ref().unwrap()["3"].pads(), ["3"]);
    assert!(reconciled.board.footprints()[0].unconnected_pads.is_empty());

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// A native part revision that appends a unit showing only existing terminals needs no mapping
/// edit and keeps package assignments and board pointers untouched.
#[test]
fn adoption_native_part_appends_unit_without_new_terminals_keeps_assignments_unchanged() {
    let (mut session, mut documents, mut sym_r2, mut part_r2, instances) = multipackage_part_fixture(false, 1, Some("soic"));
    sym_r2["revision"] = json!(2);
    append_unit(&mut sym_r2, "unit-b", "2");
    part_r2.revision = 2;
    part_r2.symbol = Some(Reference { library: "part-units".into(), id: "divider".into(), revision: 2 });
    documents.insert("symbols/divider-r2.json".into(), sym_r2.to_string());
    documents.insert("parts/divider-r2.json".into(), part_r2.encode().unwrap());
    session.execute(LOAD, &json!({"source": "part-units", "documents": documents})).unwrap();

    let before = session.snapshot().unwrap();
    let original = encode_documents(before.clone()).unwrap();
    let changes = adopt(&mut session, &instances);
    assert_eq!(changes[0]["added_units"], json!(["unit-b"]));
    assert_eq!(changes[0]["added_terminals"], json!([]));
    let after = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&before.board, &after.board));
    assert!(Arc::ptr_eq(&before.schematic_packages, &after.schematic_packages));
    assert_eq!(unplaced_units(&after), [(json!(instances[0]), json!("unit-b"))]);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), original);
}

/// Native-part additive-unit refusals: incomplete variant mapping, reassigning connected pads,
/// arbitrary unconnected-pad edits, changed footprints, renamed/removed existing pins, and MPN
/// selections are all refused without editing the project.
#[test]
fn adoption_refuses_invalid_native_part_additive_unit_revisions() {
    type PartEdit = fn(&mut Documents, &mut Value, &mut PartDefinition);
    let run_refused = |edit: PartEdit| -> String {
        let (mut session, mut documents, mut sym_r2, mut part_r2, instances) = multipackage_part_fixture(false, 1, Some("soic"));
        sym_r2["revision"] = json!(2);
        part_r2.revision = 2;
        part_r2.symbol = Some(Reference { library: "part-units".into(), id: "divider".into(), revision: 2 });
        edit(&mut documents, &mut sym_r2, &mut part_r2);
        documents.insert("symbols/divider-r2.json".into(), sym_r2.to_string());
        documents.insert("parts/divider-r2.json".into(), part_r2.encode().unwrap());
        session.execute(LOAD, &json!({"source": "part-units", "documents": documents})).unwrap();
        let state = AdoptionState::capture(&session);
        let error = session.execute(PREVIEW_ADOPTION, &json!({"instances": instances, "expected_revision": session.revision()})).unwrap_err();
        state.assert_unchanged(&session);
        error.to_string()
    };

    // With no package variant at all the new part cannot supply a mapping either.
    let err = refused_symbol_revision(|symbol| {
        symbol["format"] = json!("pcbcraft-symbol/11");
        append_unit(symbol, "unit-b", "3");
    });
    assert!(err.contains("no package to map added terminal 3"), "{err}");

    // 1. Missing added-terminal mapping in one package variant (`qfn` left unmapped).
    let err = run_refused(|_, sym, part| {
        append_unit(sym, "unit-b", "3");
        let soic = part.packages.get_mut("soic").unwrap();
        soic.mapping.insert("3".into(), vec!["3".into()]);
        soic.unconnected_pads.clear();
    });
    assert!(err.contains("missing terminal 3"), "{err}");

    // 2. Existing connected terminal reassigned to another pad while adding terminal 3.
    let err = run_refused(|_, sym, part| {
        append_unit(sym, "unit-b", "3");
        let soic = part.packages.get_mut("soic").unwrap();
        soic.mapping.insert("2".into(), vec!["3".into()]);
        soic.mapping.insert("3".into(), vec!["2".into()]);
        soic.unconnected_pads.clear();
        let qfn = part.packages.get_mut("qfn").unwrap();
        qfn.mapping.insert("3".into(), vec!["3".into()]);
        qfn.unconnected_pads = vec!["4".into()];
    });
    assert!(err.contains("changes part semantics or exact dependencies"), "{err}");

    // 3. Arbitrary mapping/unconnected-pad change when appended unit adds no new terminal.
    let err = run_refused(|_, sym, part| {
        append_unit(sym, "unit-b", "2");
        let soic = part.packages.get_mut("soic").unwrap();
        soic.mapping.insert("2".into(), vec!["2".into(), "3".into()]);
        soic.unconnected_pads.clear();
    });
    assert!(err.contains("changes part semantics or exact dependencies"), "{err}");

    // 4. Changing footprint revision (e.g. adding a pad) to accommodate the added terminal.
    let err = run_refused(|documents, sym, part| {
        append_unit(sym, "unit-b", "3");
        documents.insert("footprints/pkg3-r2.json".into(), multipad_footprint("part-units", "pkg3", 2, 4));
        let soic = part.packages.get_mut("soic").unwrap();
        soic.footprint.revision = 2;
        soic.mapping.insert("3".into(), vec!["4".into()]);
        let qfn = part.packages.get_mut("qfn").unwrap();
        qfn.mapping.insert("3".into(), vec!["3".into()]);
        qfn.unconnected_pads = vec!["4".into()];
    });
    assert!(err.contains("changes part semantics or exact dependencies"), "{err}");

    // 5. Renaming an existing pin while appending a unit.
    let err = run_refused(|_, sym, part| {
        append_unit(sym, "unit-b", "3");
        sym["terminals"][0]["name"] = json!("RENAMED");
        for pkg in part.packages.values_mut() {
            pkg.mapping.insert("3".into(), vec!["3".into()]);
            pkg.unconnected_pads.retain(|pad| pad != "3");
        }
    });
    assert!(err.contains("changes pin names"), "{err}");

    // 6. Removing an existing pin while appending a unit.
    let err = run_refused(|_, sym, part| {
        append_unit(sym, "unit-b", "3");
        sym["terminals"].as_array_mut().unwrap().remove(1);
        sym["units"][0]["pins"].as_array_mut().unwrap().remove(1);
        for pkg in part.packages.values_mut() {
            pkg.mapping.remove("2");
            pkg.mapping.insert("3".into(), vec!["3".into()]);
            pkg.unconnected_pads.retain(|pad| pad != "3");
            pkg.unconnected_pads.push("2".into());
        }
    });
    assert!(err.contains("changes connections: pins are added, removed, renumbered or reordered"), "{err}");

    // 7. Reassigning a pad already connected to a multi-pad existing terminal to an added terminal.
    {
        use crate::{library::sources::part_digest, part_instances::PLACE_PART};
        let library = "part-reclaim";
        let mut sym_r1 = resistor();
        sym_r1["id"] = json!("divider");
        sym_r1["revision"] = json!(1);
        let mut sym_r2 = sym_r1.clone();
        sym_r2["revision"] = json!(2);
        append_unit(&mut sym_r2, "unit-b", "3");
        let manifest = new_library(library, "Part reclaim demo", "MIT OR Apache-2.0").unwrap();
        let part_r1 = PartDefinition::read(
            &json!({
                "format": "pcbcraft-part/1",
                "library": library,
                "id": "divider-part",
                "revision": 1,
                "name": "Divider part",
                "license": "MIT OR Apache-2.0",
                "source": {"kind": "original", "reference": "Reclaim test", "locator": "synthetic"},
                "symbol": {"library": library, "id": "divider", "revision": 1},
                "packages": {
                    "soic": {
                        "name": "SOIC-3",
                        "footprint": {"library": library, "id": "pkg3", "revision": 1},
                        "mapping": {"1": ["1", "3"], "2": ["2"]},
                        "unconnected_pads": []
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let mut part_r2 = part_r1.clone();
        part_r2.revision = 2;
        part_r2.symbol = Some(Reference { library: library.into(), id: "divider".into(), revision: 2 });
        let soic = part_r2.packages.get_mut("soic").unwrap();
        soic.mapping.insert("1".into(), vec!["1".into()]);
        soic.mapping.insert("3".into(), vec!["3".into()]);
        let docs = Documents::from([
            ("library.json".into(), manifest),
            ("symbols/divider-r1.json".into(), sym_r1.to_string()),
            ("symbols/divider-r2.json".into(), sym_r2.to_string()),
            ("footprints/pkg3-r1.json".into(), multipad_footprint(library, "pkg3", 1, 3)),
            ("parts/divider-r1.json".into(), part_r1.encode().unwrap()),
            ("parts/divider-r2.json".into(), part_r2.encode().unwrap()),
        ]);
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        session.execute(LOAD, &json!({"source": library, "documents": docs})).unwrap();
        let digest = part_digest(session.libraries().resolve_part(&part_r1.reference()).unwrap());
        session
            .apply(
                PLACE_PART,
                &json!({"library": library, "definition": part_r1.id, "definition_revision": 1, "definition_digest": digest,
                    "package": "soic", "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()}),
            )
            .unwrap();
        let state = AdoptionState::capture(&session);
        let id = session.snapshot().unwrap().components().next().unwrap().id();
        let err = session.execute(PREVIEW_ADOPTION, &json!({"instances": [id], "expected_revision": session.revision()})).unwrap_err();
        assert!(err.to_string().contains("changes part semantics or exact dependencies"), "{err}");
        state.assert_unchanged(&session);
    }

    // 8. Native part with an orderable MPN selection cannot carry forward an additive-unit revision.
    {
        use crate::{
            library::sources::{manufacturer_digest, part_digest},
            part_instances::PLACE_PART,
        };
        let mut docs: Documents = [
            ("library.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/library.json"))),
            ("symbols/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/symbols/resistor.json"))),
            (
                "footprints/resistor-0603.json",
                include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/footprints/resistor-0603.json")),
            ),
            ("categories/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/categories/resistor.json"))),
            ("parts/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/parts/resistor.json"))),
            (
                "manufacturer-parts/test-resistor-100m.json",
                include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
            ),
        ]
        .into_iter()
        .map(|(path, text)| (path.into(), text.into()))
        .collect();
        let mut sym_r2: Value = serde_json::from_str(&docs["symbols/resistor.json"]).unwrap();
        sym_r2["format"] = json!("pcbcraft-symbol/4");
        sym_r2["revision"] = json!(2);
        append_unit(&mut sym_r2, "unit-b", "2");
        docs.insert("symbols/resistor-r2.json".into(), sym_r2.to_string());
        let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
        part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
        docs.insert("parts/resistor.json".into(), part.to_string());
        part["revision"] = json!(2);
        part["symbol"]["revision"] = json!(2);
        docs.insert("parts/resistor-r2.json".into(), part.to_string());
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        session.execute(LOAD, &json!({"source":"native-parts","documents":docs})).unwrap();
        let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
        let digest = part_digest(session.libraries().resolve_part(&reference).unwrap());
        let record = session.libraries().manufacturers_for(&reference).pop().unwrap();
        session
            .apply(
                PLACE_PART,
                &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":digest,
                    "manufacturer":record.reference(),"manufacturer_digest":manufacturer_digest(&record),"x_nm":0,"y_nm":0,
                    "expected_revision":session.revision()}),
            )
            .unwrap();
        let state = AdoptionState::capture(&session);
        let id = session.snapshot().unwrap().components().next().unwrap().id();
        let err = session.execute(PREVIEW_ADOPTION, &json!({"instances":[id],"expected_revision":session.revision()})).unwrap_err();
        assert!(err.to_string().contains("orderable selection names the old exact generic part revision"), "{err}");
        state.assert_unchanged(&session);
    }
}

/// Preview is a read: a read-only session gets the same changes, while Apply stays out of scope.
#[test]
fn read_only_sessions_preview_adoption_but_cannot_apply() {
    let (mut session, documents, key) = fixture(2);
    place(&mut session, &key);
    let project = session.snapshot().unwrap();
    let instance = project.components().next().unwrap().id();
    let expected = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap();
    let mut reader = Session::with_scope(crate::SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    reader.install_library_source("demo", Arc::new(crate::library::sources::NativeSource::load(&documents).unwrap())).unwrap();
    let mut params = json!({"instances":[instance],"expected_revision":reader.revision()});
    let preview = reader.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"], expected["changes"]);
    assert_eq!(reader.apply(PREVIEW_ADOPTION, &params).unwrap(), reader.revision());
    params["preview"] = preview["preview"].clone();
    let error = reader.execute(APPLY_ADOPTION, &params).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::OutOfScope, "{error}");
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
}

/// Pad a boardless project with `count` distinct pinned symbol definitions using valid native
/// components and placements, resetting derived caches so it encodes and reopens identically.
fn append_filler_symbols(project: &mut Project, template: &crate::SymbolDefinition, count: usize) {
    let base_component = project.components.values().next().unwrap().clone();
    let base_placement = project.sheets[0].symbols[0].clone();
    let mut components = (*project.components).clone();
    let mut sheets = (*project.sheets).clone();
    let mut placements = (*sheets[0].symbols).clone();
    let mut units = (*project.units).clone();
    let mut next_id = project
        .numeric_id_high_water
        .unwrap_or(0)
        .max(components.keys().next_back().copied().unwrap_or(0))
        .max(placements.iter().map(|p| p.ordinal).max().unwrap_or(0))
        + 1;
    let base_ref = components.values().map(|c| c.reference_number).max().unwrap_or(0) + 1;
    for index in 0..count {
        let definition = Arc::new(crate::SymbolDefinition {
            provenance: template.provenance.clone(),
            library: "filler-lib".into(),
            id: format!("filler-{index}"),
            name: template.name.clone(),
            revision: template.revision,
            format_version: template.format_version,
            behavior: template.behavior.clone(),
            defaults: template.defaults.clone(),
            category: template.category.clone(),
            source: template.source.clone(),
            simulation: template.simulation.clone(),
            reference_prefix: template.reference_prefix.clone(),
            value: template.value.clone(),
            pins: template.pins.clone(),
            units: template.units.clone(),
            swap_groups: template.swap_groups.clone(),
        });
        let comp_id = next_id;
        let sym_id = next_id + 1;
        next_id += 2;
        let ref_num = base_ref + index;
        let mut component = base_component.clone();
        component.definition = definition.clone();
        component.ordinal = comp_id;
        component.reference_number = ref_num;
        component.reference = format!("{}{ref_num}", definition.reference_prefix);
        components.insert(comp_id, component);
        let mut placement = base_placement.clone();
        placement.definition = definition;
        placement.ordinal = sym_id;
        placement.component = comp_id;
        placement.position = crate::schematic::Point { x_nm: ((index % 64) as i64) * 10_000_000, y_nm: ((index / 64 + 1) as i64) * 10_000_000 };
        units.insert((comp_id, placement.unit.clone()), sym_id);
        placements.push(placement);
    }
    sheets[0].symbols = Arc::new(placements);
    sheets[0].connectivity = Arc::default();
    project.components = Arc::new(components);
    project.sheets = Arc::new(sheets);
    project.units = Arc::new(units);
    project.numeric_id_high_water = Some(next_id);
    project.named_graph = Arc::default();
}

/// Preview and Apply both enforce the 4,096-document native save cap, while full adoption
/// (replacing the old pin) and partial adoption onto an already-pinned target succeed.
#[test]
fn adoption_enforces_native_document_count_limit_in_preview_and_apply() {
    use crate::library::revision_change::{Change, Reason};
    use crate::persistence::MAX_DOCUMENTS;

    let (mut session, mut documents, key) = fixture(2);
    let native = documents.remove("symbols/later-r2.json").unwrap();
    let change = Change { reason: Reason::ErrorFix, note: "Correct the symbol title".into() };
    documents.insert("symbols/later-r2.pcrelease.json".into(), change.encode_record(&native).unwrap());
    place(&mut session, &key);
    place(&mut session, &key);
    let mut project = (*session.snapshot().unwrap()).clone();
    let template = project.components.values().next().unwrap().definition.clone();
    let base_docs = encode_documents(Arc::new(project.clone())).unwrap().len();
    append_filler_symbols(&mut project, &template, MAX_DOCUMENTS - base_docs);
    let padded = Arc::new(project);
    let encoded_before = encode_documents(padded.clone()).unwrap();
    assert_eq!(encoded_before.len(), MAX_DOCUMENTS);
    let mut session = Session::default();
    session.open_snapshot(decode_documents(&encoded_before).unwrap());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();

    let ids: Vec<_> = session
        .snapshot()
        .unwrap()
        .components()
        .filter(|component| component.definition.library == key.library)
        .map(|component| component.id())
        .collect();
    assert_eq!(ids.len(), 2);

    // Partial adoption keeps r1 pinned while adding r2 -> 4,097 documents -> refused in Preview.
    let state = AdoptionState::capture(&session);
    let partial = json!({"instances":[ids[0]],"expected_revision":session.revision()});
    let error = session.execute(PREVIEW_ADOPTION, &partial).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    assert!(error.to_string().contains("document count or total size limit"), "{error}");
    let attributed = format!("Symbol {}/{}: Publisher note r2 — Error fix: Correct the symbol title", key.library, key.id);
    assert!(error.to_string().contains(&attributed), "{error}");
    state.assert_unchanged(&session);

    // Full adoption replaces r1 with r2 -> stays at 4,096 documents -> Preview, Apply, Save, reopen succeed.
    let mut full = json!({"instances":[ids[0], ids[1]],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &full).unwrap();
    full["preview"] = preview["preview"].clone();
    session.execute(APPLY_ADOPTION, &full).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(saved.len(), MAX_DOCUMENTS);
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.components().filter(|c| c.definition.library == key.library).all(|c| c.definition.revision() == 2));

    // Partial adoption onto an already-pinned r2 stays at 4,096 documents and succeeds.
    let (mut shared_session, shared_docs, key) = fixture(2);
    let key_r2 = Key { revision: 2, ..key.clone() };
    place(&mut shared_session, &key);
    place(&mut shared_session, &key);
    place(&mut shared_session, &key_r2);
    let mut shared_project = (*shared_session.snapshot().unwrap()).clone();
    let base_docs = encode_documents(Arc::new(shared_project.clone())).unwrap().len();
    append_filler_symbols(&mut shared_project, &template, MAX_DOCUMENTS - base_docs);
    let encoded_shared = encode_documents(Arc::new(shared_project)).unwrap();
    assert_eq!(encoded_shared.len(), MAX_DOCUMENTS);
    shared_session.open_snapshot(decode_documents(&encoded_shared).unwrap());
    shared_session.execute(LOAD, &json!({"source":"demo","documents":shared_docs})).unwrap();
    let r1_ids: Vec<_> = shared_session
        .snapshot()
        .unwrap()
        .components()
        .filter(|c| c.definition.library == key.library && c.definition.revision() == 1)
        .map(|c| c.id())
        .collect();
    assert_eq!(r1_ids.len(), 2);
    let mut reuse = json!({"instances":[r1_ids[0]],"expected_revision":shared_session.revision()});
    let preview = shared_session.execute(PREVIEW_ADOPTION, &reuse).unwrap();
    reuse["preview"] = preview["preview"].clone();
    shared_session.execute(APPLY_ADOPTION, &reuse).unwrap();
    let saved_shared = encode_documents(shared_session.snapshot().unwrap()).unwrap();
    assert_eq!(saved_shared.len(), MAX_DOCUMENTS);
    let reopened_shared = decode_documents(&saved_shared).unwrap();
    assert_eq!(reopened_shared.components().filter(|c| c.definition.library == key.library && c.definition.revision() == 2).count(), 2);
}

/// Replacing the distinct fillers fits, but advancing only one of the two shared instances adds
/// a document. The refusal must survive the live frame limit without replacing the prior review.
#[test]
fn adoption_bounds_distinct_target_notes_on_save_refusal() {
    use crate::library::revision_change::{Change, Reason};
    use crate::persistence::MAX_DOCUMENTS;

    let (mut session, documents, key) = fixture(2);
    place(&mut session, &key);
    place(&mut session, &key);
    let mut project = (*session.snapshot().unwrap()).clone();
    let template = project.components.values().next().unwrap().definition.clone();
    let count = MAX_DOCUMENTS - encode_documents(Arc::new(project.clone())).unwrap().len();
    append_filler_symbols(&mut project, &template, count);
    session.open_snapshot(Arc::new(project));

    // Match the original symbol attribution. Each filler has a distinct, compatible r2.
    let manifest = new_library("filler-lib", "Revision demo", "MIT OR Apache-2.0").unwrap();
    let mut fillers = Documents::from([("library.json".into(), manifest)]);
    let mut native: Value = serde_json::from_str(&documents["symbols/later-r2.json"]).unwrap();
    let change = Change { reason: Reason::ObsolescenceSourcing, note: "📐".repeat(1024) };
    for index in 0..count {
        native["id"] = json!(format!("filler-{index}"));
        fillers.insert(format!("symbols/filler-{index}.pcrelease.json"), change.encode_record(&native.to_string()).unwrap());
    }
    session.install_library_source("fillers", Arc::new(NativeSource::load(&fillers).unwrap())).unwrap();
    let ids: Vec<_> = session.snapshot().unwrap().components().skip(1).map(|component| component.id()).collect();
    let revision = session.revision();
    session.execute(PREVIEW_ADOPTION, &json!({"instances":[ids[1]],"expected_revision":revision})).unwrap();
    let state = AdoptionState::capture(&session);
    let params = json!({"instances":ids,"expected_revision":revision});
    let job = session.prepare_library_adoption(PREVIEW_ADOPTION, params.clone()).unwrap();
    let full = job.with_full_publisher_notes().run(&AtomicBool::new(false)).map(|_| ()).unwrap_err().to_string();
    assert_eq!(full.matches("Publisher note r2").count(), count);
    assert!(full.len() > 16 << 20);

    let error = session.execute(PREVIEW_ADOPTION, &params).unwrap_err();
    let message = error.to_string();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams);
    assert!(message.contains("document count or total size limit"));
    let (shown, summary) = message.split_once("\nAdditional publisher notes omitted: ").unwrap();
    assert!(full.starts_with(shown));
    assert_eq!(shown.matches("Publisher note r2").count(), 1024);
    assert!(shown.ends_with(&change.note));
    assert!(summary.starts_with(&format!("{}.", count - 1024)));
    let frame = json!({"error":message,"code":error.code().as_str(),"details":error.details()});
    assert!(serde_json::to_vec(&frame).unwrap().len() < 16 << 20);
    state.assert_unchanged(&session);
}

/// Build a valid native symbol document with `polylines` 64-point polylines, staying below the
/// 1 MiB source file cap while occupying hundreds of KiB in pretty-printed native storage.
fn large_polyline_symbol_json(id: &str, revision: u32, name: &str, polylines: usize) -> Value {
    let points: Vec<Value> = (0..64).map(|i| json!([(i as i64) * 100_000, ((i % 7) as i64) * 100_000])).collect();
    let drawing: Vec<Value> = (0..polylines).map(|_| json!({"type":"polyline","points_nm":points})).collect();
    json!({
        "format": crate::library::SYMBOL_FORMAT_V6,
        "id": id,
        "revision": revision,
        "name": name,
        "reference_prefix": "U",
        "default_value": "BIG",
        "terminals": [{"id": "1", "name": "A", "electrical_type": "passive"}],
        "units": [{"id": "a", "drawing": drawing, "pins": [{"terminal": "1", "at_nm": [0, 0]}]}]
    })
}

/// Preview and Apply both enforce the 48 MiB total native save byte cap even when the document
/// count is far below 4,096.
#[test]
fn adoption_enforces_native_total_byte_limit_in_preview_and_apply() {
    use crate::persistence::{MAX_DOCUMENTS, MAX_DOCUMENTS_BYTES};

    let manifest = new_library("bytes-demo", "Bytes demo", "MIT OR Apache-2.0").unwrap();
    let r1 = large_polyline_symbol_json("big-sym", 1, "Large symbol revision one", 192);
    let mut r2 = r1.clone();
    r2["revision"] = json!(2);
    r2["name"] = json!("Large symbol revision two");
    let documents = Documents::from([
        ("library.json".into(), manifest),
        ("symbols/big-sym-r1.json".into(), r1.to_string()),
        ("symbols/big-sym-r2.json".into(), r2.to_string()),
    ]);
    let key = Key { library: "bytes-demo".into(), kind: Kind::Symbol, id: "big-sym".into(), revision: 1 };

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"bytes","documents":documents})).unwrap();
    place(&mut session, &key);
    place(&mut session, &key);

    let project = (*session.snapshot().unwrap()).clone();
    let template = project.components.values().next().unwrap().definition.clone();
    let base_saved = encode_documents(Arc::new(project.clone())).unwrap();
    let base_bytes: usize = base_saved.values().map(Vec::len).sum();
    let sym_bytes = base_saved.iter().find(|(path, _)| path.starts_with("library/symbols/")).map(|(_, bytes)| bytes.len()).unwrap();
    let mut probe = project.clone();
    append_filler_symbols(&mut probe, &template, 1);
    let probe_bytes: usize = encode_documents(Arc::new(probe)).unwrap().values().map(Vec::len).sum();
    let per_filler = probe_bytes.saturating_sub(base_bytes).max(sym_bytes);
    let mut filler = (MAX_DOCUMENTS_BYTES - base_bytes) / per_filler;
    let encoded_before = loop {
        let mut candidate = project.clone();
        append_filler_symbols(&mut candidate, &template, filler);
        let encoded = encode_documents(Arc::new(candidate)).unwrap();
        let total: usize = encoded.values().map(Vec::len).sum();
        if total <= MAX_DOCUMENTS_BYTES {
            break encoded;
        }
        filler -= 1;
    };
    let total_before: usize = encoded_before.values().map(Vec::len).sum();
    assert!(encoded_before.len() < MAX_DOCUMENTS / 4, "doc count {} must stay well below MAX_DOCUMENTS", encoded_before.len());
    assert!(total_before <= MAX_DOCUMENTS_BYTES, "baseline {total_before} must fit in 48 MiB");
    assert!(total_before + sym_bytes > MAX_DOCUMENTS_BYTES, "one extra symbol must exceed 48 MiB");

    session.open_snapshot(decode_documents(&encoded_before).unwrap());
    session.execute(LOAD, &json!({"source":"bytes","documents":documents})).unwrap();
    let ids: Vec<_> = session.snapshot().unwrap().components().filter(|c| c.definition.library == "bytes-demo").map(|c| c.id()).collect();
    assert_eq!(ids.len(), 2);

    // Partial adoption adds r2 alongside r1 -> crosses 48 MiB -> refused without mutating state.
    let state = AdoptionState::capture(&session);
    let error = session.execute(PREVIEW_ADOPTION, &json!({"instances":[ids[0]],"expected_revision":session.revision()})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    assert!(error.to_string().contains("document count or total size limit"), "{error}");
    state.assert_unchanged(&session);

    // Full adoption replaces r1 with equal-sized r2 -> stays within 48 MiB -> Preview, Apply, Save, reopen succeed.
    let mut full = json!({"instances":[ids[0], ids[1]],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &full).unwrap();
    full["preview"] = preview["preview"].clone();
    session.execute(APPLY_ADOPTION, &full).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(saved.values().map(Vec::len).sum::<usize>() <= MAX_DOCUMENTS_BYTES);
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.components().filter(|c| c.definition.library == "bytes-demo").all(|c| c.definition.revision() == 2));
}

/// Cooperative preparation bounds and cancels cold multi-package part validation and large
/// symbol work across Discovery, Preview and Apply without publishing partial cache or state.
#[test]
fn adoption_and_discovery_bound_and_cancel_cold_multipackage_part_and_large_symbols() {
    use crate::{library::sources::part_digest, part_instances::PLACE_PART};
    use std::task::Poll;

    let manifest = new_library("coop-demo", "Coop demo", "MIT OR Apache-2.0").unwrap();
    let terminals: Vec<Value> = (1..=64).map(|i| json!({"id": i.to_string(), "name": format!("P{i}"), "electrical_type": "passive"})).collect();
    let pins: Vec<Value> =
        (1..=64).map(|i| json!({"terminal": i.to_string(), "at_nm": [((i as i64) % 16) * 2_540_000, ((i as i64) / 16) * 2_540_000]})).collect();
    let points: Vec<Value> = (0..64).map(|i| json!([(i as i64) * 100_000, ((i % 7) as i64) * 100_000])).collect();
    let drawing: Vec<Value> = (0..64).map(|_| json!({"type":"polyline","points_nm":points})).collect();
    let symbol = json!({
        "format": crate::library::SYMBOL_FORMAT_V6,
        "id": "wide-sym",
        "revision": 1,
        "name": "Wide symbol",
        "reference_prefix": "U",
        "default_value": "IC",
        "terminals": terminals,
        "units": [{"id": "a", "drawing": drawing, "pins": pins}]
    });
    let pads: Vec<Value> = (1..=64)
        .map(|i| {
            json!({
                "number": i.to_string(),
                "center": {"x_nm": (i as i64) * 1_000_000, "y_nm": 0},
                "width_nm": 400_000,
                "height_nm": 400_000,
                "rotation": 0,
                "shape": "circle",
                "copper": "component_side"
            })
        })
        .collect();
    let footprint = json!({
        "format": "pcbcraft-footprint/1",
        "library": "coop-demo",
        "id": "wide-fp",
        "revision": 1,
        "name": "Wide footprint",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Cooperative test", "locator": "synthetic"},
        "pads": pads,
        "graphics": [{"purpose": "courtyard", "center": {"x_nm": 32_000_000, "y_nm": 0}, "width_nm": 66_000_000, "height_nm": 2_000_000, "rotation": 0}]
    });
    let mapping: serde_json::Map<String, Value> = (1..=64).map(|i| (i.to_string(), json!([i.to_string()]))).collect();
    let packages: serde_json::Map<String, Value> = (0..64)
        .map(|pkg| {
            (
                format!("pkg-{pkg:03}"),
                json!({
                    "name": format!("Package {pkg}"),
                    "footprint": {"library": "coop-demo", "id": "wide-fp", "revision": 1},
                    "mapping": mapping
                }),
            )
        })
        .collect();
    let part_r1 = json!({
        "format": "pcbcraft-part/1",
        "library": "coop-demo",
        "id": "wide-part",
        "revision": 1,
        "name": "Wide generic part",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Cooperative test", "locator": "synthetic"},
        "symbol": {"library": "coop-demo", "id": "wide-sym", "revision": 1},
        "packages": packages
    });
    let mut part_r2 = part_r1.clone();
    part_r2["revision"] = json!(2);
    part_r2["name"] = json!("Wide generic part renamed");

    let mut docs_r1 = Documents::from([
        ("library.json".into(), manifest),
        ("symbols/wide-sym.json".into(), symbol.to_string()),
        ("footprints/wide-fp.json".into(), footprint.to_string()),
        ("parts/wide-part-r1.json".into(), part_r1.to_string()),
    ]);
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"coop","documents":docs_r1})).unwrap();
    let r1_ref = Reference { library: "coop-demo".into(), id: "wide-part".into(), revision: 1 };
    let r2_ref = Reference { library: "coop-demo".into(), id: "wide-part".into(), revision: 2 };
    let digest = part_digest(session.libraries().resolve_part(&r1_ref).unwrap());
    session
        .apply(
            PLACE_PART,
            &json!({"library":"coop-demo","definition":"wide-part","definition_revision":1,"definition_digest":digest,
                "x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let instance = session.snapshot().unwrap().components().next().unwrap().id();

    docs_r1.insert("parts/wide-part-r2.json".into(), part_r2.to_string());
    let docs_r2 = docs_r1;
    session.install_library_source("coop", Arc::new(NativeSource::load(&docs_r2).unwrap())).unwrap();
    // Warm r1 so cooperative work immediately enters cold multi-package validation of r2.
    session.libraries().resolve_part(&r1_ref).unwrap();
    assert!(!session.libraries().part_is_cached(&r2_ref));

    // 1. Discovery yields mid-part and cancellation leaves the cold cache untouched.
    let state = AdoptionState::capture(&session);
    let mut job = session.prepare_library_adoption(AVAILABLE_REVISIONS, json!({})).unwrap().into_preparation();
    let cancel = AtomicBool::new(false);
    assert!(matches!(job.step(128, &cancel), Poll::Pending));
    assert!(matches!(job.step(128, &cancel), Poll::Pending));
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let err = match job.step(128, &cancel) {
        Poll::Ready(Err(err)) => err,
        Poll::Ready(Ok(_)) => panic!("expected cancellation, got Ok"),
        Poll::Pending => panic!("expected cancellation, got Pending"),
    };
    assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains("canceled"), "{err}");
    assert!(!session.libraries().part_is_cached(&r2_ref));
    state.assert_unchanged(&session);

    // Completing discovery yields across multiple steps and reports the outdated part instance.
    let mut job = session.prepare_library_adoption(AVAILABLE_REVISIONS, json!({})).unwrap().into_preparation();
    let cancel = AtomicBool::new(false);
    let mut steps = 0usize;
    let prepared = loop {
        steps += 1;
        match job.step(128, &cancel) {
            Poll::Pending => continue,
            Poll::Ready(result) => break result.unwrap(),
        }
    };
    assert!(steps > 3, "expected multi-step cooperative discovery, got {steps}");
    let report = session.commit_library_adoption::<CommandError>(prepared, || Ok(())).unwrap();
    assert_eq!(report["outdated_instances"], json!([instance]));

    // 2. Reload source so r2 is cold again; Preview yields mid-part and cancel leaves cache cold.
    session.install_library_source("coop", Arc::new(NativeSource::load(&docs_r2).unwrap())).unwrap();
    session.libraries().resolve_part(&r1_ref).unwrap();
    assert!(!session.libraries().part_is_cached(&r2_ref));
    let state = AdoptionState::capture(&session);
    let preview_params = json!({"instances":[instance],"expected_revision":session.revision()});
    let mut job = session.prepare_library_adoption(PREVIEW_ADOPTION, preview_params.clone()).unwrap().into_preparation();
    let cancel = AtomicBool::new(false);
    assert!(matches!(job.step(128, &cancel), Poll::Pending));
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let err = match job.step(128, &cancel) {
        Poll::Ready(Err(err)) => err,
        Poll::Ready(Ok(_)) => panic!("expected cancellation, got Ok"),
        Poll::Pending => panic!("expected cancellation, got Pending"),
    };
    assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains("canceled"), "{err}");
    assert!(!session.libraries().part_is_cached(&r2_ref));
    state.assert_unchanged(&session);

    let mut job = session.prepare_library_adoption(PREVIEW_ADOPTION, preview_params).unwrap().into_preparation();
    let cancel = AtomicBool::new(false);
    let mut preview_steps = 0usize;
    let prepared = loop {
        preview_steps += 1;
        match job.step(128, &cancel) {
            Poll::Pending => continue,
            Poll::Ready(result) => break result.unwrap(),
        }
    };
    assert!(preview_steps > 3, "expected multi-step cooperative preview, got {preview_steps}");
    let preview = session.commit_library_adoption::<CommandError>(prepared, || Ok(())).unwrap();
    assert_eq!(preview["changes"][0]["to"]["revision"], 2);

    // 3. Apply also yields across steps, cancels cleanly without mutation, and completes cleanly.
    let state = AdoptionState::capture(&session);
    let apply_params = json!({"instances":[instance],"expected_revision":session.revision(),"preview":preview["preview"]});
    let mut job = session.prepare_library_adoption(APPLY_ADOPTION, apply_params.clone()).unwrap().into_preparation();
    let cancel = AtomicBool::new(false);
    assert!(matches!(job.step(128, &cancel), Poll::Pending));
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let err = match job.step(128, &cancel) {
        Poll::Ready(Err(err)) => err,
        Poll::Ready(Ok(_)) => panic!("expected cancellation, got Ok"),
        Poll::Pending => panic!("expected cancellation, got Pending"),
    };
    assert!(matches!(err, CommandError::Unavailable(_)) && err.to_string().contains("canceled"), "{err}");
    state.assert_unchanged(&session);

    let mut job = session.prepare_library_adoption(APPLY_ADOPTION, apply_params).unwrap().into_preparation();
    let cancel = AtomicBool::new(false);
    let mut apply_steps = 0usize;
    let prepared = loop {
        apply_steps += 1;
        match job.step(128, &cancel) {
            Poll::Pending => continue,
            Poll::Ready(result) => break result.unwrap(),
        }
    };
    assert!(apply_steps > 1, "expected multi-step cooperative apply, got {apply_steps}");
    session.commit_library_adoption::<CommandError>(prepared, || Ok(())).unwrap();
    let adopted = session.snapshot().unwrap();
    let part_sel = adopted.components().next().unwrap().part.as_ref().unwrap();
    assert_eq!(part_sel.resolved.definition.revision, 2);
}

/// KiCad-imported schematic symbols and board footprints remain Project-only in cooperative
/// discovery and adoption preview, both when no matching source is loaded and when a loaded
/// `kicad-*` source collides with a higher revision.
#[test]
fn kicad_imported_items_stay_project_only_in_available_revisions_and_preview_adoption() {
    let sym_manifest = new_library("kicad-sym-demo", "Imported from KiCad", "MIT OR Apache-2.0").unwrap();
    let sym_first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &sym_manifest, 0, None, false).unwrap();
    let mut sym_later_draft = sym_first.item().as_ref().clone();
    sym_later_draft.name = "Later imported symbol".into();
    let sym_second = prepare(Arc::new(sym_later_draft), &sym_manifest, 1, Some(1), false).unwrap();
    let mut sym_docs_r1 = sym_first.documents().clone();
    sym_docs_r1.insert("library.json".into(), sym_manifest);
    let mut sym_docs_colliding = sym_docs_r1.clone();
    sym_docs_colliding.extend(sym_second.documents().clone());

    let fp_manifest = new_library("kicad-board-demo", "Imported board footprints", "MIT OR Apache-2.0").unwrap();
    let fp_first = prepare(Arc::new(Draft::new(DraftKind::Footprint).unwrap()), &fp_manifest, 0, None, false).unwrap();
    let (fp_r1_path, fp_r1_text) = fp_first.documents().iter().next().unwrap();
    let mut fp_r1_json: Value = serde_json::from_str(fp_r1_text).unwrap();
    fp_r1_json["source"]["kind"] = json!("kicad-board");
    let mut fp_later_draft = fp_first.item().as_ref().clone();
    fp_later_draft.name = "Later imported footprint".into();
    let fp_second = prepare(Arc::new(fp_later_draft), &fp_manifest, 1, Some(1), false).unwrap();
    let fp_docs_r1 = Documents::from([("library.json".into(), fp_manifest), (fp_r1_path.clone(), fp_r1_json.to_string())]);
    let mut fp_docs_colliding = fp_docs_r1.clone();
    fp_docs_colliding.extend(fp_second.documents().clone());

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"kicad-sym-seed","documents":sym_docs_r1})).unwrap();
    session.execute(LOAD, &json!({"source":"kicad-fp-seed","documents":fp_docs_r1})).unwrap();

    let sym = sym_first.item().symbol().unwrap();
    let sym_key = Key { library: sym.library.clone(), kind: Kind::Symbol, id: sym.id.clone(), revision: 1 };
    place(&mut session, &sym_key);
    let instance = session.project().unwrap().components().next().unwrap().id();
    let fp = fp_first.item().footprint().unwrap();
    session
        .apply(
            ASSIGN_FOOTPRINT,
            &json!({"component":instance,"library":fp.library,"definition":fp.id,
                "definition_revision":1,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
        )
        .unwrap();

    // 1. With no source loaded, both KiCad-imported roots are Project-only, not Source unavailable.
    session.execute(REMOVE, &json!({"source":"kicad-sym-seed"})).unwrap();
    session.execute(REMOVE, &json!({"source":"kicad-fp-seed"})).unwrap();
    let unloaded = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(unloaded["outdated_instances"], json!([]));
    let unloaded_items = unloaded["instances"][0]["items"].as_array().unwrap();
    assert_eq!(unloaded_items.len(), 2);
    for item in unloaded_items {
        assert_eq!(item["status"], "Project-only", "{item}");
        assert!(item["latest"].is_null(), "{item}");
    }

    // 2. Even with colliding loaded `kicad-*` sources at a higher revision, discovery stays
    // Project-only and preview_adoption refuses without mutating snapshot, history or review.
    session.execute(LOAD, &json!({"source":"kicad-sym-colliding","documents":sym_docs_colliding})).unwrap();
    session.execute(LOAD, &json!({"source":"kicad-fp-colliding","documents":fp_docs_colliding})).unwrap();
    let colliding = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(colliding["outdated_instances"], json!([]));
    let colliding_items = colliding["instances"][0]["items"].as_array().unwrap();
    assert_eq!(colliding_items.len(), 2);
    for item in colliding_items {
        assert_eq!(item["status"], "Project-only", "{item}");
        assert!(item["latest"].is_null(), "{item}");
    }

    let state = AdoptionState::capture(&session);
    let err = session.execute(PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":session.revision()})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)), "{err}");
    assert!(err.to_string().contains("Project-only"), "{err}");
    state.assert_unchanged(&session);
}

#[test]
fn local_edits_do_not_supply_a_removed_native_source_or_take_external_part_revisions() {
    let (mut session, _, key) = fixture(2);
    let project = crate::kicad_import::import(
        r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
            (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
        (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#,
        "Mixed",
    )
    .unwrap()
    .project;
    session.open_snapshot(project.clone());
    place(&mut session, &key);
    session.execute(REMOVE, &json!({"source":"demo"})).unwrap();
    let imported = Inventory::from_project(&project).unwrap();
    let symbol = &imported.entries().next().unwrap().item.key;
    let draft =
        crate::part_authoring::Record::new_part(Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision })
            .unwrap();
    let local = session.save_import_item(project.id(), session.revision(), None, Kind::Part, serde_json::to_value(draft).unwrap()).unwrap();
    // Even a small local library gives the browser cancellation points before grouping
    // imported rows and before rebuilding the overlay's conflict index.
    let state = AdoptionState::capture(&session);
    let cancel = AtomicBool::new(false);
    let mut job = session.prepare_library_adoption(AVAILABLE_REVISIONS, json!({})).unwrap().into_preparation();
    assert!(job.step(adopt::WORK_BUDGET, &cancel).is_pending());
    assert!(job.step(adopt::WORK_BUDGET, &cancel).is_pending());
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(job.step(adopt::WORK_BUDGET, &cancel), std::task::Poll::Ready(Err(CommandError::Unavailable(_)))));
    state.assert_unchanged(&session);
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    let native = report["instances"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| row["items"].as_array().unwrap())
        .find(|item| item["pinned"]["library"] == key.library)
        .unwrap();
    assert_eq!(native["status"], "Source unavailable");
    assert!(native["latest"].is_null());

    let saved = session.snapshot().unwrap();
    let pins = Inventory::from_project(&saved).unwrap();
    let registered = Catalog::default();
    let mut overlay = saved.library_updates(&registered).unwrap().into_owned();
    overlay.index.insert(Key { revision: 3, ..local.clone() }, ("external".into(), 0));
    assert_eq!(pins.latest_key(&local, &overlay), Some(&local));
}

/// A project's own copy of a pinned revision carries no publisher note. Where the project has
/// local library items, Updates compares its pins through a project overlay: a noted source
/// record with the same content is not a same-address conflict, before or after adoption.
/// Different content at that address still is.
#[test]
fn noted_revision_pins_match_their_source_in_a_project_overlay() {
    use crate::library::revision_change::{Change, Reason};
    let (mut documents, key) = symbols(3);
    let latest = documents.remove("symbols/later-r3.json").unwrap();
    let mut middle: Value = serde_json::from_str(&latest).unwrap();
    middle["revision"] = json!(2);
    let noted = |revision: u32| Change { reason: Reason::ErrorFix, note: format!("Correction {revision}") };
    documents.insert("symbols/release-r2.pcrelease.json".into(), noted(2).encode_record(&middle.to_string()).unwrap());
    documents.insert("symbols/later-r3.pcrelease.json".into(), noted(3).encode_record(&latest).unwrap());
    let project = crate::kicad_import::import(
        r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
            (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
        (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#,
        "Mixed",
    )
    .unwrap()
    .project;
    let mut session = Session::default();
    session.open_snapshot(project.clone());
    session.execute(LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let middle_key = Key { revision: 2, ..key.clone() };
    let latest_key = Key { revision: 3, ..key.clone() };
    place(&mut session, &key);
    place(&mut session, &middle_key);
    let imported = Inventory::from_project(&project).unwrap();
    let symbol = &imported.entries().next().unwrap().item.key;
    let draft =
        crate::part_authoring::Record::new_part(Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision })
            .unwrap();
    session.save_import_item(project.id(), session.revision(), None, Kind::Part, serde_json::to_value(draft).unwrap()).unwrap();
    // A local library item makes Updates review pins through the project overlay.
    assert!(matches!(session.snapshot().unwrap().library_updates(session.libraries()), Ok(std::borrow::Cow::Owned(_))));
    let statuses = |session: &mut Session| {
        let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
        let mut rows: Vec<_> = report["instances"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row["items"].as_array().unwrap())
            .filter(|item| item["pinned"]["library"] == key.library)
            .map(|item| (item["pinned"]["revision"].as_u64().unwrap(), item["status"].as_str().unwrap().to_owned()))
            .collect();
        rows.sort();
        rows
    };
    // The noted r2 pin is offered its update instead of being quarantined against its own copy.
    assert_eq!(statuses(&mut session), [(1, "Update available".to_owned()), (2, "Update available".to_owned())]);
    let overlay = session.snapshot().unwrap().library_updates(session.libraries()).unwrap().into_owned();
    assert!(!overlay.conflicting(&key) && !overlay.conflicting(&middle_key) && !overlay.conflicting(&latest_key));

    let snapshot = session.snapshot().unwrap();
    let instances: Vec<_> =
        snapshot.components().filter(|component| component.definition.library == key.library).map(|component| component.id()).collect();
    assert_eq!(instances.len(), 2);
    let mut params = json!({"instances":instances,"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    params["preview"] = preview["preview"].clone();
    let applied = session.execute(APPLY_ADOPTION, &params).unwrap();
    assert_eq!(applied["publisher_notes"], preview["publisher_notes"]);
    // After adoption the noted r3 pin matches its source, through the report and the overlay.
    assert_eq!(statuses(&mut session), [(3, "Matches source".to_owned()), (3, "Matches source".to_owned())]);
    let adopted = session.snapshot().unwrap();
    let overlay = adopted.library_updates(session.libraries()).unwrap().into_owned();
    assert!(!overlay.conflicting(&latest_key));
    let pins = Inventory::for_browser(&adopted).unwrap();
    assert_eq!(pins.status(pins.item(&latest_key).unwrap(), &overlay), "Matches source");

    // A registration whose r3 has different content at the same address still conflicts with
    // the project's copy, whatever its note says.
    let mut changed: Value = serde_json::from_str(&latest).unwrap();
    changed["reference_prefix"] = json!("ZZ");
    let mut other_documents = documents.clone();
    other_documents.insert("symbols/later-r3.pcrelease.json".into(), noted(3).encode_record(&changed.to_string()).unwrap());
    let mut other = Session::default();
    other.apply("project.new", &json!({})).unwrap();
    other.execute(LOAD, &json!({"source":"demo","documents":other_documents})).unwrap();
    assert!(!other.libraries().conflicting(&latest_key));
    let overlay = adopted.library_updates(other.libraries()).unwrap().into_owned();
    assert!(overlay.conflicting(&latest_key));
    assert!(!overlay.conflicting(&middle_key));
}

/// In a project overlay, the project's own unnoted copy of a pinned revision may come first at
/// its address (here "project:..." sorts before "vendor"). Notes are still read from the
/// registration: through skipped revisions, on each row and beside a refusal.
#[test]
fn publisher_notes_come_from_registrations_when_project_copies_sort_first() {
    use crate::library::revision_change::{Change, Reason};
    let noted = |revision: u32| Change { reason: Reason::ErrorFix, note: format!("Correction {revision}") };
    for refused in [false, true] {
        let (mut documents, key) = symbols(3);
        let latest = documents.remove("symbols/later-r3.json").unwrap();
        let mut middle: Value = serde_json::from_str(&latest).unwrap();
        middle["revision"] = json!(2);
        let mut last: Value = serde_json::from_str(&latest).unwrap();
        if refused {
            last["reference_prefix"] = json!("ZZ");
        }
        documents.insert("symbols/release-r2.pcrelease.json".into(), noted(2).encode_record(&middle.to_string()).unwrap());
        documents.insert("symbols/later-r3.pcrelease.json".into(), noted(3).encode_record(&last.to_string()).unwrap());
        let project = crate::kicad_import::import(
            r#"(kicad_sch (version 20231120)
            (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
                (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
            (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#,
            "Mixed",
        )
        .unwrap()
        .project;
        let mut session = Session::default();
        session.open_snapshot(project.clone());
        session.execute(LOAD, &json!({"source":"vendor","documents":documents})).unwrap();
        let middle_key = Key { revision: 2, ..key.clone() };
        let latest_key = Key { revision: 3, ..key.clone() };
        // The r3 instance pins the target, so the project also holds a copy of it.
        let placed = if refused { vec![&key, &latest_key] } else { vec![&key, &middle_key, &latest_key] };
        for pinned in &placed {
            place(&mut session, pinned);
        }
        let imported = Inventory::from_project(&project).unwrap();
        let symbol = &imported.entries().next().unwrap().item.key;
        let draft =
            crate::part_authoring::Record::new_part(Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision })
                .unwrap();
        session.save_import_item(project.id(), session.revision(), None, Kind::Part, serde_json::to_value(draft).unwrap()).unwrap();
        let overlay = session.snapshot().unwrap().library_updates(session.libraries()).unwrap().into_owned();
        // The overlay's exact lookup reaches the project's unnoted copy, not the registration.
        assert!(overlay.item(&latest_key).unwrap().change().is_none());
        assert!(!overlay.conflicting(&latest_key));

        let snapshot = session.snapshot().unwrap();
        let older: Vec<_> = snapshot
            .components()
            .filter(|component| component.definition.library == key.library && component.definition.revision() < 3)
            .map(|component| component.id())
            .collect();
        assert_eq!(older.len(), placed.len() - 1);
        let mut params = json!({"instances":older,"expected_revision":session.revision()});
        let result = session.execute(PREVIEW_ADOPTION, &params);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        if refused {
            let message = result.unwrap_err().to_string();
            assert!(message.contains("changes the reference prefix"), "{message}");
            assert!(message.contains("Publisher note r3 — Error fix: Correction 3"), "{message}");
            continue;
        }
        let preview = result.unwrap();
        assert_eq!(
            preview["publisher_notes"],
            json!([[{"revision":2,"reason":"error_fix","note":"Correction 2"},{"revision":3,"reason":"error_fix","note":"Correction 3"}]])
        );
        let rows = preview["changes"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row["history"], 0);
            assert!(row.get("change").is_none(), "{row}");
        }
        params["preview"] = preview["preview"].clone();
        let applied = session.execute(APPLY_ADOPTION, &params).unwrap();
        assert_eq!(applied["publisher_notes"], preview["publisher_notes"]);
        assert_eq!(applied["changes"], preview["changes"]);
    }
}

/// Project-scoped KiCad-imported revisions update only from the project's own saved copies.
/// A colliding external `kicad-*` source with `.pcrelease.json` notes must never inject its
/// publisher notes into an imported update's `publisher_notes` or refusal message.
#[test]
fn kicad_imported_updates_ignore_colliding_external_publisher_notes() {
    use crate::library::revision_change::{Change, Reason};
    let manifest = new_library("kicad-sym-local", "Imported from KiCad", "MIT OR Apache-2.0").unwrap();

    let mut adopt_r1_draft = Draft::new(DraftKind::Symbol).unwrap();
    adopt_r1_draft.id = "res-local".into();
    adopt_r1_draft.name = "Local R1".into();
    let adopt_r1 = prepare(Arc::new(adopt_r1_draft), &manifest, 0, None, false).unwrap();
    let mut adopt_r2_draft = adopt_r1.item().as_ref().clone();
    adopt_r2_draft.name = "Local R2".into();
    let adopt_r2 = prepare(Arc::new(adopt_r2_draft), &manifest, 1, Some(1), false).unwrap();
    let mut adopt_r3_draft = adopt_r2.item().as_ref().clone();
    adopt_r3_draft.name = "Local R3".into();
    let adopt_r3 = prepare(Arc::new(adopt_r3_draft), &manifest, 2, Some(2), false).unwrap();

    let mut refuse_r1_draft = Draft::new(DraftKind::Symbol).unwrap();
    refuse_r1_draft.id = "cap-local".into();
    refuse_r1_draft.name = "Local C1".into();
    let refuse_r1 = prepare(Arc::new(refuse_r1_draft), &manifest, 0, None, false).unwrap();
    let mut refuse_r2_draft = refuse_r1.item().as_ref().clone();
    refuse_r2_draft.reference_prefix = "ZZ".into();
    let refuse_r2 = prepare(Arc::new(refuse_r2_draft), &manifest, 1, Some(1), false).unwrap();

    let mut seed_docs = Documents::from([("library.json".into(), manifest.clone())]);
    seed_docs.extend(adopt_r1.documents().clone());
    seed_docs.extend(refuse_r1.documents().clone());

    let wrap_note = |docs: &Documents, reason: Reason, note: &str| {
        let (path, native) = docs.iter().next().unwrap();
        let release_path = format!("{}.pcrelease.json", path.strip_suffix(".json").unwrap());
        (release_path, Change { reason, note: note.into() }.encode_record(native).unwrap())
    };
    let mut colliding_docs = seed_docs.clone();
    for (docs, reason, note) in [
        (adopt_r2.documents(), Reason::ErrorFix, "External r2 note"),
        (adopt_r3.documents(), Reason::Specification, "External r3 note"),
        (refuse_r2.documents(), Reason::Customer, "External refused note"),
    ] {
        let (path, text) = wrap_note(docs, reason, note);
        colliding_docs.insert(path, text);
    }
    let colliding_source = NativeSource::load(&colliding_docs).unwrap();

    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"kicad-seed","documents":seed_docs})).unwrap();
    let adopt_r1_key = Key { library: "kicad-sym-local".into(), kind: Kind::Symbol, id: "res-local".into(), revision: 1 };
    let refuse_r1_key = Key { library: "kicad-sym-local".into(), kind: Kind::Symbol, id: "cap-local".into(), revision: 1 };
    place(&mut session, &adopt_r1_key);
    place(&mut session, &refuse_r1_key);
    session.execute(REMOVE, &json!({"source":"kicad-seed"})).unwrap();

    let project_id = session.project().unwrap().id();
    let adopt_r2_key = Key { revision: 2, ..adopt_r1_key.clone() };
    let adopt_r3_key = Key { revision: 3, ..adopt_r1_key.clone() };
    let refuse_r2_key = Key { revision: 2, ..refuse_r1_key.clone() };
    let canonical = |key: &Key| colliding_source.items.iter().find(|item| &item.key == key).unwrap().canonical().clone();
    assert_eq!(
        session.save_import_item(project_id, session.revision(), Some(&adopt_r1_key), Kind::Symbol, canonical(&adopt_r2_key)).unwrap(),
        adopt_r2_key
    );
    assert_eq!(
        session.save_import_item(project_id, session.revision(), Some(&adopt_r2_key), Kind::Symbol, canonical(&adopt_r3_key)).unwrap(),
        adopt_r3_key
    );
    assert_eq!(
        session.save_import_item(project_id, session.revision(), Some(&refuse_r1_key), Kind::Symbol, canonical(&refuse_r2_key)).unwrap(),
        refuse_r2_key
    );

    // Load a colliding external `kicad-*` source with matching content and `.pcrelease.json` notes.
    session.execute(LOAD, &json!({"source":"external-kicad","documents":colliding_docs})).unwrap();
    let overlay = session.snapshot().unwrap().library_updates(session.libraries()).unwrap().into_owned();
    assert!(!overlay.conflicting(&adopt_r2_key) && !overlay.conflicting(&adopt_r3_key) && !overlay.conflicting(&refuse_r2_key));
    assert!(overlay.publisher_change(&adopt_r2_key).is_some());
    assert!(overlay.publisher_change(&adopt_r3_key).is_some());
    assert!(overlay.publisher_change(&refuse_r2_key).is_some());

    let snapshot = session.snapshot().unwrap();
    let adopt_id = snapshot.components().find(|c| c.definition.id == "res-local").unwrap().id();
    let refuse_id = snapshot.components().find(|c| c.definition.id == "cap-local").unwrap().id();

    let mut params = json!({"instances":[adopt_id],"expected_revision":session.revision()});
    let preview = session.execute(PREVIEW_ADOPTION, &params).unwrap();
    assert_eq!(preview["changes"][0]["to"]["revision"], 3);
    assert!(preview["changes"][0].get("change").is_none(), "{preview}");
    assert_eq!(preview["publisher_notes"], json!([[]]), "{preview}");
    params["preview"] = preview["preview"].clone();
    let applied = session.execute(APPLY_ADOPTION, &params).unwrap();
    assert!(applied["changes"][0].get("change").is_none(), "{applied}");
    assert_eq!(applied["publisher_notes"], json!([[]]), "{applied}");

    let err = session.execute(PREVIEW_ADOPTION, &json!({"instances":[refuse_id],"expected_revision":session.revision()})).unwrap_err();
    let message = err.to_string();
    assert!(message.contains("changes the reference prefix"), "{message}");
    assert!(!message.contains("Publisher note"), "{message}");
    assert!(!message.contains("External refused note"), "{message}");
}

#[test]
fn opening_or_creating_a_project_clears_pending_adoption_preview() {
    let (mut session, _, key) = fixture(2);
    place(&mut session, &key);
    let id = session.project().unwrap().components().next().unwrap().id();
    let preview = session.execute(PREVIEW_ADOPTION, &json!({"instances":[id],"expected_revision":session.revision()})).unwrap();
    assert!(session.adoption_preview.is_some());

    // Direct open_snapshot without closing clears the pending review.
    let replacement = session.snapshot().unwrap();
    session.open_snapshot(replacement);
    assert!(session.adoption_preview.is_none());
    let err =
        session.execute(APPLY_ADOPTION, &json!({"instances":[id],"expected_revision":session.revision(),"preview":preview["preview"]})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)) && err.to_string().contains("no review is pending in this session"), "{err}");

    // Direct project.new without closing also clears the pending review.
    let preview = session.execute(PREVIEW_ADOPTION, &json!({"instances":[id],"expected_revision":session.revision()})).unwrap();
    assert!(session.adoption_preview.is_some());
    session.apply("project.new", &json!({})).unwrap();
    assert!(session.adoption_preview.is_none());
    let err =
        session.execute(APPLY_ADOPTION, &json!({"instances":[id],"expected_revision":session.revision(),"preview":preview["preview"]})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)) && err.to_string().contains("no review is pending in this session"), "{err}");
}

/// Refusing an adoption because adding Git provenance exceeds `MAX_DOCUMENT_BYTES` still
/// appends the proposed revision's publisher note and leaves the project unchanged.
#[test]
fn git_provenance_document_limit_refusal_keeps_publisher_note() {
    use crate::library::revision_change::{Change, Reason};
    use crate::persistence::MAX_DOCUMENT_BYTES;

    let (mut session, mut documents, key) = fixture(2);
    let native = documents.remove("symbols/later-r2.json").unwrap();
    let change = Change { reason: Reason::ErrorFix, note: "Correct the symbol title".into() };
    documents.insert("symbols/later-r2.pcrelease.json".into(), change.encode_record(&native).unwrap());

    // Place two instances of r1 from a Git-backed source so r1 has a GitPin.
    let mut r1_docs = documents.clone();
    r1_docs.remove("symbols/later-r2.pcrelease.json");
    install_git(&mut session, "demo", &r1_docs, "a");
    place(&mut session, &key);
    place(&mut session, &key);
    assert_git_revision(&session, "symbol", 1, "a");

    // Pad library/project-items.json with valid kicad-* symbol items and linked_sizes so it sits
    // just under MAX_DOCUMENT_BYTES; adding one more GitPin for r2 will cross the per-document limit.
    let mut encoded = encode_documents(session.snapshot().unwrap()).unwrap();
    let mut local: Value = serde_json::from_slice(&encoded["library/project-items.json"]).unwrap();

    let mut template: Value = serde_json::from_str(&native).unwrap();
    template["library"] = json!("kicad-pad");
    template["revision"] = json!(1);
    let points: Vec<[i64; 2]> = (0..64).map(|i| [i * 127_000, 1_270_000]).collect();
    let shape = json!({"type": "polyline", "points_nm": points});
    template["units"][0]["drawing"] = Value::Array(vec![shape; 256]);

    let sample_id = "pad-0000";
    let mut sample_body = template.clone();
    sample_body["id"] = json!(sample_id);
    let sample_item = json!({
        "key": {"library": "kicad-pad", "kind": "symbol", "id": sample_id, "revision": 1},
        "body": sample_body,
    });
    let item_len = serde_json::to_vec(&sample_item).unwrap().len() + 1;
    let base_len = serde_json::to_vec(&local).unwrap().len();
    let item_count = (MAX_DOCUMENT_BYTES - 1_024 - base_len) / item_len;
    {
        let items = local["items"].as_array_mut().unwrap();
        for idx in 0..item_count {
            let mut body = template.clone();
            let id = format!("pad-{idx:04}");
            body["id"] = json!(id);
            items.push(json!({
                "key": {"library": "kicad-pad", "kind": "symbol", "id": id, "revision": 1},
                "body": body,
            }));
        }
    }

    let current_len = serde_json::to_vec(&local).unwrap().len();
    // Adding `,"linked_sizes":{...}` costs 16 bytes of wrapper plus 69 bytes per `"<64hex>":1` entry.
    let linked_count = (MAX_DOCUMENT_BYTES - 136 - current_len) / 69;
    {
        let linked = local.as_object_mut().unwrap().entry("linked_sizes").or_insert_with(|| json!({})).as_object_mut().unwrap();
        for idx in 1..=linked_count {
            linked.insert(format!("{idx:064x}"), json!(1));
        }
    }
    let padded_bytes = serde_json::to_vec(&local).unwrap();
    assert!(padded_bytes.len() <= MAX_DOCUMENT_BYTES, "len={}", padded_bytes.len());
    assert!(MAX_DOCUMENT_BYTES - padded_bytes.len() <= 250, "headroom={}", MAX_DOCUMENT_BYTES - padded_bytes.len());
    encoded.insert("library/project-items.json".into(), padded_bytes);

    let mut session = Session::default();
    session.open_snapshot(decode_documents(&encoded).unwrap());
    install_git(&mut session, "demo", &documents, "b");

    let ids: Vec<_> = session
        .snapshot()
        .unwrap()
        .components()
        .filter(|component| component.definition.library == key.library)
        .map(|component| component.id())
        .collect();
    assert_eq!(ids.len(), 2);

    // Partial adoption keeps r1 pinned and adds a second GitPin for r2, crossing MAX_DOCUMENT_BYTES in pin_git.
    let state = AdoptionState::capture(&session);
    let partial = json!({"instances":[ids[0]],"expected_revision":session.revision()});
    let error = session.execute(PREVIEW_ADOPTION, &partial).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    let message = error.to_string();
    assert!(message.contains("Project library exceeds the native document limit."), "{message}");
    let attributed = format!("Symbol {}/{}: Publisher note r2 — Error fix: Correct the symbol title", key.library, key.id);
    assert_eq!(message.matches(&attributed).count(), 1, "{message}");
    state.assert_unchanged(&session);
}

/// A polarity-only swap on a polarized `pcbcraft-part/8` part is never treated as unchanged:
/// `same_part_cooperative` rejects it in both strict (`adoption = false`) and adoption
/// (`adoption = true`) modes, inventory flags a same-revision polarity swap as a conflict,
/// adoption refuses a polarity-only revision update, and stale preview refusal blocks applying
/// a preview whose source revision later swapped polarity.
#[test]
fn adoption_and_stale_preview_catch_capacitor_polarity_swap() {
    use crate::{
        library::{
            parts::PartDefinition,
            sources::{WorkMeter, part_digest, same_part_cooperative},
        },
        part_instances::PLACE_PART,
    };
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    let poll_same_part = |a: &PartDefinition, b: &PartDefinition, adoption: bool, cooperative: bool| -> bool {
        let meter = if cooperative { WorkMeter::default() } else { WorkMeter::unlimited() };
        let mut future = std::pin::pin!(same_part_cooperative(a, b, adoption, &meter));
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if cooperative {
                meter.set_budget(1);
            }
            if let Poll::Ready(same) = future.as_mut().poll(&mut cx) {
                return same;
            }
        }
    };

    // Changed content at an address a registration has already seen is quarantined as a conflict.
    // Start a new registration each time so these checks compare the parts themselves.
    let replace_source = |session: &mut Session, documents: &Documents| {
        session.execute(REMOVE, &json!({"source": "native-parts"})).unwrap();
        session.install_library_source("native-parts", Arc::new(NativeSource::load(documents).unwrap())).unwrap();
    };

    let base_documents: Documents = [
        ("library.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/library.json"))),
        ("symbols/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/symbols/resistor.json"))),
        (
            "footprints/resistor-0603.json",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/footprints/resistor-0603.json")),
        ),
        ("categories/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/categories/resistor.json"))),
        ("parts/resistor.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts/parts/resistor.json"))),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect();

    let mut part_r1: Value = serde_json::from_str(&base_documents["parts/resistor.json"]).unwrap();
    part_r1["format"] = json!("pcbcraft-part/8");
    part_r1["capacitor_polarity"] = json!({"kind": "terminals", "positive": "1", "negative": "2"});

    let mut part_r1_swapped = part_r1.clone();
    part_r1_swapped["capacitor_polarity"] = json!({"kind": "terminals", "positive": "2", "negative": "1"});

    let mut part_r2_swapped = part_r1_swapped.clone();
    part_r2_swapped["revision"] = json!(2);

    let mut part_r2_renamed = part_r1.clone();
    part_r2_renamed["revision"] = json!(2);
    part_r2_renamed["name"] = json!("Renamed polarized part");

    let mut part_r2_renamed_swapped = part_r2_renamed.clone();
    part_r2_renamed_swapped["capacitor_polarity"] = json!({"kind": "terminals", "positive": "2", "negative": "1"});

    // Direct check of same_part_cooperative in strict (adoption = false) and adoption (adoption = true)
    // modes under both unlimited and bounded cooperative work meters.
    let def_r1 = PartDefinition::read(&part_r1.to_string()).unwrap();
    let def_r1_clone = def_r1.clone();
    let def_r1_swapped = PartDefinition::read(&part_r1_swapped.to_string()).unwrap();
    let def_r2_swapped = PartDefinition::read(&part_r2_swapped.to_string()).unwrap();
    for adoption in [false, true] {
        for cooperative in [false, true] {
            assert!(poll_same_part(&def_r1, &def_r1_clone, adoption, cooperative));
            assert!(!poll_same_part(&def_r1, &def_r1_swapped, adoption, cooperative));
            assert!(!poll_same_part(&def_r1, &def_r2_swapped, adoption, cooperative));
        }
    }

    // Place a polarized r1 part instance in a fresh session.
    let mut docs_r1 = base_documents.clone();
    docs_r1.insert("parts/resistor.json".into(), part_r1.to_string());
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source": "native-parts", "documents": docs_r1})).unwrap();
    let r1_ref = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = part_digest(session.libraries().resolve_part(&r1_ref).unwrap());
    session
        .apply(
            PLACE_PART,
            &json!({
                "library": "parts-demo",
                "definition": "resistor",
                "definition_revision": 1,
                "definition_digest": digest,
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": session.revision()
            }),
        )
        .unwrap();
    let instance = session.snapshot().unwrap().components().next().unwrap().id();

    // 1. Strict/inventory mode (adoption = false): a same-revision polarity swap is a Conflict.
    let mut docs_r1_conflict = base_documents.clone();
    docs_r1_conflict.insert("parts/resistor.json".into(), part_r1_swapped.to_string());
    replace_source(&mut session, &docs_r1_conflict);
    let conflict_report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(conflict_report["outdated_instances"], json!([]));
    let part_row = conflict_report["instances"][0]["items"].as_array().unwrap().iter().find(|item| item["pinned"]["kind"] == "part").unwrap();
    assert_eq!(part_row["status"], "Conflict", "{part_row}");

    // 2. Adoption mode (adoption = true): a polarity-only revision update r1 -> r2 is refused
    // both synchronously and through cooperative preparation.
    let mut docs_r2_swapped = docs_r1.clone();
    docs_r2_swapped.insert("parts/resistor-r2.json".into(), part_r2_swapped.to_string());
    replace_source(&mut session, &docs_r2_swapped);
    let report = session.execute(AVAILABLE_REVISIONS, &json!({})).unwrap();
    assert_eq!(report["outdated_instances"], json!([instance]));

    let state = AdoptionState::capture(&session);
    let preview_params = json!({"instances": [instance], "expected_revision": session.revision()});
    let sync_err = session.execute(PREVIEW_ADOPTION, &preview_params).unwrap_err();
    assert!(sync_err.to_string().contains("changes part semantics or exact dependencies"), "{sync_err}");
    state.assert_unchanged(&session);

    let stepped_refusal = |session: &Session, command: &str, params: Value| {
        let mut job = session.prepare_library_adoption(command, params).unwrap().into_preparation();
        let cancel = AtomicBool::new(false);
        loop {
            match job.step(1, &cancel) {
                Poll::Pending => continue,
                Poll::Ready(Err(err)) => break err,
                Poll::Ready(Ok(_)) => panic!("expected {command} to refuse the polarity swap"),
            }
        }
    };
    let coop_err = stepped_refusal(&session, PREVIEW_ADOPTION, preview_params.clone());
    assert!(coop_err.to_string().contains("changes part semantics or exact dependencies"), "{coop_err}");
    state.assert_unchanged(&session);

    // 3. Stale preview refusal: preview a valid name-only r2, then reload r2 with swapped polarity.
    // Applying the earlier preview is refused as stale, and re-previewing refuses the polarity swap.
    let mut docs_r2_renamed = docs_r1.clone();
    docs_r2_renamed.insert("parts/resistor-r2.json".into(), part_r2_renamed.to_string());
    replace_source(&mut session, &docs_r2_renamed);
    let preview = session.execute(PREVIEW_ADOPTION, &preview_params).unwrap();
    assert_eq!(preview["changes"][0]["to"]["revision"], 2);

    let mut docs_r2_renamed_swapped = docs_r1;
    docs_r2_renamed_swapped.insert("parts/resistor-r2.json".into(), part_r2_renamed_swapped.to_string());
    replace_source(&mut session, &docs_r2_renamed_swapped);

    let before_apply = AdoptionState::capture(&session);
    assert_eq!(preview["revision"], session.revision());
    let apply_params = json!({"instances": [instance], "expected_revision": preview["revision"], "preview": preview["preview"]});
    let stale_err = session.execute(APPLY_ADOPTION, &apply_params).unwrap_err();
    assert!(stale_err.to_string().contains("library sources changed after review"), "{stale_err}");
    before_apply.assert_unchanged(&session);
    let stepped_err = stepped_refusal(&session, APPLY_ADOPTION, apply_params);
    assert!(stepped_err.to_string().contains("library sources changed after review"), "{stepped_err}");
    before_apply.assert_unchanged(&session);

    let repreview_err = session.execute(PREVIEW_ADOPTION, &preview_params).unwrap_err();
    assert!(repreview_err.to_string().contains("changes part semantics or exact dependencies"), "{repreview_err}");
    before_apply.assert_unchanged(&session);
}
