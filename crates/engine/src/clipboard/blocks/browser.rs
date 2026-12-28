//! Transfer native snapshots between two isolated WebAssembly heaps. The editor keeps
//! the original job (including its session identity); the worker never owns commit authority.
use super::*;
use crate::persistence::{DocumentsEncoder, decode_packed, encode_packed};

#[derive(Serialize, Deserialize)]
enum Output {
    Capture(Value),
    Preview(Value),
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

    /// Run in an isolated browser worker. Return the validated placement for preview or
    /// publication, not just a position that would need another placement on the UI thread.
    pub fn browser_prepare(snapshot: &[u8], request: &str) -> Result<(Vec<u8>, String), String> {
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
        let (bytes, output) = match prepared.outcome {
            PreparedOutcome::Captured(report) => (Vec::new(), Output::Capture(report)),
            PreparedOutcome::Preview(report, cursor) => {
                let mut candidate = (*cursor.project).clone();
                candidate.sheet_index = 0;
                (encode_packed(Arc::new(candidate))?, Output::Preview(report))
            }
            PreparedOutcome::Insert { candidate, highest, .. } => (encode_packed(candidate)?, Output::Insert(highest)),
        };
        Ok((bytes, serde_json::to_string(&output).map_err(|e| e.to_string())?))
    }

    /// Reattach this job's private worker response to the original authority. Restore the
    /// browser-only model cache and resolve new pins against the actual editor catalog,
    /// which cannot be cloned across WebAssembly instances. Commit still checks currency.
    pub fn browser_result(self, bytes: &[u8], output: &str) -> Result<PreparedBlock, String> {
        let output = serde_json::from_str(output).map_err(|e| e.to_string())?;
        let original = &self.source.snapshot;
        let candidate = || -> Result<Project, String> {
            let mut next = Arc::unwrap_or_clone(decode_packed(bytes)?.project);
            if next.id != original.id {
                return Err("Block worker returned a different project.".into());
            }
            next.linked_steps = original.linked_steps.clone();
            next.rejected_model_assets = original.rejected_model_assets.clone();
            next.upgraded_from = original.upgraded_from;
            Ok(next)
        };
        let outcome = match (self.work, output) {
            (BlockWork::Capture { .. }, Output::Capture(report)) => PreparedOutcome::Captured(report),
            (BlockWork::Insert { sheet, at, dry_run: true, .. }, Output::Preview(report)) => {
                let destination = original.for_sheet(sheet).ok_or("Missing destination sheet.")?;
                let shown = candidate()?.for_sheet(sheet).ok_or("Missing preview sheet.")?;
                PreparedOutcome::Preview(report, Box::new(super::super::SchematicPastePreview::block(&destination, shown, at)))
            }
            (BlockWork::Insert { dry_run: false, .. }, Output::Insert(highest)) => {
                let mut next = candidate()?;
                let refused = crate::part_instances::model_storage::embed_new_pins(Some(original), &mut next, &self.source.libraries);
                let next_revision = (self.source.revision + 1).max(highest);
                PreparedOutcome::Insert { candidate: Arc::new(next), highest, next_revision, refused }
            }
            _ => return Err("Unexpected block worker response.".into()),
        };
        Ok(PreparedBlock { source: self.source, command: self.command, params: self.params, outcome })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::encode_packed_documents;

    /// Exercise both sides of the same worker boundary without a browser runtime.
    fn transfer(job: BlockJob) -> PreparedBlock {
        let (mut encoder, request) = job.browser_input().unwrap();
        let documents = loop {
            if let Some(documents) = encoder.step(256).unwrap() {
                break documents;
            }
        };
        let snapshot = encode_packed_documents(documents).unwrap();
        let (bytes, output) = BlockJob::browser_prepare(&snapshot, &request).unwrap();
        job.browser_result(&bytes, &output).unwrap()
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
}
