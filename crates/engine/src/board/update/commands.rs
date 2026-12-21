//! Session-owned authority for bounded, nonpersistent board-update previews.

use super::{
    Baseline, ChangeChoice, ComponentChange, PartInstanceState, Preview, SourceCapture, apply_candidate, apply_candidate_for_preview,
    apply_selected_candidate, apply_selected_candidate_for_preview, preview_for_board, relink, require_unlocked_removals, selection::Selection,
};
use crate::{
    CommandError, Project, Session,
    board::relations::{self, Base, Choice, Disclosure, Prepared, RelationInput, ReviewSlot},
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
    accepted: Arc<Baseline>,
    proposed: Baseline,
    recovered: BTreeMap<u64, u64>,
    /// The review's matching mode, reused when Apply reports what is still different.
    relink_by_designator: bool,
    changes: Preview,
    selection: Selection,
    removal_safety: RemovalSafety,
    excluded: BTreeSet<u32>,
    /// Whether Preview received `exclude_changes` at all, even `[]`. Kept apart from the
    /// parsed set: naming the field on Preview or Apply is the caller's consent to apply
    /// only the unblocked changes of a blocked preview.
    partial_consent: bool,
    target: PlanTarget,
    remap_choices: Vec<Choice>,
    payload: Payload,
}

/// One native comparison between an accepted board and its current schematic.
/// It carries no apply authority: Preview adds a token, a post-Apply report does not.
#[derive(Debug)]
struct ComparedUpdate {
    accepted: Arc<Baseline>,
    proposed: Baseline,
    recovered: BTreeMap<u64, u64>,
    changes: Preview,
}

impl ComparedUpdate {
    /// Compare current inputs without mutating the project or creating a plan.
    fn new(project: &Project, source: SourceCapture, relink_by_designator: bool) -> Result<Self, CommandError> {
        let mut accepted = if let Some(baseline) = &project.board.baseline {
            Arc::clone(baseline)
        } else if project.board.footprints().is_empty() {
            let target = project.board_target().ok_or_else(|| CommandError::Unavailable("no physical board is available".into()))?;
            Arc::new(Baseline::empty(target.project, target.board, source.clone()).map_err(CommandError::InvalidParams)?)
        } else {
            return Err(CommandError::Unavailable(
                "Initialize the existing board's accepted baseline before previewing changes; its earlier accepted history is unavailable.".into(),
            ));
        };
        let mut desired = Baseline::current_choices(project);
        let recovered =
            if relink_by_designator && !accepted.components.is_empty() { relink::pairs(project, &accepted, &mut desired) } else { BTreeMap::new() };
        let proposed = Baseline::proposed(project, &desired, source).map_err(CommandError::InvalidParams)?;
        if !recovered.is_empty() {
            relink::remap(Arc::make_mut(&mut accepted), &recovered);
        }
        let mut changes = preview_for_board(&project.board, &accepted, &proposed).map_err(CommandError::InvalidParams)?;
        changes
            .components
            .extend(recovered.iter().map(|(&previous_part_instance, &component)| ComponentChange::Relinked { previous_part_instance, component }));
        Ok(Self { accepted, proposed, recovered, changes })
    }
}

/// The differences left after a successful Apply, detached from the session and
/// without a plan token or choice IDs.
#[derive(Debug)]
pub struct BoardUpdateResidual(ComparedUpdate);

impl BoardUpdateResidual {
    /// Borrow the remaining changes and part details as Preview reports them.
    pub fn differences(&self) -> BoardUpdateDifferences<'_> {
        let ComparedUpdate { accepted, proposed, changes, .. } = &self.0;
        BoardUpdateDifferences::new(accepted, proposed, changes)
    }
}

/// Changes and part details shared by a preview and a post-Apply report.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct BoardUpdateDifferences<'a> {
    /// Complete differences, including the reasons unresolved parts cannot be accepted.
    pub changes: &'a Preview,
    #[serde(rename = "component_details")]
    details: ComponentDetails<'a>,
}

impl<'a> BoardUpdateDifferences<'a> {
    fn new(accepted: &'a Baseline, proposed: &'a Baseline, changes: &'a Preview) -> Self {
        Self {
            changes,
            details: ComponentDetails { proposed: &proposed.components, accepted: &accepted.components, changes: &changes.components },
        }
    }

    /// Count component and net rows. Blockers explain rows and are not counted again.
    pub fn change_count(&self) -> usize {
        let Preview { components, removed_nets, added_nets, promoted_nets, .. } = self.changes;
        components.len() + removed_nets.len() + added_nets.len() + promoted_nets.len()
    }

    /// Resolve stable part metadata from the compared inputs, including parts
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

#[derive(Debug)]
enum PlanTarget {
    Full,
    Subset(Box<Baseline>),
    Empty,
}

#[derive(Debug)]
enum Payload {
    Blocked(String),
    NoOp,
    LegacyLazy,
    Checked { prepared: Prepared, intent_digest: String },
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
    /// Choices aligned with component changes, removed nets, added nets and promoted nets, in that order.
    pub change_choices: &'a [ChangeChoice],
    /// Safety information for the preview selection.
    pub removal_safety: &'a RemovalSafety,
    /// True when no package choice or placed-pad override blocks the update,
    /// including a no-op. Views use `changes.is_noop()`
    /// separately when displaying whether there is anything to accept.
    pub can_apply: bool,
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
    fn native(
        base: &Base,
        accepted: &'a Baseline,
        proposed: &'a Baseline,
        changes: &'a Preview,
        change_choices: &'a [ChangeChoice],
        removal_safety: &'a RemovalSafety,
    ) -> Self {
        let BoardUpdateDifferences { changes, details } = BoardUpdateDifferences::new(accepted, proposed, changes);
        Self {
            plan_token: base.token,
            revision: base.revision,
            project: proposed.project,
            board: proposed.board,
            source: &proposed.source,
            changes,
            change_choices,
            removal_safety,
            can_apply: changes.blockers.is_empty(),
            details,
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
            .map_err(|_| CommandError::Unavailable("board update preview is too large to review: complete preview exceeds 8 MiB".into()))
    }

    /// Borrow the reviewed changes and part details without this preview's authority.
    pub fn differences(&self) -> BoardUpdateDifferences<'a> {
        BoardUpdateDifferences { changes: self.changes, details: self.details }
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

/// An accepted part that would be removed by the reviewed selection.
#[derive(Debug, Serialize)]
pub struct RemovalPart {
    /// Reference from the accepted board, not the pending schematic.
    pub reference: String,
    /// Stable component address, independent of annotation.
    pub part_id: String,
    /// Preview-local dependency group, so callers can further narrow the selection.
    pub choice: u32,
}

/// One entry per selected removal, including accepted but unplaced parts.
#[derive(Debug, Serialize)]
pub struct RemovalSafety {
    /// Parts in the accepted predecessor.
    pub accepted_parts: usize,
    /// Greatest count permitted without explicit confirmation.
    pub limit: usize,
    /// Unblocked removals after preview exclusions.
    pub parts: Vec<RemovalPart>,
}

impl RemovalSafety {
    fn new(accepted: &Baseline, changes: &Preview, selection: &Selection, excluded: &BTreeSet<u32>, limit: Option<u32>) -> Self {
        let parts = changes
            .components
            .iter()
            .zip(&selection.choices)
            .filter_map(|(change, choice)| {
                let ComponentChange::Removed { component } = change else { return None };
                if choice.blocked_by.is_some() || excluded.contains(&choice.id) {
                    return None;
                }
                Some(RemovalPart {
                    reference: accepted.components[component].reference.clone(),
                    part_id: format!("component-{component}"),
                    choice: choice.id,
                })
            })
            .collect();
        Self { accepted_parts: accepted.components.len(), limit: limit.unwrap_or(super::DEFAULT_REMOVAL_LIMIT) as usize, parts }
    }

    /// Apply-time exclusions can narrow but never widen the preview selection.
    pub fn selected_parts<'a>(&'a self, excluded: &'a BTreeSet<u32>) -> impl Iterator<Item = &'a RemovalPart> {
        self.parts.iter().filter(move |part| !excluded.contains(&part.choice))
    }
}

impl CachedPlan {
    /// Require the exact immutable opening/input, not merely coincident UUIDs or revisions.
    fn matches(&self, session: &Session) -> bool {
        self.base.matches(session)
    }

    /// Borrow the complete report for size checking or explicit preview inspection.
    fn report(&self) -> BoardUpdatePreview<'_> {
        let mut report =
            BoardUpdatePreview::native(&self.base, &self.accepted, &self.proposed, &self.changes, &self.selection.choices, &self.removal_safety);
        if let Payload::Checked { prepared, intent_digest } = &self.payload {
            report.relation_detail = (!prepared.disclosure.is_empty()).then_some(&prepared.disclosure);
            report.candidate_digest = prepared.digest.as_deref();
            report.intent_digest = Some(intent_digest);
        }
        report
    }

    /// Return the checked relation disclosure shown by this preview, when present.
    fn preview_disclosure(&self) -> Option<&Disclosure> {
        match &self.payload {
            Payload::Checked { prepared, .. } => Some(&prepared.disclosure),
            _ => None,
        }
    }

    /// Return the baseline targeted by this preview, borrowing `proposed` for a full plan.
    fn target_baseline(&self) -> Option<&Baseline> {
        match &self.target {
            PlanTarget::Full => Some(&self.proposed),
            PlanTarget::Subset(subset) => Some(subset),
            PlanTarget::Empty => None,
        }
    }
}

impl Session {
    /// Store a non-default threshold on this board, without applying a pending plan.
    pub(crate) fn set_removal_limit(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let limit: u32 = serde_json::from_value(params["limit"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        let setting = (limit != super::DEFAULT_REMOVAL_LIMIT).then_some(limit);
        if project.board.removal_limit == setting {
            return Ok(());
        }
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).removal_limit = setting;
        self.change(next)
    }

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

    /// Identity of the currently active board-update preview, for summary cache invalidation.
    pub(crate) fn board_update_plan_token(&self) -> Option<Uuid> {
        self.eco_plan().map(|plan| plan.base.token)
    }

    /// Publish a small preview summary in ordinary inspection, avoiding repeated
    /// full net membership responses after unrelated inspect operations.
    pub fn board_update_summary(&self) -> Option<Value> {
        let plan = self.eco_plan()?;
        Some(json!({"plan_token":plan.base.token,"board":plan.proposed.board,"revision":plan.base.revision,
            "component_changes":plan.changes.components.len(),"removed_nets":plan.changes.removed_nets.len(),
            "added_nets":plan.changes.added_nets.len(),"promoted_nets":plan.changes.promoted_nets.len(),
            "blockers":plan.changes.blockers,"can_apply":plan.changes.blockers.is_empty()}))
    }

    /// Replace the one runtime preview only after its immutable input, complete
    /// diff, report bound and fresh capability have all been validated.
    pub(crate) fn preview_board_update(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let choices = relations::choices(params.get("remap_choices"))?;
        let requested = params.get("exclude_changes").map(parse_exclude_changes).transpose()?;
        let partial_consent = requested.is_some();
        let excluded = requested.unwrap_or_default();
        let source = super::capture_source(&snapshot)?;
        let relink_by_designator = match params.get("relink_by_designator") {
            None => false,
            Some(Value::Bool(enabled)) => *enabled,
            Some(_) => return Err(CommandError::InvalidParams("`relink_by_designator` must be a boolean".into())),
        };
        let ComparedUpdate { accepted, proposed, recovered, changes } = ComparedUpdate::new(&snapshot, source, relink_by_designator)?;
        let has_relinks = !recovered.is_empty();
        let selection = Selection::new(&accepted, &proposed, &changes).map_err(CommandError::InvalidParams)?;
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::EcoDiff);
        let base = Base::new(self, snapshot.clone(), target)?;
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::NativeReportBound);
        let removal_safety = RemovalSafety::new(&accepted, &changes, &selection, &excluded, snapshot.board.removal_limit);
        BoardUpdatePreview::native(&base, &accepted, &proposed, &changes, &selection.choices, &removal_safety).check_bound()?;
        // The default review covers exactly the GUI's checked, unblocked rows.
        // Keep the report available even if those rows cannot be accepted together:
        // the user can still exclude more changes or resolve a blocker.
        let (plan_target, payload) = if has_relinks || !excluded.is_empty() || !changes.blockers.is_empty() {
            let selected = selection.baseline(&accepted, &proposed, &changes, &excluded);
            let payload = match &selected {
                Err(reason) if !excluded.is_empty() => return Err(CommandError::InvalidParams(reason.clone())),
                Err(reason) => Payload::Blocked(reason.clone()),
                Ok(None) if excluded.is_empty() && choices.is_empty() => {
                    let message = "resolve the preview's package blockers and preview again";
                    Payload::Blocked(changes.blockers.first().map_or_else(|| message.to_owned(), |blocker| blocker.refusal(message)))
                }
                Ok(None) => {
                    if !choices.is_empty() {
                        return Err(CommandError::InvalidParams("a no-op board update cannot stage remaps".into()));
                    }
                    Payload::NoOp
                }
                Ok(Some(_)) if snapshot.board.relations.is_none() && choices.is_empty() => Payload::LegacyLazy,
                Ok(Some(selected)) => {
                    use sha2::{Digest, Sha256};
                    let mut key = json!({
                        "project": target.project,
                        "board": target.board,
                        "source": proposed.source,
                        "choices": &choices,
                        "exclude_changes": excluded,
                    });
                    if has_relinks {
                        key["relinks"] = json!(recovered);
                    }
                    let intent = serde_json::to_vec(&key).map_err(relations::commands::invalid)?;
                    let next = if has_relinks {
                        relink::candidate(&snapshot, selected, &recovered, false).map_err(CommandError::InvalidParams)?
                    } else if selected == &proposed {
                        apply_candidate_for_preview(&snapshot, &accepted, &proposed).map_err(CommandError::InvalidParams)?
                    } else {
                        apply_selected_candidate_for_preview(&snapshot, &accepted, selected).map_err(CommandError::InvalidParams)?
                    };
                    let input = RelationInput { review: true, choices: choices.clone(), ..RelationInput::default() };
                    match self.prepare_with(next, &input) {
                        Ok(prepared) => Payload::Checked { prepared, intent_digest: format!("{:x}", Sha256::digest(intent)) },
                        Err(error) if excluded.is_empty() => Payload::Blocked(error.to_string()),
                        Err(error) => return Err(error),
                    }
                }
            };
            let plan_target = match selected.ok().flatten() {
                None => PlanTarget::Empty,
                Some(selected) if !has_relinks && selected == proposed => PlanTarget::Full,
                Some(selected) => PlanTarget::Subset(Box::new(selected)),
            };
            (plan_target, payload)
        } else if changes.is_noop() {
            if !choices.is_empty() {
                return Err(CommandError::InvalidParams("a no-op board update cannot stage remaps".into()));
            }
            (PlanTarget::Empty, Payload::NoOp)
        } else if snapshot.board.relations.is_none() && choices.is_empty() {
            (PlanTarget::Full, Payload::LegacyLazy)
        } else {
            use sha2::{Digest, Sha256};
            let intent = serde_json::to_vec(&json!({"project":target.project,"board":target.board,"source":proposed.source,"choices":&choices}))
                .map_err(relations::commands::invalid)?;
            let next = apply_candidate_for_preview(&snapshot, &accepted, &proposed).map_err(CommandError::InvalidParams)?;
            let prepared = self.prepare_with(next, &RelationInput { review: true, choices: choices.clone(), ..RelationInput::default() })?;
            (PlanTarget::Full, Payload::Checked { prepared, intent_digest: format!("{:x}", Sha256::digest(intent)) })
        };
        let plan = CachedPlan {
            base,
            accepted,
            proposed,
            recovered,
            relink_by_designator,
            changes,
            selection,
            removal_safety,
            excluded,
            partial_consent,
            target: plan_target,
            remap_choices: choices,
            payload,
        };
        if matches!(&plan.payload, Payload::Checked { .. }) {
            #[cfg(test)]
            relations::probes::hit(relations::probes::Op::CheckedReportBound);
            plan.report().check_bound()?;
            #[cfg(test)]
            relations::probes::hit(relations::probes::Op::RetainChecked);
        }
        self.update_plan = Some(ReviewSlot::Eco(Box::new(plan)));
        Ok(())
    }

    /// Validate the exact review, consent sets and optional exclusion list. Checked Apply
    /// publishes only its retained candidate; selective subsets and LegacyLazy derive a physical
    /// candidate on Apply. A preview with blockers applies only part of the update, so it
    /// needs `exclude_changes` (even `[]`) on Preview or Apply; without it Apply refuses and
    /// changes nothing, as an all-or-nothing update would.
    pub(crate) fn apply_board_update(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let token = plan_token(params)?;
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
        let requested = params.get("exclude_changes").map(parse_exclude_changes).transpose()?;
        let partial_consent = plan.partial_consent || requested.is_some();
        let extra = requested.unwrap_or_default();
        let safety = &plan.removal_safety;
        let removals = safety.selected_parts(&extra).count();
        if removals > safety.limit && params.get("confirm_removals").and_then(Value::as_bool) != Some(true) {
            return Err(CommandError::InvalidParams(format!(
                "Board update would remove {removals} of {} accepted parts (limit {}). Exclude removals or explicitly set confirm_removals to true.",
                safety.accepted_parts, safety.limit
            )));
        }
        if !extra.is_empty() {
            let mut excluded = extra;
            // Apply may narrow the reviewed selection, never restore a row deferred by this token.
            excluded.extend(&plan.excluded);
            let selected = plan.selection.baseline(&plan.accepted, &plan.proposed, &plan.changes, &excluded).map_err(CommandError::InvalidParams)?;
            if matches!(plan.payload, Payload::Blocked(_)) || selected.as_ref() != plan.target_baseline() {
                match selected {
                    None => {
                        Disclosure::default().consent(params, true)?;
                        self.update_plan = None;
                        return Ok(());
                    }
                    Some(selected) => {
                        if plan.base.snapshot.board.relations.is_none() {
                            Disclosure::default().consent(params, true)?;
                        }
                        let next = if !plan.recovered.is_empty() {
                            relink::candidate(&plan.base.snapshot, &selected, &plan.recovered, true).map_err(CommandError::InvalidParams)?
                        } else if selected == plan.proposed {
                            apply_candidate(&plan.base.snapshot, &plan.accepted, &plan.proposed).map_err(CommandError::InvalidParams)?.0
                        } else {
                            apply_selected_candidate(&plan.base.snapshot, &plan.accepted, &selected).map_err(CommandError::InvalidParams)?
                        };
                        let prepared = self.prepare_with_board_check(
                            next,
                            &RelationInput { narrowed: true, choices: plan.remap_choices.clone(), ..RelationInput::default() },
                            false,
                        )?;
                        prepared.disclosure.consent_from_preview(plan.preview_disclosure(), params)?;
                        if prepared.digest.is_none() {
                            #[cfg(test)]
                            relations::probes::hit(relations::probes::Op::CandidateEncode);
                            crate::persistence::encode_documents(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
                        }
                        self.publish(prepared);
                        return Ok(());
                    }
                }
            }
        }
        match &plan.payload {
            Payload::Blocked(reason) => return Err(CommandError::Unavailable(reason.clone())),
            // Only the blocked rows would stay pending, but the caller never asked for a subset.
            _ if !partial_consent && !plan.changes.blockers.is_empty() => {
                return Err(CommandError::Unavailable(partial_refusal(&plan.changes)));
            }
            Payload::Checked { prepared, .. } => {
                let Some(target) = plan.target_baseline() else {
                    return Err(relations::commands::stale());
                };
                require_unlocked_removals(&plan.base.snapshot, &plan.accepted, target).map_err(CommandError::InvalidParams)?;
                prepared.disclosure.consent(params, true)?;
                let Some(ReviewSlot::Eco(plan)) = self.update_plan.take() else {
                    return Err(relations::commands::stale());
                };
                let Payload::Checked { prepared, .. } = plan.payload else {
                    return Err(relations::commands::stale());
                };
                self.publish(prepared);
            }
            Payload::LegacyLazy => {
                Disclosure::default().consent(params, true)?;
                if plan.base.snapshot.board.relations.is_some() {
                    return Err(relations::commands::stale());
                }
                match &plan.target {
                    PlanTarget::Full => {
                        let (next, _) = apply_candidate(&plan.base.snapshot, &plan.accepted, &plan.proposed).map_err(CommandError::InvalidParams)?;
                        #[cfg(test)]
                        relations::probes::hit(relations::probes::Op::CandidateEncode);
                        crate::persistence::encode_documents(Arc::new(next.clone())).map_err(CommandError::InvalidParams)?;
                        self.change(next)?;
                    }
                    PlanTarget::Subset(subset) => {
                        let next = if plan.recovered.is_empty() {
                            apply_selected_candidate(&plan.base.snapshot, &plan.accepted, subset)
                        } else {
                            relink::candidate(&plan.base.snapshot, subset, &plan.recovered, true)
                        }
                        .map_err(CommandError::InvalidParams)?;
                        let prepared = self.prepare_with_board_check(next, &RelationInput::default(), false)?;
                        prepared.disclosure.require_no_decisions()?;
                        if prepared.digest.is_none() {
                            #[cfg(test)]
                            relations::probes::hit(relations::probes::Op::CandidateEncode);
                            crate::persistence::encode_documents(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
                        }
                        self.publish(prepared);
                    }
                    PlanTarget::Empty => return Err(relations::commands::stale()),
                }
            }
            Payload::NoOp => {
                Disclosure::default().consent(params, true)?;
                self.update_plan = None;
            }
        }
        Ok(())
    }

    /// Report, before Apply runs with `params`, whether it would bring the board fully in line
    /// with the schematic and how many preview rows it would leave pending: the blocked rows
    /// and those excluded by Preview or by these params. `None` when `params` do not name the
    /// current preview or carry an invalid exclusion list; Apply then refuses anyway.
    fn board_update_apply_outcome(&self, params: &Value) -> Option<Value> {
        let plan = self.eco_plan().filter(|plan| plan_token(params).is_ok_and(|token| token == plan.base.token))?;
        let excluded = params.get("exclude_changes").map(parse_exclude_changes).transpose().ok()?.unwrap_or_default();
        let remaining = plan
            .selection
            .choices
            .iter()
            .filter(|choice| choice.blocked_by.is_some() || plan.excluded.contains(&choice.id) || excluded.contains(&choice.id))
            .count();
        Some(json!({"complete":remaining == 0,"remaining_changes":remaining}))
    }

    /// Run the shared Apply command, then compare the resulting board with the schematic.
    /// The outer error means Apply failed. The inner error means Apply succeeded but the
    /// comparison is unavailable. This creates neither a new plan nor another undo step.
    pub fn apply_board_update_with_report(&mut self, params: &Value) -> Result<Result<BoardUpdateResidual, CommandError>, CommandError> {
        self.apply_board_update_with_budget(params, MAX_PREVIEW_BYTES)
    }

    /// Apply first, then enforce the report budget independently of the commit.
    fn apply_board_update_with_budget(
        &mut self,
        params: &Value,
        report_limit: usize,
    ) -> Result<Result<BoardUpdateResidual, CommandError>, CommandError> {
        let input = self.eco_plan().map(|plan| (plan.proposed.source.clone(), plan.relink_by_designator));
        self.apply(APPLY_UPDATE, params)?;
        Ok(input
            .zip(self.project())
            .ok_or_else(|| CommandError::Unavailable("board update comparison inputs are unavailable".into()))
            .and_then(|((source, relink_by_designator), project)| {
                let compared = BoardUpdateResidual(ComparedUpdate::new(project, source, relink_by_designator)?);
                serde_json::to_writer(ReportSize { bytes: 0, limit: report_limit }, &compared.differences())
                    .map_err(|_| CommandError::Unavailable(format!("remaining board changes exceed the {report_limit}-byte report budget")))?;
                Ok(compared)
            }))
    }

    /// Apply, then add `board_update_result` and `board_update_residual` to the reply built by `reply`.
    pub(crate) fn execute_board_update(&mut self, params: &Value, reply: impl FnOnce(&Self) -> Value) -> Result<Value, CommandError> {
        self.execute_board_update_with_budget(params, reply, MAX_PREVIEW_BYTES)
    }

    /// Distinguish a failed edit from a committed edit whose comparison is unavailable.
    fn execute_board_update_with_budget(
        &mut self,
        params: &Value,
        reply: impl FnOnce(&Self) -> Value,
        report_limit: usize,
    ) -> Result<Value, CommandError> {
        let outcome = self.board_update_apply_outcome(params);
        let residual = match self.apply_board_update_with_budget(params, report_limit)? {
            Ok(residual) => {
                let differences = residual.differences();
                let mut report = json!(differences);
                report["status"] = json!("compared");
                report["change_count"] = json!(differences.change_count());
                report
            }
            Err(error) => json!({"status":"unavailable","reason":error.to_string()}),
        };
        let mut result = reply(self);
        result["board_update_result"] = outcome.unwrap_or(Value::Null);
        result["board_update_residual"] = residual;
        Ok(result)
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

/// Parse the opaque runtime capability without accepting project/object IDs as authority.
fn plan_token(params: &Value) -> Result<Uuid, CommandError> {
    params["plan_token"]
        .as_str()
        .and_then(|token| Uuid::parse_str(token).ok())
        .filter(|token| !token.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("invalid board update plan token".into()))
}

/// Explain why Apply without `exclude_changes` on either call refuses a blocked preview, and
/// how to accept its unblocked changes instead.
fn partial_refusal(changes: &Preview) -> String {
    let message = "Resolve the preview's package blockers and preview again.";
    let reason = changes.blockers.first().map_or_else(|| message.to_owned(), |blocker| blocker.refusal(message));
    format!("{reason} Pass exclude_changes to Preview or Apply (an empty list is enough) to apply only the unblocked changes.")
}

/// Validate an explicit list of unique positive preview-local choice IDs.
pub(crate) fn parse_exclude_changes(value: &Value) -> Result<BTreeSet<u32>, CommandError> {
    let ids = value.as_array().ok_or_else(|| CommandError::InvalidParams("expected a board update exclusion list".into()))?;
    // JSON Schema integers include 1.0. The entire u32 range is exact in f64.
    let excluded = ids
        .iter()
        .filter_map(Value::as_f64)
        .filter(|n| n.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(n))
        .map(|n| n as u32)
        .collect::<BTreeSet<_>>();
    if excluded.len() != ids.len() {
        return Err(CommandError::InvalidParams("excluded change IDs must be unique positive integers".into()));
    }
    Ok(excluded)
}

/// Count serialized output without retaining an oversized intermediate report.
struct ReportSize {
    bytes: usize,
    limit: usize,
}
impl Write for ReportSize {
    /// Stop before a report could exceed its byte limit.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .filter(|size| *size <= self.limit)
            .ok_or_else(|| io::Error::other("report exceeds its byte limit"))?;
        Ok(bytes.len())
    }
    /// The size-only sink has no buffered output to publish.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
