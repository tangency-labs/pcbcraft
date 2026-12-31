use super::*;

/// Author independent nets through ordinary commands, not hand-edited native files.
fn pair_fixture(board: bool) -> (Session, [Uuid; 3]) {
    let (mut session, pins) = circuit(6, board);
    for pair in pins.as_chunks::<2>().0 {
        connect(&mut session, &pair[0], &pair[1]);
    }
    let ids = [0, 2, 4].map(|index| promote(&mut session, &pins[index]));
    (session, ids)
}

/// Capture the exact serialized project including its current envelope.
fn bytes(session: &Session) -> std::collections::BTreeMap<String, Vec<u8>> {
    encode_documents(session.snapshot().unwrap()).unwrap()
}

/// Creating, editing and removing a pair changes just its relationship; each action can be
/// undone independently, on both the schematic-owned and board-owned registry encodings.
#[test]
fn pair_commands_round_trip_and_one_step_undo() {
    for board in [false, true] {
        let (mut session, [p, n, spare]) = pair_fixture(board);
        let original = session.snapshot().unwrap();
        let initial = bytes(&session);
        let id = new_pair_id().unwrap();
        let name = "λ".repeat(MAX_PAIR_NAME_CHARS);
        let original_revision = session.revision();
        let mut create = json!({"pair":id,"name":name,"positive":p,"negative":n,"expected_revision":original_revision,"dry_run":true});
        let preview = session.execute(CREATE_PAIR, &create).unwrap();
        assert_eq!(preview["pair_change"], json!({"changed":true,"before":null,"after":{"id":id,"name":name,"positive":p,"negative":n}}));
        assert_eq!(session.apply(CREATE_PAIR, &create).unwrap(), original_revision);
        assert!(Arc::ptr_eq(&original, &session.snapshot().unwrap()));
        create["dry_run"] = json!(false);
        session.apply(CREATE_PAIR, &create).unwrap();
        let created = bytes(&session);
        assert_ne!(created, initial);
        round_trip(&session);
        apply(&mut session, "edit.undo", json!({}));
        assert_eq!(bytes(&session), initial);
        apply(&mut session, "edit.redo", json!({}));
        assert_eq!(bytes(&session), created);
        let update = json!({"pair":id,"name":"Retitled","positive":spare,"negative":p});
        apply(&mut session, UPDATE_PAIR, update.clone());
        let updated = bytes(&session);
        let snapshot = session.snapshot().unwrap();
        let revision = session.revision();
        assert_eq!(snapshot.differential_pairs()[0].id, id);
        assert_eq!((snapshot.differential_pairs()[0].positive, snapshot.differential_pairs()[0].negative), (spare, p));
        assert!(Arc::ptr_eq(&snapshot.net_registry.records, &original.net_registry.records));
        assert!(
            session
                .undo
                .iter()
                .filter_map(|entry| entry.project())
                .all(|earlier| earlier.differential_pairs().is_empty() || Arc::ptr_eq(&earlier.net_registry.records, &original.net_registry.records))
        );
        assert!(Arc::ptr_eq(&snapshot.sheets, &original.sheets));
        assert!(Arc::ptr_eq(&snapshot.board, &original.board));
        apply(&mut session, UPDATE_PAIR, update);
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
        apply(&mut session, "edit.undo", json!({}));
        assert_eq!(bytes(&session), created);
        apply(&mut session, "edit.redo", json!({}));
        assert_eq!(bytes(&session), updated);
        assert!(Arc::ptr_eq(&session.project().unwrap().net_registry.records, &original.net_registry.records));
        apply(&mut session, REMOVE_PAIR, json!({"pair":id}));
        assert_eq!(bytes(&session), initial);
        apply(&mut session, "edit.undo", json!({}));
        assert_eq!(bytes(&session), updated);
        apply(&mut session, "edit.redo", json!({}));
        assert_eq!(bytes(&session), initial);
    }
}

/// A checked net or class voltage edit keeps pair previews and commits available immediately,
/// without a save/reopen or full record/graph validation on either path.
#[test]
fn pair_edits_remain_available_after_authored_voltage_changes() {
    for class_target in [false, true] {
        let (mut session, [p, n, _]) = pair_fixture(false);
        let target = if class_target {
            apply(&mut session, crate::net_classes::CREATE, json!({"name":"Power","rules":{}}));
            let project = session.project().unwrap();
            json!({"kind":"net_class","project":project.id(),"class":project.net_classes().definitions[0].id})
        } else {
            let project = session.project().unwrap();
            let address = NetAddress { project: project.id(), scope: project.net_scope(), net: p };
            json!({"kind":"net","address":address})
        };
        let validations = || super::super::validation::RECORD_VALIDATIONS.with(std::cell::Cell::get);
        let before = validations();
        let revision = session.revision();
        apply(
            &mut session,
            super::super::intent::SET,
            json!({"version":1,"target":target,"intent":{"working_voltage":{"magnitude":{"value":"5","unit":"V"},"basis":"dc","reference":{"kind":"earth"}}}}),
        );
        assert_eq!(session.revision(), revision + 1);
        let voltage_revision = session.revision();
        let pair = new_pair_id().unwrap();
        let mut request = json!({"pair":pair,"name":"Differential","positive":p,"negative":n,"expected_revision":voltage_revision,"dry_run":true});
        let preview = session.execute(CREATE_PAIR, &request).unwrap();
        assert_eq!(preview["pair_change"]["changed"], json!(true));
        assert_eq!(session.revision(), voltage_revision);
        request["dry_run"] = json!(false);
        session.apply(CREATE_PAIR, &request).unwrap();
        assert_eq!(session.project().unwrap().differential_pairs()[0].id, pair);
        assert_eq!(validations(), before);
    }
}

/// Stale revisions, reused/nil IDs, duplicate/foreign members, and invalid names are atomic
/// refusals. The same errors are reported for previews without consuming redo or changing bytes.
#[test]
fn pair_commands_reject_invalid_inputs_without_history_changes() {
    let (mut session, [p, n, spare]) = pair_fixture(false);
    let id = new_pair_id().unwrap();
    let other = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":id,"name":"Pair","positive":p,"negative":n}));
    apply(&mut session, UPDATE_PAIR, json!({"pair":id,"name":"Other name","positive":p,"negative":n}));
    apply(&mut session, "edit.undo", json!({}));
    let original = session.snapshot().unwrap();
    let revision = session.revision();
    let before = session.inspect();
    let foreign = pair_fixture(false).1[0];
    let nil = Uuid::nil();
    let base = json!({"pair":other,"name":"Pair","positive":p,"negative":n,"expected_revision":revision});
    let pair_id_error = "an unused, non-nil pair UUID";
    let member_error = "distinct persistent nets";
    let active_member_error = "active nets in the owning registry";
    let name_error = "Pair names must be trimmed";
    let stale = "project changed";
    let missing = "Unknown differential pair";
    let cases = [
        (CREATE_PAIR, "pair", json!(id), pair_id_error),
        (CREATE_PAIR, "pair", json!(nil), "non-nil hyphenated UUID"),
        (CREATE_PAIR, "pair", json!(other.simple().to_string()), "non-nil hyphenated UUID"),
        (CREATE_PAIR, "pair", json!(p), pair_id_error),
        (CREATE_PAIR, "negative", json!(p), member_error),
        (CREATE_PAIR, "negative", json!(p.to_string().to_ascii_uppercase()), member_error),
        (CREATE_PAIR, "positive", json!(spare), "at most one differential pair"),
        (CREATE_PAIR, "positive", json!(foreign), active_member_error),
        (CREATE_PAIR, "negative", json!(nil), "non-nil hyphenated UUID"),
        (UPDATE_PAIR, "name", json!(""), name_error),
        (UPDATE_PAIR, "name", json!(" leading"), name_error),
        (UPDATE_PAIR, "name", json!("internal\ncontrol"), name_error),
        (UPDATE_PAIR, "name", json!("λ".repeat(MAX_PAIR_NAME_CHARS + 1)), name_error),
        (UPDATE_PAIR, "name", json!("\u{001b}control"), name_error),
        (UPDATE_PAIR, "name", json!("space\u{00a0}"), name_error),
        (CREATE_PAIR, "expected_revision", serde_json::from_str(&format!("{revision}.0")).unwrap(), "integer"),
        (CREATE_PAIR, "expected_revision", json!(revision - 1), stale),
        (UPDATE_PAIR, "pair", json!(other), missing),
        (UPDATE_PAIR, "negative", json!(foreign), active_member_error),
    ];
    for (command, key, value, expected) in cases {
        let mut params = base.clone();
        if command == UPDATE_PAIR {
            params["pair"] = json!(id);
        }
        params[key] = value;
        let error = session.apply(command, &params).unwrap_err();
        assert!(error.to_string().contains(expected), "{command}: {params}: {error}");
        params["dry_run"] = json!(true);
        let preview_error = session.execute(command, &params).unwrap_err();
        assert_eq!(preview_error, error, "{command}: {params}");
    }
    let absent = session.apply(REMOVE_PAIR, &json!({"pair":other,"expected_revision":revision})).unwrap_err();
    assert_eq!(absent.code().as_str(), "not_found");
    assert!(absent.to_string().contains(missing));
    let expired = session.apply(REMOVE_PAIR, &json!({"pair":id,"expected_revision":revision-1})).unwrap_err();
    assert_eq!(expired.code().as_str(), "stale_revision");
    assert_eq!(expired.details(), json!({"current_revision":revision}));
    assert!(expired.to_string().contains(stale));
    assert_eq!(session.inspect(), before);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &original));
    apply(&mut session, "edit.redo", json!({}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].name, "Other name");
}

/// A legal metadata-heavy schematic already near the native entry-point limit refuses
/// pair growth in both command paths, even though the registry has plenty of room.
#[test]
fn pair_budget_refuses_growth_without_touching_undo_or_redo() {
    use crate::{CommandError, persistence::MAX_DOCUMENT_BYTES, schematic::fields::Field};

    let (mut session, pins) = circuit(36, false);
    connect(&mut session, &pins[0], &pins[1]);
    connect(&mut session, &pins[2], &pins[3]);
    let p = promote(&mut session, &pins[0]);
    let n = promote(&mut session, &pins[2]);
    let pair = new_pair_id().unwrap();
    let edit = |name: &str| json!({"pair":pair,"name":name,"positive":p,"negative":n});
    apply(&mut session, CREATE_PAIR, edit("A"));
    let mut project = session.project().unwrap().clone();
    for component in Arc::make_mut(&mut project.components).values_mut() {
        component.metadata.fields =
            (1..=64).map(|i| (Uuid::from_u128(i).to_string(), Field { name: format!("Test field {i}"), value: String::new() })).collect();
    }
    let base = encode_documents(Arc::new(project.clone())).unwrap();
    let mut padding = MAX_DOCUMENT_BYTES - base[ENTRY_POINT].len() - 32;
    for component in Arc::make_mut(&mut project.components).values_mut() {
        for field in component.metadata.fields.values_mut() {
            let chunk = padding.min(2048 * 4);
            field.value = "😀".repeat(chunk / 4);
            field.value.push_str(["", "x", "λ", "界"][chunk % 4]);
            padding -= chunk;
        }
        component.metadata.validate().unwrap();
    }
    assert_eq!(padding, 0);
    let docs = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(MAX_DOCUMENT_BYTES - docs[ENTRY_POINT].len(), 32);
    session.open_snapshot(decode_documents(&docs).unwrap());
    apply(&mut session, UPDATE_PAIR, edit("AB"));
    apply(&mut session, UPDATE_PAIR, edit("ABC"));
    apply(&mut session, "edit.undo", json!({}));
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let [undo, redo] = [session.undo.len(), session.redo.len()];
    assert!(undo > 0 && redo > 0);
    let mut small = edit("ABCD");
    small["expected_revision"] = json!(revision);
    small["dry_run"] = json!(true);
    assert_eq!(session.execute(UPDATE_PAIR, &small).unwrap()["pair_change"]["changed"], true);
    let mut large = edit(&"😀".repeat(MAX_PAIR_NAME_CHARS));
    large["expected_revision"] = json!(revision);
    let error = session.apply(UPDATE_PAIR, &large).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(message) if crate::limits::reports_document_overflow(message)), "{error}");
    large["dry_run"] = json!(true);
    assert_eq!(session.execute(UPDATE_PAIR, &large).unwrap_err(), error);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &snapshot));
    assert_eq!([session.undo.len(), session.redo.len()], [undo, redo]);
    apply(&mut session, "edit.redo", json!({}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].name, "ABC");
    assert!(encode_documents(session.snapshot().unwrap()).is_ok());
}

/// The first and last pair require the native probe; neither preparation changes history.
/// Publication must still reject a different snapshot at the very same revision.
#[test]
fn pair_commands_cold_preparation_is_batched_and_snapshot_bound() {
    let (mut session, [p, n, _]) = pair_fixture(false);
    let pair = new_pair_id().unwrap();
    let create = json!({"pair":pair,"name":"First","positive":p,"negative":n,"expected_revision":session.revision()});
    let revision = session.revision();
    let document = session.snapshot().unwrap();
    let undo_count = session.undo.len();
    let mut create_job = session.prepare_pair_edit(CREATE_PAIR, &create).unwrap();
    assert!(!create_job.step(0));
    assert!(!create_job.step(1));
    assert!(!create_job.step(1));
    assert!(create_job.take_result().unwrap().is_none());
    for _ in 0..1000 {
        if create_job.step(1) {
            break;
        }
    }
    let prepared = create_job.take_result().unwrap().expect("cold probe completed");
    assert!(Arc::ptr_eq(&document, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.undo.len(), undo_count);
    session.project = Some(Arc::new((*document).clone()));
    assert_eq!(session.complete_pair_edit(prepared, false).unwrap_err().code().as_str(), "stale_revision");
    assert_eq!(session.revision(), revision);
    assert!(session.project().unwrap().differential_pairs().is_empty());
    apply(&mut session, CREATE_PAIR, create);
    let revision = session.revision();
    let undo_count = session.undo.len();
    let paired = session.snapshot().unwrap();
    let mut remove_job = session.prepare_pair_edit(REMOVE_PAIR, &json!({"pair":pair,"expected_revision":revision})).unwrap();
    assert!(!remove_job.step(1));
    assert!(!remove_job.step(1));
    assert!(remove_job.take_result().unwrap().is_none());
    for _ in 0..1000 {
        if remove_job.step(1) {
            break;
        }
    }
    let prepared = remove_job.take_result().unwrap().expect("last-pair probe completed");
    assert!(Arc::ptr_eq(&paired, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.undo.len(), undo_count);
    session.complete_pair_edit(prepared, false).unwrap();
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(session.undo.len(), undo_count + 1);
    assert!(session.project().unwrap().differential_pairs().is_empty());
}

/// A live host checks the complete reply before the edit is published. A refused check leaves
/// the project, revision, Undo/Redo, saved bytes and the edit observer untouched; an accepted
/// check sees the inspection of the edited project, which is then the reply.
#[test]
fn pair_reply_check_runs_before_publication() {
    #[derive(Debug, Default)]
    struct Log(std::sync::Mutex<Vec<(String, u64)>>);
    impl crate::edits::EditObserver for Log {
        fn opened(&self, _: Arc<Project>) {}
        fn committed(&self, edit: crate::edits::CommittedEdit) {
            self.0.lock().unwrap().push((edit.command, edit.revision));
        }
    }
    for board in [false, true] {
        let (mut session, [p, n, _]) = pair_fixture(board);
        let log = Arc::new(Log::default());
        session.observe_edits(Some(log.clone()));
        apply(&mut session, "project.rename", json!({"name":"Redo witness"}));
        apply(&mut session, "edit.undo", json!({}));
        let pair = new_pair_id().unwrap();
        let revision = session.revision();
        let create = json!({"pair":pair,"name":"Checked","positive":p,"negative":n,"expected_revision":revision});
        let prepare = |session: &Session| {
            let mut job = session.prepare_pair_edit(CREATE_PAIR, &create).unwrap();
            while !job.step(256) {}
            job.take_result().unwrap().expect("prepared")
        };
        let before = session.snapshot().unwrap();
        let initial = bytes(&session);
        let (undo, redo) = (session.undo.len(), session.redo.len());
        let committed = log.0.lock().unwrap().len();

        let mut seen = Value::Null;
        let prepared = prepare(&session);
        let refused = session
            .complete_pair_edit_with_reply_check(prepared, true, |reply: &Value| {
                seen = reply.clone();
                Err(crate::CommandError::CapExceeded("reply too large".into()))
            })
            .unwrap_err();
        assert_eq!(refused.code().as_str(), "cap_exceeded");
        assert_eq!(seen["project"]["net_registry"]["pairs"][0]["id"], json!(pair), "the check sees the edited project");
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!((session.undo.len(), session.redo.len()), (undo, redo));
        assert_eq!(bytes(&session), initial);
        assert_eq!(log.0.lock().unwrap().len(), committed, "a refused reply notified the observer");

        let mut checked = Value::Null;
        let prepared = prepare(&session);
        let reply = session
            .complete_pair_edit_with_reply_check(prepared, true, |reply: &Value| -> Result<(), crate::CommandError> {
                checked = reply.clone();
                Ok(())
            })
            .unwrap();
        assert_eq!(reply, checked);
        assert_eq!(reply["project"]["net_registry"]["pairs"][0]["id"], json!(pair));
        assert_eq!(session.revision(), revision + 1);
        assert_eq!(session.undo.len(), undo + 1);
        assert_eq!(log.0.lock().unwrap().len(), committed + 1, "an accepted reply reports exactly one commit");
        assert_eq!(log.0.lock().unwrap().last().unwrap(), &(CREATE_PAIR.to_owned(), revision + 1));
        apply(&mut session, "edit.undo", json!({}));
        assert_eq!(bytes(&session), initial);
    }
}

/// Large history fields in even one record must advance independently, preserving
/// the exact compact registry and native row bytes of the Serde representation.
#[test]
fn large_net_history_row_retains_exact_serde_bytes() {
    let (session, _) = pair_fixture(true);
    let project = session.snapshot().unwrap();
    let mut row = project.net_registry.records[0].clone();
    let snapshot = crate::board::update::capture_source(&project).unwrap();
    let identities: Vec<_> = (1..=128).map(Uuid::from_u128).collect();
    row.generated_number = Some(42);
    row.fallbacks = vec![project.net_registry.records[1].primary.clone()];
    row.class_bindings = vec![crate::nets::ClassBinding { class: Uuid::from_u128(99), origin: row.id }];
    row.lineage = identities.iter().map(|&id| Lineage { snapshot: snapshot.clone(), net: Some(id), anchor: row.primary.clone() }).collect();
    for state in [
        State::Active {},
        State::Ambiguous { snapshot: snapshot.clone(), branches: identities.clone() },
        State::Retired { snapshot, reason: Retirement::Merged, successors: identities.clone() },
    ] {
        row.state = state;
        let mut cursor = crate::nets::RecordEncoding::default();
        let mut bytes = Vec::new();
        let mut steps = 0;
        while !cursor.step(&mut bytes, &row).unwrap() {
            steps += 1;
            assert!(steps < 512);
        }
        assert!(steps > identities.len());
        assert_eq!(bytes, serde_json::to_vec(&row).unwrap());
        let registry = Registry { records: Arc::new(vec![row.clone()]), pairs: Arc::default() };
        assert_eq!(PairEditJob::final_registry_sizes(&registry).unwrap(), (serde_json::to_vec(&registry).unwrap().len(), 0));
    }
}

/// A large board registry cannot be serialized in one editor job step. A canceled sizing
/// attempt leaves history intact, and a cold commit checks a late zone net in logarithmic work.
#[test]
fn large_board_pair_registry_sizing_respects_the_poll_budget() {
    const RETIRED: usize = 512;
    const ROWS_PER_POLL: usize = 7;
    let (mut session, [p, n, _]) = pair_fixture(true);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let mut project = (*session.snapshot().unwrap()).clone();
    let capture = crate::board::update::capture_source(&project).unwrap();
    let late = Uuid::from_u128(u128::MAX);
    let records = Arc::make_mut(&mut Arc::make_mut(&mut project.net_registry).records);
    let template = records[0].clone();
    let final_number = records.iter().filter_map(|r| r.generated_number).max().unwrap();
    records.extend((1..=RETIRED).map(|id| Record {
        id: if id == RETIRED { late } else { Uuid::from_u128(id as u128) },
        generated_number: Some(final_number + id as u32),
        state: State::Retired { snapshot: capture.clone(), reason: Retirement::Removed, successors: Vec::new() },
        ..template.clone()
    }));
    records.sort_by_key(|r| r.id);
    let board = Arc::make_mut(&mut project.board);
    let layer = board.setup.as_ref().unwrap().layers().iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).unwrap().id;
    board.zones.push(crate::board::zones::Zone {
        id: crate::fresh_id().unwrap(),
        layers: vec![layer],
        net: late,
        points: vec![crate::Point { x_nm: 0, y_nm: 0 }, crate::Point { x_nm: 10_000_000, y_nm: 0 }, crate::Point { x_nm: 0, y_nm: 10_000_000 }],
        holes: Vec::new(),
        options: crate::board::zones::Options::default(),
        outline_tie: None,
    });
    let original_bytes = encode_documents(Arc::new(project)).unwrap();
    session.open_snapshot(decode_documents(&original_bytes).unwrap());
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.net_registry.records.last().unwrap().id, late);
    assert_eq!(snapshot.board.zones[0].net, late);
    let revision = session.revision();
    let undo = session.undo.len();
    let size = PairEditJob::final_registry_sizes(&snapshot.net_registry).unwrap();
    assert_eq!(size, (serde_json::to_vec(&snapshot.net_registry).unwrap().len(), 0));
    let pair = new_pair_id().unwrap();
    let params = json!({"pair":pair,"name":"Quoted \"Data\" λ","positive":p,"negative":n,"expected_revision":revision});
    let mut job = session.prepare_pair_edit(CREATE_PAIR, &params).unwrap();
    assert!(!job.step(ROWS_PER_POLL));
    assert_eq!(job.drafted_pair_rows(), Some(0));
    assert!(!job.step(ROWS_PER_POLL));
    assert_eq!(job.measured_registry_rows(), Some(0));
    for poll in 1..=RETIRED / ROWS_PER_POLL {
        assert!(!job.step(ROWS_PER_POLL));
        assert_eq!(job.measured_registry_rows(), Some(poll * ROWS_PER_POLL));
        assert!(job.take_result().unwrap().is_none());
    }
    drop(job);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!((session.revision(), session.undo.len()), (revision, undo));
    session.apply(CREATE_PAIR, &params).unwrap();
    assert_eq!((session.revision(), session.undo.len()), (revision + 1, undo + 1));
    let current = session.snapshot().unwrap();
    let board_path = current.board_document_path().unwrap();
    assert_eq!(bytes(&session)[&board_path], original_bytes[&board_path]);
    assert_eq!(current.differential_pairs()[0].id, pair);
    let (compact, framed) = PairEditJob::final_registry_sizes(&current.net_registry).unwrap();
    assert_eq!(compact, serde_json::to_vec(&current.net_registry).unwrap().len());
    let home = current.instances_document_path().unwrap();
    let docs = bytes(&session);
    let encoded = std::str::from_utf8(&docs[&home]).unwrap();
    let pair_rows = encoded.split_once("\"pairs\": [\n").unwrap().1.split_once("    ]\n").unwrap().0;
    assert_eq!(framed, pair_rows.len());
    round_trip(&session);
}

/// Candidate construction copies and validates only its allotted pair rows, including when
/// an insertion shifts the entire array. Cancellation never replaces the original list.
#[test]
fn large_pair_draft_respects_the_poll_budget() {
    const PAIRS: usize = 384;
    const ROWS_PER_POLL: usize = 11;
    let (mut session, [p, n, _]) = pair_fixture(false);
    let mut project = Project::clone(session.project().unwrap());
    let capture = crate::board::update::capture_source(&project).unwrap();
    let registry = Arc::make_mut(&mut project.net_registry);
    let records = Arc::make_mut(&mut registry.records);
    let template = records[0].clone();
    let last = records.iter().filter_map(|record| record.generated_number).max().unwrap();
    records.extend((1..=PAIRS * 2).map(|index| Record {
        id: Uuid::from_u128(index as u128),
        generated_number: Some(last + index as u32),
        state: State::Retired { snapshot: capture.clone(), reason: Retirement::Removed, successors: Vec::new() },
        ..template.clone()
    }));
    records.sort_by_key(|record| record.id);
    registry.pairs = Arc::new(
        (0..PAIRS)
            .map(|index| {
                Arc::new(Pair {
                    id: Uuid::from_u128((PAIRS * 2 + index + 2) as u128),
                    name: format!("Retained pair {index}"),
                    positive: Uuid::from_u128((2 * index + 1) as u128),
                    negative: Uuid::from_u128((2 * index + 2) as u128),
                    state: PairState::default(),
                })
            })
            .collect(),
    );
    session.open_snapshot(decode_documents(&encode_documents(Arc::new(project)).unwrap()).unwrap());
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let pair = Uuid::from_u128((PAIRS * 2 + 1) as u128);
    let params = json!({"pair":pair,"name":"First by UUID","positive":p,"negative":n,"expected_revision":revision});
    let mut job = session.prepare_pair_edit(CREATE_PAIR, &params).unwrap();
    assert!(!job.step(ROWS_PER_POLL));
    assert_eq!(job.drafted_pair_rows(), Some(0));
    for poll in 1..=PAIRS / ROWS_PER_POLL {
        assert!(!job.step(ROWS_PER_POLL));
        assert_eq!(job.drafted_pair_rows(), Some(poll * ROWS_PER_POLL));
    }
    drop(job);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    session.apply(CREATE_PAIR, &params).unwrap();
    let created = session.snapshot().unwrap();
    assert_eq!(created.differential_pairs()[0].id, pair);
    assert!(created.differential_pairs()[1..].iter().zip(snapshot.differential_pairs()).all(|(new, old)| Arc::ptr_eq(new, old)));
    apply(&mut session, REMOVE_PAIR, json!({"pair":pair}));
    assert_eq!(session.snapshot().unwrap().differential_pairs(), snapshot.differential_pairs());
}

/// The pair capacity probe never saves, so it takes record validity from the retained proof
/// and never rebuilds the graph inside a browser work unit. Without a proof it refuses before
/// any graph work, and an ordinary save of the same candidate still validates every record.
#[test]
fn pair_capacity_probe_uses_records_proof_and_saves_still_validate() {
    let validations = || super::super::validation::RECORD_VALIDATIONS.with(std::cell::Cell::get);
    let finish = |project: Arc<Project>| {
        let mut probe = crate::persistence::PairDocumentProbe::new(project, 0);
        loop {
            match probe.step(256) {
                Ok(None) => {}
                Ok(Some(budget)) => break Ok(budget),
                Err(error) => break Err(error),
            }
        }
    };
    for board in [false, true] {
        let (mut session, [p, n, _]) = pair_fixture(board);
        session.open_snapshot(decode_documents(&bytes(&session)).unwrap());
        apply(&mut session, CREATE_PAIR, json!({"pair":new_pair_id().unwrap(),"name":"New","positive":p,"negative":n}));
        let candidate = session.snapshot().unwrap();
        assert!(candidate.net_registry.has_records_proof(&candidate));
        let before = validations();
        assert!(finish(candidate.clone()).unwrap().has_pairs);
        assert_eq!(validations(), before, "the probe rebuilt the graph");

        let mut unproven = Project::clone(&candidate);
        Arc::make_mut(&mut unproven.sheets)[0].sheet_name.push_str(" B");
        assert!(!unproven.net_registry.has_records_proof(&unproven));
        assert!(finish(Arc::new(unproven)).unwrap_err().to_string().contains("validated source"));
        assert_eq!(validations(), before, "the unproven probe rebuilt the graph");

        crate::persistence::encode_documents(candidate).unwrap();
        assert!(validations() > before, "an ordinary save skipped record validation");
    }
}

/// A proof covers only the exact authored inputs to ordinary registry validation, not an
/// arbitrary project Arc with the same IDs. A changed net record is checked anew on a miss.
#[test]
fn pair_capacity_reuses_only_exact_net_record_proof() {
    let (mut session, [p, n, spare]) = pair_fixture(false);
    let pair = new_pair_id().unwrap();
    session.open_snapshot(decode_documents(&bytes(&session)).unwrap());
    let original = session.snapshot().unwrap();
    assert!(original.net_registry.has_records_proof(&original));
    apply(&mut session, CREATE_PAIR, json!({"pair":pair,"name":"New","positive":p,"negative":n}));
    let candidate = session.snapshot().unwrap();
    assert!(candidate.net_registry.has_records_proof(&candidate));
    let mut invalid = Project::clone(&candidate);
    // Corrupt the record outside the pair so record validation, not pair validation, refuses it.
    // Net IDs are random, so the first record may be a pair member.
    let records = Arc::make_mut(&mut Arc::make_mut(&mut invalid.net_registry).records);
    records.iter_mut().find(|record| record.id == spare).unwrap().id = Uuid::nil();
    assert!(!invalid.net_registry.has_records_proof(&invalid));
    assert!(invalid.net_registry.require_records_proof(&invalid).unwrap_err().contains("validated source"));
    assert!(invalid.net_registry.validate(&invalid).unwrap_err().contains("non-nil UUIDs"));
    let mut changed_hierarchy = Project::clone(&candidate);
    Arc::make_mut(&mut changed_hierarchy.sheets)[0].sheet_name.push_str(" B");
    assert!(changed_hierarchy.net_registry.require_records_proof(&changed_hierarchy).unwrap_err().contains("validated source"));
    changed_hierarchy.net_registry.validate(&changed_hierarchy).unwrap();
    assert!(changed_hierarchy.net_registry.require_records_proof(&changed_hierarchy).is_ok());

    // Opening an older current-layout file may add paper. That representation-only
    // change must not force the next Pair poll to rebuild its graph or reject the open.
    let mut missing_paper = Project::clone(&candidate);
    Arc::make_mut(&mut missing_paper.sheets)[0].page = None;
    let decoded = decode_documents(&crate::persistence::encode_documents(Arc::new(missing_paper)).unwrap()).unwrap();
    assert!(decoded.sheets[0].page.is_none());
    let opened = crate::persistence::prepare_opened(decoded).unwrap();
    assert!(opened.sheets[0].page.is_some());
    assert!(opened.net_registry.require_records_proof(&opened).is_ok());
}

/// The cold capacity probe writes net rows through the shared Save encoder, so one net with a
/// long lineage list advances an entry per work unit instead of in a single native row write.
#[test]
fn pair_capacity_probe_steps_large_net_lineage_incrementally() {
    const LINEAGE_LEN: usize = 64;
    let units = |project: Arc<Project>| {
        let mut probe = crate::persistence::PairDocumentProbe::new(project, 0);
        let mut units = 0usize;
        while probe.step(1).unwrap().is_none() {
            units += 1;
        }
        units
    };
    for board in [false, true] {
        let (session, _) = pair_fixture(board);
        let small = session.snapshot().unwrap();
        small.net_registry.validate(&small).unwrap();
        let mut large = Project::clone(&small);
        let registry = Arc::make_mut(&mut large.net_registry);
        let other = registry.records[1].id;
        let anchor = registry.records[0].primary.clone();
        Arc::make_mut(&mut registry.records)[0].lineage = (0..LINEAGE_LEN)
            .map(|index| Lineage {
                snapshot: crate::board::update::SourceCapture { capture_id: Uuid::from_u128(100 + index as u128), content_digest: "a".repeat(64) },
                net: (index % 2 == 0).then_some(other),
                anchor: anchor.clone(),
            })
            .collect();
        let large = Arc::new(large);
        large.net_registry.validate(&large).unwrap();
        assert!(large.net_registry.has_records_proof(&large));
        let (small_units, large_units) = (units(small), units(large));
        assert!(large_units >= small_units + LINEAGE_LEN, "lineage was written in one unit: {small_units} -> {large_units}");
    }
}

/// An explicitly recorded review reason survives naming edits with unchanged endpoints,
/// while updating endpoints with both members live clears `NeedsReview` back to `Active`.
#[test]
fn pair_update_preserves_retained_review_state() {
    let (mut session, [p, n, _]) = pair_fixture(false);
    let id = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":id,"name":"Original","positive":p,"negative":n}));
    let mut project = (*session.snapshot().unwrap()).clone();
    let pairs = &mut Arc::make_mut(&mut project.net_registry).pairs;
    let reason = PairState::NeedsReview { reason: "Retained review".into() };
    Arc::make_mut(&mut Arc::make_mut(pairs)[0]).state = reason.clone();
    let project = decode_documents(&encode_documents(Arc::new(project)).unwrap()).unwrap();
    session.open_snapshot(project);
    apply(&mut session, UPDATE_PAIR, json!({"pair":id,"name":"Renamed","positive":p,"negative":n}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].state, reason);
    round_trip(&session);
    apply(&mut session, UPDATE_PAIR, json!({"pair":id,"name":"Changed","positive":n,"negative":p}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].state, PairState::Active {});
    round_trip(&session);
}

/// Deleting a member's only wire retires the net and flags the pair for review; new pairs and
/// endpoint changes require live (active) member nets while preserving retired-member renames.
#[test]
fn pair_commands_require_live_members_for_new_or_changed_endpoints() {
    let (mut session, pins) = circuit(6, false);
    let wire_p = connect(&mut session, &pins[0], &pins[1]);
    connect(&mut session, &pins[2], &pins[3]);
    connect(&mut session, &pins[4], &pins[5]);
    let positive = promote(&mut session, &pins[0]);
    let negative = promote(&mut session, &pins[2]);
    let spare = promote(&mut session, &pins[4]);
    let pair = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":pair,"name":"CLK","positive":positive,"negative":negative}));

    // Delete positive's only wire: net retires and the existing pair transitions to NeedsReview.
    apply(&mut session, crate::DELETE_WIRE, json!({"wire":wire_p}));
    assert!(matches!(session.project().unwrap().net_registry.record(positive).unwrap().state, State::Retired { reason: Retirement::Removed, .. }));
    let current = &session.project().unwrap().differential_pairs()[0];
    assert_eq!((current.id, current.positive, current.negative), (pair, positive, negative));
    assert!(matches!(current.state, PairState::NeedsReview { .. }));

    // Creating a new pair with a retired UUID must be refused (both normal and dry_run).
    let revision = session.revision();
    let undo = session.undo.len();
    let redo = session.redo.len();
    let before_snap = session.snapshot().unwrap();
    let before_bytes = bytes(&session);
    let fresh = new_pair_id().unwrap();
    for dry_run in [false, true] {
        let params = json!({"pair":fresh,"name":"Bad","positive":positive,"negative":spare,"expected_revision":revision,"dry_run":dry_run});
        let err = if dry_run { session.execute(CREATE_PAIR, &params).unwrap_err() } else { session.apply(CREATE_PAIR, &params).unwrap_err() };
        assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (revision, undo, redo));
        assert!(Arc::ptr_eq(&before_snap, &session.snapshot().unwrap()));
        assert_eq!(bytes(&session), before_bytes);
    }

    // Renaming without changing endpoints keeps the retained member UUID and review state.
    apply(&mut session, UPDATE_PAIR, json!({"pair":pair,"name":"CLK_RENAMED","positive":positive,"negative":negative}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].name, "CLK_RENAMED");
    assert!(matches!(session.project().unwrap().differential_pairs()[0].state, PairState::NeedsReview { .. }));

    // Updating the retired endpoint to a live net clears NeedsReview to Active; changing back to a retired net is refused.
    apply(&mut session, UPDATE_PAIR, json!({"pair":pair,"name":"CLK_LIVE","positive":spare,"negative":negative}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].state, PairState::Active {});
    let rev_live = session.revision();
    let undo_live = session.undo.len();
    let redo_live = session.redo.len();
    let live_snap = session.snapshot().unwrap();
    let live_bytes = bytes(&session);
    let err = session
        .apply(UPDATE_PAIR, &json!({"pair":pair,"name":"CLK_BAD","positive":positive,"negative":negative,"expected_revision":rev_live}))
        .unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (rev_live, undo_live, redo_live));
    assert!(Arc::ptr_eq(&live_snap, &session.snapshot().unwrap()));
    assert_eq!(bytes(&session), live_bytes);
}

/// Explicit review (`reviewed: true`) clears `NeedsReview` while keeping unchanged live endpoints,
/// participates in Undo/Redo, and is refused atomically when either member is no longer active.
#[test]
fn pair_mark_reviewed_clears_needs_review_only_when_both_members_are_live() {
    let (mut session, pins) = circuit(7, false);
    connect(&mut session, &pins[0], &pins[1]);
    let wire_n = connect(&mut session, &pins[2], &pins[3]);
    let positive = promote(&mut session, &pins[0]);
    let negative = promote(&mut session, &pins[2]);
    let pair = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":pair,"name":"DIFF","positive":positive,"negative":negative}));

    // Add a third pin to `positive`: both members remain Active, but endpoints changed -> NeedsReview.
    connect(&mut session, &pins[1], &pins[6]);
    assert!(matches!(session.project().unwrap().net_registry.record(positive).unwrap().state, State::Active {}));
    assert!(matches!(session.project().unwrap().net_registry.record(negative).unwrap().state, State::Active {}));
    assert!(matches!(session.project().unwrap().differential_pairs()[0].state, PairState::NeedsReview { .. }));

    // Explicit review with unchanged endpoints clears NeedsReview -> Active and round-trips Undo/Redo.
    apply(&mut session, UPDATE_PAIR, json!({"pair":pair,"name":"DIFF","positive":positive,"negative":negative,"reviewed":true}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].state, PairState::Active {});
    apply(&mut session, "edit.undo", json!({}));
    assert!(matches!(session.project().unwrap().differential_pairs()[0].state, PairState::NeedsReview { .. }));
    apply(&mut session, "edit.redo", json!({}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].state, PairState::Active {});

    // Retire `negative`: explicit review must be refused atomically while a member is not active.
    apply(&mut session, crate::DELETE_WIRE, json!({"wire":wire_n}));
    assert!(matches!(session.project().unwrap().differential_pairs()[0].state, PairState::NeedsReview { .. }));
    let rev = session.revision();
    let undo = session.undo.len();
    let redo = session.redo.len();
    let snap = session.snapshot().unwrap();
    let before_bytes = bytes(&session);
    let err = session
        .apply(UPDATE_PAIR, &json!({"pair":pair,"name":"DIFF","positive":positive,"negative":negative,"reviewed":true,"expected_revision":rev}))
        .unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
    assert_eq!((session.revision(), session.undo.len(), session.redo.len()), (rev, undo, redo));
    assert!(Arc::ptr_eq(&snap, &session.snapshot().unwrap()));
    assert_eq!(bytes(&session), before_bytes);
}

/// Net-class catalog edits without topology changes re-verify class bindings without losing
/// the net-records proof, and refuse a catalog that leaves a bound record dangling.
#[test]
fn class_only_edit_revalidates_bindings_and_refuses_dangling_class() {
    let (mut session, [p, _, _]) = pair_fixture(false);
    apply(&mut session, crate::net_classes::CREATE, json!({"name":"HS","rules":{}}));
    let class_id = session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == "HS").unwrap().id;
    let target = {
        let project = session.project().unwrap();
        crate::nets::ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: p }
    };
    apply(&mut session, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class_id]}));
    let bound = session.snapshot().unwrap();
    assert!(bound.net_registry.has_records_proof(&bound));

    // Catalog-only update keeps sheets/units/components/net_registry Arcs identical and preserves
    // proof, re-verifying the bindings without a full record validation.
    let validations = || super::super::validation::RECORD_VALIDATIONS.with(std::cell::Cell::get);
    let validated_before = validations();
    apply(&mut session, crate::net_classes::UPDATE, json!({"class":class_id,"name":"HS_UPDATED","rules":{"clearance_nm":250000}}));
    assert_eq!(validations(), validated_before, "a catalog-only update must not revalidate net records");
    let updated = session.snapshot().unwrap();
    assert!(Arc::ptr_eq(&bound.sheets, &updated.sheets));
    assert!(Arc::ptr_eq(&bound.net_registry, &updated.net_registry));
    assert!(!Arc::ptr_eq(&bound.net_classes, &updated.net_classes));
    assert!(updated.net_registry.has_records_proof(&updated));

    // Dropping the bound class from the catalog must be refused on the class-only revalidation path.
    let mut dangling = Project::clone(&updated);
    dangling.net_classes = Arc::default();
    let err = dangling.reconcile_nets(Some(&updated)).unwrap_err();
    assert_eq!(err.code(), crate::error_codes::ErrorCode::InvalidParams);
    let mut dangling = Project::clone(&updated);
    dangling.net_classes = Arc::default();
    let err = dangling.net_registry.validate_after_catalog_edit(&updated, &dangling).unwrap_err();
    assert!(err.contains("dangling"), "{err}");
    assert_eq!(validations(), validated_before, "the dangling check must not revalidate net records");

    // Without the source's proof for the same inputs, the catalog check falls back to full validation.
    let mut renamed = Project::clone(&updated);
    Arc::make_mut(&mut renamed.sheets)[0].sheet_name.push_str(" B");
    renamed.net_registry.validate_after_catalog_edit(&updated, &renamed).unwrap();
    assert!(validations() > validated_before, "a changed hierarchy must validate net records in full");
}

/// Resolving an ambiguous net onto a provisional branch retires that branch with `Resolution`
/// and immediately flags any pair referencing it as `NeedsReview`, round-tripping Save and Undo/Redo.
#[test]
fn pair_on_provisional_branch_flags_needs_review_on_resolve_ambiguity() {
    let (mut session, pins) = circuit(6, false);
    connect(&mut session, &pins[0], &pins[1]);
    let source = promote(&mut session, &pins[0]);
    connect(&mut session, &pins[0], &pins[2]);
    connect(&mut session, &pins[2], &pins[3]);
    connect(&mut session, &pins[0], &pins[4]);
    connect(&mut session, &pins[4], &pins[5]);
    let selected = Selection {
        symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(),
        ..Selection::default()
    };
    apply(&mut session, crate::DELETE_ITEMS, json!({"items":selected}));
    let provisional = id_for(&session, &pins[2]);
    let other = id_for(&session, &pins[4]);
    let pair = new_pair_id().unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":pair,"name":"BRANCH","positive":provisional,"negative":other}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].state, PairState::Active {});

    apply(&mut session, RESOLVE_AMBIGUITY, json!({"net":source,"anchor":pins[2]}));
    assert!(matches!(
        session.project().unwrap().net_registry.record(provisional).unwrap().state,
        State::Retired { reason: Retirement::Resolution, .. }
    ));
    let current = &session.project().unwrap().differential_pairs()[0];
    assert_eq!((current.id, current.positive, current.negative), (pair, provisional, other));
    assert!(matches!(&current.state, PairState::NeedsReview { reason } if reason.contains("resolved")));
    round_trip(&session);

    apply(&mut session, "edit.undo", json!({}));
    assert_eq!(session.project().unwrap().differential_pairs()[0].state, PairState::Active {});
    apply(&mut session, "edit.redo", json!({}));
    assert!(matches!(&session.project().unwrap().differential_pairs()[0].state, PairState::NeedsReview { reason } if reason.contains("resolved")));
}

/// Creating a pair answers with the stored record in the inspection shape, including when the
/// caller asked for no project inspection, through the synchronous and prepared/live paths.
#[test]
fn create_pair_replies_with_the_stored_record_without_inspection() {
    for board in [false, true] {
        let (mut session, [p, n, _]) = pair_fixture(board);
        let pair = new_pair_id().unwrap();
        let params = json!({"pair":pair,"name":"Data","positive":p,"negative":n,"expected_revision":session.revision()});
        let reply = session.execute_without_inspection(CREATE_PAIR, &params).unwrap();
        assert_created_record(&session, &reply, pair, p, n);
        apply(&mut session, "edit.undo", json!({}));

        let params = json!({"pair":pair,"name":"Data","positive":p,"negative":n,"expected_revision":session.revision()});
        let mut job = session.prepare_pair_edit(CREATE_PAIR, &params).unwrap();
        while !job.step(256) {}
        let prepared = job.take_result().unwrap().expect("prepared pair");
        let reply = session.complete_pair_edit(prepared, false).unwrap();
        assert_created_record(&session, &reply, pair, p, n);
    }
}

/// The reply's `pair` equals the record inspection reports, with no extra review state.
fn assert_created_record(session: &Session, reply: &Value, pair: Uuid, positive: Uuid, negative: Uuid) {
    assert_eq!(reply["revision"], json!(session.revision()));
    let inspected = session.project().unwrap().inspect_net_registry().unwrap();
    assert_eq!(reply["pair"], inspected["pairs"][0], "the reply uses the inspection shape");
    assert_eq!(reply["pair"]["id"], json!(pair));
    assert_eq!(reply["pair"]["name"], json!("Data"));
    assert_eq!((reply["pair"]["positive"].clone(), reply["pair"]["negative"].clone()), (json!(positive), json!(negative)));
    assert!(reply["pair"].get("state").is_none(), "an active pair omits review state");
}
