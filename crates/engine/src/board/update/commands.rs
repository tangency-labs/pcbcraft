//! Session-owned authority for bounded, nonpersistent board-update previews.

use super::{
    Baseline, ChangeChoice, ComponentChange, PartInstanceState, Preview, SourceCapture, apply_candidate, apply_selected_candidate, preview_for_board,
    relink, selection::Selection,
};
use crate::{
    CommandError, Project, Session,
    board::relations::{self, Base, Disclosure, Prepared, RelationInput, ReviewSlot},
};
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    sync::Arc,
};
use uuid::Uuid;

/// Freeze proposed schematic/package changes without authoring project state.
pub const PREVIEW_UPDATE: &str = "pcb.preview_update";
/// Accept exactly one current opaque preview capability in one undo step.
pub const APPLY_UPDATE: &str = "pcb.apply_update";
/// Revoke the current runtime preview without changing project state or history.
pub const CANCEL_UPDATE: &str = "pcb.cancel_update";
/// Keep a complete preview report below the live transport's reply budget.
pub const MAX_PREVIEW_BYTES: usize = 8 * 1024 * 1024;

/// One session-local capability. It is deliberately absent from project codecs.
#[derive(Debug)]
pub(crate) struct CachedPlan {
    base: Base,
    compared: Box<ComparedUpdate>,
    relink_by_designator: bool,
    selection: Selection,
    removal_safety: RemovalSafety,
    payload: Payload,
}

/// A validated comparison in proposed ID space; original authority stays in the snapshot.
#[derive(Debug)]
struct ComparedUpdate {
    accepted: Arc<Baseline>,
    proposed: Baseline,
    has_relinks: bool,
    changes: Preview,
}

#[derive(Debug)]
enum Payload {
    Blocked,
    NoOp,
    LegacyLazy,
    Checked { prepared: Prepared, intent_digest: String },
}

/// A read-only re-compare of the actual accepted board after a successful Apply.
/// This is not a preview and contains no approval capability or choice IDs.
#[derive(Debug)]
pub struct BoardUpdateResidual(ComparedUpdate);

impl BoardUpdateResidual {
    /// Borrow the remaining rows and their display metadata.
    pub fn differences(&self) -> BoardUpdateDifferences<'_> {
        self.0.differences()
    }
}

/// Rows shared by preview and residual reports, without authority to apply them.
#[derive(Debug, Serialize)]
pub struct BoardUpdateDifferences<'a> {
    /// Remaining component, net and blocker rows.
    pub changes: &'a Preview,
    #[serde(rename = "component_details")]
    details: ComponentDetails<'a>,
}

impl BoardUpdateDifferences<'_> {
    /// Borrow proposed metadata when available, falling back to the accepted predecessor.
    pub fn component(&self, id: u64) -> Option<&PartInstanceState> {
        self.proposed_component(id).or_else(|| self.accepted_component(id))
    }

    /// Borrow the accepted predecessor's metadata for this part, if any.
    pub fn accepted_component(&self, id: u64) -> Option<&PartInstanceState> {
        self.details.accepted.get(&id)
    }

    /// Borrow the proposed metadata for this part, if any.
    pub fn proposed_component(&self, id: u64) -> Option<&PartInstanceState> {
        self.details.proposed.get(&id)
    }

    /// Count change rows, not dependency groups. Blocker messages annotate changes.
    pub fn change_count(&self) -> usize {
        self.changes.components.len() + self.changes.removed_nets.len() + self.changes.added_nets.len()
    }
}

/// Complete bounded review information without duplicating the whole project inspection.
#[derive(Debug, Serialize)]
pub struct BoardUpdatePreview<'a> {
    /// Runtime-only authority; it is never a source object identity.
    pub plan_token: Uuid,
    /// Revision of the exact immutable input retained by the session.
    pub revision: u64,
    /// Persistent project owning this preview.
    pub project: Uuid,
    /// Physical board owning the accepted and proposed inputs.
    pub board: Uuid,
    /// The captured pre-Apply source bundle; persisted only on real acceptance.
    pub source: &'a SourceCapture,
    /// Complete validated changes; a view may group these without creating another plan.
    pub changes: &'a Preview,
    /// Choices aligned with component changes, removed nets and added nets, in that order.
    pub change_choices: &'a [ChangeChoice],
    /// True when no package choice or placed-pad override blocks the update,
    /// including a no-op. Removal confirmation and whether anything is selected
    /// are separate Apply checks.
    pub can_apply: bool,
    /// Threshold and unblocked removal count for this immutable plan, before exclusions.
    pub removal_safety: &'a RemovalSafety,
    #[serde(rename = "component_details")]
    details: ComponentDetails<'a>,
    /// Optional complete detail for relation-aware updates (omitted on legacy/no-detail reviews).
    #[serde(skip_serializing_if = "Option::is_none")]
    relation_detail: Option<&'a Disclosure>,
    /// Certificate of the checked candidate, present only when relation-aware preparation occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    candidate_digest: Option<&'a str>,
    /// Digest of the typed choices bound to this checked candidate.
    #[serde(skip_serializing_if = "Option::is_none")]
    intent_digest: Option<&'a str>,
}

impl<'a> BoardUpdatePreview<'a> {
    /// Borrow the mandatory native fields, independently of any physical candidate.
    fn native(base: &Base, compared: &'a ComparedUpdate, selection: &'a Selection, removal_safety: &'a RemovalSafety) -> Self {
        let differences = compared.differences();
        Self {
            plan_token: base.token,
            revision: base.revision,
            project: compared.proposed.project,
            board: compared.proposed.board,
            source: &compared.proposed.source,
            changes: differences.changes,
            change_choices: &selection.choices,
            can_apply: differences.changes.blockers.is_empty(),
            removal_safety,
            details: differences.details,
            relation_detail: None,
            candidate_digest: None,
            intent_digest: None,
        }
    }

    /// Size the complete engine reply before installing authority; never truncate report rows.
    fn check_bound(self) -> Result<(), CommandError> {
        #[derive(Serialize)]
        struct Envelope<'a> {
            revision: u64,
            board_update_preview: BoardUpdatePreview<'a>,
        }
        serde_json::to_writer(ReportSize { bytes: 0, limit: MAX_PREVIEW_BYTES }, &Envelope { revision: self.revision, board_update_preview: self })
            .map_err(|error| CommandError::Unavailable(format!("board update preview is too large to review: {error}")))
    }

    /// Borrow the review rows and metadata without their approval capability.
    pub fn differences(&self) -> BoardUpdateDifferences<'a> {
        BoardUpdateDifferences { changes: self.changes, details: self.details }
    }

    /// Resolve stable part metadata from this captured plan, including parts
    /// removed from the current schematic. It is safe to use for review labels.
    pub fn component(&self, id: u64) -> Option<&'a PartInstanceState> {
        self.details.proposed.get(&id).or_else(|| self.details.accepted.get(&id))
    }

    /// Inspect the previous accepted package, mapping and metadata for an old/new
    /// review row. A newly added part has no accepted predecessor.
    pub fn accepted_component(&self, id: u64) -> Option<&'a PartInstanceState> {
        self.details.accepted.get(&id)
    }

    /// Inspect proposed metadata independently of the accepted predecessor. A
    /// removed part has no proposed record even though `component` labels it.
    pub fn proposed_component(&self, id: u64) -> Option<&'a PartInstanceState> {
        self.details.proposed.get(&id)
    }
}

/// Counts accepted part instances, including those that are still unplaced.
#[derive(Debug, Serialize)]
pub struct RemovalSafety {
    /// Parts in the accepted predecessor, before any additions or removals.
    pub accepted_parts: usize,
    /// Greatest removal count permitted without explicit confirmation.
    pub limit: usize,
    /// Individually counted removals in unblocked groups, before any exclusions.
    pub unblocked_removals: usize,
    #[serde(skip)]
    choices: Vec<u32>,
}

impl RemovalSafety {
    /// Capture one choice ID per eligible removal, not one per dependency group.
    /// Each previously accepted part can contribute at most one such row.
    fn new(accepted_parts: usize, changes: &Preview, selection: &Selection) -> Self {
        let choices: Vec<_> = changes
            .components
            .iter()
            .zip(&selection.choices)
            .filter_map(|(change, choice)| (matches!(change, ComponentChange::Removed { .. }) && choice.blocked_by.is_none()).then_some(choice.id))
            .collect();
        Self { accepted_parts, limit: 10.max(accepted_parts / 4), unblocked_removals: choices.len(), choices }
    }

    /// Count removals the caller would actually apply, excluding all rows in deferred groups.
    pub fn selected_removals(&self, excluded: &BTreeSet<u32>) -> usize {
        if excluded.is_empty() { self.unblocked_removals } else { self.choices.iter().filter(|id| !excluded.contains(id)).count() }
    }
}

/// Serialize old/new metadata only for changed parts, without copying whole maps
/// into a native view or repeating unchanged parts in every MCP response.
#[derive(Clone, Copy, Debug)]
struct ComponentDetails<'a> {
    accepted: &'a BTreeMap<u64, PartInstanceState>,
    proposed: &'a BTreeMap<u64, PartInstanceState>,
    changes: &'a [ComponentChange],
}

impl Serialize for ComponentDetails<'_> {
    /// Deduplicate component-level changes and retain their stable namespace in keys.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Detail<'a> {
            accepted: Option<&'a PartInstanceState>,
            proposed: Option<&'a PartInstanceState>,
        }
        let ids: BTreeSet<_> = self.changes.iter().map(ComponentChange::component).collect();
        let mut map = serializer.serialize_map(Some(ids.len()))?;
        for id in ids {
            map.serialize_entry(&format!("component-{id}"), &Detail { accepted: self.accepted.get(&id), proposed: self.proposed.get(&id) })?;
        }
        map.end()
    }
}

impl ComparedUpdate {
    /// Capture the live logical input and compare it with the accepted board using the
    /// requested correspondence policy. The source is already captured by the caller;
    /// comparing a just-applied board does not require hashing the bundle again.
    fn new(snapshot: &Project, source: SourceCapture, recover_links: bool) -> Result<Self, CommandError> {
        let mut accepted = if let Some(baseline) = &snapshot.board.baseline {
            Arc::clone(baseline)
        } else if snapshot.board.footprints().is_empty() {
            let target = snapshot.board_target().ok_or_else(|| CommandError::Unavailable("no physical board is available".into()))?;
            Arc::new(Baseline::empty(target.project, target.board, source.clone()).map_err(CommandError::InvalidParams)?)
        } else {
            return Err(CommandError::Unavailable(
                "Initialize the existing board's accepted baseline before previewing changes; its earlier accepted history is unavailable.".into(),
            ));
        };
        let mut desired = Baseline::current_choices(snapshot);
        let recovered =
            if recover_links && !accepted.components.is_empty() { relink::pairs(snapshot, &accepted, &mut desired) } else { BTreeMap::new() };
        let has_relinks = !recovered.is_empty();
        let proposed = Baseline::proposed(snapshot, &desired, source).map_err(CommandError::InvalidParams)?;
        if has_relinks {
            relink::remap(Arc::make_mut(&mut accepted), &recovered);
        }
        let mut changes = preview_for_board(&snapshot.board, &accepted, &proposed).map_err(CommandError::InvalidParams)?;
        changes
            .components
            .extend(recovered.iter().map(|(&previous_part_instance, &component)| ComponentChange::Relinked { previous_part_instance, component }));
        Ok(Self { accepted, proposed, has_relinks, changes })
    }

    /// Borrow only the comparison rows and the metadata needed to label them.
    fn differences(&self) -> BoardUpdateDifferences<'_> {
        BoardUpdateDifferences {
            changes: &self.changes,
            details: ComponentDetails { proposed: &self.proposed.components, accepted: &self.accepted.components, changes: &self.changes.components },
        }
    }
}

impl CachedPlan {
    /// Require the exact immutable opening/input, not merely coincident UUIDs or revisions.
    fn matches(&self, session: &Session) -> bool {
        self.base.matches(session)
    }

    /// Build the selected input, reversing only the skipped pairs. Changed nets
    /// touching a pair share its choice; unchanged nets can retain either address.
    fn accept_relinks(&self, excluded: &BTreeSet<u32>) -> Result<Option<Project>, String> {
        accept_relinks(&self.base.snapshot, &self.compared, &self.selection, excluded)
    }

    /// Borrow the complete report for size checking or explicit preview inspection.
    fn report(&self) -> BoardUpdatePreview<'_> {
        let mut report = BoardUpdatePreview::native(&self.base, &self.compared, &self.selection, &self.removal_safety);
        if let Payload::Checked { prepared, intent_digest } = &self.payload {
            report.relation_detail = (!prepared.disclosure.is_empty()).then_some(&prepared.disclosure);
            report.candidate_digest = prepared.digest.as_deref();
            report.intent_digest = Some(intent_digest);
        }
        report
    }
}

impl Session {
    /// Borrow only the current ECO tag of the common review slot.
    fn eco_plan(&self) -> Option<&CachedPlan> {
        match &self.update_plan {
            Some(ReviewSlot::Eco(plan)) if plan.matches(self) => Some(plan),
            _ => None,
        }
    }

    /// Borrow a current typed review for native UI. The returned view cannot
    /// outlive its session borrow; Apply still validates the opaque token again.
    pub fn cached_board_update(&self) -> Option<BoardUpdatePreview<'_>> {
        self.eco_plan().map(CachedPlan::report)
    }

    /// Expose the retained Arc to exact-candidate tests, not to the public command API.
    #[cfg(test)]
    pub(crate) fn checked_eco_candidate(&self) -> Option<&Arc<crate::Project>> {
        match &self.eco_plan()?.payload {
            Payload::Checked { prepared, .. } => Some(&prepared.snapshot),
            _ => None,
        }
    }

    /// Inspect the current bounded review report. Cached data is runtime-only;
    /// stale plans are never presented as available approval authority.
    pub fn board_update_report(&self) -> Option<Value> {
        serde_json::to_value(self.cached_board_update()?).ok()
    }

    /// Publish a small preview summary in ordinary inspection, avoiding repeated
    /// full net membership responses after unrelated inspect operations.
    pub fn board_update_summary(&self) -> Option<Value> {
        let plan = self.eco_plan()?;
        let ComparedUpdate { proposed, changes, .. } = &*plan.compared;
        Some(json!({"plan_token":plan.base.token,"board":proposed.board,"revision":plan.base.revision,
            "component_changes":changes.components.len(),"removed_nets":changes.removed_nets.len(),
            "added_nets":changes.added_nets.len(),"blockers":changes.blockers,"can_apply":changes.blockers.is_empty()}))
    }

    /// Replace the one runtime preview only after its immutable input, complete
    /// diff, report bound and fresh capability have all been validated.
    pub(crate) fn preview_board_update(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let choices = relations::choices(params.get("remap_choices"))?;
        let relink_by_designator = match params.get("relink_by_designator") {
            None => false,
            Some(Value::Bool(enabled)) => *enabled,
            Some(_) => return Err(CommandError::InvalidParams("`relink_by_designator` must be a boolean".into())),
        };
        let source = super::capture_source(&snapshot)?;
        let compared = ComparedUpdate::new(&snapshot, source, relink_by_designator)?;
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::EcoDiff);
        let selection = Selection::new(&compared.accepted, &compared.proposed, &compared.changes).map_err(CommandError::InvalidParams)?;
        let removal_safety = RemovalSafety::new(compared.accepted.components.len(), &compared.changes, &selection);
        let base = Base::new(self, snapshot.clone(), target)?;
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::NativeReportBound);
        BoardUpdatePreview::native(&base, &compared, &selection, &removal_safety).check_bound()?;
        let payload = if !compared.changes.blockers.is_empty() {
            Payload::Blocked
        } else if compared.changes.is_noop() {
            if !choices.is_empty() {
                return Err(CommandError::InvalidParams("a no-op board update cannot stage remaps".into()));
            }
            Payload::NoOp
        } else if snapshot.board.relations.is_none() && choices.is_empty() {
            Payload::LegacyLazy
        } else {
            use sha2::{Digest, Sha256};
            let intent = serde_json::to_vec(&json!({
                "project": target.project,
                "board": target.board,
                "source": compared.proposed.source,
                "relink_by_designator": relink_by_designator,
                "choices": choices,
            }))
            .map_err(relations::commands::invalid)?;
            let next = if compared.has_relinks {
                accept_relinks(&snapshot, &compared, &selection, &BTreeSet::new())
                    .map_err(CommandError::InvalidParams)?
                    .ok_or_else(|| CommandError::InvalidParams("relinked board update produced no candidate".into()))?
            } else {
                apply_candidate(&snapshot, &compared.accepted, &compared.proposed).map_err(CommandError::InvalidParams)?.0
            };
            let prepared = self.prepare_with(next, &RelationInput { review: true, choices, ..RelationInput::default() })?;
            Payload::Checked { prepared, intent_digest: format!("{:x}", Sha256::digest(intent)) }
        };
        let plan = CachedPlan { base, compared: Box::new(compared), relink_by_designator, selection, removal_safety, payload };
        if matches!(&plan.payload, Payload::Checked { .. }) {
            #[cfg(test)]
            relations::probes::hit(relations::probes::Op::CheckedReportBound);
            plan.report().check_bound()?;
            #[cfg(test)]
            relations::probes::hit(relations::probes::Op::RetainChecked);
        }
        self.update_plan = Some(ReviewSlot::Eco(plan));
        Ok(())
    }

    /// Validate the capability, exclusions, mass-removal confirmation and both relation
    /// consent sets before building or publishing a physical candidate. Checked full Apply
    /// publishes only its retained candidate; a missing confirmation leaves the plan usable.
    pub(crate) fn apply_board_update(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let token = plan_token(params)?;
        let excluded = params.get("exclude_changes").map(excluded_changes).transpose()?;
        let target = self.open_project()?.resolve_board(params.get("board").and_then(Value::as_str))?;
        let Some(ReviewSlot::Eco(plan)) = &self.update_plan else {
            return Err(CommandError::Unavailable("unknown or replaced board update preview; preview again".into()));
        };
        if plan.base.token != token {
            return Err(CommandError::Unavailable("unknown or replaced board update preview; preview again".into()));
        }
        if !plan.matches(self) || plan.base.target != target {
            return Err(CommandError::Unavailable("board update preview is stale; preview again".into()));
        }
        if let Some(excluded) = &excluded {
            plan.selection.validate_excluded(excluded).map_err(CommandError::InvalidParams)?;
        }
        let ComparedUpdate { accepted, proposed, changes, has_relinks } = &*plan.compared;
        if excluded.is_none() && matches!(&plan.payload, Payload::Blocked) {
            let refusal = changes.blockers.first().map_or_else(
                || "resolve the preview's package blockers and preview again".to_owned(),
                |blocker| blocker.refusal("resolve the preview's package blockers and preview again"),
            );
            return Err(CommandError::Unavailable(refusal));
        }
        let safety = &plan.removal_safety;
        let removals = excluded.as_ref().map_or(safety.unblocked_removals, |ids| safety.selected_removals(ids));
        if removals > safety.limit && params.get("confirm_removals").and_then(Value::as_bool) != Some(true) {
            return Err(CommandError::InvalidParams(format!(
                "Board update would remove {removals} of {} accepted parts (limit {}). Exclude removals or explicitly set confirm_removals to true.",
                safety.accepted_parts, safety.limit
            )));
        }
        let effective_full = excluded.as_ref().is_none_or(|ids| (0..plan.selection.choices.len()).all(|row| plan.selection.includes(row, ids)));
        match &plan.payload {
            Payload::NoOp => {
                Disclosure::default().consent(params, true)?;
                self.update_plan = None;
                return Ok(());
            }
            Payload::Checked { prepared, .. } if effective_full => {
                prepared.disclosure.consent(params, true)?;
                let Some(ReviewSlot::Eco(CachedPlan { payload: Payload::Checked { prepared, .. }, .. })) = self.update_plan.take() else {
                    return Err(relations::commands::stale());
                };
                self.publish(prepared);
                return Ok(());
            }
            Payload::LegacyLazy => {
                Disclosure::default().consent(params, true)?;
                if plan.base.snapshot.board.relations.is_some() {
                    return Err(relations::commands::stale());
                }
            }
            Payload::Blocked | Payload::Checked { .. } => {
                Disclosure::default().consent(params, true)?;
            }
        }
        let next = if *has_relinks {
            let empty = BTreeSet::new();
            let Some(next) = plan.accept_relinks(excluded.as_ref().unwrap_or(&empty)).map_err(CommandError::InvalidParams)? else {
                self.update_plan = None;
                return Ok(());
            };
            Ok(next)
        } else if let Some(excluded) = &excluded {
            let selected = plan.selection.baseline(accepted, proposed, changes, excluded).map_err(CommandError::InvalidParams)?;
            match selected {
                Some(selected) if selected == *proposed => apply_candidate(&plan.base.snapshot, accepted, &selected).map(|(next, _)| next),
                Some(selected) => apply_selected_candidate(&plan.base.snapshot, accepted, &selected, true, &BTreeMap::new()),
                None => {
                    self.update_plan = None;
                    return Ok(());
                }
            }
        } else {
            apply_candidate(&plan.base.snapshot, accepted, proposed).map(|(next, _)| next)
        }
        .map_err(CommandError::InvalidParams)?;
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::CandidateEncode);
        crate::persistence::encode_documents(Arc::new(next.clone())).map_err(CommandError::InvalidParams)?;
        self.change_pre_encoded(next)?;
        Ok(())
    }

    /// Run the shared Apply command, then re-compare the actual post-Apply state.
    /// The outer error means Apply failed; the inner error means Apply succeeded
    /// but a complete re-compare was unavailable. No new plan or undo is created.
    pub fn apply_board_update_with_report(&mut self, params: &Value) -> Result<Result<BoardUpdateResidual, CommandError>, CommandError> {
        self.apply_board_update_with_budget(params, MAX_PREVIEW_BYTES)
    }

    /// Apply first, then enforce the report budget independently of the commit.
    fn apply_board_update_with_budget(
        &mut self,
        params: &Value,
        report_limit: usize,
    ) -> Result<Result<BoardUpdateResidual, CommandError>, CommandError> {
        let input = self.eco_plan().map(|plan| (plan.compared.proposed.source.clone(), plan.relink_by_designator));
        self.apply(APPLY_UPDATE, params)?;
        Ok(input
            .and_then(|(source, recover)| self.project().map(|project| (project, source, recover)))
            .ok_or_else(|| CommandError::Unavailable("board update comparison inputs are unavailable".into()))
            .and_then(|(project, source, recover)| {
                let compared = ComparedUpdate::new(project, source, recover)?;
                let report = compared.differences();
                serde_json::to_writer(ReportSize { bytes: 0, limit: report_limit }, &report)
                    .map_err(|_| CommandError::Unavailable(format!("remaining board changes exceed the {report_limit}-byte report budget")))?;
                Ok(BoardUpdateResidual(compared))
            }))
    }

    /// Apply with a bounded JSON residual. Clients can omit full project inspection
    /// without discarding the re-compare, keeping the response small on large designs.
    pub fn execute_board_update(&mut self, params: &Value, inspect: bool) -> Result<Value, CommandError> {
        self.execute_board_update_with_budget(params, inspect, MAX_PREVIEW_BYTES)
    }

    /// Distinguish a failed edit from a committed edit whose report exceeds the budget.
    fn execute_board_update_with_budget(&mut self, params: &Value, inspect: bool, report_limit: usize) -> Result<Value, CommandError> {
        let residual = self.apply_board_update_with_budget(params, report_limit)?;
        let report = match residual {
            Ok(residual) => {
                let differences = residual.differences();
                let mut report = json!(differences);
                if let Some(fields) = report.as_object_mut() {
                    fields.insert("status".into(), json!("compared"));
                    fields.insert("change_count".into(), json!(differences.change_count()));
                }
                report
            }
            Err(error) => json!({"status":"unavailable","reason":error.to_string()}),
        };
        let mut result = if inspect { self.inspect() } else { json!({"revision":self.revision}) };
        if let Some(fields) = result.as_object_mut() {
            fields.insert("board_update_residual".into(), report);
            return Ok(result);
        }
        Ok(json!({"revision":self.revision,"board_update_residual":report}))
    }

    /// Revoke only the named current capability. Cancel cannot delete another
    /// client's newer preview or make an authored edit appear undone.
    pub(crate) fn cancel_board_update(&mut self, params: &Value) -> Result<(), CommandError> {
        let token = plan_token(params)?;
        if !self.eco_plan().is_some_and(|plan| plan.base.token == token) {
            return Err(CommandError::Unavailable("unknown or replaced board update preview".into()));
        }
        self.update_plan = None;
        Ok(())
    }
}

/// Build the selected input, reversing only the skipped pairs. Changed nets
/// touching a pair share its choice; unchanged nets can retain either address.
fn accept_relinks(snapshot: &Project, compared: &ComparedUpdate, selection: &Selection, excluded: &BTreeSet<u32>) -> Result<Option<Project>, String> {
    let ComparedUpdate { accepted, proposed, changes, .. } = compared;
    let original = snapshot.board.baseline.as_deref().ok_or("relinked update requires the original accepted board baseline")?;
    let mut recovered = BTreeMap::new();
    let mut skipped = BTreeMap::new();
    for (row, change) in changes.components.iter().enumerate() {
        if let ComponentChange::Relinked { previous_part_instance, component } = *change {
            if selection.includes(row, excluded) {
                recovered.insert(previous_part_instance, component);
            } else {
                skipped.insert(component, previous_part_instance);
            }
        }
    }
    let selected = selection.baseline(accepted, proposed, changes, excluded)?;
    let Some(mut selected) = selected else { return Ok(None) };
    let preserve_intent = !skipped.is_empty() || selected != *proposed;
    relink::remap(&mut selected, &skipped);
    apply_selected_candidate(snapshot, original, &selected, preserve_intent, &recovered).map(Some)
}

/// Parse a unique set of positive preview-local IDs; membership is checked by the plan.
fn excluded_changes(ids: &Value) -> Result<BTreeSet<u32>, CommandError> {
    let ids = ids.as_array().ok_or_else(|| CommandError::InvalidParams("expected a board update exclusion list".into()))?;
    let excluded = ids.iter().filter_map(|id| u32::try_from(id.as_u64()?).ok().filter(|id| *id != 0)).collect::<BTreeSet<_>>();
    if excluded.len() != ids.len() {
        return Err(CommandError::InvalidParams("excluded change IDs must be unique positive integers".into()));
    }
    Ok(excluded)
}

/// Parse the opaque runtime capability without accepting project/object IDs as authority.
fn plan_token(params: &Value) -> Result<Uuid, CommandError> {
    params["plan_token"]
        .as_str()
        .and_then(|token| Uuid::parse_str(token).ok())
        .filter(|token| !token.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("invalid board update plan token".into()))
}

/// Count serialized output without retaining an oversized intermediate report.
struct ReportSize {
    bytes: usize,
    limit: usize,
}
impl Write for ReportSize {
    /// Stop before a preview could exceed the bounded complete-review response.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .filter(|size| *size <= self.limit)
            .ok_or_else(|| io::Error::other("complete preview exceeds 8 MiB"))?;
        Ok(bytes.len())
    }
    /// The size-only sink has no buffered output to publish.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
