//! Prepare one all-or-nothing edit for a selection of library updates that keep every connection.
use super::{
    super::{WorkMeter, same_definition_cooperative, same_footprint_cooperative, same_part_for_adoption_cooperative},
    Catalog, Inventory, Key, Kind, RootReport, inspect_cooperative, inspect_revision_cooperative,
};
use crate::library::parts::{ModelBinding, Reference};
use crate::library::sources::{APPLY_ADOPTION, AVAILABLE_REVISIONS, PREVIEW_ADOPTION, ResolvedPart, symbol_digest};
use crate::{
    CommandError, ParamKind, Project, Session,
    board::assignment::{Assignment, parse_component_id},
    part_instances::Selection,
    schematic::{Appended, SymbolDefinition},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

/// Default work-unit budget per cooperative step (browser frame or worker cancellation check).
/// Units reflect actual work (pins, pads, packages, components, or 64-byte save chunks) rather
/// than bare checkpoint counts.
pub const WORK_BUDGET: usize = 2_048;

/// One command page across all shared histories. Even 1,024 four-byte scalars per note
/// leave most of the 16 MiB live frame for the change rows, warnings and envelope.
const NOTES_PER_PAGE: usize = 1_024;

struct PublisherNotes {
    histories: Vec<Value>,
    total: usize,
    targets: usize,
}

/// One borrowed publisher statement per distinct noted target, not per placement.
struct TargetNote<'a> {
    slot: usize,
    key: &'a Key,
    change: &'a crate::library::revision_change::Change,
}

fn note_entry(key: &Key, change: &crate::library::revision_change::Change) -> Value {
    json!({"revision":key.revision,"reason":change.reason,"note":change.note})
}

/// A generic part keeps its exact dependency closure, and also replaces the drawing pin when its
/// new revision names a redrawn symbol; a plain symbol replaces its drawing pin.
enum Replacement {
    Part(Selection, Option<Arc<SymbolDefinition>>),
    Symbol(Arc<SymbolDefinition>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    Discover,
    Preview,
    Apply,
}

/// Bounded confirmation state for the latest review in this session, not part of an authored snapshot.
#[derive(Debug)]
pub(crate) struct Preview {
    token: String,
    project: Weak<Project>,
    revision: u64,
    generation: u64,
    instances: Vec<u64>,
    content: String,
}

impl Preview {
    /// Reject lost/superseded authority and changed inputs before evaluating new candidate content.
    fn check(&self, token: &Value, project: &Arc<Project>, revision: u64, generation: u64, instances: &[u64]) -> Result<(), CommandError> {
        if token.as_str() != Some(self.token.as_str()) {
            return Err(stale("confirmation belongs to a different or superseded review"));
        }
        // Completed saves can replace the authored baseline without a revision increment.
        if self.revision != revision || !self.project.ptr_eq(&Arc::downgrade(project)) {
            return Err(stale("project changed after review"));
        }
        if self.generation != generation {
            return Err(stale("library sources changed after review"));
        }
        if self.instances.as_slice() != instances {
            return Err(stale("selected instances changed after review"));
        }
        Ok(())
    }
}

/// Explain a stale review without presenting an updated plan as the reviewed one.
fn stale(reason: &str) -> CommandError {
    CommandError::InvalidParams(format!("Stale library adoption preview: {reason}; adoption no longer matches the reviewed changes; preview again."))
}

/// A captured session and proposal. Creating it does not visit any project or catalog records.
pub struct AdoptionJob {
    project: Option<Arc<Project>>,
    catalog: Arc<Catalog>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
    previous_review: Option<Arc<Preview>>,
    params: Value,
    kind: JobKind,
    note_limit: usize,
}

/// Opaque output: only the session that captured it can publish it.
pub struct PreparedAdoption {
    job: AdoptionJob,
    update: Update,
    report: Value,
}

enum Update {
    Discover,
    Review(Arc<Preview>),
    Edit(Arc<Project>, Vec<(Reference, String)>),
}

type PreparationFuture = Pin<Box<dyn Future<Output = Result<PreparedAdoption, CommandError>> + Send>>;

/// A resumable discovery or adoption consumed by either a native worker or the browser frame loop.
/// Every suspension is a work-weighted boundary, not a wait on I/O or an executor.
pub struct AdoptionPreparation {
    meter: WorkMeter,
    future: Option<PreparationFuture>,
}

impl AdoptionPreparation {
    /// Whether the current suspension is inside validation of the replacement project's pins.
    #[cfg(test)]
    pub(super) fn checking_candidate_pins(&self) -> bool {
        self.meter.candidate_inventory.load(Ordering::Relaxed)
    }

    /// Poll with a work-unit budget, not a time limit. An indivisible operation such as an
    /// imported catalog rebuild can exceed the budget. Cancellation prevents publication.
    pub fn step(&mut self, budget: usize, cancel: &AtomicBool) -> Poll<Result<PreparedAdoption, CommandError>> {
        let canceled = || CommandError::Unavailable("Library adoption preparation canceled.".into());
        if cancel.load(Ordering::Relaxed) {
            self.future = None;
            return Poll::Ready(Err(canceled()));
        }
        if budget == 0 {
            return Poll::Pending;
        }
        let Some(future) = &mut self.future else {
            return Poll::Ready(Err(CommandError::Unavailable("Library adoption preparation already ended.".into())));
        };
        self.meter.set_budget(budget);
        let mut cx = Context::from_waker(Waker::noop());
        if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
            self.future = None;
            return Poll::Ready(if cancel.load(Ordering::Relaxed) { Err(canceled()) } else { result });
        }
        if cancel.load(Ordering::Relaxed) {
            self.future = None;
            return Poll::Ready(Err(canceled()));
        }
        Poll::Pending
    }
}

impl Session {
    /// Capture the input without scanning project or catalog records. The worker validates
    /// the command parameters and prepares the discovery report, review or replacement project.
    pub fn prepare_library_adoption(&self, id: &str, params: Value) -> Result<AdoptionJob, CommandError> {
        let kind = match id {
            AVAILABLE_REVISIONS => JobKind::Discover,
            PREVIEW_ADOPTION => JobKind::Preview,
            APPLY_ADOPTION => JobKind::Apply,
            _ => return Err(CommandError::Unknown(id.into())),
        };
        self.authorize_command(id)?;
        self.refuse_stale(id, &params)?;
        Ok(AdoptionJob {
            project: self.snapshot(),
            catalog: self.libraries.clone(),
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            previous_review: self.adoption_preview.clone(),
            params,
            kind,
            note_limit: NOTES_PER_PAGE,
        })
    }

    /// Recheck scope and snapshot/review identity before asking the host for publication
    /// authority. A refused grant neither installs a new review nor spends the old one.
    pub fn commit_library_adoption<E: From<CommandError>>(
        &mut self,
        prepared: PreparedAdoption,
        authorize: impl FnOnce() -> Result<(), E>,
    ) -> Result<Value, E> {
        self.install_library_adoption(prepared, authorize, true)
    }

    fn install_library_adoption<E: From<CommandError>>(
        &mut self,
        prepared: PreparedAdoption,
        authorize: impl FnOnce() -> Result<(), E>,
        notify: bool,
    ) -> Result<Value, E> {
        let job = &prepared.job;
        let id = job.command();
        self.authorize_command(id)?;
        if !Arc::ptr_eq(&job.session, &self.clearance_identity)
            || job.opening != self.history_root_revision()
            || !self.project.as_ref().zip(job.project.as_ref()).is_some_and(|(now, then)| Arc::ptr_eq(now, then))
            || self.revision() != job.revision
        {
            return Err(stale("project changed during preparation").into());
        }
        if !Arc::ptr_eq(&job.catalog, &self.libraries) {
            return Err(stale("library sources changed during preparation").into());
        }
        if !matches!(prepared.update, Update::Discover) {
            let same_review = match (&job.previous_review, &self.adoption_preview) {
                (None, None) => true,
                (Some(before), Some(now)) => Arc::ptr_eq(before, now),
                _ => false,
            };
            if !same_review {
                return Err(stale("review changed during preparation").into());
            }
        }
        authorize()?;
        match prepared.update {
            Update::Discover => {}
            Update::Review(review) => self.adoption_preview = Some(review),
            Update::Edit(project, refused) => {
                *self.model_refusals.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = refused;
                // No numeric identity was introduced; the source revision already covers them.
                self.publish_change(project, job.revision);
                self.adoption_preview = None;
                if notify {
                    self.report_committed(id, &job.params);
                }
            }
        }
        Ok(prepared.report)
    }
}

/// Headless commands drain preparation inline and their existing dispatcher reports edits.
pub(in crate::library::sources) fn run(session: &mut Session, id: &str, params: &Value) -> Result<Value, CommandError> {
    let prepared = session.prepare_library_adoption(id, params.clone())?.run(&AtomicBool::new(false))?;
    session.install_library_adoption(prepared, || Ok(()), false)
}

impl PreparedAdoption {
    /// Inspect the proposed transport response before granting publication.
    pub fn report(&self) -> &Value {
        &self.report
    }

    /// Derive the `model_not_embedded` warnings this edit would emit on publication.
    pub fn model_notices(&self) -> Vec<Value> {
        match &self.update {
            Update::Edit(project, refused) => {
                crate::part_instances::model_storage::notices(self.job.project.as_deref(), Some(project.as_ref()), refused)
            }
            Update::Discover | Update::Review(_) => Vec::new(),
        }
    }
}

impl AdoptionJob {
    fn command(&self) -> &'static str {
        match self.kind {
            JobKind::Discover => AVAILABLE_REVISIONS,
            JobKind::Preview => PREVIEW_ADOPTION,
            JobKind::Apply => APPLY_ADOPTION,
        }
    }

    /// The in-process Updates pane pages the full review locally, without a wire reply.
    pub fn with_full_publisher_notes(mut self) -> Self {
        self.note_limit = usize::MAX;
        self
    }

    /// Set up a continuation without visiting any input records.
    pub fn into_preparation(self) -> AdoptionPreparation {
        let meter = WorkMeter::default();
        let future = Box::pin(self.prepare(meter.clone()));
        AdoptionPreparation { meter, future: Some(future) }
    }

    /// Native and headless callers drain the same work-weighted preparation as browser frames.
    pub fn run(self, cancel: &AtomicBool) -> Result<PreparedAdoption, CommandError> {
        let mut preparation = self.into_preparation();
        loop {
            if let Poll::Ready(result) = preparation.step(WORK_BUDGET, cancel) {
                return result;
            }
        }
    }

    /// Cooperatively validate parameters, check any pending preview token for `Apply`, build the
    /// candidate project and adoption report, and yield through `meter` between bounded work steps.
    async fn prepare(self, meter: WorkMeter) -> Result<PreparedAdoption, CommandError> {
        meter.charge(1).await;
        let id = self.command();
        let command = crate::command(id).ok_or_else(|| CommandError::Unknown(id.into()))?;
        if self.kind == JobKind::Discover {
            crate::check_params(command, &self.params)?;
            let project = self.project.as_ref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
            let report = inspect_cooperative(project, &self.catalog, self.revision, &meter).await.map_err(CommandError::InvalidParams)?;
            return Ok(PreparedAdoption { job: self, update: Update::Discover, report });
        }
        let empty = serde_json::Map::new();
        let given = crate::check_param_object(command, &self.params, &empty)?;
        let mut unique = BTreeSet::new();
        for param in command.params {
            let Some(value) = crate::declared_value(command, param, given)? else { continue };
            if matches!(param.kind, ParamKind::PartIds) {
                let invalid = || CommandError::InvalidParams("`instances` must contain unique component IDs within the symbol limit".into());
                let rows = value.as_array().filter(|rows| (1..=crate::MAX_SYMBOLS).contains(&rows.len())).ok_or_else(invalid)?;
                for row in rows {
                    meter.charge(1).await;
                    if !unique.insert(parse_component_id(row).ok_or_else(invalid)?) {
                        return Err(invalid());
                    }
                }
            } else {
                crate::check_param_value(command, param, value)?;
            }
        }
        let project = self.project.as_ref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let mut ids = Vec::with_capacity(unique.len());
        for id in unique {
            meter.charge(1).await;
            ids.push(id);
        }
        let generation = self.catalog.generation();
        let offset = self.params["note_offset"].as_u64().map(|n| n as usize);
        if self.kind == JobKind::Preview && offset.is_some() != given.contains_key("preview") {
            return Err(CommandError::InvalidParams("Supply `note_offset` and `preview` together to continue a review.".into()));
        }
        let reviewed = if self.kind == JobKind::Apply || offset.is_some() {
            let preview = self.previous_review.as_ref().ok_or_else(|| stale("no review is pending in this session"))?;
            preview.check(&self.params["preview"], project, self.revision, generation, &ids)?;
            Some(preview)
        } else {
            None
        };
        let start = offset.unwrap_or(0);
        let end = start.saturating_add(self.note_limit);
        let applying = self.kind == JobKind::Apply;
        let (candidate, changes, notes, content, refused) =
            prepare_project(project, &self.catalog, &ids, start..end, applying, &meter).await.map_err(CommandError::InvalidParams)?;
        meter.charge(1).await;
        let (token, update, revision) = if let Some(preview) = reviewed {
            if preview.content != content {
                return Err(stale("candidate content changed after review"));
            }
            if applying {
                (preview.token.clone(), Update::Edit(candidate, refused), self.revision + 1)
            } else {
                if start >= notes.total {
                    return Err(CommandError::InvalidParams("`note_offset` is outside the reviewed publisher notes.".into()));
                }
                // Reuse the same review, including its identity for concurrent publication checks.
                (preview.token.clone(), Update::Review(preview.clone()), self.revision)
            }
        } else {
            let token = format!("{:x}", Sha256::digest(crate::fresh_id()?.as_bytes()));
            let preview =
                Preview { token: token.clone(), project: Arc::downgrade(project), revision: self.revision, generation, instances: ids, content };
            (token, Update::Review(Arc::new(preview)), self.revision)
        };
        let mut report = json!({
            "project": project.id(),
            "revision": revision,
            "catalog_generation": generation,
            "preview": token,
            "applied": applying
        });
        report["changes"] = Value::Array(changes);
        report["publisher_notes"] = Value::Array(notes.histories);
        if start != 0 || end < notes.total {
            report["note_count"] = json!(notes.total);
            if applying {
                report["target_note_count"] = json!(notes.targets);
            } else {
                report["note_offset"] = json!(start);
                if end < notes.total {
                    report["next_note_offset"] = json!(end);
                }
            }
        }
        Ok(PreparedAdoption { job: self, update, report })
    }
}

/// Derive an immutable replacement plan before touching even a candidate snapshot. Reject the
/// entire batch if a selection cannot be adopted, if its final project pins disagree, or if the
/// post-edit project would exceed native save document-count or byte limits. An instance with
/// a footprint can gain terminals only through a selected native package's reviewed mapping,
/// and only if that preserves compatible assembly substitutions.
async fn prepare_project(
    project: &Project,
    registered: &Catalog,
    ids: &[u64],
    note_page: std::ops::Range<usize>,
    applying: bool,
    meter: &WorkMeter,
) -> Result<(Arc<Project>, Vec<Value>, PublisherNotes, String, Vec<(Reference, String)>), String> {
    let (inventory, overlay) = project.review_inputs(registered, meter).await?;
    let pinned_models = project.pinned_models();
    let catalog = overlay.as_ref();
    let mut replacements = BTreeMap::new();
    let mut changes = Vec::with_capacity(ids.len());
    let mut histories = BTreeMap::new();
    let mut digest = Sha256::new();
    digest.update(b"[");
    // Many instances usually share a few pinned roots; discover and resolve each exact root once.
    let mut discoveries: BTreeMap<Key, RootReport<'_>> = BTreeMap::new();
    for &id in ids {
        meter.charge(1).await;
        let instance = project.components.get(&id).ok_or_else(|| format!("No part instance component-{id}."))?;
        let key = if let Some(selection) = &instance.part {
            let part = &selection.resolved.definition;
            Key { library: part.library.clone(), kind: Kind::Part, id: part.id.clone(), revision: part.revision }
        } else {
            let symbol = &instance.definition;
            Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() }
        };
        let discovery: &RootReport<'_> = match discoveries.entry(key.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let pinned = inventory.item(entry.key()).ok_or("Missing pinned update root.")?;
                let inspected = inspect_revision_cooperative(&inventory, pinned, catalog, meter).await;
                entry.insert(inspected)
            }
        };
        let invalid = |reason: &str| {
            let message = format!("{} ({}): {reason}", instance.reference(), instance.id());
            let Some(latest) = discovery.latest.filter(|latest| latest.revision > key.revision) else { return message };
            let Some(change) = (!inventory.is_imported_library(&latest.library)).then(|| catalog.publisher_change(latest)).flatten() else {
                return message;
            };
            format!("{message} Publisher note r{} — {}: {}", latest.revision, change.reason.label(), change.note)
        };
        if discovery.status != "Update available" {
            return Err(invalid(
                discovery.value["diagnostic"].as_str().or_else(|| discovery.value["status"].as_str()).unwrap_or("No update available."),
            ));
        }
        let target = discovery.latest.ok_or("No loaded revision to adopt.")?;
        let loaded = catalog.item(target)?;
        if let Some(existing) = inventory.item(target)
            && !same_definition_cooperative(&existing.definition, &loaded.definition, false, meter).await
        {
            return Err(invalid("Candidate content conflicts with another project pin at that address."));
        }
        let (replacement, fields, appended) = if let Some(selection) = &instance.part {
            let part = loaded.part().ok_or("The candidate is not a generic part.")?;
            let resolved = match discovery.resolved {
                Some(resolved) => resolved,
                None => catalog.resolve_part_cooperative(&part.reference(), meter).await?,
            };
            let old = &selection.resolved;
            let resolved = &keep_pinned_models(old, resolved);
            meter.charge(old.symbol.iter().chain(&resolved.symbol).map(|s| s.pins.len()).sum()).await;
            let (symbol, appended) = redrawn_symbol(old, resolved).map_err(|reason| invalid(&reason))?;
            if let Some(terminal) = appended.terminals.first() {
                if resolved.definition.packages.is_empty() {
                    return Err(invalid(&format!("The new part revision has no package to map added terminal {terminal}.")));
                }
                if selection.package.is_none() && project.board.footprint_for_part_instance(id).is_some() {
                    let action = if project.board.baseline.is_none() {
                        "Open Update PCB and choose Use current state, then choose a package."
                    } else {
                        "Choose a package first."
                    };
                    return Err(invalid(&format!("The update adds terminal {terminal}, but the placed footprint has no selected package. {action}")));
                }
            }
            let same_part = same_part_for_adoption_cooperative(&resolved.definition, &old.definition, &appended.terminals, meter).await;
            let same_category = resolved.category == old.category;
            let mut same_footprints = resolved.footprints.len() == old.footprints.len();
            if same_footprints {
                for ((ka, fa), (kb, fb)) in resolved.footprints.iter().zip(&old.footprints) {
                    if ka != kb || !same_footprint_cooperative(fa, fb, meter).await {
                        same_footprints = false;
                        break;
                    }
                }
            }
            if !same_part || !same_category || !same_footprints {
                return Err(invalid(
                    "The update changes part semantics or exact dependencies; only the name, a compatible symbol revision (with package mappings for added terminals) and the packages' 3D models may change.",
                ));
            }
            let models = changed_models(old, resolved).map_err(|reason| invalid(&reason))?;
            if selection.manufacturer.is_some() {
                return Err(invalid("The orderable selection names the old exact generic part revision; it cannot be carried forward."));
            }
            let mut next = selection.clone();
            next.resolved = Arc::new(resolved.clone());
            next.validate().map_err(|reason| invalid(&reason))?;
            let mut fields = changed_text([("name", &old.definition.name, &part.name)]);
            fields.extend(models);
            if let Some(symbol) = &symbol {
                let before = &instance.definition;
                fields.extend(changed_text([("symbol_name", &before.name, &symbol.name), ("default_value", &before.value, &symbol.value)]));
            }
            (Replacement::Part(next, symbol), fields, appended)
        } else {
            let next = loaded.symbol().ok_or("The candidate is not a symbol.")?;
            let old = &instance.definition;
            meter.charge(old.pins.len() + next.pins.len()).await;
            let appended = old.connection_change(&next).map_err(|reason| invalid(&format!("The update changes connections: {reason}.")))?;
            // Direct placements, including two-pad markers, need not have an assignment.
            // A symbol revision cannot extend either kind of footprint's mapping.
            if !appended.terminals.is_empty()
                && (project.package_assignments().contains_key(&id) || project.board.footprint_for_part_instance(id).is_some())
            {
                return Err(invalid(&unmapped_terminals_reason(&appended.terminals)));
            }
            if let Some(part) = metadata_change(old, &next) {
                return Err(invalid(&format!("The update changes {part}; only the drawing, name and default value may change.")));
            }
            let fields = changed_text([("name", &old.name, &next.name), ("default_value", &old.value, &next.value)]);
            (Replacement::Symbol(next), fields, appended)
        };
        let drawing_changed = matches!(&replacement, Replacement::Symbol(next) | Replacement::Part(_, Some(next))
            if drawing_changed(&instance.definition, next));
        let index = histories.len();
        let (history, earliest) = histories.entry(target).or_insert((index, key.clone()));
        earliest.revision = earliest.revision.min(key.revision);
        let mut change = json!({"part_instance":instance.id(),"reference":instance.reference(),"from":key,"to":target,"history":*history,
            "digest":discovery.value["latest_digest"],"fields":fields,"drawing_changed":drawing_changed,
            "added_units":appended.units,"added_terminals":appended.terminals});
        if let Replacement::Part(_, Some(symbol)) = &replacement {
            // The part digest covers only the part document. Binding the redrawn symbol's content
            // into the preview makes Apply refuse a different drawing loaded at the same address.
            change["symbol_digest"] = json!(symbol_digest(symbol)?);
        }
        if let Replacement::Part(next, _) = &replacement {
            // The same holds for the content of a model record that this update newly pins.
            let pinned = instance.part.as_ref().map(|part| &part.resolved.models);
            let records: Vec<_> =
                next.resolved.models.iter().filter(|(reference, _)| pinned.is_none_or(|pinned| !pinned.contains_key(*reference))).collect();
            // Another part may pin that address with other content. The model storage compares addresses
            // only, so it would keep the old record's choices and bytes even if this edit releases it.
            if let Some((model, _)) =
                records.iter().find(|(reference, record)| pinned_models.get(*reference).is_some_and(|pinned| pinned.as_ref() != record.as_ref()))
            {
                return Err(invalid(&format!(
                    "The project already uses a different 3D model at {}/{} r{}.",
                    model.library, model.id, model.revision
                )));
            }
            if !records.is_empty() {
                let records: Vec<_> = records.into_iter().map(|(_, record)| record.as_ref()).collect();
                change["models_digest"] = json!(format!("{:x}", Sha256::digest(json!(records).to_string())));
            }
        }
        if !changes.is_empty() {
            digest.update(b",");
        }
        digest.update(change.to_string());
        changes.push(change);
        replacements.insert(id, replacement);
    }
    digest.update(b"]");
    // Share each history across instances, including those pinned at different revisions.
    // Only traverse loaded addresses, never the numeric gaps between revision numbers.
    let mut notes = PublisherNotes { histories: vec![Value::Null; histories.len()], total: 0, targets: 0 };
    let mut target_notes = Vec::new();
    let index = catalog.registered_index.as_ref().unwrap_or(&catalog.index);
    for (target, (slot, mut first)) in histories {
        first.revision += 1;
        let mut history = Vec::new();
        if !inventory.is_imported_library(&target.library) {
            for (key, _) in index.range(first..=target.clone()) {
                meter.charge(1).await;
                if let Some(change) = catalog.publisher_change(key) {
                    meter.charge(1 + change.note.len() / 64).await;
                    if key == target {
                        target_notes.push(TargetNote { slot, key, change });
                    }
                    let entry = note_entry(key, change);
                    // Always bind the entire history, even when only one page goes on the wire.
                    digest.update(entry.to_string());
                    if note_page.contains(&notes.total) {
                        history.push(entry);
                    }
                    notes.total += 1;
                }
            }
        }
        notes.histories[slot] = Value::Array(history);
        digest.update(b"]");
    }

    // An adoption can only change definitions whose placements, existing terminal bindings and
    // exact electrical dependencies were proven equal above, apart from appended units (which
    // start unplaced) and a native part's package mappings for added terminals (which update
    // desired package intent without touching accepted board geometry). No placed footprint,
    // zone, teardrop, group, marker, layout, ID or registry input changes; do not rebuild or
    // revalidate their graphs. Validate the complete new pin closure and native save bounds
    // before handing a candidate to the publisher.
    let mut candidate = project.clone();
    let mut components = BTreeMap::new();
    let mut drawings = BTreeMap::new();
    let mut updated_assignments: Vec<(u64, Assignment)> = Vec::new();
    for (&id, original) in project.components.iter() {
        meter.charge(1).await;
        let mut component = original.clone();
        match replacements.remove(&id) {
            Some(Replacement::Part(selection, symbol)) => {
                // Only an appended terminal can change the selected package's mapping.
                if symbol.as_ref().is_some_and(|next| next.pins.len() > original.definition.pins.len())
                    && let Some(pkg_id) = &selection.package
                {
                    let package = selection.resolved.definition.packages.get(pkg_id).ok_or("Missing selected package.")?;
                    let mut assignment = project.package_assignments().get(&id).ok_or("Missing selected package assignment.")?.clone();
                    assignment.mapping = package.mapping.iter().map(|(terminal, pads)| (terminal.clone(), pads.clone().into())).collect();
                    assignment.unconnected_pads.clone_from(&package.unconnected_pads);
                    updated_assignments.push((id, assignment));
                }
                component.part = Some(selection);
                if let Some(symbol) = symbol {
                    component.definition = symbol.clone();
                    drawings.insert(id, symbol);
                }
            }
            Some(Replacement::Symbol(symbol)) => {
                component.definition = symbol.clone();
                drawings.insert(id, symbol);
            }
            None => {}
        }
        components.insert(id, component);
    }
    candidate.components = Arc::new(components);
    for (id, assignment) in updated_assignments {
        meter.charge(1 + assignment.mapping.len() + assignment.unconnected_pads.len()).await;
        let label = candidate.components.get(&id).map_or_else(|| format!("component-{id}"), |c| format!("{} ({})", c.reference(), c.id()));
        assignment.check(&candidate).map_err(|reason| format!("{label}: {reason}"))?;
        if candidate.board_target().is_some() {
            Arc::make_mut(&mut candidate.board).assignments.insert(id, assignment);
        } else {
            Arc::make_mut(&mut candidate.schematic_packages).assignments.insert(id, assignment);
        }
        if let Err(reason) = check_substitutions(project, &candidate, id, meter).await {
            return Err(append_target_notes(reason, target_notes, note_page.len(), meter).await);
        }
    }
    if !drawings.is_empty() {
        candidate.named_graph = Arc::default();
        let mut sheets = Vec::with_capacity(project.sheets.len());
        for original in project.sheets.iter() {
            meter.charge(1).await;
            let mut sheet = original.clone();
            let mut symbols = Vec::with_capacity(sheet.symbols.len());
            let mut changed = false;
            for placement in original.symbols.iter() {
                meter.charge(1).await;
                let mut placement = placement.clone();
                if let Some(symbol) = drawings.get(&placement.component) {
                    placement.definition = symbol.clone();
                    changed = true;
                }
                symbols.push(placement);
            }
            if changed {
                sheet.symbols = Arc::new(symbols);
            }
            sheet.connectivity = Arc::default();
            sheets.push(sheet);
        }
        candidate.sheets = Arc::new(sheets);
    }
    drop(inventory);
    // As in ordinary edits, capture provenance and embed newly pinned model bytes before
    // testing save limits. Keep any warnings private until the edit is authorized.
    meter.charge(usize::MAX).await;
    if let Err(reason) = registered.pin_git(Some(project), &mut candidate, true) {
        return Err(append_target_notes(reason, target_notes, note_page.len(), meter).await);
    }
    let encoded_local_library = match candidate.local_library.encode() {
        Ok(bytes) => bytes,
        Err(reason) => return Err(append_target_notes(reason, target_notes, note_page.len(), meter).await),
    };
    digest.update(encoded_local_library);
    let content = format!("{:x}", digest.finalize());
    meter.charge(usize::MAX).await;
    let refused = crate::part_instances::model_storage::embed_new_pins(Some(project), &mut candidate, registered);
    let candidate = Arc::new(candidate);
    if let Err(reason) = validate_candidate(&candidate, meter).await {
        return Err(append_target_notes(reason, target_notes, note_page.len(), meter).await);
    }
    // Apply spends the review token. If the full history does not fit, show the adopted
    // revisions instead of repeating page one (which may contain only skipped revisions).
    if applying && notes.total > note_page.end {
        notes.targets = target_notes.len();
        for history in &mut notes.histories {
            meter.charge(1).await;
            *history = Value::Array(Vec::new());
        }
        for target in target_notes.into_iter().take(note_page.end) {
            meter.charge(1 + target.change.note.len() / 64).await;
            notes.histories[target.slot] = Value::Array(vec![note_entry(target.key, target.change)]);
        }
    }
    Ok((candidate, changes, notes, content, refused))
}

/// A selected native package gaining terminals has an explicit assignment in both snapshots.
/// Ignore substitutes already incompatible with Base, including a pending package change. A
/// compatible substitute has exactly the old terminals, so report the missing terminal directly
/// rather than letting a pending Update PCB mapping mask it in the candidate's package check.
async fn check_substitutions(project: &Project, candidate: &Project, id: u64, meter: &WorkMeter) -> Result<(), String> {
    use crate::board::assembly::variants;

    let before = &project.components[&id];
    let after = &candidate.components[&id];
    for variant in project.assembly_variants() {
        meter.charge(1).await;
        let Some(substitute) = variant.substitutions.get(&id) else { continue };
        meter.charge(before.definition.pins.len() + after.definition.pins.len()).await;
        if variants::mismatch(project, project.package_assignments(), before, substitute).is_none()
            && let Some(reason) = variants::terminal_mismatch(candidate, after, substitute)
        {
            return Err(format!(
                "{} ({}): the update breaks the substitution in assembly variant {} ({reason}). Clear it with {} (substitute: null), preview and apply the library update (and any pending Update PCB step), then set a compatible substitute again.",
                before.reference(),
                before.id(),
                variant.name,
                variants::SET_VARIANT_SUBSTITUTION,
            ));
        }
    }
    Ok(())
}

/// Refusals bypass the successful report's frame check. Keep the reason first and append at most
/// one page of distinct targets, independent of the history offset. Each escaped line fits in
/// 4,096 note bytes plus 256 bytes for two portable IDs, revision, reason and punctuation.
/// The in-process Updates pane requests the full list instead.
async fn append_target_notes(mut reason: String, target_notes: Vec<TargetNote<'_>>, limit: usize, meter: &WorkMeter) -> String {
    let omitted = target_notes.len().saturating_sub(limit);
    for TargetNote { key, change, .. } in target_notes.into_iter().take(limit) {
        meter.charge(1 + (key.library.len() + key.id.len() + change.note.len()) / 64).await;
        reason.push_str(&format!(
            "\n{:?} {}/{}: Publisher note r{} — {}: {}",
            key.kind,
            key.library,
            key.id,
            key.revision,
            change.reason.label(),
            change.note
        ));
    }
    if omitted > 0 {
        reason.push_str(&format!("\nAdditional publisher notes omitted: {omitted}. Preview smaller selections to read them."));
    }
    reason
}

/// Verify the candidate project's catalog inventory and native save limits incrementally through
/// `meter`, returning an error if the post-edit project cannot be saved.
async fn validate_candidate(candidate: &Arc<Project>, meter: &WorkMeter) -> Result<(), String> {
    #[cfg(test)]
    meter.candidate_inventory.store(true, Ordering::Relaxed);
    Inventory::collect_cooperative(candidate, meter).await?;
    #[cfg(test)]
    meter.candidate_inventory.store(false, Ordering::Relaxed);
    // Verify native save limits (MAX_DOCUMENTS, MAX_DOCUMENT_BYTES and MAX_DOCUMENTS_BYTES)
    // incrementally so Preview and Apply agree and never publish an unsavable project.
    let mut encoder = crate::persistence::DocumentsEncoder::validate_save(candidate.clone());
    loop {
        let (finished, delta_bytes) = encoder.step_metered()?;
        meter.charge(1 + delta_bytes / 64).await;
        if finished {
            return Ok(());
        }
    }
}

/// The candidate with every model record the old part already pins. A model address names one
/// immutable record, so an update neither swaps it for another one loaded at that address nor
/// drops it when no library holds it any more. Records the candidate does not bind stay out.
fn keep_pinned_models(old: &ResolvedPart, next: &ResolvedPart) -> ResolvedPart {
    let mut kept = next.clone();
    for reference in next.definition.packages.values().filter_map(|package| package.model.as_ref().and_then(ModelBinding::definition)) {
        if let Some(record) = old.models.get(reference) {
            kept.models.insert(reference.clone(), record.clone());
        }
    }
    kept
}

/// The before/after text of every package whose 3D model or its alignment differs, or whose unchanged
/// model was not loaded when the part was placed and now is, so that the part gains its body. Refuses a
/// changed binding whose model record is neither pinned nor loaded: the project could not pin
/// that record, so the part would lose its body.
fn changed_models(old: &ResolvedPart, next: &ResolvedPart) -> Result<Vec<Value>, String> {
    let mut changes = Vec::new();
    for (id, package) in &next.definition.packages {
        let before = old.definition.packages.get(id).and_then(|package| package.model.as_ref());
        let model = package.model.as_ref().and_then(ModelBinding::definition);
        if before == package.model.as_ref() {
            if model.is_some_and(|model| next.models.contains_key(model) && !old.models.contains_key(model)) {
                let text = model_text(before);
                changes.push(json!({"field":"model","package":id,"before":format!("{text} (not loaded)"),"after":text}));
            }
            continue;
        }
        if let Some(model) = model
            && !next.models.contains_key(model)
        {
            return Err(format!("The update's 3D model for package {id} is not loaded: {}/{} r{}.", model.library, model.id, model.revision));
        }
        changes.push(json!({"field":"model","package":id,"before":model_text(before),"after":model_text(package.model.as_ref())}));
    }
    Ok(changes)
}

/// A package's 3D model as review text: its exact revision, with the alignment when it has one.
fn model_text(model: Option<&ModelBinding>) -> String {
    match model {
        None => "none".into(),
        Some(ModelBinding::NoBody {}) => "no body".into(),
        Some(ModelBinding::Library { definition, alignment }) => {
            let mut text = format!("{}/{} r{}", definition.library, definition.id, definition.revision);
            let Some(alignment) = alignment else { return text };
            if let Some(offset) = alignment.offset {
                let [x, y, z] = [offset.x_nm, offset.y_nm, offset.z_nm].map(|nm| nm as f64 / 1e6);
                text.push_str(&format!(", offset {x}, {y}, {z} mm"));
            }
            if let Some(rotation) = alignment.rotation_mdeg {
                let [x, y, z] = [rotation.x, rotation.y, rotation.z].map(|mdeg| f64::from(mdeg) / 1e3);
                text.push_str(&format!(", rotation {x}, {y}, {z}°"));
            }
            text
        }
    }
}

/// Bounded reason naming the added terminals a symbol-only footprint assignment cannot map.
fn unmapped_terminals_reason(terminals: &[String]) -> String {
    const MAX_NAMED: usize = 8;
    let (noun, verb, list) = if terminals.len() == 1 {
        ("terminal", "it", terminals[0].clone())
    } else {
        let shown: Vec<&str> = terminals.iter().take(MAX_NAMED).map(String::as_str).collect();
        let more = terminals.len().saturating_sub(MAX_NAMED);
        let list = if more > 0 { format!("{} and {more} more", shown.join(", ")) } else { shown.join(", ") };
        ("terminals", "them", list)
    };
    format!(
        "The update adds {noun} {list}, but the assigned footprint maps no pad to {verb}; with a footprint, added units may show only existing terminals."
    )
}

/// The symbol a newer part revision brings when it names a newer revision of the same symbol
/// that only redraws it or appends units/terminals, `None` when both revisions name the same
/// exact symbol, or why the symbol change can't be adopted. A compatible symbol revision must
/// keep every existing connection and all metadata, exactly as a symbol-only update must; the
/// caller still checks the rest of the part with [`same_part_for_adoption_cooperative`] and the
/// dependency comparisons.
fn redrawn_symbol(old: &ResolvedPart, next: &ResolvedPart) -> Result<(Option<Arc<SymbolDefinition>>, Appended), String> {
    let (Some(before), Some(after)) = (&old.symbol, &next.symbol) else {
        return if old.symbol == next.symbol { Ok((None, Appended::default())) } else { Err("The update adds or removes the part's symbol.".into()) };
    };
    if before == after {
        return Ok((None, Appended::default()));
    }
    if before.library != after.library || before.id != after.id {
        return Err("The update replaces the part's symbol with a different one.".into());
    }
    if after.revision() <= before.revision() {
        return Err("The update returns the part's symbol to an older revision.".into());
    }
    let appended = before.connection_change(after).map_err(|reason| format!("The update changes connections: {reason}."))?;
    if let Some(part) = metadata_change(before, after) {
        return Err(format!("The update changes {part}; only the drawing, name and default value may change."));
    }
    Ok((Some(after.clone()), appended))
}

/// Which part of the definition outside its connections and drawing differs, or `None` when only
/// the revision, format, name or default value does. Attribution includes the symbol's own
/// `source`. Expects definitions that passed [`SymbolDefinition::connection_change`], so their
/// existing pins pair up; appended terminals are new, so their names are not compared. Even a
/// default change leaves the instance's already-authored value alone.
fn metadata_change(old: &SymbolDefinition, next: &SymbolDefinition) -> Option<&'static str> {
    let same_pin_names = old.pins.iter().map(|pin| &pin.name).eq(next.pins.iter().take(old.pins.len()).map(|pin| &pin.name));
    let parts = [
        (same_pin_names, "pin names"),
        (old.reference_prefix == next.reference_prefix, "the reference prefix"),
        (old.defaults == next.defaults, "the default fields"),
        (old.category == next.category, "the category"),
        (old.swap_groups == next.swap_groups, "the swap groups"),
        (old.simulation == next.simulation, "the simulation model"),
        (old.provenance == next.provenance && old.source == next.source, "the attribution"),
    ];
    parts.into_iter().find_map(|(same, part)| (!same).then_some(part))
}

/// Whether the symbol's existing units look different on the sheet: its strokes, or a pin's
/// lead and labels. Appended units are reported separately.
fn drawing_changed(old: &SymbolDefinition, next: &SymbolDefinition) -> bool {
    old.units
        .iter()
        .zip(&next.units)
        .any(|(old, next)| old.drawing != next.drawing || !old.pins.iter().map(|pin| &pin.appearance).eq(next.pins.iter().map(|pin| &pin.appearance)))
}

/// Include only text that actually changes; exact from/to pins describe a revision-only update.
fn changed_text<const N: usize>(fields: [(&str, &String, &String); N]) -> Vec<Value> {
    fields
        .into_iter()
        .filter(|(_, before, after)| before != after)
        .map(|(field, before, after)| json!({"field":field,"before":before,"after":after}))
        .collect()
}
