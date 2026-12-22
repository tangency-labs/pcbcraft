use super::*;
use crate::{
    APPLY_FOOTPRINT_REVISION, INITIALIZE_UPDATE_BASELINE,
    board::update::{Baseline, DISPLAY_FORMAT, QUANTITY_FORMAT},
    edits::{CommittedEdit, EditObserver},
    error_codes::ErrorCode,
    persistence::decode_documents,
};
use std::sync::Mutex;

#[derive(Debug, Default)]
struct EditLog(Mutex<Vec<CommittedEdit>>);

impl EditObserver for EditLog {
    fn opened(&self, _: Arc<Project>) {}

    fn committed(&self, edit: CommittedEdit) {
        self.0.lock().unwrap().push(edit);
    }
}

fn history(session: &Session) -> (u64, usize, usize) {
    (session.revision(), session.undo.len(), session.redo.len())
}

fn assert_history_unchanged(session: &Session, before: &Arc<Project>, before_history: (u64, usize, usize)) {
    assert!(Arc::ptr_eq(before, &session.snapshot().unwrap()));
    assert_eq!(history(session), before_history);
}

fn reviewed(session: &mut Session, target: &Value) -> Value {
    let report = session.execute(PREVIEW_FOOTPRINT_REVISION, target).unwrap();
    assert_eq!(report["delta"]["pad_numbers_changed"], true);
    assert!(report["delta"]["pads"].as_array().unwrap().iter().any(|pad| pad["number"] == "9" && pad["changes"] == json!(["added"])));
    let mut params = target.clone();
    params["acceptance"] = report["acceptance"].clone();
    params["expected_revision"] = report["revision"].clone();
    params
}

#[test]
fn git_adoption_replaces_footprint_and_owning_part_pins_before_offline_reopen() {
    use super::super::tests::{assert_git_revision, install_git};
    for owned in [false, true] {
        let initial = |session: &mut Session, docs: &Documents| {
            let mut first = docs.clone();
            first.retain(|_, text| serde_json::from_str::<Value>(text).unwrap()["revision"] != 2);
            install_git(session, "test", &first, "a");
        };
        let (mut session, docs, target) = build_package_fixture(|_| {}, |_| {}, owned, true, initial);
        assert_git_revision(&session, "footprint", 1, "a");
        install_git(&mut session, "test", &docs, "b");
        let mut params = reviewed(&mut session, &target);
        params["mapping"] = json!({"1":"1","2":["2","9"]});
        session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
        assert_git_revision(&session, "footprint", 2, "b");
        assert_git_revision(&session, "symbol", 1, "a");
        if owned {
            assert_git_revision(&session, "part", 2, "b");
        }
    }
}

/// Pad 9 must be explicitly resolved. Copper, placement pose and accepted topology stay in
/// place; one edit updates all package records and can be undone/redone or opened offline.
#[test]
fn footprint_revision_adding_pad_nine_requires_mapping_and_preserves_copper() {
    let (mut session, _, target) = package_fixture(|pad| pad.center.x_nm += 200_000, false, true);
    let front = layer(&session, Side::Front);
    edit(&mut session, ADD_TRACKS, json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":100_000,"y_nm":0},{"x_nm":200_000,"y_nm":0}]}));
    edit(&mut session, ADD_VIA, json!({"at":{"x_nm":650_000,"y_nm":0},"via_diameter_nm":120_000,"via_drill_nm":60_000}));
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let log = Arc::new(EditLog::default());
    session.observe_edits(Some(log.clone()));
    let mut params = reviewed(&mut session, &target);
    let before = session.snapshot().unwrap();
    let before_history = history(&session);
    let bytes = encode_documents(before.clone()).unwrap();
    let revision = session.revision();
    let catalog = session.libraries().generation();
    for bad in [None, Some(json!({"1":"1","2":"2"})), Some(json!({"1":["1","9"],"2":["2","9"]})), Some(json!({"1":"1","2":["2","99"]}))] {
        if let Some(bad) = bad {
            params["mapping"] = bad;
        }
        assert_eq!(session.execute(APPLY_FOOTPRINT_REVISION, &params).unwrap_err().code(), ErrorCode::InvalidParams);
        assert_history_unchanged(&session, &before, before_history);
    }
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    let mut both = params.clone();
    both["unconnected_pads"] = json!(["9"]);
    let error = session.execute(APPLY_FOOTPRINT_REVISION, &both).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.to_string().contains("cannot be both mapped and unconnected"), "{error}");
    assert_history_unchanged(&session, &before, before_history);
    let mut bad = params.clone();
    bad["acceptance"] = json!("0".repeat(64));
    assert_eq!(session.apply(APPLY_FOOTPRINT_REVISION, &bad).unwrap_err().code(), ErrorCode::InvalidParams);
    assert_history_unchanged(&session, &before, before_history);
    assert!(log.0.lock().unwrap().is_empty());
    session.execute(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    {
        let log = log.0.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].command, APPLY_FOOTPRINT_REVISION);
        assert_eq!(log[0].params, params);
        assert_eq!(log[0].revision, revision + 1);
    }
    session.observe_edits(None);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(session.libraries().generation(), catalog);
    let adopted = session.snapshot().unwrap();
    let old = &before.board.footprints()[0];
    let placed = &adopted.board.footprints()[0];
    assert_eq!(placed.definition_revision, 2);
    assert_eq!((placed.id, placed.x_nm, placed.y_nm, placed.rotation, placed.bottom), (old.id, old.x_nm, old.y_nm, old.rotation, old.bottom));
    assert_eq!(adopted.board.tracks, before.board.tracks);
    assert_eq!(adopted.board.vias, before.board.vias);
    assert!(placed.mapping.as_ref().unwrap()["2"].contains("9"));
    assert_eq!(adopted.board.assignments[&old.component].definition_revision, 2);
    let accepted = adopted.board.baseline.as_ref().unwrap();
    let original = before.board.baseline.as_ref().unwrap();
    assert_eq!(accepted.format, crate::board::update::NET_ORIGIN_FORMAT);
    let singleton = crate::board::update::TerminalKey { component: old.component, terminal: "2".into() };
    let net = accepted.nets.iter().find(|net| net.terminals.as_slice() == std::slice::from_ref(&singleton)).unwrap();
    assert_eq!(net.origin, Some(crate::board::update::NetOrigin::PadOnly));
    assert!(net.names.is_empty());
    assert_eq!(accepted.nets.iter().filter(|row| *row != net).collect::<Vec<_>>(), original.nets.iter().collect::<Vec<_>>());
    assert_eq!(accepted.source, original.source);
    let ratsnest = adopted.boards().next().unwrap().ratsnest().unwrap();
    let board = ratsnest.board.board;
    let footprint = format!("footprint-{}", placed.id);
    let two = crate::board::Pad::parse(&footprint, "2").unwrap().on_board(board);
    let nine = crate::board::Pad::parse(&footprint, "9").unwrap().on_board(board);
    assert!(ratsnest.lines.iter().any(|line| line.from.pad == two && line.to.pad == nine || line.from.pad == nine && line.to.pad == two));
    assert_eq!(accepted.components[&old.component].package.as_ref().unwrap().revision, 2);
    let adopted_bytes = encode_documents(adopted).unwrap();
    let mut offline = Session::default();
    offline.open_snapshot(decode_documents(&adopted_bytes).unwrap());
    assert_eq!(encode_documents(offline.snapshot().unwrap()).unwrap(), adopted_bytes);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), adopted_bytes);
}

/// Clearing both pad purposes and applying a reviewed package are separate edits.
/// The via mark and routed copper survive each native round trip and history transition.
#[test]
fn footprint_revision_refuses_marked_pad_without_editing() {
    let (mut session, _, target) = package_fixture(|pad| pad.center.x_nm += 200_000, false, true);
    let front = layer(&session, Side::Front);
    edit(&mut session, ADD_TRACKS, json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":100_000,"y_nm":0},{"x_nm":200_000,"y_nm":0}]}));
    edit(&mut session, ADD_VIA, json!({"at":{"x_nm":650_000,"y_nm":0},"via_diameter_nm":120_000,"via_drill_nm":60_000}));
    let project = session.snapshot().unwrap();
    let placement = project.board.footprints()[0].id;
    let pad = json!({"kind":"pad","footprint":format!("footprint-{placement}"),"pad":"1"});
    let via = json!({"kind":"via","via":project.board.vias[0].id});
    let set_mark = |session: &mut Session, address: &Value, purpose: &str, sides: Value| {
        edit(session, crate::SET_TEST_POINT, json!({"board":target["board"],"target":address,"purpose":purpose,"sides":sides}));
    };
    set_mark(&mut session, &via, "fabrication", json!("bottom"));
    set_mark(&mut session, &pad, "assembly", json!("top"));
    set_mark(&mut session, &pad, "fabrication", json!("top"));
    let routed = session.snapshot().unwrap();
    let via_mark = json!({"target":via,"flags":{"fabrication":"bottom"}});
    let both = json!([{"target":pad,"flags":{"assembly":"top","fabrication":"top"}}, via_mark]);
    let partial = json!([{"target":pad,"flags":{"fabrication":"top"}}, via_mark]);
    let via_only = json!([via_mark]);
    let save_and_reopen = |session: &Session, revision: u32, marks: &Value| {
        let bytes = encode_documents(session.snapshot().unwrap()).unwrap();
        let path = crate::persistence::test_board_path(&bytes);
        let text = std::str::from_utf8(&bytes[&path]).unwrap();
        let fields =
            ["tracks", "vias", "test_points", "assignments", "footprints"].map(|key| text.find(format!("\n  \"{key}\": [").as_str()).unwrap());
        assert!(fields.windows(2).all(|pair| pair[0] < pair[1]));
        let board: Value = serde_json::from_str(text).unwrap();
        assert_eq!(&board["test_points"], marks);
        let reopened = decode_documents(&bytes).unwrap();
        assert_eq!(reopened.board.tracks, routed.board.tracks);
        assert_eq!(reopened.board.vias, routed.board.vias);
        let footprint = &reopened.board.footprints()[0];
        assert_eq!(footprint.id, placement);
        assert_eq!(footprint.definition_revision, revision);
        assert_eq!(reopened.board.assignments[&footprint.component].definition_revision, revision);
        assert_eq!(encode_documents(reopened).unwrap(), bytes);
        bytes
    };
    let apply_params = |session: &mut Session| {
        let mut params = reviewed(session, &target);
        params["mapping"] = json!({"1":"1","2":["2","9"]});
        params
    };
    let assert_refused = |session: &mut Session| {
        let params = apply_params(session);
        assert_apply_refused_without_edit(session, &params, "Clear this footprint's pad test-point marks before applying a different revision.");
    };
    let marked_bytes = save_and_reopen(&session, 1, &both);
    assert_refused(&mut session);
    set_mark(&mut session, &pad, "assembly", Value::Null);
    let partial_bytes = save_and_reopen(&session, 1, &partial);
    assert_refused(&mut session);
    set_mark(&mut session, &pad, "fabrication", Value::Null);
    let cleared_bytes = save_and_reopen(&session, 1, &via_only);
    let params = apply_params(&mut session);
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    let adopted_bytes = save_and_reopen(&session, 2, &via_only);

    for (command, revision, marks, bytes) in [
        ("edit.undo", 1, &via_only, &cleared_bytes),
        ("edit.undo", 1, &partial, &partial_bytes),
        ("edit.undo", 1, &both, &marked_bytes),
        ("edit.redo", 1, &partial, &partial_bytes),
        ("edit.redo", 1, &via_only, &cleared_bytes),
        ("edit.redo", 2, &via_only, &adopted_bytes),
    ] {
        session.apply(command, &Value::Null).unwrap();
        assert_eq!(&save_and_reopen(&session, revision, marks), bytes);
    }
}

/// Link two board-eligible parts on terminal 1, leaving terminal 2 free for pad-only nets.
fn connect_another_part(session: &mut Session) -> (String, String) {
    let project = session.snapshot().unwrap();
    let symbol = project.all_symbols().next().unwrap();
    let first = symbol.id();
    edit(
        session,
        PLACE_SYMBOL,
        json!({"library":symbol.definition.library,"definition":symbol.definition.id,"definition_revision":1,
        "definition_digest":symbol_digest(&symbol.definition).unwrap(),"x_nm":0,"y_nm":10_160_000}),
    );
    let second = session.project().unwrap().all_symbols().last().unwrap().id();
    let second_part = session.project().unwrap().components().last().unwrap().id();
    let package = project.package_assignments().values().next().unwrap();
    // Baseline initialization requires packages for all eligible parts, even unplaced ones.
    edit(
        session,
        ASSIGN_FOOTPRINT,
        json!({"component":second_part,"library":package.library,"definition":package.definition,
        "definition_revision":package.definition_revision,"mapping":{"1":"1","2":"2"}}),
    );
    edit(session, crate::CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    (first, second)
}

/// Load revision 3 with the original two pads and prepare a fresh review of pad 9's removal.
fn review_extra_land_removal(session: &mut Session, mut documents: Documents, target: Value) -> Value {
    let (path, mut next) = documents
        .iter()
        .find_map(|(path, text)| {
            let doc: Value = serde_json::from_str(text).ok()?;
            (doc["revision"] == 1 && doc["pads"].is_array()).then(|| (path.clone(), doc))
        })
        .unwrap();
    next["revision"] = json!(3);
    documents.insert(path.replace(".json", "-r3.json"), next.to_string());
    session.execute(REMOVE, &json!({"source":"test"})).unwrap();
    load(session, &documents);
    let report = session.execute(PREVIEW_FOOTPRINT_REVISION, &target).unwrap();
    assert!(report["delta"]["pads"].as_array().unwrap().iter().any(|pad| pad["number"] == "9" && pad["changes"] == json!(["removed"])));
    let mut params = target;
    params["acceptance"] = report["acceptance"].clone();
    params["expected_revision"] = report["revision"].clone();
    params["mapping"] = json!({"1":"1","2":"2"});
    params
}

/// Removing the last extra land retires only the physical singleton and retains the accepted source.
#[test]
fn footprint_revision_removing_extra_land_retires_singleton_without_recapturing() {
    let (mut session, documents, target) = package_fixture(|_| {}, false, true);
    let (first, second) = connect_another_part(&mut session);
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let original = session.snapshot().unwrap();
    assert_eq!(original.board.baseline.as_ref().unwrap().nets.len(), 1);
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    let added = session.snapshot().unwrap();
    assert_eq!(added.boards().next().unwrap().ratsnest().unwrap().lines.len(), 1);
    // This pending logical connection must not enter the accepted baseline while applying a package.
    edit(&mut session, crate::CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"2"},"to":{"symbol":second,"terminal":"2"}}));
    let params = review_extra_land_removal(&mut session, documents, target);
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    let after = session.snapshot().unwrap();
    let baseline = after.board.baseline.as_ref().unwrap();
    let before = original.board.baseline.as_ref().unwrap();
    assert_eq!(baseline.source, before.source);
    assert_eq!(baseline.format, before.format);
    assert_eq!(baseline.nets, before.nets);
    assert!(after.boards().next().unwrap().ratsnest().unwrap().lines.is_empty());
    let bytes = encode_documents(after).unwrap();
    assert_eq!(encode_documents(decode_documents(&bytes).unwrap()).unwrap(), bytes);
}

/// Reopen saved project bytes in a fresh session with the same library source, as a new host does.
fn reopened(project: Arc<Project>, documents: &Documents) -> Session {
    let mut session = Session::default();
    session.open_snapshot(decode_documents(&encode_documents(project).unwrap()).unwrap());
    load(&mut session, documents);
    session
}

/// A review digest belongs to the accepted board state it previewed. Two saved versions with the
/// same board, placement and candidate reopen with matching session counters; the review of one
/// cannot apply to the other, whose accepted nets differ, and a fresh preview is required.
#[test]
fn footprint_revision_review_does_not_apply_to_another_accepted_board_state() {
    let (mut session, documents, target) = package_fixture(|_| {}, false, true);
    connect_another_part(&mut session);
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let connected = session.snapshot().unwrap();
    let mut unconnected = connected.clone();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut unconnected).board);
    let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
    baseline.nets.clear();
    baseline.validate().unwrap();
    let mut earlier = reopened(unconnected, &documents);
    let mut current = reopened(connected, &documents);
    assert_eq!(earlier.revision(), current.revision());
    assert_eq!(earlier.libraries().generation(), current.libraries().generation());
    let memberships = |session: &Session| {
        let project = session.snapshot().unwrap();
        project.board.baseline.as_ref().unwrap().nets.iter().map(|net| net.terminals.clone()).collect::<Vec<_>>()
    };
    assert!(memberships(&earlier).is_empty());
    assert_eq!(memberships(&current).len(), 1);
    assert_eq!(memberships(&current)[0].len(), 2);
    let mut stale = reviewed(&mut earlier, &target);
    stale["mapping"] = json!({"1":"1","2":["2","9"]});
    let placement = current.snapshot().unwrap().board.footprints()[0].clone();
    assert_apply_refused_without_edit(&mut current, &stale, "Footprint preview is stale or does not match this target; preview again.");
    assert_eq!(current.snapshot().unwrap().board.footprints()[0], placement);
    let mut fresh = reviewed(&mut current, &target);
    assert_ne!(fresh["acceptance"], stale["acceptance"]);
    fresh["mapping"] = stale["mapping"].clone();
    let revision = current.revision();
    current.apply(APPLY_FOOTPRINT_REVISION, &fresh).unwrap();
    assert_eq!(current.revision(), revision + 1);
}

/// Reopen a valid fixture using the current persistence code, without adding a format reader.
fn reopen_with_baseline(session: &mut Session, update: impl FnOnce(&mut Baseline)) {
    let mut project = session.snapshot().unwrap();
    let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
    let baseline = Arc::make_mut(board.baseline.as_mut().unwrap());
    update(baseline);
    baseline.validate().unwrap();
    let documents = encode_documents(project).unwrap();
    session.open_snapshot(decode_documents(&documents).unwrap());
}

/// Check the specific refusal, not just an unrelated validation error or a rejected preview.
fn assert_apply_refused_without_edit(session: &mut Session, params: &Value, message: &str) {
    let before = session.snapshot().unwrap();
    let before_history = history(session);
    let before_inspect = session.inspect();
    let error = session.apply(APPLY_FOOTPRINT_REVISION, params).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert_eq!(error.to_string(), message);
    assert_history_unchanged(session, &before, before_history);
    let after_inspect = session.inspect();
    assert_eq!(after_inspect["can_undo"], before_inspect["can_undo"]);
    assert_eq!(after_inspect["can_redo"], before_inspect["can_redo"]);
}

/// Adding a pad-only net must not synthesize display metadata for an existing accepted net.
#[test]
fn footprint_revision_refuses_to_infer_missing_accepted_net_display() {
    let (mut session, _, target) = package_fixture(|_| {}, false, true);
    connect_another_part(&mut session);
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    reopen_with_baseline(&mut session, |baseline| {
        assert_eq!(baseline.nets.len(), 1);
        let net = &mut baseline.nets[0];
        assert_eq!(net.terminals.len(), 2);
        assert!(net.display_name.take().is_some());
        baseline.format = QUANTITY_FORMAT.into();
    });
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    assert_apply_refused_without_edit(
        &mut session,
        &params,
        "Cannot add an accepted connection without explicit net display names and singleton origins.",
    );
}

/// Removing the final extra pad must not retire an accepted singleton of unknown origin.
#[test]
fn footprint_revision_refuses_to_remove_singleton_of_unknown_origin() {
    let (mut session, documents, target) = package_fixture(|_| {}, false, true);
    edit(&mut session, INITIALIZE_UPDATE_BASELINE, json!({}));
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    reopen_with_baseline(&mut session, |baseline| {
        assert_eq!(baseline.nets.len(), 1);
        let net = &mut baseline.nets[0];
        assert_eq!(net.terminals.len(), 1);
        assert_eq!(net.terminals[0].terminal, "2");
        assert!(net.names.is_empty());
        assert_eq!(net.origin.take(), Some(crate::board::update::NetOrigin::PadOnly));
        baseline.format = DISPLAY_FORMAT.into();
    });
    let params = review_extra_land_removal(&mut session, documents, target);
    assert_apply_refused_without_edit(&mut session, &params, "Cannot remove an accepted connection without explicit net origin.");
}

/// A populated board is not traversed by admission or publication. Encoding yields in record
/// batches, consumes one result, and cannot commit after a library reload or another edit.
#[test]
fn large_board_footprint_revision_job_batches_encoding_and_rechecks_authority() {
    let (mut session, documents, target) = package_fixture(|_| {}, false, true);
    let front = layer(&session, Side::Front);
    const TRACKS: usize = 8192;
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).tracks = (1..=TRACKS)
        .map(|i| {
            let y_nm = 10_000_000 + 110_000 * i as i64;
            Track {
                id: uuid::Uuid::from_u128(i as u128),
                locked: false,
                layer: front,
                width_nm: 100_000,
                start: crate::schematic::Point { x_nm: 0, y_nm },
                end: crate::schematic::Point { x_nm: 500_000, y_nm },
            }
        })
        .collect();
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    let snapshot = session.snapshot().unwrap();
    let before_history = history(&session);
    let mut abandoned = session.prepare_footprint_revision(&params).unwrap();
    assert!(!abandoned.step(0));
    assert!(!abandoned.step(32), "candidate preparation must yield before encoding");
    assert!(abandoned.take_result().unwrap().is_none());
    drop(abandoned);
    assert_history_unchanged(&session, &snapshot, before_history);
    let prepare = |session: &Session, params: &Value| {
        let mut job = session.prepare_footprint_revision(params).unwrap();
        let steps = (1..=512).find(|_| job.step(32)).expect("8192 tracks and one package must fit 512 worker batches of 32 records");
        assert!(steps > TRACKS / 32, "no worker batch may write more than 32 track records");
        let edit = job.take_result().unwrap().unwrap();
        assert!(job.take_result().unwrap().is_none());
        edit
    };
    let edit = prepare(&session, &params);
    session.execute(REMOVE, &json!({"source":"test"})).unwrap();
    load(&mut session, &documents);
    assert!(session.commit_footprint_revision(edit).unwrap_err().to_string().contains("catalog"));
    assert_history_unchanged(&session, &snapshot, before_history);
    params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    let obsolete = prepare(&session, &params);
    session.apply("project.rename", &json!({"name":"Large board after review"})).unwrap();
    let current = session.snapshot().unwrap();
    let current_history = history(&session);
    assert_eq!(session.commit_footprint_revision(obsolete).unwrap_err().code(), ErrorCode::StaleRevision);
    assert_history_unchanged(&session, &current, current_history);
    params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    let edit = prepare(&session, &params);
    session.commit_footprint_revision(edit).unwrap();
    assert_eq!(session.project().unwrap().boards().next().unwrap().tracks().len(), TRACKS);
}

/// The native host's deferred path honors session scope: a read-only session can neither prepare
/// nor publish a reviewed revision, and refuses with the same error as `execute`.
#[test]
fn read_only_session_cannot_prepare_or_commit_footprint_revision() {
    let (mut session, documents, target) = package_fixture(|_| {}, false, true);
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    let mut read_only = Session::with_scope(SessionScope::ReadOnly);
    read_only.open_snapshot(session.snapshot().unwrap());
    read_only.install_library_source("test", Arc::new(NativeSource::load(&documents).unwrap())).unwrap();
    let mut read_only_params = params.clone();
    read_only_params["expected_revision"] = json!(read_only.revision());
    let before = read_only.snapshot().unwrap();
    let before_history = history(&read_only);
    let expected = read_only.execute(APPLY_FOOTPRINT_REVISION, &read_only_params).unwrap_err();
    assert_eq!(expected.code(), ErrorCode::OutOfScope);
    let refused = read_only.prepare_footprint_revision(&read_only_params).err().expect("read-only preparation must be refused");
    assert_eq!(refused.code(), expected.code());
    assert!(matches!(refused, crate::CommandError::OutOfScope { command: APPLY_FOOTPRINT_REVISION }), "{refused}");
    assert_history_unchanged(&read_only, &before, before_history);
    let mut job = session.prepare_footprint_revision(&params).unwrap();
    while !job.step(256) {}
    let edit = job.take_result().unwrap().unwrap();
    let refused = read_only.commit_footprint_revision(edit).unwrap_err();
    assert!(matches!(refused, crate::CommandError::OutOfScope { command: APPLY_FOOTPRINT_REVISION }), "{refused}");
    assert_history_unchanged(&read_only, &before, before_history);
}

/// A review is invalidated by both document edits and source refresh; a pad-filtered
/// preview cannot grant review of the whole footprint.
#[test]
fn footprint_revision_refuses_stale_revision_and_catalog_review() {
    let (mut session, documents, target) = package_fixture(|_| {}, false, true);
    let mut filtered = target.clone();
    filtered["pad"] = json!("9");
    assert!(session.execute(PREVIEW_FOOTPRINT_REVISION, &filtered).unwrap()["acceptance"].is_null());
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":"2"});
    params["unconnected_pads"] = json!(["9"]);
    session.apply("project.rename", &json!({"name":"Updated after review"})).unwrap();
    let before = session.snapshot().unwrap();
    let before_history = history(&session);
    let before_inspect = session.inspect();
    assert_eq!(session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap_err().code(), ErrorCode::StaleRevision);
    assert_history_unchanged(&session, &before, before_history);
    assert_eq!(session.inspect()["can_undo"], before_inspect["can_undo"]);
    assert_eq!(session.inspect()["can_redo"], before_inspect["can_redo"]);
    params["acceptance"] = reviewed(&mut session, &target)["acceptance"].clone();
    params["expected_revision"] = json!(session.revision());
    session.execute(REMOVE, &json!({"source":"test"})).unwrap();
    load(&mut session, &documents);
    assert_eq!(session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap_err().code(), ErrorCode::InvalidParams);
    assert_history_unchanged(&session, &before, before_history);
    assert_eq!(session.inspect()["can_undo"], before_inspect["can_undo"]);
    assert_eq!(session.inspect()["can_redo"], before_inspect["can_redo"]);
    params["acceptance"] = reviewed(&mut session, &target)["acceptance"].clone();
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    assert_eq!(session.project().unwrap().board.footprints()[0].unconnected_pads, ["9".to_owned()]);
}

/// A renumbered pad requires an explicit replacement identity; the old spelling cannot persist.
#[test]
fn footprint_revision_removes_the_old_pad_mapping_only_with_explicit_resolution() {
    let (mut session, _, target) = fixture(|pad| pad.number = "02".into(), false);
    let report = session.execute(PREVIEW_FOOTPRINT_REVISION, &target).unwrap();
    let mut params = target;
    params["acceptance"] = report["acceptance"].clone();
    params["expected_revision"] = report["revision"].clone();
    params["mapping"] = report["current_mapping"].clone();
    let before = session.snapshot().unwrap();
    let before_history = history(&session);
    assert_eq!(session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap_err().code(), ErrorCode::InvalidParams);
    assert_history_unchanged(&session, &before, before_history);
    params["mapping"] = json!({"1":"1","2":"02"});
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    let placement = &session.project().unwrap().board.footprints()[0];
    assert_eq!(placement.mapping.as_ref().unwrap()["2"].first(), Some("02"));
}

/// A native package is an immutable dependency: consent does not override its declared map.
#[test]
fn footprint_revision_of_native_part_requires_its_declared_map() {
    let (mut session, _, target) = package_fixture(|_| {}, true, true);
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":["1","9"],"2":"2"});
    let before = session.snapshot().unwrap();
    let before_history = history(&session);
    assert!(session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap_err().to_string().contains("declared map"));
    assert_history_unchanged(&session, &before, before_history);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    let after = session.snapshot().unwrap();
    let selection = after.components.values().next().unwrap().part.as_ref().unwrap();
    assert_eq!(selection.resolved.definition.revision, 2);
    assert_eq!(selection.package.as_deref(), Some("same-package"));
    let bytes = encode_documents(after).unwrap();
    assert_eq!(encode_documents(decode_documents(&bytes).unwrap()).unwrap(), bytes);
}

/// A locked placement refuses revision apply without touching project state or history.
#[test]
fn footprint_revision_refuses_locked_placement() {
    let (mut session, _, target) = package_fixture(|_| {}, false, true);
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).footprints_mut()[0].locked = true;
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    assert_apply_refused_without_edit(&mut session, &params, "Unlock the footprint before applying a revision.");
}

/// Divergent placement and assignment terminal maps refuse revision apply without editing.
#[test]
fn footprint_revision_refuses_mismatched_placement_and_assignment_maps() {
    let (mut session, _, target) = package_fixture(|_| {}, false, true);
    let component = session.snapshot().unwrap().board.footprints()[0].component;
    Arc::make_mut(&mut Arc::make_mut(session.project.as_mut().unwrap()).board).assignments.get_mut(&component).unwrap().mapping =
        crate::board::parse_mapping(&json!({"1":"2","2":"1"})).unwrap();
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    assert_apply_refused_without_edit(&mut session, &params, "Placed footprint and package assignment have different terminal maps.");
}

/// A native part revision that also changes unrelated packages requires a broader review.
#[test]
fn footprint_revision_of_native_part_refuses_unrelated_package_changes() {
    let (mut session, mut documents, target) = package_fixture(|_| {}, true, true);
    let mut part: Value = serde_json::from_str(&documents["parts/part-r2.json"]).unwrap();
    let other = part["packages"]["same-package"].clone();
    part["packages"]["other-package"] = other;
    documents.insert("parts/part-r2.json".into(), part.to_string());
    session.execute(REMOVE, &json!({"source":"test"})).unwrap();
    load(&mut session, &documents);
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    assert_apply_refused_without_edit(
        &mut session,
        &params,
        "This native part revision needs a broader review of its dependencies or manufacturer selection.",
    );
}

/// A native part revision that adds or changes terminal supply ratings requires a broader review.
#[test]
fn footprint_revision_of_native_part_refuses_terminal_rating_changes() {
    let manifest = new_library("preview-test", "Preview test", "MIT OR Apache-2.0").unwrap();
    let mut symbol_draft = Draft::new(DraftKind::Symbol).unwrap();
    let Some(Primitive::Pin { electrical_type, .. }) = symbol_draft.objects.get_mut(&1) else { panic!("expected authored pin 1") };
    *electrical_type = crate::schematic::ElectricalType::PowerIn;
    let symbol = prepare(Arc::new(symbol_draft), &manifest, 0, None, false).unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
    let mut second_draft = first.item().as_ref().clone();
    let Primitive::Pad { pad } = second_draft.objects.get_mut(&2).unwrap() else { panic!("expected authored pad 2") };
    pad.center.x_nm += 100_000;
    let second = prepare(Arc::new(second_draft), &manifest, 1, Some(1), false).unwrap();
    let mut documents = symbol.documents().clone();
    documents.extend(first.documents().clone());
    documents.extend(second.documents().clone());
    documents.insert("library.json".into(), manifest);
    let symbol = symbol.item().symbol().unwrap();
    let footprint = first.item().footprint().unwrap();
    let mut part = PartDefinition::read(
        &json!({
            "format": "pcbcraft-part/1",
            "library": "preview-test",
            "id": "rated-part",
            "revision": 1,
            "name": "Rated part",
            "license": "MIT OR Apache-2.0",
            "source": {"kind": "original", "reference": "Preview test", "locator": "synthetic"},
            "symbol": {"library": symbol.library, "id": symbol.id, "revision": 1},
            "packages": {
                "same-package": {
                    "name": "Original package",
                    "footprint": {"library": footprint.library, "id": footprint.id, "revision": 1},
                    "mapping": {"1": ["1"], "2": ["2"]}
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    documents.insert("parts/part-r1.json".into(), part.encode().unwrap());
    part.revision = 2;
    part.packages.get_mut("same-package").unwrap().footprint.revision = 2;
    part.set_supply_range("1", "3.0 V", "5.5 V").unwrap();
    documents.insert("parts/part-r2.json".into(), part.encode().unwrap());

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    edit(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));
    load(&mut session, &documents);
    let original = Reference { library: part.library, id: part.id, revision: 1 };
    let digest = part_digest(session.libraries().resolve_part(&original).unwrap());
    edit(
        &mut session,
        PLACE_PART,
        json!({
            "library": original.library,
            "definition": original.id,
            "definition_revision": 1,
            "definition_digest": digest,
            "package": "same-package",
            "x_nm": 0,
            "y_nm": 0
        }),
    );
    let instance = session.project().unwrap().components().next().unwrap().id();
    let board = session.project().unwrap().board_target().unwrap().board;
    edit(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component": instance, "x_nm": 0, "y_nm": 0}));
    let target = json!({"board": board, "part_instance": instance});
    let report = session.execute(PREVIEW_FOOTPRINT_REVISION, &target).unwrap();
    let mut params = target;
    params["acceptance"] = report["acceptance"].clone();
    params["expected_revision"] = report["revision"].clone();
    params["mapping"] = json!({"1": "1", "2": "2"});
    assert_apply_refused_without_edit(
        &mut session,
        &params,
        "This native part revision needs a broader review of its dependencies or manufacturer selection.",
    );
}

/// Check the structured relation refusal: its reason, its message for a command that cannot be
/// previewed for consent, and exactly the one disclosed row of the named relation.
fn assert_relation_refusal(error: &crate::CommandError, reason: &str, relation: &Value) {
    use super::super::adoption::{REMAP_REQUIRED, WOULD_LOSE};
    assert_eq!(error.code(), ErrorCode::Unavailable, "{error}");
    let details = error.details();
    assert_eq!(details["reason"], reason, "{error}");
    let rows = details["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    match reason {
        "would_lose" => {
            assert_eq!(error.to_string(), WOULD_LOSE);
            assert_eq!(&rows[0]["id"], relation);
        }
        _ => {
            assert_eq!(error.to_string(), REMAP_REQUIRED);
            assert_eq!(&rows[0]["relation"], relation);
        }
    }
}

/// Relate the board datum to one offered feature of a placed footprint.
fn relate_to_board_origin(session: &mut Session, index: usize, tag: &str, pad: Option<&str>) -> Value {
    use crate::board::relations::tests::{add, origin, pick};
    let reference = pick(session, index, tag, pad);
    add(session, "aligned", origin(), reference)
}

/// A footprint revision changes the definition every relation pick on that placement pins.
/// An offered correspondence (the origin) needs a remap and a changed land (pad 2) is lost;
/// the reviewed acceptance authorizes neither. Both `execute` and the deferred job refuse
/// before encoding, with a structured disclosure, and leave bytes, revision, history and edit
/// notifications unchanged. Deleting the relation, as the refusal says, lets the revision apply.
#[test]
fn footprint_revision_refuses_relation_remap_or_loss_without_editing() {
    let remap: fn(&mut RectPad) = |pad| pad.center.x_nm += 200_000;
    let reshape: fn(&mut RectPad) = |pad| pad.width_nm += 100_000;
    for (edit_pad, tag, pad, reason) in [(remap, "fp.origin", None, "remap_required"), (reshape, "pad.center", Some("2"), "would_lose")] {
        let (mut session, _, target) = package_fixture(edit_pad, false, true);
        let id = session.project().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
        // Keep the aligned span nonzero: the board datum is at board zero.
        edit(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":id,"rotation":0,"x_nm":5_000_000,"y_nm":3_000_000}));
        let relation = relate_to_board_origin(&mut session, 0, tag, pad);
        let mut params = reviewed(&mut session, &target);
        params["mapping"] = json!({"1":"1","2":["2","9"]});
        let log = Arc::new(EditLog::default());
        session.observe_edits(Some(log.clone()));
        let before = session.snapshot().unwrap();
        let before_history = history(&session);
        let bytes = encode_documents(before.clone()).unwrap();

        let error = session.execute(APPLY_FOOTPRINT_REVISION, &params).unwrap_err();
        assert_relation_refusal(&error, reason, &relation);
        assert_history_unchanged(&session, &before, before_history);

        let mut job = session.prepare_footprint_revision(&params).unwrap();
        assert!(job.step(32), "the relation refusal must precede the batched encoder");
        let error = job.take_result().err().expect("the deferred job must refuse the relation change");
        assert_relation_refusal(&error, reason, &relation);
        assert_history_unchanged(&session, &before, before_history);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
        assert!(log.0.lock().unwrap().is_empty());
        session.observe_edits(None);

        edit(&mut session, crate::board::relations::commands::DELETE, json!({"ids":[relation]}));
        let mut params = reviewed(&mut session, &target);
        params["mapping"] = json!({"1":"1","2":["2","9"]});
        session.execute(APPLY_FOOTPRINT_REVISION, &params).unwrap();
        let adopted = session.snapshot().unwrap();
        assert_eq!(adopted.board.footprints()[0].definition_revision, 2);
        assert!(adopted.board.relations.is_none());
    }
}

/// Place a second, unrelated instance of the original package beside the reviewed one.
fn place_unrelated_footprint(session: &mut Session) {
    let project = session.snapshot().unwrap();
    let symbol = project.all_symbols().next().unwrap();
    edit(
        session,
        PLACE_SYMBOL,
        json!({"library":symbol.definition.library,"definition":symbol.definition.id,"definition_revision":1,
        "definition_digest":symbol_digest(&symbol.definition).unwrap(),"x_nm":0,"y_nm":10_160_000}),
    );
    let part = session.project().unwrap().components().last().unwrap().id();
    let package = project.package_assignments().values().next().unwrap();
    edit(
        session,
        ASSIGN_FOOTPRINT,
        json!({"component":part,"library":package.library,"definition":package.definition,
        "definition_revision":package.definition_revision,"mapping":{"1":"1","2":"2"}}),
    );
    edit(session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":8_000_000,"y_nm":0}));
}

/// Positive control: a relation on another placement still resolves on its unchanged pinned
/// definition, so the revision publishes once, keeps that relation as it was, and undoes in one step.
#[test]
fn footprint_revision_beside_unrelated_relation_publishes_once() {
    let (mut session, _, target) = package_fixture(|_| {}, false, true);
    place_unrelated_footprint(&mut session);
    relate_to_board_origin(&mut session, 1, "fp.origin", None);
    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    let log = Arc::new(EditLog::default());
    session.observe_edits(Some(log.clone()));
    let before = session.snapshot().unwrap();
    let (revision, undo, _) = history(&session);
    let bytes = encode_documents(before.clone()).unwrap();
    session.execute(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    assert_eq!(log.0.lock().unwrap().len(), 1);
    session.observe_edits(None);
    let (adopted_revision, adopted_undo, adopted_redo) = history(&session);
    assert!(adopted_revision > revision);
    assert_eq!((adopted_undo, adopted_redo), (undo + 1, 0));
    let adopted = session.snapshot().unwrap();
    assert_eq!(adopted.board.footprints()[0].definition_revision, 2);
    assert_eq!(adopted.board.footprints()[1].definition_revision, 1);
    assert!(adopted.board.relations.is_some());
    assert_eq!(adopted.board.relations, before.board.relations);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
}

/// Board replacement guards reject mismatched keys, conflicting pinned content and invalid footprints.
#[test]
fn replace_reviewed_footprint_refuses_key_content_and_bounds_errors() {
    let (session, _, _) = package_fixture(|_| {}, false, true);
    let board = session.snapshot().unwrap().board.as_ref().clone();
    let placement = &board.footprints()[0];
    let assignment = board.assignments[&placement.component].clone();
    let pinned = board.definitions[&assignment.key()].clone();

    let mut wrong_key = assignment.clone();
    wrong_key.definition_revision += 1;
    let mut attempt = board.clone();
    assert_eq!(
        attempt.replace_reviewed_footprint(wrong_key, pinned.clone()).unwrap_err(),
        "Footprint definition differs from its reviewed assignment."
    );
    assert_eq!(attempt, board);

    let mut conflicting = pinned.as_ref().clone();
    conflicting.name.push_str(" conflict");
    let mut attempt = board.clone();
    assert_eq!(
        attempt.replace_reviewed_footprint(assignment.clone(), Arc::new(conflicting)).unwrap_err(),
        "Footprint content conflicts with the project's pinned revision."
    );
    assert_eq!(attempt, board);

    let mut rev2 = pinned.as_ref().clone();
    rev2.revision += 1;
    let mut oversized_map = assignment;
    oversized_map.definition_revision = rev2.revision;
    oversized_map.mapping = (0..=crate::library::MAX_TERMINALS).map(|terminal| (terminal.to_string(), "1".into())).collect();
    let mut attempt = board.clone();
    assert_eq!(attempt.replace_reviewed_footprint(oversized_map, Arc::new(rev2)).unwrap_err(), "Replacement footprint is outside supported bounds.");
    assert_eq!(attempt, board);
}

/// A native revision whose package now pins a 3D model embeds that model's bytes when Embed is
/// the project default, in the same edit, from the catalog the job captured.
#[test]
fn footprint_revision_of_native_part_embeds_a_newly_pinned_model() {
    use crate::library::{parts::ModelRecord, sources::NativeSource};
    use sha2::{Digest, Sha256};
    const BODY: &[u8] = b"ISO-10303-21;\n/* body */\nEND-ISO-10303-21;\n";
    let (mut session, mut documents, target) = package_fixture(|_| {}, true, true);
    let sha256 = format!("{:x}", Sha256::digest(BODY));
    let record: ModelRecord = serde_json::from_value(json!({"format":"pcbcraft-model/1","library":"preview-test","id":"body","revision":1,
        "name":"body","license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
        "redistribution":"allowed","geometry":{"kind":"step","sha256":sha256,"size_bytes":BODY.len()}}))
    .unwrap();
    documents.insert("models/body.json".into(), record.encode().unwrap());
    let mut part: Value = serde_json::from_str(&documents["parts/part-r2.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["same-package"]["model"] = json!({"kind":"library","definition":{"library":"preview-test","id":"body","revision":1}});
    documents.insert("parts/part-r2.json".into(), part.to_string());
    session.execute(REMOVE, &json!({"source":"test"})).unwrap();
    let source = NativeSource::load(&documents).unwrap().with_model_reader(|_: &ModelRecord| Ok(BODY.to_vec()));
    session.install_library_source("test", Arc::new(source)).unwrap();
    session.apply("project.set_model_storage", &json!({"expected_revision":session.revision(),"default":"embed"})).unwrap();

    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    let after = session.snapshot().unwrap();
    assert_eq!(after.components.values().next().unwrap().part.as_ref().unwrap().resolved.definition.revision, 2);
    assert_eq!(after.asset_payload(&format!("assets/{sha256}.step")), Some(BODY), "the newly pinned model was not embedded");
    assert_eq!(session.inspect()["project"]["model_storage"], json!({"default":"embed"}));
}

/// A footprint revision that pins a model it cannot embed keeps Embed, and its warning gives the
/// reason the embedding refused, not a guess from the record.
#[test]
fn footprint_revision_reports_why_a_newly_pinned_model_was_not_embedded() {
    use crate::library::{parts::ModelRecord, sources::NativeSource};
    use sha2::{Digest, Sha256};
    const BODY: &[u8] = b"ISO-10303-21;\n/* body */\nEND-ISO-10303-21;\n";
    let (mut session, mut documents, target) = package_fixture(|_| {}, true, true);
    let record: ModelRecord = serde_json::from_value(json!({"format":"pcbcraft-model/1","library":"preview-test","id":"body","revision":1,
        "name":"body","license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
        "redistribution":"allowed","geometry":{"kind":"step","sha256":format!("{:x}", Sha256::digest(BODY)),"size_bytes":BODY.len()}}))
    .unwrap();
    documents.insert("models/body.json".into(), record.encode().unwrap());
    let mut part: Value = serde_json::from_str(&documents["parts/part-r2.json"]).unwrap();
    part["format"] = json!(crate::library::parts::BOUND_PART_FORMAT);
    part["packages"]["same-package"]["model"] = json!({"kind":"library","definition":{"library":"preview-test","id":"body","revision":1}});
    documents.insert("parts/part-r2.json".into(), part.to_string());
    session.execute(REMOVE, &json!({"source":"test"})).unwrap();
    let source = NativeSource::load(&documents).unwrap().with_model_reader(|_: &ModelRecord| Err("the library folder is offline".into()));
    session.install_library_source("test", Arc::new(source)).unwrap();
    session.apply("project.set_model_storage", &json!({"expected_revision":session.revision(),"default":"embed"})).unwrap();

    let mut params = reviewed(&mut session, &target);
    params["mapping"] = json!({"1":"1","2":["2","9"]});
    session.apply(APPLY_FOOTPRINT_REVISION, &params).unwrap();
    assert_eq!(session.inspect()["project"]["model_storage"], json!({"default":"embed"}));
    let notices = session.model_notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    let reason = notices[0]["reason"].as_str().unwrap();
    assert!(reason.starts_with("bytes are unavailable: ") && reason.contains("the library folder is offline"), "{reason}");
}

/// Two placed parts share footprint revision 1. One batch applies both reviewed revisions as a
/// single edit that one Undo reverts; a batch with any refused update, or a repeated part
/// instance, changes nothing and names the update. The deferred job path applies a batch too.
#[test]
fn footprint_revision_batch_applies_all_or_nothing_in_one_undo_step() {
    use crate::APPLY_FOOTPRINT_REVISIONS;
    let (mut session, _, target) = package_fixture(|pad| pad.center.x_nm += 200_000, false, false);
    connect_another_part(&mut session);
    let second = session.project().unwrap().components().last().unwrap().id();
    edit(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":second,"x_nm":5_000_000,"y_nm":0}));
    let parts = [target["part_instance"].as_str().unwrap().to_owned(), second];
    let batch = |session: &mut Session| {
        let updates: Vec<Value> = parts
            .iter()
            .map(|part| {
                let report = session.execute(PREVIEW_FOOTPRINT_REVISION, &json!({"board":target["board"],"part_instance":part})).unwrap();
                json!({"part_instance":part,"acceptance":report["acceptance"],"mapping":{"1":"1","2":"2"}})
            })
            .collect();
        json!({"board":target["board"],"expected_revision":session.revision(),"updates":updates})
    };
    let revisions =
        |session: &Session| -> Vec<u32> { session.snapshot().unwrap().board.footprints().iter().map(|f| f.definition_revision).collect() };
    assert_eq!(revisions(&session), [1, 1]);
    let params = batch(&mut session);
    let before = session.snapshot().unwrap();
    let before_history = history(&session);
    let bytes = encode_documents(before.clone()).unwrap();

    let mut refused = params.clone();
    refused["updates"][1]["acceptance"] = json!("0".repeat(64));
    let error = session.execute(APPLY_FOOTPRINT_REVISIONS, &refused).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    assert!(error.to_string().starts_with(&format!("Update 2 ({}): Footprint preview is stale", parts[1])), "{error}");
    assert_history_unchanged(&session, &before, before_history);

    let mut repeated = params.clone();
    repeated["updates"][1] = params["updates"][0].clone();
    let error = session.execute(APPLY_FOOTPRINT_REVISIONS, &repeated).unwrap_err();
    assert!(error.to_string().starts_with(&format!("Update 2 ({}): this part instance is already listed", parts[0])), "{error}");
    assert_history_unchanged(&session, &before, before_history);
    let mut empty = params.clone();
    empty["updates"] = json!([]);
    assert_eq!(session.execute(APPLY_FOOTPRINT_REVISIONS, &empty).unwrap_err().code(), ErrorCode::InvalidParams);
    assert_history_unchanged(&session, &before, before_history);

    session.execute(APPLY_FOOTPRINT_REVISIONS, &params).unwrap();
    assert_eq!(revisions(&session), [2, 2]);
    assert_eq!(session.undo.len(), before_history.1 + 1, "the batch is one undo step");
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(revisions(&session), [1, 1]);

    // The native host's deferred path: prepare on a job, then commit one edit.
    let params = batch(&mut session);
    let mut job = session.prepare_footprint_revisions(APPLY_FOOTPRINT_REVISIONS, &params).unwrap();
    while !job.step(256) {}
    session.commit_footprint_revision(job.take_result().unwrap().unwrap()).unwrap();
    assert_eq!(revisions(&session), [2, 2]);
    assert!(crate::is_footprint_revision(APPLY_FOOTPRINT_REVISIONS) && crate::is_footprint_revision(APPLY_FOOTPRINT_REVISION));
    assert!(session.prepare_footprint_revisions(ADD_TRACKS, &params).is_err());
}

/// Preparation yields between updates: with a budget of one update a step, a three-update batch
/// stops after each update, and dropping the job part-way leaves the session, its revision and
/// its Undo history unchanged. A whole run still applies the batch (review of #1824).
#[test]
fn footprint_revision_batch_preparation_yields_and_cancels_without_changes() {
    use crate::APPLY_FOOTPRINT_REVISIONS;
    let (mut session, _, target) = package_fixture(|pad| pad.center.x_nm += 200_000, false, false);
    let mut parts = vec![target["part_instance"].as_str().unwrap().to_owned()];
    for x in [5_000_000, 10_000_000] {
        connect_another_part(&mut session);
        let part = session.project().unwrap().components().last().unwrap().id();
        edit(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":x,"y_nm":0}));
        parts.push(part);
    }
    let updates: Vec<Value> = parts
        .iter()
        .map(|part| {
            let report = session.execute(PREVIEW_FOOTPRINT_REVISION, &json!({"board":target["board"],"part_instance":part})).unwrap();
            json!({"part_instance":part,"acceptance":report["acceptance"],"mapping":{"1":"1","2":"2"}})
        })
        .collect();
    let params = json!({"board":target["board"],"expected_revision":session.revision(),"updates":updates});
    let before = session.snapshot().unwrap();
    let before_history = history(&session);
    let revision = session.revision();

    let mut job = session.prepare_footprint_revisions(APPLY_FOOTPRINT_REVISIONS, &params).unwrap();
    assert_eq!((job.progress().completed, job.progress().total), (0, 1));
    assert!(!job.step(1));
    let progress = job.progress();
    assert_eq!((progress.stage, progress.completed, progress.total), ("Applying reviewed footprint revisions", 1, 4));
    assert!(!job.step(1));
    assert_eq!(job.progress().completed, 2, "one update a step, so two of three are applied");
    drop(job);
    assert_eq!(session.revision(), revision);
    assert_history_unchanged(&session, &before, before_history);

    let mut job = session.prepare_footprint_revisions(APPLY_FOOTPRINT_REVISIONS, &params).unwrap();
    while !job.step(1) {}
    session.commit_footprint_revision(job.take_result().unwrap().unwrap()).unwrap();
    assert!(session.snapshot().unwrap().board.footprints().iter().all(|f| f.definition_revision == 2));
}

/// A malformed second update is refused before any work with its number and part instance, and
/// without the `updates` parameter prefix; a malformed list keeps the prefix (review of #1824).
#[test]
fn footprint_revision_batch_names_an_invalid_second_update() {
    use crate::APPLY_FOOTPRINT_REVISIONS;
    let (mut session, _, target) = package_fixture(|pad| pad.center.x_nm += 200_000, false, false);
    let first = target["part_instance"].as_str().unwrap().to_owned();
    let before = session.snapshot().unwrap();
    let before_history = history(&session);
    let acceptance = "0".repeat(64);
    for (second, expected) in [
        (json!({"part_instance":"part-instance-9","acceptance":acceptance,"mapping":"1:1"}), "Update 2 (part-instance-9): `mapping` "),
        (json!({"part_instance":"part-instance-9","acceptance":"not-a-digest","mapping":{"1":"1"}}), "Update 2 (part-instance-9): `acceptance` "),
        (
            json!({"part_instance":"part-instance-9","acceptance":acceptance,"mapping":{"1":"1"},"extra":1}),
            "Update 2 (part-instance-9): an update takes ",
        ),
        (json!({"acceptance":acceptance,"mapping":{"1":"1"}}), "Update 2 (): an update needs a part_instance"),
    ] {
        let updates = json!([{"part_instance":first,"acceptance":acceptance,"mapping":{"1":"1","2":"2"}}, second]);
        let params = json!({"board":target["board"],"expected_revision":session.revision(),"updates":updates});
        let error = session.execute(APPLY_FOOTPRINT_REVISIONS, &params).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams);
        assert!(error.to_string().starts_with(expected), "{error}");
        assert!(!error.to_string().contains("`updates`"), "{error}");
        assert_history_unchanged(&session, &before, before_history);
    }
    let params = json!({"board":target["board"],"expected_revision":session.revision(),"updates":[]});
    let error = session.execute(APPLY_FOOTPRINT_REVISIONS, &params).unwrap_err().to_string();
    assert!(error.starts_with("`updates` must list 1 to 1024"), "{error}");
}

/// A batch whose relation check refuses at finalization still names the update: the relation
/// is bound to the second update's footprint, so the refusal reads `Update 2 (part): ...` with
/// its reason, rows and code kept, from `execute` and from the deferred job alike. A one-update
/// batch names update 1, and nothing is applied (review of #1824).
#[test]
fn footprint_revision_batch_names_the_update_a_relation_refusal_is_about() {
    use super::super::adoption::{REMAP_REQUIRED, WOULD_LOSE};
    use crate::APPLY_FOOTPRINT_REVISIONS;
    let remap: fn(&mut RectPad) = |pad| pad.center.x_nm += 200_000;
    let reshape: fn(&mut RectPad) = |pad| pad.width_nm += 100_000;
    for (edit_pad, tag, pad, reason, message) in
        [(remap, "fp.origin", None, "remap_required", REMAP_REQUIRED), (reshape, "pad.center", Some("2"), "would_lose", WOULD_LOSE)]
    {
        let (mut session, _, target) = package_fixture(edit_pad, false, true);
        let id = session.project().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
        edit(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":id,"rotation":0,"x_nm":5_000_000,"y_nm":3_000_000}));
        connect_another_part(&mut session);
        let other = session.project().unwrap().components().last().unwrap().id();
        edit(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":other,"x_nm":20_000_000,"y_nm":0}));
        let relation = relate_to_board_origin(&mut session, 0, tag, pad);
        let part = target["part_instance"].as_str().unwrap().to_owned();
        let update = |session: &mut Session, part: &str| {
            let report = session.execute(PREVIEW_FOOTPRINT_REVISION, &json!({"board":target["board"],"part_instance":part})).unwrap();
            json!({"part_instance":part,"acceptance":report["acceptance"],"mapping":{"1":"1","2":["2","9"]}})
        };
        let both = vec![update(&mut session, &other), update(&mut session, &part)];
        let before = session.snapshot().unwrap();
        let before_history = history(&session);
        for (updates, number) in [(both, 2), (vec![update(&mut session, &part)], 1)] {
            let params = json!({"board":target["board"],"expected_revision":session.revision(),"updates":updates});
            let expected = format!("Update {number} ({part}): {message}");
            let executed = session.execute(APPLY_FOOTPRINT_REVISIONS, &params).unwrap_err();
            let mut job = session.prepare_footprint_revisions(APPLY_FOOTPRINT_REVISIONS, &params).unwrap();
            while !job.step(1) {}
            let deferred = job.take_result().err().expect("the deferred job must refuse the relation change");
            for error in [executed, deferred] {
                assert_eq!(error.to_string(), expected);
                assert_eq!(error.code(), ErrorCode::Unavailable, "{error}");
                let details = error.details();
                assert_eq!(details["reason"], reason, "{error}");
                let rows = details["rows"].as_array().unwrap();
                assert_eq!(rows.len(), 1, "{error}");
                let row = if reason == "would_lose" { &rows[0]["id"] } else { &rows[0]["relation"] };
                assert_eq!(row, &relation, "{error}");
            }
            assert_history_unchanged(&session, &before, before_history);
        }
    }
}

/// A batch mapping 129 pads to one terminal gets the single command's 128-pad reason, named as
/// its update, rather than the generic terminal map syntax error. An oversized
/// `unconnected_pads` list gets the single command's limit the same way (review of #1824).
#[test]
fn footprint_revision_batch_explains_the_pad_limits_like_the_single_update() {
    use crate::{APPLY_FOOTPRINT_REVISIONS, board::MAX_COMMAND_PADS_PER_TERMINAL, board::definition::MAX_PADS};
    let (mut session, _, target) = package_fixture(|pad| pad.center.x_nm += 200_000, false, false);
    let part = target["part_instance"].as_str().unwrap().to_owned();
    let pads = |count: usize| (1..=count).map(|n| n.to_string()).collect::<Vec<_>>();
    let acceptance = "0".repeat(64);
    let too_many = MAX_COMMAND_PADS_PER_TERMINAL + 1;
    let before = session.snapshot().unwrap();
    let before_history = history(&session);
    for (field, value) in [("mapping", json!({"1": pads(too_many), "2": "2"})), ("unconnected_pads", json!(pads(MAX_PADS + 1)))] {
        let mut single = json!({"board":target["board"],"part_instance":part,"acceptance":acceptance,"mapping":{"1":"1","2":"2"},
            "expected_revision":session.revision()});
        single[field] = value.clone();
        let reason = session.execute(APPLY_FOOTPRINT_REVISION, &single).unwrap_err().to_string();
        assert!(reason.starts_with(&format!("`{field}` ")) && reason.contains("at most"), "{reason}");
        let mut update = json!({"part_instance":part,"acceptance":acceptance,"mapping":{"1":"1","2":"2"}});
        update[field] = value;
        let params = json!({"board":target["board"],"expected_revision":session.revision(),"updates":[update]});
        let error = session.execute(APPLY_FOOTPRINT_REVISIONS, &params).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams);
        assert_eq!(error.to_string(), format!("Update 1 ({part}): {reason}"));
        assert_history_unchanged(&session, &before, before_history);
    }
}

/// Place another part of the reviewed package, its symbol at schematic height `row` so its pins
/// touch no other symbol's, and its footprint at (`x_nm`, `y_nm`) turned by `rotation`. Returns
/// its part instance and symbol; its pins are left unconnected.
fn place_another(session: &mut Session, row: i64, x_nm: i64, y_nm: i64, rotation: i64) -> (String, String) {
    let project = session.snapshot().unwrap();
    let symbol = project.all_symbols().next().unwrap();
    edit(
        session,
        PLACE_SYMBOL,
        json!({"library":symbol.definition.library,"definition":symbol.definition.id,"definition_revision":1,
        "definition_digest":symbol_digest(&symbol.definition).unwrap(),"x_nm":0,"y_nm":row}),
    );
    let placed = session.project().unwrap().all_symbols().last().unwrap().id();
    let part = session.project().unwrap().components().last().unwrap().id();
    let package = project.package_assignments().values().next().unwrap();
    edit(
        session,
        ASSIGN_FOOTPRINT,
        json!({"component":part,"library":package.library,"definition":package.definition,
        "definition_revision":package.definition_revision,"mapping":{"1":"1","2":"2"}}),
    );
    edit(session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":part,"x_nm":0,"y_nm":0}));
    let id = session.project().unwrap().boards().next().unwrap().footprint_ids().last().unwrap();
    edit(session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":id,"rotation":rotation,"x_nm":x_nm,"y_nm":y_nm}));
    (part, placed)
}

/// The `affected_short` refusal names only the shorted nets, so a batch names the updates whose
/// replaced footprints carry them. Two placements face pad 2 to pad 2 with a gap that one widened
/// pad doesn't close: each update applies alone, and the batch of both is refused as the two
/// updates together. When one widened pad reaches an unchanged neighbour, the batch names just
/// that update. Reason, rows and code are kept and nothing is applied (review of #1824).
#[test]
fn footprint_revision_batch_names_the_updates_an_affected_short_comes_from() {
    use crate::APPLY_FOOTPRINT_REVISIONS;
    const GROW: i64 = 400_000;
    for (gap, together) in [(GROW * 3 / 4, true), (GROW / 4, false)] {
        let (mut session, _, target) = package_fixture(|pad| pad.width_nm += GROW, false, false);
        let first = target["part_instance"].as_str().unwrap().to_owned();
        let project = session.snapshot().unwrap();
        let placed = &project.board.footprints()[0];
        let definition = &project.board.definitions[&placed.key().unwrap()];
        let pad = |number: &str| definition.pads.iter().find(|pad| pad.number == number).unwrap().clone();
        let (one, two) = (pad("1"), pad("2"));
        assert_eq!((one.center.y_nm, two.center.y_nm, two.rotation), (0, 0, 0), "the test lays the pads out along x");
        let id = session.project().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
        edit(&mut session, SET_FOOTPRINT_TRANSFORM, json!({"footprint":id,"rotation":0,"x_nm":0,"y_nm":0}));
        // Turned half a turn, the facing part's pad 2 is `gap` from the first part's pad 2.
        let side = (two.center.x_nm - one.center.x_nm).signum();
        let facing_x = 2 * two.center.x_nm + side * (two.width_nm + gap);
        let (facing, facing_symbol) = place_another(&mut session, 10_160_000, facing_x, 0, 180);
        let (far, _) = place_another(&mut session, 20_320_000, 0, 30_000_000, 0);
        // The two pad 2 nets each join a pin of a part no update touches; the far part has none.
        // That part's pad 2 is wired to the facing pad 2 and a relation names it, since a short is
        // refused on an island holding a land of a relation-named body.
        let facing_pad = facing_x - two.center.x_nm;
        let (_, other_symbol) = place_another(&mut session, 30_480_000, facing_pad - two.center.x_nm, 5_000_000, 0);
        let front = layer(&session, Side::Front);
        edit(
            &mut session,
            ADD_TRACKS,
            json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":facing_pad,"y_nm":0},{"x_nm":facing_pad,"y_nm":5_000_000}]}),
        );
        relate_to_board_origin(&mut session, 3, "fp.origin", None);
        let first_symbol = session.project().unwrap().all_symbols().next().unwrap().id();
        for (symbol, terminal) in [(&first_symbol, "1"), (&facing_symbol, "2")] {
            let pin = |symbol: &str, terminal: &str| json!({"symbol":symbol,"terminal":terminal});
            edit(&mut session, crate::CONNECT_PINS, json!({"from":pin(symbol, "2"),"to":pin(&other_symbol, terminal)}));
        }
        let update = |session: &mut Session, part: &str| {
            let report = session.execute(PREVIEW_FOOTPRINT_REVISION, &json!({"board":target["board"],"part_instance":part})).unwrap();
            json!({"part_instance":part,"acceptance":report["acceptance"],"mapping":{"1":"1","2":"2"}})
        };
        let (updates, expected) = if together {
            (vec![update(&mut session, &first), update(&mut session, &facing)], format!("Update 1 ({first}) and Update 2 ({facing}) together: "))
        } else {
            (vec![update(&mut session, &far), update(&mut session, &first)], format!("Update 2 ({first}): "))
        };
        let params = json!({"board":target["board"],"expected_revision":session.revision(),"updates":updates});
        let before = session.snapshot().unwrap();
        let before_history = history(&session);
        let executed = session.execute(APPLY_FOOTPRINT_REVISIONS, &params).unwrap_err();
        let mut job = session.prepare_footprint_revisions(APPLY_FOOTPRINT_REVISIONS, &params).unwrap();
        while !job.step(1) {}
        let deferred = job.take_result().err().expect("the deferred job must refuse the short");
        for error in [executed, deferred] {
            assert_eq!(error.code(), ErrorCode::Unavailable, "{error}");
            assert_eq!(error.details()["reason"], "affected_short", "{error}");
            assert_eq!(error.details()["rows"]["nets"].as_array().map(Vec::len), Some(2), "{error}");
            let message = error.to_string();
            assert!(message.starts_with(&format!("{expected}This edit would short ")), "{message}");
        }
        assert_history_unchanged(&session, &before, before_history);
        if together {
            // Each widened pad alone leaves a gap, so each update applies by itself.
            for part in [&first, &facing] {
                let single = json!({"board":target["board"],"expected_revision":session.revision(),"updates":[update(&mut session, part)]});
                session.execute(APPLY_FOOTPRINT_REVISIONS, &single).unwrap();
                session.apply("edit.undo", &Value::Null).unwrap();
            }
        }
    }
}
