//! Authored relationship edits leave net identity and connectivity untouched.

use super::{MAX_PAIRS, MAX_REGISTRY_BYTES, Pair, PairState, RecordEncoding, Registry, pairs::PairValidation};
use crate::{
    CommandError, Project, Session,
    persistence::{PairDocumentBudget, PairDocumentProbe, document_row_framing_bytes},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{io, sync::Arc};
use uuid::Uuid;

/// Create a relationship with two explicitly ordered persistent members.
pub const CREATE_PAIR: &str = "nets.create_pair";
/// Replace a relationship's name and members, keeping its UUID; endpoint repair or
/// `reviewed: true` with both members live clears `NeedsReview`.
pub const UPDATE_PAIR: &str = "nets.update_pair";
/// Remove just the relationship; neither member net is deleted.
pub const REMOVE_PAIR: &str = "nets.remove_pair";

/// Identify commands that use the shared deferred pair preparation path.
pub fn is_pair_edit(command: &str) -> bool {
    matches!(command, CREATE_PAIR | UPDATE_PAIR | REMOVE_PAIR)
}

/// Allocate a candidate pair UUID for an editor or a replayable command. The engine still
/// checks that the ID is unused in the target registry when applying the command.
pub fn new_pair_id() -> Result<Uuid, CommandError> {
    crate::fresh_id()
}

impl Project {
    /// Current differential relationships, in stable UUID order, including review intent.
    pub fn differential_pairs(&self) -> &[Arc<Pair>] {
        &self.net_registry.pairs
    }
}

/// Read a required UUID after command schema validation without relying on unchecked indexing.
fn id(params: &Value, key: &str) -> Result<Uuid, CommandError> {
    serde_json::from_value(params[key].clone()).map_err(|_| CommandError::InvalidParams(format!("Expected a UUID for {key}.")))
}

/// Immutable authority for one preparation, including same-revision save-metadata changes.
#[derive(Clone)]
pub struct PairEditSource {
    session: Arc<()>,
    project: Arc<Project>,
    revision: u64,
}

impl PairEditSource {
    /// Capture the session identity, open snapshot and exact revision once at admission.
    pub(super) fn capture(session: &Session) -> Result<Self, CommandError> {
        let project = session.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(Self { session: session.clearance_identity.clone(), project, revision: session.revision() })
    }

    /// Borrow the exact immutable project snapshot captured for this job.
    pub(super) fn project(&self) -> &Arc<Project> {
        &self.project
    }

    /// Check origin, revision and exact captured snapshot just before publishing.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.revision == session.revision()
            && session.project.as_ref().is_some_and(|project| Arc::ptr_eq(project, &self.project))
    }
}

/// Owns an unpublished pair candidate. Only the session can adopt it, after rechecking its source.
pub struct PreparedPairEdit {
    source: PairEditSource,
    command: &'static str,
    params: Value,
    edit: Edit,
    budget: Option<PairDocumentBudget>,
}

impl PreparedPairEdit {
    /// Only an actual publication needs a live request commit grant; previews and no-ops do not.
    pub fn is_effectful(&self) -> bool {
        self.params["dry_run"].as_bool() != Some(true) && self.edit.replacement.is_some()
    }
}

/// Disposable draft and preview records shared by both clients.
struct Edit {
    replacement: Option<Arc<Project>>,
    before: Option<Arc<Pair>>,
    after: Option<Arc<Pair>>,
}

impl Edit {
    /// Describe the replacement in the existing dry-run response shape.
    fn preview(&self, revision: u64) -> Value {
        json!({"revision":revision,"pair_change":{
            "changed":self.before != self.after,"before":self.before,"after":self.after
        }})
    }
}

/// Open snapshots hold canonical net records, shared unchanged by a pair-only draft.
fn contains_net(registry: &Registry, id: Uuid) -> bool {
    registry.records.binary_search_by_key(&id, |record| record.id).is_ok()
}

/// New or changed pair endpoints must reference live nets, never retired or ambiguous history.
fn is_active_net(registry: &Registry, id: Uuid) -> bool {
    registry
        .records
        .binary_search_by_key(&id, |record| record.id)
        .ok()
        .is_some_and(|index| matches!(registry.records[index].state, super::State::Active {}))
}

/// Resolve the one record that changes without copying or validating the pair collection.
/// Creation refuses a UUID that is in use, nil, a net identity, or still listed by a matching
/// group after its pair was removed.
fn pair_edit(project: &Project, command: &str, params: &Value) -> Result<(Edit, Option<PairDraft>), CommandError> {
    let pair_id = id(params, "pair")?;
    let registry = &project.net_registry;
    let index = registry.pairs.binary_search_by_key(&pair_id, |pair| pair.id);
    let before = index.ok().map(|index| registry.pairs[index].clone());
    if command == CREATE_PAIR {
        if index.is_ok() || pair_id.is_nil() || contains_net(registry, pair_id) {
            return Err(CommandError::InvalidParams("Choose an unused, non-nil pair UUID distinct from net identities.".into()));
        }
        if crate::board::matching_groups::references_pair(&project.board.matching_groups, pair_id) {
            return Err(CommandError::InvalidParams("A matching group still lists a removed pair with this UUID; choose a new pair UUID.".into()));
        }
        if registry.pairs.len() >= MAX_PAIRS {
            return Err(CommandError::CapExceeded("Differential pair registry is full.".into()));
        }
    } else if index.is_err() {
        return Err(CommandError::NotFound("Unknown differential pair.".into()));
    }
    let after = if command == REMOVE_PAIR {
        None
    } else {
        let name = params["name"].as_str().ok_or_else(|| CommandError::InvalidParams("Expected a pair name.".into()))?;
        let positive = id(params, "positive")?;
        let negative = id(params, "negative")?;
        let reviewed = command == UPDATE_PAIR && params["reviewed"].as_bool() == Some(true);
        let check_positive = reviewed || before.as_ref().is_none_or(|pair| pair.positive != positive);
        let check_negative = reviewed || before.as_ref().is_none_or(|pair| pair.negative != negative);
        if (check_positive && !is_active_net(registry, positive)) || (check_negative && !is_active_net(registry, negative)) {
            return Err(CommandError::InvalidParams("Differential pair members must be active nets in the owning registry.".into()));
        }
        let state = match before.as_ref() {
            None => PairState::default(),
            Some(pair)
                if (reviewed || pair.positive != positive || pair.negative != negative)
                    && is_active_net(registry, positive)
                    && is_active_net(registry, negative) =>
            {
                PairState::Active {}
            }
            Some(pair) => pair.state.clone(),
        };
        Some(Arc::new(Pair { id: pair_id, name: name.into(), positive, negative, state }))
    };
    let draft = (before != after).then(|| PairDraft {
        index: index.unwrap_or_else(|index| index),
        replace_existing: index.is_ok(),
        validation: PairValidation::default(),
        pairs: Vec::with_capacity(registry.pairs.len() + usize::from(before.is_none())),
    });
    Ok((Edit { replacement: None, before, after }, draft))
}

/// Build and validate the candidate pair array one row at a time. The net rows remain
/// immutable and canonical, so exact UUID checks don't scan the net collection.
struct PairDraft {
    index: usize,
    replace_existing: bool,
    validation: PairValidation,
    pairs: Vec<Arc<Pair>>,
}

impl PairDraft {
    /// Insert, replace or omit the changed row while preserving every other shared record.
    fn step(&mut self, original: &Project, edit: &mut Edit, rows: usize) -> Result<bool, CommandError> {
        let registry = &original.net_registry;
        let total = registry.pairs.len() - usize::from(self.replace_existing) + usize::from(edit.after.is_some());
        for _ in 0..rows.min(total - self.pairs.len()) {
            let row = self.pairs.len();
            let pair = match (row.cmp(&self.index), self.replace_existing, &edit.after) {
                (std::cmp::Ordering::Equal, _, Some(pair)) => pair,
                (std::cmp::Ordering::Equal | std::cmp::Ordering::Greater, true, None) => &registry.pairs[row + 1],
                (std::cmp::Ordering::Greater, false, Some(_)) => &registry.pairs[row - 1],
                _ => &registry.pairs[row],
            };
            self.validation.row(pair, |id| contains_net(registry, id)).map_err(CommandError::InvalidParams)?;
            self.pairs.push(pair.clone());
        }
        if self.pairs.len() != total {
            return Ok(false);
        }
        let mut candidate = original.clone();
        candidate.net_registry = Arc::new(Registry { records: registry.records.clone(), pairs: Arc::new(std::mem::take(&mut self.pairs)) });
        edit.replacement = Some(Arc::new(candidate));
        Ok(true)
    }
}

/// Measure a single compact JSON value without allocating its output.
#[derive(Default)]
struct ByteCounter(usize);

impl io::Write for ByteCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Measure the registry's compact capacity and the native size of the pair rows in the same
/// pass. Both envelopes use the same Serde representation for each individual row.
struct RegistrySizeProbe {
    row: usize,
    record: RecordEncoding,
    registry_bytes: usize,
    pair_rows: usize,
}

impl RegistrySizeProbe {
    /// Count the fixed compact registry envelope; the optional pair array is omitted when empty.
    fn new(registry: &Registry) -> Self {
        let registry_bytes = b"{\"records\":[]}".len() + if registry.has_pairs() { b",\"pairs\":[]".len() } else { 0 };
        Self { row: 0, record: RecordEncoding::default(), registry_bytes, pair_rows: 0 }
    }

    /// The actual compact payload size of one net or pair in either storage representation.
    fn row_bytes(row: &impl Serialize) -> Result<usize, CommandError> {
        let mut count = ByteCounter::default();
        serde_json::to_writer(&mut count, row).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        Ok(count.0)
    }

    /// Advance by at most `rows` authored records, checking the same independent registry cap.
    /// Return the exact framed native pair-row byte count when every row has been measured.
    fn step(&mut self, registry: &Registry, rows: usize) -> Result<Option<usize>, CommandError> {
        let net_count = registry.records.len();
        let total = net_count + registry.pairs.len();
        for _ in 0..rows {
            if self.row == total {
                break;
            }
            let finished = if self.row < net_count {
                if self.record.at_start() && self.row != 0 {
                    self.registry_bytes += 1;
                }
                let mut count = ByteCounter::default();
                let finished = self.record.step(&mut count, &registry.records[self.row]).map_err(CommandError::InvalidParams)?;
                self.registry_bytes += count.0;
                finished
            } else {
                let pair_index = self.row - net_count;
                let size = Self::row_bytes(&registry.pairs[pair_index])?;
                self.registry_bytes += size + usize::from(pair_index != 0);
                self.pair_rows += size + document_row_framing_bytes(pair_index == 0);
                true
            };
            if self.registry_bytes > MAX_REGISTRY_BYTES {
                return Err(CommandError::CapExceeded("Net registry exceeds its byte limit.".into()));
            }
            self.row += usize::from(finished);
        }
        Ok((self.row == total).then_some(self.pair_rows))
    }
}

/// Prepare a pair change on a captured snapshot, including exact cold-path native byte limits.
/// The native host can schedule it on a worker; a single-threaded host can yield between batches.
pub struct PairEditJob {
    source: PairEditSource,
    command: &'static str,
    params: Value,
    cached: Option<PairDocumentBudget>,
    draft: Option<(Edit, PairDraft)>,
    registry_size: Option<(Edit, RegistrySizeProbe)>,
    probe: Option<(Edit, Box<PairDocumentProbe>)>,
    result: Option<Result<PreparedPairEdit, CommandError>>,
    done: bool,
}

impl PairEditJob {
    /// Snapshot authority to check while the job is pending, before dropping obsolete work.
    pub fn source(&self) -> &PairEditSource {
        &self.source
    }

    /// The native writer's completed units after the candidate reaches document sizing.
    pub fn document_work_done(&self) -> Option<usize> {
        self.probe.as_ref().map(|(_, probe)| probe.work_done())
    }

    /// Advance the bounded preparation phase or one batch of the native Save writer.
    /// A zero budget performs no work. No session, history or editor state is accessed.
    pub fn step(&mut self, records: usize) -> bool {
        if self.done || records == 0 {
            return self.done;
        }
        if let Some(result) = self.advance(records).transpose() {
            self.done = true;
            self.result = Some(result);
        }
        self.done
    }

    /// Expose candidate construction progress to deterministic work-budget tests.
    #[cfg(test)]
    pub(super) fn drafted_pair_rows(&self) -> Option<usize> {
        self.draft.as_ref().map(|(_, draft)| draft.pairs.len())
    }

    /// Expose per-poll registry sizing progress to deterministic work-budget tests.
    #[cfg(test)]
    pub(super) fn measured_registry_rows(&self) -> Option<usize> {
        self.registry_size.as_ref().map(|(_, probe)| probe.row)
    }

    /// Compare the incremental counters with persisted envelopes in the regression tests.
    #[cfg(test)]
    pub(super) fn final_registry_sizes(registry: &Registry) -> Result<(usize, usize), CommandError> {
        let mut size = RegistrySizeProbe::new(registry);
        while size.step(registry, 256)?.is_none() {}
        Ok((size.registry_bytes, size.pair_rows))
    }

    /// Take the terminal candidate or typed refusal once; a pending job produces no output.
    ///
    /// # Errors
    /// Invalid pair data or native document capacity can reject the candidate.
    pub fn take_result(&mut self) -> Result<Option<PreparedPairEdit>, CommandError> {
        self.result.take().transpose()
    }

    /// Meter registry byte checks before reusing exact headroom or advancing the native writer.
    fn advance(&mut self, records: usize) -> Result<Option<PreparedPairEdit>, CommandError> {
        let (edit, budget) = if let Some((edit, mut probe)) = self.probe.take() {
            let Some(budget) = probe.step(records)? else {
                self.probe = Some((edit, probe));
                return Ok(None);
            };
            (edit, Some(budget))
        } else if let Some((edit, mut size)) = self.registry_size.take() {
            let candidate = edit.replacement.as_ref().ok_or_else(|| CommandError::Unavailable("Pair size check lost its candidate.".into()))?;
            let Some(row_bytes) = size.step(&candidate.net_registry, records)? else {
                self.registry_size = Some((edit, size));
                return Ok(None);
            };
            let has_pairs = candidate.net_registry.has_pairs();
            let cached = self.cached.filter(|budget| budget.has_pairs == has_pairs && row_bytes <= budget.pair_rows);
            if cached.is_none() {
                let probe = Box::new(PairDocumentProbe::new(candidate.clone(), row_bytes));
                self.probe = Some((edit, probe));
                return Ok(None);
            }
            (edit, cached)
        } else if let Some((mut edit, mut draft)) = self.draft.take() {
            if draft.step(&self.source.project, &mut edit, records)? {
                let candidate = edit.replacement.as_ref().ok_or_else(|| CommandError::Unavailable("Pair preparation lost its candidate.".into()))?;
                let size = RegistrySizeProbe::new(&candidate.net_registry);
                self.registry_size = Some((edit, size));
            } else {
                self.draft = Some((edit, draft));
            }
            return Ok(None);
        } else {
            let project = &self.source.project;
            project.net_registry.require_records_proof(project).map_err(CommandError::InvalidParams)?;
            let (edit, draft) = pair_edit(project, self.command, &self.params)?;
            if let Some(draft) = draft {
                self.draft = Some((edit, draft));
                return Ok(None);
            }
            (edit, None)
        };
        Ok(Some(PreparedPairEdit { source: self.source.clone(), command: self.command, params: std::mem::take(&mut self.params), edit, budget }))
    }

    /// A headless command has no editor throughput or request lease to protect.
    fn finish(mut self) -> Result<PreparedPairEdit, CommandError> {
        while !self.step(256) {}
        self.take_result()?.ok_or_else(|| CommandError::Unavailable("Pair preparation ended without a result.".into()))
    }
}

impl Session {
    /// Serialize the pair a just-applied `nets.create_pair` wrote, in the same shape
    /// [`Project::inspect_net_registry`] reports. Callers use this after the edit is published.
    pub(crate) fn created_pair_reply(&self, params: &Value) -> Result<Value, CommandError> {
        let pair_id = id(params, "pair")?;
        let pair = self
            .project()
            .and_then(|project| project.differential_pairs().iter().find(|pair| pair.id == pair_id))
            .ok_or_else(|| CommandError::NotFound("The created differential pair is missing.".into()))?;
        serde_json::to_value(pair).map_err(|error| CommandError::InvalidParams(error.to_string()))
    }

    /// Validate command admission and retain only a shared snapshot and a small request.
    /// In particular, no pair records or project documents are serialized here.
    ///
    /// # Errors
    /// A read-only scope, stale revision, unavailable project or malformed parameters reject admission.
    pub fn prepare_pair_edit(&self, command: &str, params: &Value) -> Result<PairEditJob, CommandError> {
        self.authorize_command(command)?;
        self.refuse_stale(command, params)?;
        if !is_pair_edit(command) {
            return Err(CommandError::InvalidParams("Command does not edit a differential pair.".into()));
        }
        self.validate_project_command(command, params)?;
        self.check_revision(params)?;
        let source = PairEditSource::capture(self)?;
        let command = crate::command(command).ok_or_else(|| CommandError::Unknown(command.into()))?.id;
        let key = Arc::downgrade(&source.project);
        let cached = self.pair_document_budget.lock().ok().and_then(|entry| {
            let (snapshot, budget) = entry.as_ref()?;
            snapshot.ptr_eq(&key).then_some(*budget)
        });
        Ok(PairEditJob { source, command, params: params.clone(), cached, draft: None, registry_size: None, probe: None, result: None, done: false })
    }

    /// Recheck one prepared edit and either return its read-only preview or publish one change.
    /// A live host must also recheck its request lease and UI policy, and obtain its commit
    /// grant immediately before calling this method for an effectful edit.
    ///
    /// # Errors
    /// A read-only scope returns `OutOfScope`; a prepared edit from a different session or obsolete snapshot returns `StaleRevision`.
    pub fn complete_pair_edit(&mut self, prepared: PreparedPairEdit, inspect: bool) -> Result<Value, CommandError> {
        self.complete_pair_edit_with_reply_check(prepared, inspect, |_| Ok(()))
    }

    /// Complete a prepared edit as [`Self::complete_pair_edit`] does, but hand the complete reply
    /// (the preview, the project inspection, or only the revision when `inspect` is false) to
    /// `check_reply` first. The inspection is built against the session as it would be after the
    /// edit; a refusal returns its error and leaves the project, revision, Undo/Redo and the edit
    /// observer untouched. A live host uses this to refuse a reply its transport cannot carry
    /// before the edit is published.
    ///
    /// # Errors
    /// As [`Self::complete_pair_edit`], plus any refusal from `check_reply`.
    pub fn complete_pair_edit_with_reply_check<E: From<CommandError>>(
        &mut self,
        prepared: PreparedPairEdit,
        inspect: bool,
        check_reply: impl FnOnce(&Value) -> Result<(), E>,
    ) -> Result<Value, E> {
        self.complete_pair_edit_with_reply_check_and_inspector(prepared, inspect, check_reply, Self::inspect)
    }

    /// Like [`Self::complete_pair_edit_with_reply_check`], building any post-edit project
    /// inspection through `inspect_fn` so callers can time post-edit inspection separately.
    pub fn complete_pair_edit_with_reply_check_and_inspector<E: From<CommandError>>(
        &mut self,
        prepared: PreparedPairEdit,
        inspect: bool,
        check_reply: impl FnOnce(&Value) -> Result<(), E>,
        mut inspect_fn: impl FnMut(&Self) -> Value,
    ) -> Result<Value, E> {
        self.authorize_command(prepared.command)?;
        if !prepared.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() }.into());
        }
        if prepared.params["dry_run"].as_bool() == Some(true) {
            let preview = prepared.edit.preview(self.revision());
            check_reply(&preview)?;
            self.remember_pair_budget(prepared.budget);
            return Ok(preview);
        }
        let revision = self.revision();
        let mut reply = None;
        // A create answered without inspection still names the stored record, matching the
        // inspection shape rather than forcing an agent to query the project afterwards.
        let created = if prepared.command == CREATE_PAIR && !inspect { prepared.edit.after.clone() } else { None };
        let check = |session: &Self| -> Result<(), E> {
            let value = if inspect {
                inspect_fn(session)
            } else if let Some(pair) = &created {
                json!({"revision":session.revision(),"pair":pair})
            } else {
                json!({"revision":session.revision()})
            };
            check_reply(&value)?;
            reply = Some(value);
            Ok(())
        };
        if let Some(candidate) = prepared.edit.replacement.as_ref() {
            // The source check compared the exact Arc. A pair-only edit changes neither the
            // numeric identities nor their watermark, so there is nothing to recalculate.
            self.publish_change_checked(candidate.clone(), self.revision(), check)?;
        } else {
            check(self)?;
        }
        self.remember_pair_budget(prepared.budget);
        if self.revision() != revision {
            self.report_committed(prepared.command, &prepared.params);
        }
        reply.ok_or_else(|| CommandError::Unavailable("The pair edit produced no reply.".into()).into())
    }

    /// Hold one disposable proved budget, keyed by the exact open snapshot.
    fn remember_pair_budget(&self, budget: Option<PairDocumentBudget>) {
        if let (Some(budget), Some(project), Ok(mut entry)) = (budget, &self.project, self.pair_document_budget.lock()) {
            *entry = Some((Arc::downgrade(project), budget));
        }
    }

    /// Describe an edit without publishing it or changing the revision, including no-op updates.
    pub(crate) fn preview_pair_edit(&self, command: &str, params: &Value) -> Result<Value, CommandError> {
        let prepared = self.prepare_pair_edit(command, params)?.finish()?;
        self.remember_pair_budget(prepared.budget);
        Ok(prepared.edit.preview(self.revision()))
    }

    /// Publish only the fully measured candidate and leave other document metadata unchanged.
    fn publish_prepared_pair(&mut self, prepared: &PreparedPairEdit) {
        if prepared.params["dry_run"].as_bool() != Some(true)
            && let Some(candidate) = &prepared.edit.replacement
        {
            // The source check compared the exact Arc. A pair-only edit changes neither the
            // numeric identities nor their watermark, so there is nothing to recalculate.
            self.publish_validated_snapshot(candidate.clone(), self.revision());
        }
        self.remember_pair_budget(prepared.budget);
    }

    /// Preserve the ordinary synchronous headless API and its observer owned by `Session::apply`.
    pub(crate) fn edit_pair(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        let prepared = self.prepare_pair_edit(command, params)?.finish()?;
        self.publish_prepared_pair(&prepared);
        Ok(())
    }
}
