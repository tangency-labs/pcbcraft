//! Explicit acceptance of reviewed native footprint revisions: one instance, or a reviewed batch
//! applied together as one edit.
use super::{FootprintUpdate, footprint_update};
use crate::{
    Command, CommandError, Param, ParamKind, Project, Session,
    board::{
        assignment::Assignment,
        parse_mapping,
        work::{Progress, Source},
    },
    library::{
        parts::mapping,
        sources::{Catalog, matches_pinned},
    },
    part_instances::{Selection, storage},
    persistence::DocumentsEncoder,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

pub const APPLY_FOOTPRINT_REVISION: &str = "pcb.apply_footprint_revision";
pub(crate) const COMMAND: Command = Command {
    id: APPLY_FOOTPRINT_REVISION,
    title: "Apply Reviewed Footprint Revision",
    summary: "Accept a complete footprint revision preview and an explicit terminal map for one instance. Keep existing tracks and vias in place; undo the replacement in one step.",
    params: &[
        Param { required: true, ..crate::BOARD },
        Param { name: "part_instance", required: true, summary: "Placed part instance ID from the preview", kind: ParamKind::Text },
        crate::EXPECTED_REVISION,
        Param { name: "acceptance", required: true, summary: "Digest from the unfiltered preview", kind: ParamKind::LibraryDigest },
        Param { name: "mapping", required: true, summary: "Complete reviewed terminal-to-pad mapping", kind: ParamKind::FootprintMapping },
        Param { name: "unconnected_pads", required: false, summary: "Explicit non-electrical pad IDs", kind: ParamKind::UnconnectedPads },
    ],
};

/// The command that applies several reviewed footprint revisions on one board as one edit and
/// one Undo step: each update is checked as [`APPLY_FOOTPRINT_REVISION`] checks it, and a refusal
/// of any names it as `Update N (part-instance):` and applies none.
pub const APPLY_FOOTPRINT_REVISIONS: &str = "pcb.apply_footprint_revisions";
/// The most reviewed footprint revisions one batch applies.
pub const MAX_FOOTPRINT_REVISIONS: usize = 1024;
pub(crate) const BATCH_COMMAND: Command = Command {
    id: APPLY_FOOTPRINT_REVISIONS,
    title: "Apply Reviewed Footprint Revisions",
    summary: "Accept several footprint revision previews of one board together: each update gives what pcb.apply_footprint_revision takes for one instance. Every update is checked against the same project; if any fails, nothing is applied and the error names it. Keep existing tracks and vias in place; undo the whole batch in one step.",
    params: &[
        Param { required: true, ..crate::BOARD },
        crate::EXPECTED_REVISION,
        Param {
            name: "updates",
            required: true,
            summary: "1 to 1024 reviewed updates, each {part_instance, acceptance, mapping, unconnected_pads?} from one unfiltered library.preview_footprint_revision, for distinct part instances",
            kind: ParamKind::FootprintRevisionUpdates,
        },
    ],
};

/// Whether `command` applies reviewed footprint revisions: one, or a batch.
pub fn is_footprint_revision(command: &str) -> bool {
    command == APPLY_FOOTPRINT_REVISION || command == APPLY_FOOTPRINT_REVISIONS
}

/// The schema of one batch's `updates`: the single command's per-instance parameters.
pub(crate) fn updates_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_FOOTPRINT_REVISIONS,"items":{"type":"object","additionalProperties":false,
        "required":["part_instance","acceptance","mapping"],
        "properties":{"part_instance":{"type":"string"},"acceptance":ParamKind::LibraryDigest.schema(),
            "mapping":ParamKind::FootprintMapping.schema(),"unconnected_pads":ParamKind::UnconnectedPads.schema()}}})
}

/// A refusal of a batch's `updates` from [`validate_updates`]: about the whole list, which the
/// parameter check reports under the `updates` name, or about one update, whose message
/// already names it as `Update N (part-instance): ...` and is reported as it is.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UpdatesRefusal {
    List(&'static str),
    Update(String),
}

/// Check a batch's `updates` for catalog validation: 1 to [`MAX_FOOTPRINT_REVISIONS`] objects
/// with exactly the per-instance members, each valid as the single command's parameter. A
/// refusal about one update names its number and part instance (empty when that is missing).
/// An oversized `mapping` or `unconnected_pads` gets the single command's capacity reason (for
/// example the 128-pad limit of one terminal) before its syntax is checked.
pub(crate) fn validate_updates(value: &Value) -> Result<(), UpdatesRefusal> {
    let items = value
        .as_array()
        .filter(|items| (1..=MAX_FOOTPRINT_REVISIONS).contains(&items.len()))
        .ok_or(UpdatesRefusal::List("must list 1 to 1024 reviewed updates"))?;
    for (index, item) in items.iter().enumerate() {
        let instance = item["part_instance"].as_str().unwrap_or_default();
        let refuse = |message: &str| UpdatesRefusal::Update(format!("{}{message}", update_prefix(index, instance)));
        let item = item.as_object().ok_or_else(|| refuse("an update must be an object"))?;
        if item.keys().any(|key| !matches!(key.as_str(), "part_instance" | "acceptance" | "mapping" | "unconnected_pads")) {
            return Err(refuse("an update takes part_instance, acceptance, mapping and unconnected_pads"));
        }
        if !item.get("part_instance").is_some_and(Value::is_string) {
            return Err(refuse("an update needs a part_instance"));
        }
        let check = |name: &str, kind: ParamKind, value: &Value| match kind.footprint_size_error(value) {
            Some(message) => Err(refuse(&format!("`{name}` {message}"))),
            None => kind.validate(value).map_err(|message| refuse(&format!("`{name}` {message}"))),
        };
        for (name, kind) in [("acceptance", ParamKind::LibraryDigest), ("mapping", ParamKind::FootprintMapping)] {
            check(name, kind, item.get(name).ok_or_else(|| refuse("an update needs acceptance and mapping"))?)?;
        }
        if let Some(pads) = item.get("unconnected_pads") {
            check("unconnected_pads", ParamKind::UnconnectedPads, pads)?;
        }
    }
    Ok(())
}

/// The acceptance digest authorizes the footprint revision, not a relation loss or remap.
pub(crate) const WOULD_LOSE: &str = "This footprint revision would lose board relation references. \
    Delete the relations listed in the details, apply the revision, then add them again.";
pub(crate) const REMAP_REQUIRED: &str = "This footprint revision changes the definition that board relations reference. \
    Delete the relations listed in the details, apply the revision, then add them again.";

/// Work against one immutable project and catalog. The editor captures this job without
/// resolving library inventory, copying the board, or running a save encoder.
pub struct FootprintRevisionJob {
    /// [`APPLY_FOOTPRINT_REVISION`] or [`APPLY_FOOTPRINT_REVISIONS`].
    command: &'static str,
    source: Source,
    catalog: Arc<Catalog>,
    defer_net_reconciliation: bool,
    relation_stage: crate::board::relations::RelationStage,
    params: Value,
    /// The updates applied so far, while the candidate is built a few updates per step.
    building: Option<Box<Building>>,
    /// How many updates the job applies, once [`Self::start_building`] has listed them.
    update_count: usize,
    pending: Option<(Arc<Project>, u64, DocumentsEncoder, ModelRefusals)>,
    result: Option<Result<PreparedFootprintRevision, CommandError>>,
    done: bool,
}

/// Budget units one reviewed update costs, against the encoder's record units: a step of
/// 256 units applies 8 updates, and any step applies at least one.
const UPDATE_UNITS: usize = 32;

/// A candidate part-way through its updates. It's dropped with the job, so cancelling between
/// steps leaves the session and its history untouched.
struct Building {
    /// The catalog the reviews were made against, with the project's local library drafts.
    catalog: Arc<Catalog>,
    /// Each update's per-instance parameters, in request order.
    updates: Vec<Value>,
    /// The index of the next update to apply.
    next: usize,
    /// The captured project with updates `..next` applied.
    candidate: Project,
    /// Whether an applied update changed a part instance's native selection.
    pins_changed: bool,
    /// The placed footprint each applied update replaced, in update order.
    footprints: Vec<u64>,
}

/// A candidate that passed the complete shared transaction and persistence checks.
pub struct PreparedFootprintRevision {
    command: &'static str,
    source: Source,
    catalog: Arc<Catalog>,
    candidate: Arc<Project>,
    highest: u64,
    params: Value,
    /// Why models the revision newly pins could not be embedded, for the published edit's warnings.
    model_refusals: ModelRefusals,
}

type ModelRefusals = Vec<(crate::library::parts::Reference, String)>;

impl Session {
    /// Check session scope and shared command parameters, then capture immutable authority for
    /// native hosts. A read-only session is refused before any parameter is interpreted.
    pub fn prepare_footprint_revision(&self, params: &Value) -> Result<FootprintRevisionJob, CommandError> {
        self.prepare_footprint_revisions(APPLY_FOOTPRINT_REVISION, params)
    }

    /// [`Self::prepare_footprint_revision`] for `command`, [`APPLY_FOOTPRINT_REVISION`] or
    /// [`APPLY_FOOTPRINT_REVISIONS`]; any other command is refused as unknown.
    pub fn prepare_footprint_revisions(&self, command: &str, params: &Value) -> Result<FootprintRevisionJob, CommandError> {
        let command = footprint_command(command)?;
        self.authorize_command(command)?;
        self.refuse_stale(command, params)?;
        self.validate_project_command(command, params)?;
        self.footprint_revision_job(command, params)
    }

    /// Publish one validated edit, a single revision or a whole batch, after rechecking session
    /// scope; a different project, opening, revision or catalog refuses it.
    pub fn commit_footprint_revision(&mut self, edit: PreparedFootprintRevision) -> Result<u64, CommandError> {
        self.authorize_command(edit.command)?;
        self.install_footprint_revision(&edit)?;
        self.report_committed(edit.command, &edit.params);
        Ok(self.revision())
    }

    /// Capture the validated project and catalog by pointer without visiting board records.
    fn footprint_revision_job(&self, command: &'static str, params: &Value) -> Result<FootprintRevisionJob, CommandError> {
        self.check_revision(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        let effective =
            snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("The resolved board is unavailable.".into()))?.effective_rules();
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
            effective,
        };
        Ok(FootprintRevisionJob {
            command,
            source,
            catalog: self.libraries.clone(),
            defer_net_reconciliation: self.defer_net_reconciliation,
            relation_stage: self.relation_stage,
            params: params.clone(),
            building: None,
            update_count: 0,
            pending: None,
            result: None,
            done: false,
        })
    }

    /// Check project and catalog authority before changing the shared history.
    fn install_footprint_revision(&mut self, edit: &PreparedFootprintRevision) -> Result<(), CommandError> {
        if !edit.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if !Arc::ptr_eq(&edit.catalog, &self.libraries) {
            return Err(invalid("Library catalog changed during footprint preparation; preview again."));
        }
        // Only a published revision reports its refusals; a canceled job never reaches here.
        *self.model_refusals.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = edit.model_refusals.clone();
        self.publish_change(edit.candidate.clone(), edit.highest);
        Ok(())
    }

    /// Headless execution drains the same job. The enclosing command records the edit once.
    pub(crate) fn apply_footprint_revision(&mut self, params: &Value) -> Result<(), CommandError> {
        self.apply_footprint_revisions(APPLY_FOOTPRINT_REVISION, params)
    }

    /// [`Self::apply_footprint_revision`] for `command`: one revision or a whole batch, published
    /// as one edit, or nothing when any update is refused.
    pub(crate) fn apply_footprint_revisions(&mut self, command: &'static str, params: &Value) -> Result<(), CommandError> {
        let mut job = self.footprint_revision_job(command, params)?;
        while !job.step(256) {}
        let edit = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Footprint preparation did not complete.".into()))?;
        self.install_footprint_revision(&edit)
    }
}

impl FootprintRevisionJob {
    /// Snapshot authority for the host's queue. Catalog authority is checked at commit too.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Report completed phases, not an estimated time to completion: each applied update, then
    /// the save-limit check. Before the updates are listed the total is 1.
    pub fn progress(&self) -> Progress {
        let total = self.update_count + 1;
        let (stage, completed) = if self.done {
            ("Prepared footprint revision", total)
        } else if self.pending.is_some() {
            ("Checking project save limits", self.update_count)
        } else if let Some(building) = &self.building {
            ("Applying reviewed footprint revisions", building.next)
        } else {
            ("Preparing footprint revision", 0)
        };
        Progress { stage, completed, total }
    }

    /// Construct the candidate once on the worker, then check the final documents in batches.
    /// No result is published if preparation or the exact encoder rejects it.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.done || budget == 0 {
            return self.done;
        }
        match self.advance(budget) {
            Ok(None) => return false,
            Ok(Some(edit)) => self.result = Some(Ok(edit)),
            Err(error) => self.result = Some(Err(error)),
        }
        self.building = None;
        self.pending = None;
        self.done = true;
        true
    }

    /// Take the validated result or refusal once. Dropping the job never edits the session.
    pub fn take_result(&mut self) -> Result<Option<PreparedFootprintRevision>, CommandError> {
        self.result.take().transpose()
    }

    /// Apply the updates a few per step, then encode the candidate in batches, yielding between
    /// steps so a host can cancel. Return a candidate only after the final encode batch.
    fn advance(&mut self, budget: usize) -> Result<Option<PreparedFootprintRevision>, CommandError> {
        if let Some((_, _, encoder, _)) = &mut self.pending {
            if encoder.step(budget).map_err(CommandError::InvalidParams)?.is_none() {
                return Ok(None);
            }
            let (candidate, highest, _, model_refusals) =
                self.pending.take().ok_or_else(|| CommandError::Unavailable("The encoded footprint candidate is unavailable.".into()))?;
            return Ok(Some(PreparedFootprintRevision {
                command: self.command,
                source: self.source.clone(),
                catalog: self.catalog.clone(),
                candidate,
                highest,
                params: std::mem::take(&mut self.params),
                model_refusals,
            }));
        }
        let project = self.source.snapshot.clone();
        let mut building = match self.building.take() {
            Some(building) => building,
            None => {
                let building = self.start_building(&project)?;
                self.update_count = building.updates.len();
                Box::new(building)
            }
        };
        for _ in 0..(budget / UPDATE_UNITS).max(1) {
            let Some(update) = building.updates.get(building.next) else { break };
            match self.apply_update(&project, &building.catalog, update, &mut building.candidate) {
                Ok((pinned, footprint)) => {
                    building.pins_changed |= pinned;
                    building.footprints.push(footprint);
                }
                Err(error) if self.command == APPLY_FOOTPRINT_REVISION => return Err(error),
                Err(error) => {
                    let instance = update["part_instance"].as_str().unwrap_or_default();
                    return Err(in_update(error, &update_prefix(building.next, instance)));
                }
            }
            building.next += 1;
        }
        if building.next < building.updates.len() {
            self.building = Some(building);
            return Ok(None);
        }
        let project = &project;
        // Each applied update's footprint and part instance, to name the update a relation
        // refusal below is about.
        let replaced: Vec<(u64, String)> = building
            .footprints
            .iter()
            .zip(&building.updates)
            .map(|(footprint, update)| (*footprint, update["part_instance"].as_str().unwrap_or_default().to_owned()))
            .collect();
        let (candidate, model_refusals) = Self::finish_candidate(project, *building)?;
        // Finalize relation references on the worker, as ordinary edits do, before the exact
        // encoder sees the candidate. No review here can accept a staged loss or remap.
        let (mut candidate, highest) = Session::prepare_change_from_snapshot(
            Some(project),
            self.source.revision(),
            self.defer_net_reconciliation,
            self.relation_stage,
            candidate,
            Project::reconcile_nets,
            |disclosure| disclosure.refuse_decisions(WOULD_LOSE, REMAP_REQUIRED),
        )
        .map_err(|error| {
            if self.command == APPLY_FOOTPRINT_REVISIONS {
                attribute_relation_refusal(error, &replaced, project, self.params["board"].as_str())
            } else {
                error
            }
        })?;
        self.catalog.pin_git(Some(project), &mut candidate, true).map_err(CommandError::InvalidParams)?;
        let candidate = Project::with_allocation_watermark(Arc::new(candidate), project.numeric_id_high_water);
        self.pending = Some((candidate.clone(), highest, DocumentsEncoder::new(candidate), model_refusals));
        Ok(None)
    }

    /// The per-instance parameters this job applies: the single command's own, or each batch
    /// update with the batch's `board`. A batch names each part instance at most once.
    fn updates(&self, params: &Value) -> Result<Vec<Value>, CommandError> {
        if self.command == APPLY_FOOTPRINT_REVISION {
            return Ok(vec![params.clone()]);
        }
        let mut seen = BTreeSet::new();
        let updates = params["updates"].as_array().ok_or_else(|| invalid("List the reviewed updates."))?;
        updates
            .iter()
            .enumerate()
            .map(|(index, update)| {
                let instance = update["part_instance"].as_str().unwrap_or_default();
                if !seen.insert(instance) {
                    return Err(invalid(format!(
                        "{}this part instance is already listed; list each part instance once.",
                        update_prefix(index, instance)
                    )));
                }
                let mut update = update.clone();
                update["board"] = params["board"].clone();
                Ok(update)
            })
            .collect()
    }

    /// Resolve the catalog the reviews were made against and list the updates, before any is
    /// applied. A batch that names a part instance twice is refused here.
    fn start_building(&self, project: &Arc<Project>) -> Result<Building, CommandError> {
        let catalog = match project.library_updates(&self.catalog).map_err(CommandError::InvalidParams)? {
            std::borrow::Cow::Borrowed(_) => self.catalog.clone(),
            std::borrow::Cow::Owned(catalog) => Arc::new(catalog),
        };
        let updates = self.updates(&self.params)?;
        Ok(Building { catalog, updates, next: 0, candidate: (**project).clone(), pins_changed: false, footprints: Vec::new() })
    }

    /// Embed models the applied updates newly pin, from the captured catalog as edits do, then
    /// check the whole candidate. Returns it with the reasons any model wasn't embedded.
    fn finish_candidate(project: &Project, building: Building) -> Result<(Project, ModelRefusals), CommandError> {
        let Building { catalog, mut candidate, pins_changed, .. } = building;
        let model_refusals =
            if pins_changed { crate::part_instances::model_storage::embed_new_pins(Some(project), &mut candidate, &catalog) } else { Vec::new() };
        if let Some(baseline) = &candidate.board.baseline {
            baseline.validate_assets(&candidate).map_err(CommandError::InvalidParams)?;
        }
        storage::validate_project(&candidate).map_err(CommandError::InvalidParams)?;
        Ok((candidate, model_refusals))
    }

    /// Resolve one update's review against the captured `project`, select the package and
    /// validate its mapping, then replace that footprint in `candidate`. Returns whether the part
    /// instance's native selection changed, which can pin new models.
    /// Check one reviewed update against the captured `project` and apply it to `candidate`.
    /// Returns whether it changed the part instance's native selection, and the ID of the placed
    /// footprint it replaced.
    fn apply_update(&self, project: &Project, catalog: &Catalog, params: &Value, candidate: &mut Project) -> Result<(bool, u64), CommandError> {
        let update = footprint_update(project, catalog, params)?;
        let delta = super::footprint_delta::compare(&project.board, update.placement, update.pinned, &update.candidate, None)?;
        if params["acceptance"].as_str() != Some(update.acceptance(project, catalog, self.source.revision(), &delta).as_str()) {
            return Err(invalid("Footprint preview is stale or does not match this target; preview again."));
        }
        if update.placement.locked {
            return Err(invalid("Unlock the footprint before applying a revision."));
        }
        if update.placement.mapping.as_ref() != Some(&update.assignment.mapping)
            || update.placement.unconnected_pads != update.assignment.unconnected_pads
        {
            return Err(invalid("Placed footprint and package assignment have different terminal maps."));
        }
        let mapping = parse_mapping(&params["mapping"]).ok_or_else(|| invalid("A complete terminal map is required."))?;
        let unconnected_pads: Vec<String> = params
            .get("unconnected_pads")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| invalid(error.to_string()))?
            .unwrap_or_default();
        mapping::validate(&mapping, &unconnected_pads, &update.instance.definition, &update.candidate).map_err(CommandError::InvalidParams)?;
        let (library, definition, definition_revision) = update.candidate.key();
        let assignment = Assignment { component: update.instance.ordinal, library, definition, definition_revision, mapping, unconnected_pads };
        let selection = native_selection(&update, &assignment)?;
        catalog.pin_reference_images(candidate, &update.candidate).map_err(CommandError::InvalidParams)?;
        let pinned = selection.is_some();
        if let Some(selection) = selection {
            Arc::make_mut(&mut candidate.components)
                .get_mut(&assignment.component)
                .ok_or_else(|| CommandError::NotFound("The reviewed part instance is no longer present.".into()))?
                .part = Some(selection);
        }
        let footprint = update.placement.id;
        Arc::make_mut(&mut candidate.board).replace_reviewed_footprint(assignment, update.candidate).map_err(CommandError::InvalidParams)?;
        Ok((pinned, footprint))
    }
}

/// The footprint revision command `command` names, as a static ID.
fn footprint_command(command: &str) -> Result<&'static str, CommandError> {
    [APPLY_FOOTPRINT_REVISION, APPLY_FOOTPRINT_REVISIONS]
        .into_iter()
        .find(|id| *id == command)
        .ok_or_else(|| CommandError::Unknown(format!("`{command}` does not apply footprint revisions")))
}

/// The `Update N (part-instance): ` prefix of a batch refusal about update `index` (from 0).
fn update_prefix(index: usize, instance: &str) -> String {
    format!("Update {} ({instance}): ", index + 1)
}

/// A batch's relation refusal from finalization, named as the update it is about: the first
/// update whose replaced footprint (from `replaced`, in update order) one of its rows references,
/// or the only update. An `affected_short` names only the two shorted nets, so it names the
/// updates whose replaced footprints have a pad on either net in the captured `project` (the
/// batch's `board`): one such update alone, several as applied together, and none as the whole
/// batch applied together. Its reason, rows and error code are kept; any other error is returned
/// unchanged.
fn attribute_relation_refusal(error: CommandError, replaced: &[(u64, String)], project: &Project, board: Option<&str>) -> CommandError {
    let CommandError::RelationRefused { reason, rows, .. } = &error else { return error };
    let mut referenced = BTreeSet::new();
    referenced_footprints(rows, &mut referenced);
    let index = replaced.iter().position(|(footprint, _)| referenced.contains(footprint)).or((replaced.len() == 1).then_some(0));
    let prefix = match index {
        Some(index) => update_prefix(index, &replaced[index].1),
        None if *reason == "affected_short" => {
            let nets: BTreeSet<&str> = rows["nets"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            match updates_on_nets(project, board, replaced, &nets).as_slice() {
                [index] => update_prefix(*index, &replaced[*index].1),
                [] => "The batch's updates together: ".to_owned(),
                [first @ .., last] => {
                    let name = |index: &usize| format!("Update {} ({})", index + 1, replaced[*index].1);
                    format!("{} and {} together: ", first.iter().map(name).collect::<Vec<_>>().join(", "), name(last))
                }
            }
        }
        None => return error,
    };
    in_update(error, &prefix)
}

/// The indexes, in update order, of the updates whose replaced footprint has a pad on one of
/// `nets` in `project`'s `board`. Empty without nets or when the board can't be resolved.
fn updates_on_nets(project: &Project, board: Option<&str>, replaced: &[(u64, String)], nets: &BTreeSet<&str>) -> Vec<usize> {
    let view = if nets.is_empty() { None } else { project.resolve_board(board).ok().and_then(|target| project.board_view(target)) };
    let Some(view) = view else { return Vec::new() };
    let ids: BTreeSet<String> = replaced.iter().map(|(footprint, _)| format!("footprint-{footprint}")).collect();
    let on_nets: BTreeSet<String> = view
        .footprints_for_ids(&ids)
        .filter(|footprint| footprint.pads.iter().any(|pad| pad.net.as_deref().is_some_and(|net| nets.contains(net))))
        .map(|footprint| footprint.id)
        .collect();
    replaced.iter().enumerate().filter(|(_, (footprint, _))| on_nets.contains(&format!("footprint-{footprint}"))).map(|(index, _)| index).collect()
}

/// Collect every `fp` footprint ID in relation refusal rows, at any depth.
fn referenced_footprints(value: &Value, found: &mut BTreeSet<u64>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                match value.as_u64() {
                    Some(id) if key == "fp" => {
                        found.insert(id);
                    }
                    _ => referenced_footprints(value, found),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| referenced_footprints(item, found)),
        _ => {}
    }
}

/// `error` with `prefix` before its message, keeping its kind, so a batch refusal names the
/// update that caused it. Kinds without a free message are returned unchanged.
fn in_update(error: CommandError, prefix: &str) -> CommandError {
    match error {
        CommandError::InvalidParams(message) => CommandError::InvalidParams(format!("{prefix}{message}")),
        CommandError::Unavailable(message) => CommandError::Unavailable(format!("{prefix}{message}")),
        CommandError::NotFound(message) => CommandError::NotFound(format!("{prefix}{message}")),
        CommandError::CapExceeded(message) => CommandError::CapExceeded(format!("{prefix}{message}")),
        CommandError::RelationRefused { reason, message, rows } => {
            CommandError::RelationRefused { reason, message: format!("{prefix}{message}"), rows }
        }
        other => other,
    }
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::InvalidParams(message.into())
}

/// A physical review cannot authorize a symbol, category, value, terminal rating, MPN or unrelated package change.
fn native_selection(update: &FootprintUpdate<'_>, assignment: &Assignment) -> Result<Option<Selection>, CommandError> {
    let Some((part, package_id)) = update.native else { return Ok(None) };
    let old = update.instance.part.as_ref().ok_or_else(|| invalid("The reviewed part instance has no resolved native package."))?;
    let before = &old.resolved.definition;
    let after = &part.definition;
    let symbol = &update.instance.definition;
    let package = after.packages.get(package_id).ok_or_else(|| invalid("The candidate native part has no matching package."))?;
    let unchanged = before.symbol == after.symbol
        && matches_pinned(symbol, part.schematic_symbol().map_err(CommandError::InvalidParams)?)
        && before.category == after.category
        && old.resolved.category == part.category
        && before.fixed_parameters == after.fixed_parameters
        && before.terminal_ratings == after.terminal_ratings
        && before.capacitor_polarity == after.capacitor_polarity
        && before.packages.iter().filter(|(id, _)| id.as_str() != package_id).eq(after.packages.iter().filter(|(id, _)| id.as_str() != package_id))
        && old
            .resolved
            .footprints
            .iter()
            .filter(|(id, _)| id.as_str() != package_id)
            .eq(part.footprints.iter().filter(|(id, _)| id.as_str() != package_id));
    if !unchanged || old.manufacturer.is_some() {
        return Err(invalid("This native part revision needs a broader review of its dependencies or manufacturer selection."));
    }
    if !package
        .mapping
        .iter()
        .map(|(terminal, pads)| (terminal, pads.as_slice()))
        .eq(assignment.mapping.iter().map(|(terminal, pads)| (terminal, pads.pads())))
        || package.unconnected_pads != assignment.unconnected_pads
    {
        return Err(invalid("The reviewed map must match the candidate native package's declared map."));
    }
    let mut resolved = part.clone();
    resolved.symbol = Some(symbol.clone());
    let selection = Selection { resolved: Arc::new(resolved), ..old.clone() };
    selection.validate().map_err(CommandError::InvalidParams)?;
    Ok(Some(selection))
}
