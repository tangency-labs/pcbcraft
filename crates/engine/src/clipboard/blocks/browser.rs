//! Transfer a snapshot to a private, same-build WebAssembly worker. Only the validated
//! change returns. The editor retains the original job and its publication authority.
use super::*;
use crate::clipboard::{SchematicPastePreview, preview::CursorIndexes};
use crate::persistence::{DocumentsEncoder, decode_packed};

mod delta;

#[derive(Serialize, Deserialize)]
enum Output {
    Capture(Value),
    Preview(Value, Box<CursorIndexes>),
    Insert(u64),
}

impl BlockJob {
    /// Start a yieldable native snapshot encoder without running the job on the UI thread.
    pub fn browser_input(&self) -> Result<(DocumentsEncoder, String), String> {
        if self.source.defer_net_reconciliation || self.source.relation_stage != crate::board::relations::RelationStage::Outer {
            return Err("Browser block preparation requires a standalone edit.".into());
        }
        let request = serde_json::to_string(&(self.command, &self.params)).map_err(|e| e.to_string())?;
        Ok((DocumentsEncoder::new(self.source.snapshot.clone()), request))
    }

    /// Run only in the isolated worker. The editor need not decode the project, validate
    /// the placement again or rebuild the preview's destination-dependent indexes.
    pub fn browser_prepare(snapshot: &[u8], request: &str) -> Result<(Vec<Vec<u8>>, String), String> {
        let (command, params): (String, Value) = serde_json::from_str(request).map_err(|e| e.to_string())?;
        let mut worker = Session::empty_with_libraries(Arc::default());
        worker.project = Some(decode_packed(snapshot)?.project);
        worker.revision = params["expected_revision"].as_u64().ok_or("Missing block revision.")?;
        let job = match command.as_str() {
            CAPTURE => worker.prepare_capture_block(&params),
            INSERT => worker.prepare_insert_block(&params),
            _ => return Err("Unknown browser block operation.".into()),
        };
        let prepared = job.and_then(Self::finish).map_err(|e| e.to_string())?;
        let original = &prepared.source.snapshot;
        let (batches, output) = match prepared.outcome {
            PreparedOutcome::Captured(report) => (Vec::new(), Output::Capture(report)),
            PreparedOutcome::Preview(report, cursor) => {
                let batches = delta::encode(original, &cursor.project, &[])?;
                (batches, Output::Preview(report, Box::new(cursor.indexes())))
            }
            PreparedOutcome::Insert { candidate, highest, refused, .. } => (delta::encode(original, &candidate, &refused)?, Output::Insert(highest)),
        };
        let report = serde_json::to_string(&(batches.len(), output)).map_err(|e| e.to_string())?;
        Ok((batches, report))
    }

    /// Consume only the private response for this job. Fetch the next transferred buffer
    /// lazily, after yielding to the browser. A cancelled partial overlay is never published.
    pub async fn browser_result<F: Future<Output = bool>>(
        self,
        batches: impl ExactSizeIterator<Item = Result<Vec<u8>, String>>,
        output: &str,
        mut resume: impl FnMut() -> F,
    ) -> Result<Option<PreparedBlock>, String> {
        let (count, output): (usize, Output) = serde_json::from_str(output).map_err(|e| e.to_string())?;
        if count != batches.len() || (count == 0) != matches!(output, Output::Capture(_)) {
            return Err("Incomplete block worker response.".into());
        }
        let mut next = (*self.source.snapshot).clone();
        let mut reader = delta::Reader::default();
        if !resume().await {
            return Ok(None);
        }
        for batch in batches {
            if !reader.apply(&self.source, &mut next, &batch?, &mut resume).await? || !resume().await {
                return Ok(None);
            }
        }
        let outcome = match (self.work, output) {
            (BlockWork::Capture { .. }, Output::Capture(report)) => PreparedOutcome::Captured(report),
            (BlockWork::Insert { sheet, at, dry_run: true, .. }, Output::Preview(report, indexes)) => {
                let shown = next.for_sheet(sheet).ok_or("Missing preview sheet.")?;
                PreparedOutcome::Preview(report, Box::new(SchematicPastePreview::from_indexes(shown, at, *indexes)?))
            }
            (BlockWork::Insert { dry_run: false, .. }, Output::Insert(highest)) => {
                let next_revision = (self.source.revision + 1).max(highest);
                PreparedOutcome::Insert { candidate: Arc::new(next), highest, next_revision, refused: reader.refused }
            }
            _ => return Err("Unexpected block worker response.".into()),
        };
        Ok(Some(PreparedBlock { source: self.source, command: self.command, params: self.params, outcome }))
    }
}

#[cfg(test)]
impl BlockJob {
    /// Exercise the same transfer and adoption code with a controllable browser task boundary.
    pub(crate) fn browser_transfer(self, mut resume: impl FnMut() -> bool) -> Option<PreparedBlock> {
        use std::task::{Context, Poll, Waker};
        let (mut encoder, request) = self.browser_input().unwrap();
        let documents = loop {
            if let Some(documents) = encoder.step(256).unwrap() {
                break documents;
            }
        };
        let snapshot = crate::persistence::encode_packed_documents(documents).unwrap();
        let (batches, output) = Self::browser_prepare(&snapshot, &request).unwrap();
        let future = self.browser_result(batches.into_iter().map(Ok), &output, || std::future::ready(resume()));
        match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(done) => done.unwrap(),
            Poll::Pending => panic!("test task boundaries are immediately ready"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer(job: BlockJob) -> PreparedBlock {
        job.browser_transfer(|| true).unwrap()
    }

    #[test]
    fn browser_block_transfer_keeps_cursor_and_original_authority() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Worker"})).unwrap();
        session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let revision = session.revision();
        let capture = transfer(session.prepare_capture_block(&json!({"name":"Worker","expected_revision":revision})).unwrap());
        let report = session.commit_block(capture, false).unwrap();
        let mut params = json!({"text":report["block"],"x_nm":25_400_000,"y_nm":0,"dry_run":true,"expected_revision":revision});
        let preview = transfer(session.prepare_insert_block(&params).unwrap());
        assert!(preview.cursor_preview().unwrap().sheet_symbol().is_some());
        assert_eq!(session.commit_block(preview, false).unwrap()["block_preview"]["name"], "Worker");
        params["dry_run"] = false.into();
        let insert = transfer(session.prepare_insert_block(&params).unwrap());
        let stale = transfer(session.prepare_insert_block(&params).unwrap());
        session.commit_block(insert, false).unwrap();
        assert!(matches!(session.commit_block(stale, false), Err(CommandError::StaleRevision { .. })));
        assert_eq!(session.project().unwrap().sheet_symbols().len(), 1);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert!(session.project().unwrap().sheet_symbols().is_empty());
    }

    /// Each label starts on a separate persistent net. A resistor can touch just the
    /// first one, or a wire can join both without shorting distinct copied groups.
    fn labelled_host() -> (Session, Uuid, Uuid) {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        for (name, x) in [("Signal_P", 0), ("Signal_N", 25_400_000)] {
            session
                .apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x,"y_nm":0,"expected_revision":session.revision()}))
                .unwrap();
        }
        let project = session.project().unwrap();
        let net = |i: usize| project.net_registry.records.iter().find(|r| r.primary.object == project.net_labels()[i].id).unwrap().id;
        let ids = (net(0), net(1));
        (session, ids.0, ids.1)
    }

    /// Capture a single flat object and place its anchor back at its original position.
    fn flat_insert(command: &str, mut args: Value) -> Value {
        let mut source = Session::default();
        source.apply("project.new", &json!({})).unwrap();
        args["expected_revision"] = json!(source.revision());
        source.apply(command, &args).unwrap();
        let project = source.project().unwrap();
        let items = json!({"symbols":project.symbols().iter().map(|s| s.id()).collect::<Vec<_>>(),
                           "wires":project.wires().iter().map(|w| w.id()).collect::<Vec<_>>()});
        let report = source.execute(CAPTURE, &json!({"name":"Contact","items":items,"expected_revision":source.revision()})).unwrap();
        let block: Value = serde_json::from_str(report["block"].as_str().unwrap()).unwrap();
        json!({"text":report["block"],"x_nm":block["anchor"]["x_nm"],"y_nm":block["anchor"]["y_nm"]})
    }

    #[test]
    fn browser_block_preserves_pair_review_on_terminal_contact() {
        use crate::nets::{CREATE_PAIR, PairState, new_pair_id};
        let (mut session, positive, negative) = labelled_host();
        let pair = new_pair_id().unwrap();
        session
            .apply(CREATE_PAIR, &json!({"pair":pair,"positive":positive,"negative":negative,"name":"Signal","expected_revision":session.revision()}))
            .unwrap();
        let original = session.snapshot().unwrap();
        let mut params = flat_insert(crate::PLACE_RESISTOR, json!({"x_nm":5_080_000,"y_nm":0}));
        params["expected_revision"] = json!(session.revision());
        let native = session.prepare_insert_block(&params).unwrap().finish().unwrap();
        let PreparedOutcome::Insert { candidate, .. } = native.outcome else { panic!("expected insertion") };
        assert!(matches!(&candidate.differential_pairs()[0].state, PairState::NeedsReview { reason } if !reason.is_empty()));
        for dry_run in [true, false] {
            params["dry_run"] = json!(dry_run);
            let ready = transfer(session.prepare_insert_block(&params).unwrap());
            if dry_run {
                assert_eq!(ready.cursor_preview().unwrap().project.differential_pairs(), candidate.differential_pairs());
            }
            session.commit_block(ready, false).unwrap();
        }
        assert_eq!(session.project().unwrap().differential_pairs(), candidate.differential_pairs());
        let docs = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(crate::persistence::decode_documents(&docs).unwrap().differential_pairs(), candidate.differential_pairs());
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.project().unwrap().differential_pairs(), original.differential_pairs());
        assert!(matches!(original.differential_pairs()[0].state, PairState::Active {}));
    }

    #[test]
    fn browser_block_preserves_directive_topology_review_on_net_merge() {
        let (mut session, first, second) = labelled_host();
        let project = session.project().unwrap().id();
        let directive_id = Uuid::from_u128(0x500);
        session
            .apply(
                crate::directives::SET,
                &json!({
                    "project": project,
                    "expected_revision": session.revision(),
                    "directives": [{
                        "id": directive_id,
                        "net": first,
                        "entries": [{"kind": "reference", "net": second}],
                    }],
                }),
            )
            .unwrap();
        assert!(!session.project().unwrap().schematic_directives()[0].topology_changed);
        let original = session.snapshot().unwrap();
        let mut params = flat_insert(crate::DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":25_400_000,"y_nm":0},"bends":[]}));
        params["expected_revision"] = json!(session.revision());
        let native = session.prepare_insert_block(&params).unwrap().finish().unwrap();
        let PreparedOutcome::Insert { candidate, .. } = native.outcome else { panic!("expected insertion") };
        assert!(candidate.schematic_directives()[0].topology_changed);
        for dry_run in [true, false] {
            params["dry_run"] = json!(dry_run);
            let ready = transfer(session.prepare_insert_block(&params).unwrap());
            if dry_run {
                assert_eq!(ready.cursor_preview().unwrap().project.schematic_directives(), candidate.schematic_directives());
            }
            session.commit_block(ready, false).unwrap();
        }
        assert_eq!(session.project().unwrap().schematic_directives(), candidate.schematic_directives());
        assert!(session.project().unwrap().schematic_directives()[0].topology_changed);
        let docs = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(crate::persistence::decode_documents(&docs).unwrap().schematic_directives(), candidate.schematic_directives());
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.project().unwrap().schematic_directives(), original.schematic_directives());
        assert!(!session.project().unwrap().schematic_directives()[0].topology_changed);
    }

    #[test]
    fn browser_block_retargets_via_without_losing_test_points() {
        use crate::nets::State;
        let (mut session, first, second) = labelled_host();
        session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let project = session.project().unwrap();
        let board = project.board_target().unwrap().board;
        let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":first});
        session
            .apply(crate::ADD_VIA, &json!({"at":{"x_nm":-30_000_000,"y_nm":-30_000_000},"target":target,"expected_revision":session.revision()}))
            .unwrap();
        let id = session.project().unwrap().board.vias[0].id;
        for (purpose, sides) in [("assembly", "top"), ("fabrication", "bottom")] {
            session
                .apply(
                    crate::SET_TEST_POINT,
                    &json!({"board":board,"target":{"kind":"via","via":id},"purpose":purpose,"sides":sides,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let original = session.snapshot().unwrap();
        let before = &original.board.vias[0];
        assert_eq!(json!(before.test_points), json!({"assembly":"top","fabrication":"bottom"}));
        let mut params = flat_insert(crate::DRAW_WIRE, json!({"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":25_400_000,"y_nm":0},"bends":[]}));
        for browser in [false, true] {
            params["expected_revision"] = json!(session.revision());
            let job = session.prepare_insert_block(&params).unwrap();
            let ready = if browser { transfer(job) } else { job.finish().unwrap() };
            session.commit_block(ready, false).unwrap();
            let after = session.snapshot().unwrap();
            let via = &after.board.vias[0];
            let successor = via.net_assignment.unwrap().net;
            assert!(![first, second].contains(&successor));
            for net in [first, second] {
                assert!(matches!(&after.net_registry.record(net).unwrap().state, State::Retired { successors, .. } if successors == &[successor]));
            }
            let mut expected = before.clone();
            expected.net_assignment.as_mut().unwrap().net = successor;
            assert_eq!(via, &expected);
            let docs = crate::persistence::encode_documents(after).unwrap();
            assert_eq!(crate::persistence::decode_documents(&docs).unwrap().board.vias[0], expected);
            session.apply("edit.undo", &Value::Null).unwrap();
            assert_eq!(&session.project().unwrap().board.vias[0], before);
        }
    }

    #[test]
    fn browser_block_cancels_during_adoption_and_retains_large_destination() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Large"})).unwrap();
        session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let capture = session.execute(CAPTURE, &json!({"name":"Small","expected_revision":session.revision()})).unwrap();
        let note = vec!["a".repeat(100); 16].join("\n");
        for i in 0..128 {
            session.apply(crate::sheet_text::ADD, &json!({"text":note,"x_nm":0,"y_nm":i*1_000_000,"expected_revision":session.revision()})).unwrap();
        }
        let original = session.snapshot().unwrap();
        let revision = session.revision();
        for dry_run in [true, false] {
            let params = json!({"text":capture["block"],"x_nm":25_400_000,"y_nm":0,"dry_run":dry_run,"expected_revision":revision});
            let mut turns = 0;
            let stopped = session.prepare_insert_block(&params).unwrap().browser_transfer(|| {
                turns += 1;
                turns < 3
            });
            assert!(stopped.is_none());
            assert_eq!(turns, 3);
            assert_eq!(session.revision(), revision);
            assert!(Arc::ptr_eq(&original, &session.snapshot().unwrap()));
            let ready = transfer(session.prepare_insert_block(&params).unwrap());
            let next = match &ready.outcome {
                PreparedOutcome::Preview(_, cursor) => &cursor.project,
                PreparedOutcome::Insert { candidate, .. } => candidate,
                PreparedOutcome::Captured(_) => panic!("insertion returned a capture"),
            };
            assert!(Arc::ptr_eq(&next.texts, &original.texts));
            assert!(Arc::ptr_eq(&next.asset_payloads, &original.asset_payloads));
            session.commit_block(ready, false).unwrap();
        }
        let docs = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(crate::persistence::decode_documents(&docs).unwrap().texts.len(), 128);
    }
}
