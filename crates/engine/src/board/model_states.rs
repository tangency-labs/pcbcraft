//! The 3D model state of each placed footprint, as the model record contract defines it
//! (`docs/design/3d-model-records.md#model-states`). Exactly one state per footprint, checked in
//! the contract's order, so the states are mutually exclusive. A state never blocks opening,
//! editing, checks or saving; this is a read-only report.
//!
//! The editor captures a [`Job`] cheaply: bindings, pinned records and embedded assets are
//! classified from the immutable snapshot. Reading library bytes, hashing them and running the
//! STEP reader happen in [`Job::step`], one model per step, so a host runs them off the editor
//! thread. The STEP verdict depends only on the exact bytes, so it is cached by SHA-256 for the
//! session; library bytes are looked up again on every check, since installed libraries change.
use super::work::{Progress, Source};
use crate::{
    Command, CommandError, Param, Project, Session,
    library::{
        parts::{Alignment, ModelBinding, ModelRecord, Redistribution, Reference, SourceFrame},
        sources::{Catalog, ModelAssetError},
    },
    part_instances::model_storage::ModelMode,
    persistence::assets,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

/// Report the 3D model state of each placed footprint.
pub const INSPECT_MODEL_STATES: &str = "pcb.inspect_model_states";

/// Discoverable through the ordinary engine catalog by GUI and MCP clients.
pub(crate) const COMMAND: Command = Command {
    id: INSPECT_MODEL_STATES,
    title: "Inspect Model States",
    summary: "Report the 3D model state of each placed footprint without editing: no_body, unbound, record_missing, geometry_unavailable, hash_mismatch, kernel_unavailable, unreadable or bound, with the bound model, its storage mode and the reason. Reads model bytes and runs the STEP reader, so it can take a while on first use.",
    params: &[Param { required: false, summary: "Physical board UUID from inspection; omit for the project's board", ..crate::BOARD }],
};

/// The most STEP verdicts a session keeps. Past it the cache starts again; a verdict is only
/// ever recomputed, never wrong.
const MAX_CACHED_READS: usize = 4096;

/// One footprint's model state, in the contract's order of precedence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The package has no body on purpose.
    NoBody,
    /// No binding, including symbol-only instances and board-only placements.
    Unbound,
    /// The bound record is not pinned or cannot be read.
    RecordMissing,
    /// The record is readable but its bytes are missing.
    GeometryUnavailable,
    /// Bytes are present but their SHA-256 or size differs from the record.
    HashMismatch,
    /// The bytes match, but this build has no geometry kernel to read them.
    KernelUnavailable,
    /// The bytes match, but the STEP reader refused the file or at least one solid in it.
    Unreadable,
    /// The bytes match and the reader accepted every solid.
    Bound,
}

/// One placed footprint and its model state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    /// The placement, `footprint-N`.
    pub footprint: String,
    /// The owning component, `component-N`; omitted for a board-only placement.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    pub reference: String,
    pub state: State,
    /// The exact model record the package binds; omitted without a library binding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Reference>,
    /// Storage mode of the library binding, omitted for unbound placements.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModelMode>,
    /// Why the state is not `bound`, when there is more to say than the state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Every placed footprint of one board in board order, with a count per state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub footprints: Vec<Row>,
    pub counts: BTreeMap<State, usize>,
}

impl Report {
    /// The MCP reply, with the revision and board the report was computed for.
    pub fn reply(&self, source: &Source) -> Value {
        json!({"revision": source.revision(), "board": source.target().board, "model_states": self})
    }
}

/// The STEP reader's verdict on exact bytes: `bound`, `unreadable` or `kernel_unavailable`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Verdict {
    state: State,
    reason: Option<String>,
}

/// STEP verdicts by SHA-256, shared by a session's jobs.
#[derive(Clone, Debug, Default)]
pub(crate) struct ReadCache(Arc<Mutex<BTreeMap<String, Verdict>>>);

impl ReadCache {
    /// The cached verdict for bytes with this SHA-256. The lock is held only for the lookup.
    fn get(&self, sha256: &str) -> Option<Verdict> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(sha256).cloned()
    }

    /// Keep a verdict, starting the cache again once it holds [`MAX_CACHED_READS`] entries.
    fn insert(&self, sha256: &str, verdict: Verdict) {
        let mut cache = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= MAX_CACHED_READS {
            cache.clear();
        }
        cache.insert(sha256.to_owned(), verdict);
    }
}

/// Where a pinned record's bytes come from.
enum Bytes {
    /// Verified embedded bytes the project carries.
    Embedded(Arc<[u8]>),
    /// Verified for this session and omitted from saves.
    Linked(Arc<[u8]>),
    /// Whatever an installed library supplies, verified when the job reads it.
    Library,
}

/// A pinned record still to read, where its bytes come from, and the rows it decides. A record that
/// some packages are assigned and others get as a footprint default makes two of these.
pub struct PlacedModel {
    pub record: Arc<ModelRecord>,
    bytes: Bytes,
    pub placements: Vec<ModelPlacement>,
}

/// Board coordinates and package alignment for one occurrence of a pinned model.
#[derive(Clone, Copy)]
pub struct ModelPlacement {
    row: usize,
    /// The board placement this occurrence belongs to, addressed as `footprint-{id}`.
    pub footprint: u64,
    pub position: super::Point,
    pub rotation: u16,
    pub bottom: bool,
    pub alignment: Option<Alignment>,
    /// Imported KiCad body angles describe the inverse of the native alignment rotation.
    pub kicad_rotation: bool,
    /// Per-instance scale, applied in the STEP file frame before alignment.
    pub scale_ppm: Option<super::footprint_assets::Axes>,
}

impl ModelPlacement {
    /// The placed footprint's ID, `footprint-N`, as board inspection reports it.
    pub fn footprint(&self) -> String {
        format!("footprint-{}", self.footprint)
    }
}

/// Grouping must preserve the redistribution decision as well as the geometry and source frame.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModelGroupKey(Reference, String, u64, bool, Option<SourceFrame>, Redistribution);

impl ModelGroupKey {
    /// Include the coordinate correction applied when building the shared mesh.
    fn new(record: &ModelRecord, embedded: bool) -> Self {
        Self(record.reference(), record.geometry.sha256.clone(), record.geometry.size_bytes, embedded, record.source_frame, record.redistribution)
    }
}

impl PlacedModel {
    /// True when rendering never needs to open an external library file.
    pub fn is_embedded(&self) -> bool {
        matches!(self.bytes, Bytes::Embedded(_))
    }

    /// Keep these groups distinct in consumers that cache or assemble placement lists.
    pub fn group_key(&self) -> ModelGroupKey {
        ModelGroupKey::new(&self.record, self.is_embedded())
    }

    /// Read on a worker. Embedded assets were verified on adoption and linked bytes
    /// are verified against this exact record every time they are requested.
    pub fn read(&self, catalog: &Catalog) -> Result<Arc<[u8]>, ModelAssetError> {
        match &self.bytes {
            Bytes::Embedded(bytes) | Bytes::Linked(bytes) => Ok(Arc::clone(bytes)),
            Bytes::Library => catalog.verified_model_asset(&self.record),
        }
    }
}

/// A captured, read-only check of one board's model states. Only its host publishes the report.
pub struct Job {
    source: Source,
    catalog: Arc<Catalog>,
    cache: ReadCache,
    rows: Vec<Row>,
    /// Records still to read, each with the rows it decides.
    pending: std::vec::IntoIter<PlacedModel>,
    total: usize,
    canceled: Arc<AtomicBool>,
}

/// Adapt an already verified footprint payload for the shared STEP reader. This transient
/// identity grants no library publication rights and never opens the source locator.
pub(crate) fn imported_record(asset: &super::footprint_assets::Asset, size: u64) -> ModelRecord {
    use crate::library::parts::{Geometry, GeometryKind, MODEL_FORMAT};
    ModelRecord {
        format: MODEL_FORMAT.into(),
        library: if asset.storage == super::footprint_assets::Storage::Packaged { "packaged-step" } else { "linked-step" }.into(),
        id: format!("step-{}", &asset.sha256[..32]),
        revision: 1,
        name: "Imported STEP".into(),
        license: "NOASSERTION".into(),
        source: super::definition::Source { kind: "footprint".into(), reference: asset.sha256.clone(), locator: asset.path.clone() },
        redistribution: Redistribution::Unknown,
        geometry: Geometry { kind: GeometryKind::Step, sha256: asset.sha256.clone(), size_bytes: size },
        source_frame: None,
    }
}

/// Models to read, with those assigned to a package before footprint defaults, so that a 3D view
/// that can't show everything leaves out defaults first.
type Reads = BTreeMap<(bool, ModelGroupKey), PlacedModel>;

/// The leading key of an assigned model in [`Reads`], and of a footprint default.
const ASSIGNED: bool = false;
const DEFAULT: bool = true;

/// Join the two entries of a record used both ways from the same bytes, so that a check reads and
/// counts it once. An embedded copy and a library file stay apart: either can be missing or differ,
/// and each row reports its own.
fn one_per_record(reads: Reads) -> Vec<PlacedModel> {
    let mut records: BTreeMap<ModelGroupKey, PlacedModel> = BTreeMap::new();
    for ((_, key), mut model) in reads {
        match records.entry(key) {
            std::collections::btree_map::Entry::Occupied(mut entry) => entry.get_mut().placements.append(&mut model.placements),
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(model);
            }
        }
    }
    records.into_values().collect()
}

impl Project {
    /// Group visible footprint bodies by digest while retaining each independent transform.
    /// A native binding or explicitly selected library default takes precedence.
    fn place_imported(&self, fp: &super::definition::FootprintDefinition, placement: ModelPlacement, reads: &mut Reads, row: &mut Row) {
        for body in &fp.imported_body_models {
            use super::footprint_assets::{MediaType, Storage};
            if body.visible == Some(false) || body.opacity_ppm == Some(0) {
                continue;
            }
            let Some(asset) = fp.assets.iter().find(|a| a.media_type == MediaType::Step && body.asset.as_ref() == Some(&a.id)) else { continue };
            let embedded = asset.storage == Storage::Packaged;
            let Some(bytes) = (if embedded { self.asset_payloads.get(&asset.path) } else { self.linked_steps.get(&asset.sha256) }) else {
                // Keep readable siblings for previews, but mark the footprint incomplete for export.
                row.state = State::GeometryUnavailable;
                let source = if embedded { "embedded" } else { "linked" };
                row.reason.get_or_insert_with(|| format!("{source} STEP body unavailable"));
                continue;
            };
            let record = imported_record(asset, bytes.len() as u64);
            row.mode = Some(if embedded { ModelMode::Embed } else { ModelMode::Link });
            let group = reads.entry((DEFAULT, ModelGroupKey::new(&record, embedded))).or_insert_with(|| PlacedModel {
                record: Arc::new(record),
                bytes: if embedded { Bytes::Embedded(bytes.clone()) } else { Bytes::Linked(bytes.clone()) },
                placements: Vec::new(),
            });
            let rotation_mdeg = body.rotation_mdeg.map(|r| crate::library::parts::RotationMdeg { x: r.x, y: r.y, z: r.z });
            let alignment = Some(Alignment { offset: body.offset, rotation_mdeg });
            group.placements.push(ModelPlacement { alignment, kicad_rotation: true, scale_ppm: body.scale_ppm, ..placement });
        }
    }

    /// External geometry verified for this session is never part of the saved archive.
    pub fn linked_step_bytes(&self, record: &ModelRecord) -> Option<Arc<[u8]>> {
        self.linked_steps.get(&record.geometry.sha256).filter(|bytes| bytes.len() as u64 == record.geometry.size_bytes).cloned()
    }

    /// Shared, verified bytes for previews of a model pinned in this project.
    pub fn embedded_model_bytes(&self, record: &ModelRecord) -> Option<Arc<[u8]>> {
        self.asset_payloads
            .get(&assets::model_asset_path(&record.geometry.sha256))
            .filter(|bytes| bytes.len() as u64 == record.geometry.size_bytes)
            .cloned()
    }

    /// Resolve the board's package bindings once per exact record. Missing records
    /// and unavailable embedded assets have no geometry to draw. Assigned models come before
    /// footprint defaults, and a record used both ways comes twice with the same group key.
    pub fn placed_models(&self) -> Vec<PlacedModel> {
        self.model_rows(None, true, None).1.into_values().collect()
    }

    /// Include linked footprint defaults when a library catalog is available.
    pub fn placed_models_with_catalog(&self, catalog: &Catalog) -> Vec<PlacedModel> {
        self.model_rows(Some(catalog), true, None).1.into_values().collect()
    }

    /// Visible placements grouped once per record across assignments and defaults,
    /// with every placed footprint's row as far
    /// as the snapshot can classify it. A footprint with no placed model keeps the state and
    /// reason that leave it without one: `no_body`, `unbound`, `record_missing`,
    /// `geometry_unavailable` or `hash_mismatch`. An imported footprint missing a visible STEP
    /// asset is `geometry_unavailable` even if other bodies are placed. Otherwise placed rows
    /// stay `unbound` until their bytes are read.
    pub fn placed_models_and_rows(&self, catalog: Option<&Catalog>) -> (Vec<Row>, Vec<PlacedModel>) {
        self.assembly_model_rows(catalog, None)
    }

    /// Resolve the export's package bindings, using the validated build's pinned selections
    /// in place of Base without changing the board's placement data.
    pub fn assembly_model_rows(
        &self,
        catalog: Option<&Catalog>,
        variant: Option<&super::assembly::variants::Variant>,
    ) -> (Vec<Row>, Vec<PlacedModel>) {
        let (rows, reads) = self.model_rows(catalog, true, variant);
        (rows, one_per_record(reads))
    }

    /// Remember embedded model assets an open found with bytes that differ from the record.
    pub(crate) fn reject_model_assets(&mut self, paths: BTreeSet<String>) {
        Arc::make_mut(&mut self.rejected_model_assets).extend(paths);
    }

    /// Classify each placed footprint as far as the snapshot can: every state except those that
    /// need bytes read. Returns the rows and, for each pinned record whose bytes must be read,
    /// where they come from and the rows that wait for it.
    fn model_rows(
        &self,
        catalog: Option<&Catalog>,
        include_packaged: bool,
        variant: Option<&super::assembly::variants::Variant>,
    ) -> (Vec<Row>, Reads) {
        let mut rows = Vec::new();
        let mut reads = Reads::new();
        for footprint in self.board.footprints() {
            let owner = footprint.schematic_owner();
            // A footprint whose component was deleted keeps its owner and accepted reference
            // while it waits for a reviewed update; with no live component it is unbound.
            let component = owner.and_then(|owner| self.components.get(&owner));
            let mut row = Row {
                footprint: format!("footprint-{}", footprint.id),
                component: owner.map(|owner| format!("component-{owner}")),
                reference: footprint.reference_on(self).unwrap_or_default().to_owned(),
                state: State::Unbound,
                model: None,
                mode: None,
                reason: None,
            };
            let part =
                component.and_then(|component| variant.and_then(|build| build.substitutions.get(&component.ordinal)).or(component.part.as_ref()));
            let package = part.and_then(|part| part.resolved.definition.packages.get(part.package.as_ref()?));
            let placement = ModelPlacement {
                row: rows.len(),
                footprint: footprint.id,
                position: super::Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm },
                rotation: footprint.rotation,
                bottom: footprint.bottom,
                alignment: None,
                scale_ppm: None,
                kicad_rotation: false,
            };
            let (record, alignment, embedded, rank) = match package.and_then(|p| p.model.as_ref()) {
                Some(ModelBinding::NoBody {}) => {
                    row.state = State::NoBody;
                    rows.push(row);
                    continue;
                }
                Some(ModelBinding::Library { definition: model, alignment }) => {
                    row.model = Some(model.clone());
                    let Some(record) = part.and_then(|p| p.resolved.models.get(model)) else {
                        row.state = State::RecordMissing;
                        row.reason = Some("the project does not pin this model record".into());
                        rows.push(row);
                        continue;
                    };
                    let embedded = self.model_storage.mode(model) == ModelMode::Embed && record.redistribution == Redistribution::Allowed;
                    (record.clone(), *alignment, embedded, ASSIGNED)
                }
                None => {
                    let Some(fp) = footprint.key().and_then(|k| self.board.definitions.get(&k)) else {
                        rows.push(row);
                        continue;
                    };
                    let link = super::footprint_assets::default_step::read(&fp.assets, &fp.imported_body_models);
                    if include_packaged && link.is_none() {
                        self.place_imported(fp, placement, &mut reads, &mut row);
                        rows.push(row);
                        continue;
                    }
                    let (Some(link), Some(catalog)) = (link, catalog) else {
                        rows.push(row);
                        continue;
                    };
                    row.model = Some(link.model.clone());
                    row.mode = Some(ModelMode::Link);
                    match link.resolve(catalog) {
                        Ok(record) => (record, link.alignment, false, DEFAULT),
                        Err(reason) => {
                            row.state = State::RecordMissing;
                            row.reason = Some(reason);
                            rows.push(row);
                            continue;
                        }
                    }
                }
            };
            row.mode = Some(if embedded { ModelMode::Embed } else { ModelMode::Link });
            let mut place = |bytes| {
                let group = reads.entry((rank, ModelGroupKey::new(&record, embedded))).or_insert_with(|| PlacedModel {
                    record: record.clone(),
                    bytes,
                    placements: Vec::new(),
                });
                group.placements.push(ModelPlacement { alignment, ..placement });
            };
            if embedded {
                let path = assets::model_asset_path(&record.geometry.sha256);
                match self.asset_payloads.get(&path) {
                    Some(bytes) if bytes.len() as u64 == record.geometry.size_bytes => {
                        place(Bytes::Embedded(bytes.clone()));
                    }
                    // Another record with the same SHA-256 adopted these bytes; their size
                    // differs from this record's, so only this record reports a mismatch.
                    Some(bytes) => {
                        row.state = State::HashMismatch;
                        row.reason = Some(format!("{path} has {} bytes; the record says {}", bytes.len(), record.geometry.size_bytes));
                    }
                    None if self.rejected_model_assets.contains(&path) => {
                        row.state = State::HashMismatch;
                        row.reason = Some(format!("{path} differs from the record"));
                    }
                    None => {
                        row.state = State::GeometryUnavailable;
                        row.reason = Some(format!("the project does not carry {path}"));
                    }
                }
            } else {
                place(Bytes::Library);
            }
            rows.push(row);
        }
        (rows, reads)
    }
}

impl Session {
    /// Share the installed sources with a background model reader.
    pub fn model_catalog(&self) -> Arc<Catalog> {
        Arc::clone(&self.libraries)
    }

    /// Capture the board's model states for a worker. Nothing is read here: the job reads
    /// library bytes and runs the STEP reader in its steps.
    pub fn model_states_job(&self, params: &Value) -> Result<Job, CommandError> {
        self.authorize_command(INSPECT_MODEL_STATES)?;
        self.refuse_stale(INSPECT_MODEL_STATES, params)?;
        self.validate_project_command(INSPECT_MODEL_STATES, params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("No project is open.".into()))?;
        let target = snapshot.resolve_board(params["board"].as_str())?;
        let effective = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?.effective_rules();
        let (rows, pending) = snapshot.model_rows(Some(self.libraries()), false, None);
        let pending = one_per_record(pending);
        let total = pending.len();
        Ok(Job {
            source: Source {
                fill_authority: snapshot.fill_authority(),
                fill_slot_stamp: None,
                snapshot,
                session: self.clearance_identity.clone(),
                opening: self.history_root_revision(),
                revision: self.revision(),
                target,
                effective,
            },
            catalog: self.libraries.clone(),
            cache: self.model_reads.clone(),
            rows,
            pending: pending.into_iter(),
            total,
            canceled: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Drain the same job in headless execution.
    pub(crate) fn inspect_model_states(&self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.model_states_job(params)?;
        while !job.step() {}
        let report = job.take_report().ok_or_else(|| CommandError::Unavailable("Model state check canceled.".into()))?;
        Ok(report.reply(job.source()))
    }
}

impl Job {
    /// Immutable publication authority checked by every job host.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Models read so far, out of the distinct pinned records that need reading.
    pub fn progress(&self) -> Progress {
        Progress { stage: "Checking 3D models", completed: self.total - self.pending.len(), total: self.total }
    }

    /// A worker samples this flag between models; a canceled job reports nothing.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.canceled.clone()
    }

    /// Read and check at most one model, then report whether the job is done.
    pub fn step(&mut self) -> bool {
        if self.canceled.load(Ordering::Acquire) {
            return true;
        }
        let Some(model) = self.pending.next() else { return true };
        let verdict = verdict(&self.catalog, &self.cache, &model);
        for placement in model.placements {
            if let Some(row) = self.rows.get_mut(placement.row) {
                row.state = verdict.state;
                row.reason.clone_from(&verdict.reason);
            }
        }
        self.pending.len() == 0
    }

    /// Take the complete report once; a canceled or unfinished job has none.
    pub fn take_report(&mut self) -> Option<Report> {
        if self.canceled.load(Ordering::Acquire) || self.pending.len() != 0 {
            return None;
        }
        let footprints = std::mem::take(&mut self.rows);
        let mut counts = BTreeMap::new();
        for row in &footprints {
            *counts.entry(row.state).or_default() += 1;
        }
        Some(Report { footprints, counts })
    }
}

/// The state of a pinned record's bytes: missing or different library bytes, else the STEP
/// reader's verdict on the exact bytes, from the cache when it has one.
fn verdict(catalog: &Catalog, cache: &ReadCache, model: &PlacedModel) -> Verdict {
    let sha256 = &model.record.geometry.sha256;
    let bytes = match model.read(catalog) {
        Ok(bytes) => bytes,
        Err(ModelAssetError::Missing(reason)) => return Verdict { state: State::GeometryUnavailable, reason: Some(reason) },
        Err(ModelAssetError::Mismatch(reason)) => return Verdict { state: State::HashMismatch, reason: Some(reason) },
    };
    if let Some(verdict) = cache.get(sha256) {
        return verdict;
    }
    let verdict = read(&bytes);
    cache.insert(sha256, verdict.clone());
    verdict
}

/// Run the STEP reader of the 3D views on verified bytes, which may fit an edge trim within the
/// file's tolerance. A partial read is never used: one refused solid makes
/// the whole model `unreadable`, and the reason names each refused entity.
fn read(bytes: &[u8]) -> Verdict {
    let unreadable = |reason: String| Verdict { state: State::Unreadable, reason: Some(reason) };
    match pcbcraft_geometry::read_step_preview(bytes) {
        Err(error) if error.code() == pcbcraft_geometry::ErrorCode::KernelUnavailable => Verdict { state: State::KernelUnavailable, reason: None },
        Err(error) => unreadable(error.to_string()),
        Ok(read) if !read.refused.is_empty() => {
            let refused: Vec<String> = read.refused.iter().map(|item| format!("#{} ({}: {})", item.entity, item.code, item.message)).collect();
            unreadable(format!("the STEP reader refused {}", refused.join(", ")))
        }
        Ok(read) if read.bodies.is_empty() => unreadable("the file contains no solid".into()),
        Ok(_) => Verdict { state: State::Bound, reason: None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pin cut at an angle has an elliptic edge on its side, which the 3D views can show.
    #[test]
    fn fitted_step_model_state_matches_kernel_availability() {
        let verdict = read(include_bytes!("../../../geometry/tests/fixtures/step-fitted/slanted_pin.step"));
        let expected = if pcbcraft_geometry::HAS_STEP_KERNEL { State::Bound } else { State::KernelUnavailable };
        assert_eq!(verdict.state, expected, "{:?}", verdict.reason);
    }

    #[test]
    fn read_groups_distinguish_origin_declared_size_and_source_frame() {
        let session = crate::Session::default();
        let record = session.libraries().source_items("bundled-basic-components").iter().find_map(|item| item.model()).unwrap();
        let mut group = PlacedModel { record, bytes: Bytes::Library, placements: Vec::new() };
        Arc::make_mut(&mut group.record).source_frame = None;
        let linked = group.group_key();
        let frame = SourceFrame { up_axis: Some(crate::library::parts::UpAxis::Y), origin_offset: None };
        Arc::make_mut(&mut group.record).source_frame = Some(frame);
        assert_ne!(group.group_key(), linked);
        Arc::make_mut(&mut group.record).source_frame = None;
        group.bytes = Bytes::Embedded(Arc::default());
        assert_ne!(group.group_key(), linked);
        group.bytes = Bytes::Library;
        Arc::make_mut(&mut group.record).geometry.size_bytes += 1;
        assert_ne!(group.group_key(), linked);
    }
}
