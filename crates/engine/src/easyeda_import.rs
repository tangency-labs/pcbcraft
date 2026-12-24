//! Import an EasyEDA Pro PCB project's board document as a native standalone board project.
//!
//! The `.epru` row database (or `.epro2` archive's row database) is decoded by
//! `pcbcraft-easyeda`. Supported footprints, pads, board copper, outline, silkscreen, mask and
//! paste artwork become native board objects and pinned footprint definitions. Anything that
//! would change copper, connectivity or fabrication without an exact native representation is
//! refused with addressed reasons; non-blocking omissions are listed in [`Report`].

mod geometry;
mod schematic;

use crate::{
    CommandError, Project, Session,
    board::{
        self,
        definition::{self, Artwork, CircularNpth, CopperBinding, FootprintDefinition, GraphicPurpose, PadShape, RectPad},
        drawing::{Drawing, Drawings, Text as DrawingText, VerticalAlign},
        local_nets::{LocalNets, Row as LocalNetRow},
        pad_process::Process,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack},
        setup::{BoardSetup, LayerPurpose, Side, Stratum},
        slot::PlatedSlot,
        track::{Track, Via},
    },
    library_graphics::{Fill, Geometry, Graphic},
    schematic::{Point, TextAlign},
};
use pcbcraft_easyeda::pcb::{
    self, Attr, BoardDocument, Component, DeviceDocument, FootprintDocument, LayerPhys, Pad, PadDef, PadNet, Point as SourcePoint, Rules, SinglePath,
    Text as SourceText,
};
use pcbcraft_easyeda::{Document, Project as EasyedaProject};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Replace the open project with one imported from an EasyEDA Pro board row database (`.epru`
/// text). Undoable. Headless sessions only.
pub const IMPORT: &str = "project.import_easyeda_board";

/// Largest board row database accepted by the direct command, in bytes.
pub const MAX_TEXT_BYTES: usize = 8 << 20;
/// Longest base64 the command accepts for an `.epro2` archive of [`MAX_TEXT_BYTES`].
pub const MAX_TEXT_BASE64: usize = MAX_TEXT_BYTES.div_ceil(3) * 4;

/// Most pad references all placements together may copy from their footprint definitions.
///
/// Each board-only placement owns a copy of its definition's pad-number list for its unconnected
/// pads. Bounding the cumulative copies keeps a source that reuses a maximum-size footprint from
/// expanding to the product of the native board placement and per-footprint pad limits.
const MAX_PLACEMENT_PADS: usize = 128 * board::definition::MAX_PADS;

const BOARD_REFUSED: &str = "This EasyEDA Pro board can't be imported exactly:";
const SCHEMATIC_REFUSED: &str = "This EasyEDA Pro schematic can't be imported exactly:";
const NOT_BLOCKING: &str = "These items don't block the import; they are left out or converted:";
const NAMED_REFUSALS: usize = 20;
const LIBRARY_NAME: &str = "easyeda-import";

/// What an EasyEDA import left out or converted, by description, with how often.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    notes: BTreeMap<String, usize>,
}

impl Report {
    /// Count one more occurrence of `what`.
    pub fn note(&mut self, what: &str) {
        self.add(what, 1);
    }

    /// Count `count` more occurrences of `what`.
    pub fn add(&mut self, what: &str, count: usize) {
        if count == 0 {
            return;
        }
        let total = self.notes.entry(what.to_owned()).or_default();
        *total = total.saturating_add(count);
    }

    /// Each description with its count, ordered by description.
    pub fn notes(&self) -> impl Iterator<Item = (&str, usize)> {
        self.notes.iter().map(|(what, count)| (what.as_str(), *count))
    }

    /// The report as command output.
    pub fn to_json(&self) -> Value {
        Value::Array(self.notes().map(|(what, count)| serde_json::json!({"what": what, "count": count})).collect())
    }
}

/// A finished import: the native project and its conversion report.
#[derive(Debug, Clone)]
pub struct Imported {
    /// The imported project, ready to adopt or save.
    pub project: Arc<Project>,
    /// What was left out or converted.
    pub report: Report,
}

#[derive(Default)]
struct Refusals {
    named: Vec<String>,
    more: BTreeSet<String>,
    /// Items left out of an otherwise complete import; reported, not refused.
    skipped: BTreeSet<String>,
}

impl Refusals {
    /// Record a distinct refusal reason, naming at most [`NAMED_REFUSALS`].
    fn add(&mut self, reason: String) {
        if self.named.contains(&reason) {
            return;
        }
        if self.named.len() < NAMED_REFUSALS {
            self.named.push(reason);
        } else {
            self.more.insert(reason);
        }
    }

    /// Leave one item out of the import and report why, so the rest still imports.
    fn skip(&mut self, reason: String) {
        self.skipped.insert(reason);
    }

    /// Move the skipped items into `report` as individual `left out:` lines.
    fn flush_skips(&mut self, report: &mut Report) {
        for reason in std::mem::take(&mut self.skipped) {
            report.note(&format!("left out: {reason}"));
        }
    }

    /// Whether no reason has been found.
    fn is_empty(&self) -> bool {
        self.named.is_empty()
    }

    /// Move skipped items into `report`, then fail with the refusal error, carrying `report`,
    /// when any blocking reason was recorded.
    fn check(&mut self, header: &str, report: &mut Report) -> Result<(), CommandError> {
        self.flush_skips(report);
        if self.is_empty() { Ok(()) } else { Err(std::mem::take(self).into_error_with(header, report)) }
    }

    /// Build the refusal error, appending non-blocking report lines when present.
    fn into_error(self, report: &Report) -> CommandError {
        self.into_error_with(BOARD_REFUSED, report)
    }

    /// Build the refusal error under `header`, appending non-blocking report lines when present.
    fn into_error_with(self, header: &str, report: &Report) -> CommandError {
        let mut lines = vec![header.to_owned()];
        lines.extend(self.named.iter().map(|reason| format!("- {reason}")));
        if !self.more.is_empty() {
            lines.push(format!("- and {} more", self.more.len()));
        }
        if report.notes().next().is_some() {
            lines.push(NOT_BLOCKING.to_owned());
            lines.extend(report.notes().map(|(what, count)| format!("  left out or converted: {what} ({count}×)")));
        }
        CommandError::InvalidParams(lines.join("\n"))
    }
}

/// Content-derived identities for imported records, stable under unrelated edits.
struct RecordIds {
    project: Uuid,
    seen: BTreeMap<[u8; 32], u64>,
}

impl RecordIds {
    /// An empty identity table for the project `project`.
    fn new(project: Uuid) -> Self {
        Self { project, seen: BTreeMap::new() }
    }

    /// A deterministic identity for a record of `kind` with serialized `content`. Identical
    /// records get distinct identities by occurrence order; serialization failure is an error.
    fn id(&mut self, kind: &str, content: &impl Serialize) -> Result<Uuid, CommandError> {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(content).map_err(|error| CommandError::Unavailable(format!("imported record identity: {error}")))?;
        let digest =
            Sha256::new().chain_update((kind.len() as u64).to_le_bytes()).chain_update(kind.as_bytes()).chain_update(bytes).finalize().into();
        let occurrence = self.seen.entry(digest).or_default();
        let scope = crate::id_entropy::SeededScope::new(&[b"easyeda-board-record", self.project.as_bytes(), &digest, &occurrence.to_le_bytes()]);
        *occurrence = occurrence.saturating_add(1);
        let id = crate::fresh_id()?;
        drop(scope);
        Ok(id)
    }

    /// The identity of a drawing on the named source `layer`, ignoring its own placeholder ids.
    fn drawing(&mut self, layer: &str, drawing: &Drawing) -> Result<Uuid, CommandError> {
        let content = Drawing { id: Uuid::nil(), layer: Uuid::nil(), ..drawing.clone() };
        self.id("drawing", &(layer, content))
    }
}

/// Map a reader error to the command error, keeping size limits distinct.
fn read_error(error: pcbcraft_easyeda::Error) -> CommandError {
    match error {
        pcbcraft_easyeda::Error::TooLarge(message) => CommandError::CapExceeded(message),
        other => CommandError::InvalidParams(format!("The EasyEDA Pro project can't be read: {other}")),
    }
}

/// How far an import has come, shared between the worker running it and whoever shows it.
///
/// The import sets a total of work steps (components placed and wire routes drawn) and counts
/// them off; a reader polls [`Progress::fraction`] from any thread. Cloning shares the counters.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    total: Arc<std::sync::atomic::AtomicU64>,
    done: Arc<std::sync::atomic::AtomicU64>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}

impl Progress {
    /// The share of the work done, from 0 to 1, or `None` before the total is known.
    pub fn fraction(&self) -> Option<f32> {
        use std::sync::atomic::Ordering::Relaxed;
        let total = self.total.load(Relaxed);
        (total > 0).then(|| (self.done.load(Relaxed).min(total) as f32) / total as f32)
    }

    /// Announce the number of steps the import will take.
    pub(crate) fn set_total(&self, steps: usize) {
        self.total.store(steps as u64, std::sync::atomic::Ordering::Relaxed);
    }

    /// Ask the import to stop. It ends with an error at its next step.
    pub fn cancel(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Fail if [`Progress::cancel`] was called, without counting a step.
    pub(crate) fn check(&self) -> Result<(), CommandError> {
        if self.cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(CommandError::Unavailable("The EasyEDA import was canceled.".into()));
        }
        Ok(())
    }

    /// Count one finished step, or fail if [`Progress::cancel`] was called.
    pub(crate) fn advance(&self) -> Result<(), CommandError> {
        self.check()?;
        self.done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}

/// Import an `.epru` row database as a new standalone board project. The same name and text
/// always produce the same project identities.
pub fn import_standalone(name: &str, text: &str) -> Result<Imported, CommandError> {
    import_standalone_with_progress(name, text, &Progress::default())
}

/// [`import_standalone`], counting its steps into `progress`.
///
/// Accepts up to the reader's [`pcbcraft_easyeda::MAX_EPRU_BYTES`], the same bound as an archive's
/// database, so a file that imports inside an `.epro2` also imports on its own. The command's
/// `text` parameter keeps the smaller [`MAX_TEXT_BYTES`] a transport can carry.
pub fn import_standalone_with_progress(name: &str, text: &str, progress: &Progress) -> Result<Imported, CommandError> {
    if text.len() > pcbcraft_easyeda::MAX_EPRU_BYTES {
        return Err(CommandError::CapExceeded(format!("An EasyEDA row database may be at most {} MiB.", pcbcraft_easyeda::MAX_EPRU_BYTES >> 20)));
    }
    let _ids = crate::id_entropy::SeededScope::new(&[b"easyeda-board", name.as_bytes(), text.as_bytes()]);
    let source = pcbcraft_easyeda::read_epru(text).map_err(read_error)?;
    import_loaded(name, &source, progress)
}

/// Import an `.epro2` project archive as a new standalone board project.
pub fn import_archive(name: &str, bytes: &[u8]) -> Result<Imported, CommandError> {
    import_archive_with_progress(name, bytes, &Progress::default())
}

/// [`import_archive`], counting its steps into `progress`.
pub fn import_archive_with_progress(name: &str, bytes: &[u8], progress: &Progress) -> Result<Imported, CommandError> {
    if bytes.len() > pcbcraft_easyeda::MAX_EPRU_BYTES {
        return Err(CommandError::CapExceeded(format!("An EasyEDA `.epro2` archive may be at most {} MiB.", pcbcraft_easyeda::MAX_EPRU_BYTES >> 20)));
    }
    let _ids = crate::id_entropy::SeededScope::new(&[b"easyeda-board-archive", name.as_bytes(), bytes]);
    let source = pcbcraft_easyeda::read_epro2(bytes).map_err(read_error)?;
    import_loaded(name, &source, progress)
}

/// Trim a file-derived project name to a bounded single-line title. Control characters such as
/// newlines become spaces so `project.new` accepts the name; an empty result becomes `Imported`.
fn clip_name(name: &str) -> String {
    let flattened: String = name.chars().map(|character| if character.is_control() { ' ' } else { character }).collect();
    let text: String = flattened.trim().chars().take(200).collect();
    let text = text.trim_end().to_owned();
    if text.is_empty() { "Imported".into() } else { text }
}

/// Create the empty native project then convert the decoded EasyEDA project into it. A
/// cancellation that arrives at any point before the result is returned is an error.
fn import_loaded(name: &str, source: &EasyedaProject, progress: &Progress) -> Result<Imported, CommandError> {
    let has = |kind: &str| source.documents.iter().any(|document| document.doc_type == kind);
    if !has("PCB") && has("SCH_PAGE") {
        let imported = schematic::import(name, source, progress)?;
        progress.check()?;
        return Ok(imported);
    }
    let mut session = Session::default();
    session.apply("project.new", &serde_json::json!({"name": clip_name(name)}))?;
    let project = session.snapshot().ok_or_else(|| CommandError::NotFound("imported project is missing".into()))?;
    let imported = convert(Imported { project, report: Report::default() }, source, progress)?;
    progress.check()?;
    Ok(imported)
}

/// Clamp a user-facing label to a bounded single-line name.
///
/// Control characters are removed, the result is cut to 200 characters, trailing whitespace left
/// by the removal or cut is trimmed, and an empty result becomes `fallback`.
fn clean_label(text: &str, fallback: &str) -> String {
    let cleaned: String = text.chars().filter(|character| !character.is_control()).take(200).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() { fallback.to_owned() } else { cleaned.to_owned() }
}

/// Clamp a footprint definition identifier to the native ASCII id grammar.
fn definition_id(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|character| if character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-' { character } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if definition::valid_id(trimmed) { trimmed.to_owned() } else { fallback.to_owned() }
}

/// Convert the EasyEDA board and its footprint/device documents into the native project.
fn convert(mut imported: Imported, source: &EasyedaProject, progress: &Progress) -> Result<Imported, CommandError> {
    let board_docs: Vec<&Document> = source.documents.iter().filter(|document| document.doc_type == "PCB").collect();
    let Some((first, extra)) = board_docs.split_first() else {
        return Err(CommandError::InvalidParams("The EasyEDA Pro project contains no PCB document.".into()));
    };
    if !extra.is_empty() {
        imported.report.add("additional EasyEDA PCB documents left out", extra.len());
    }
    imported.report.add(
        "EasyEDA schematic pages left out of the board import",
        source.documents.iter().filter(|document| document.doc_type == "SCH_PAGE").count(),
    );
    let board_doc =
        pcb::board_document(first).map_err(|error| CommandError::InvalidParams(format!("The EasyEDA PCB document can't be read: {error}")))?;

    let mut refusals = Refusals::default();
    let mut footprints = BTreeMap::<String, FootprintDocument>::new();
    // A UUID shared by two documents can't say which land geometry a component means, so it is
    // unusable: neither document is kept and the components that name it are left out.
    let mut ambiguous_footprints = BTreeSet::<String>::new();
    for document in source.documents.iter().filter(|document| document.doc_type == "FOOTPRINT") {
        match pcb::footprint_document(document) {
            Ok(footprint) => {
                note_unsupported_footprint_records(document, &footprint.title, &mut imported.report);
                for reason in &footprint.skipped {
                    refusals.skip(format!("footprint {:?}: {reason}", footprint.title));
                }
                if footprints.contains_key(&footprint.uuid) || ambiguous_footprints.contains(&footprint.uuid) {
                    refusals.skip(format!("footprint document {}: duplicate footprint UUID {:?}", document.uuid, footprint.uuid));
                    ambiguous_footprints.insert(footprint.uuid.clone());
                } else {
                    footprints.insert(footprint.uuid.clone(), footprint);
                }
            }
            Err(error) => refusals.skip(format!("footprint document {}: {}", document.uuid, error)),
        }
    }
    footprints.retain(|uuid, _| !ambiguous_footprints.contains(uuid));
    let mut devices = BTreeMap::<String, DeviceDocument>::new();
    // Device UUIDs shared by documents that name different footprints cannot be resolved for
    // footprint lookup. The last document still supplies field-expression attributes as before;
    // components without an explicit footprint that rely on an ambiguous UUID are refused.
    let mut ambiguous_devices = BTreeSet::<String>::new();
    for document in source.documents.iter().filter(|document| document.doc_type == "DEVICE") {
        if let Ok(device) = pcb::device_document(document) {
            if let Some(existing) = devices.get(&device.uuid)
                && existing.attributes.get("Footprint") != device.attributes.get("Footprint")
            {
                ambiguous_devices.insert(device.uuid.clone());
            }
            devices.insert(device.uuid.clone(), device);
        }
    }

    for reason in &board_doc.skipped {
        refusals.skip(format!("board {reason}"));
    }
    note_unsupported_board_records(first, &mut imported.report);
    if !board_doc.pours.is_empty() {
        imported.report.add("EasyEDA copper pour outlines left out; tracks, vias and pad nets retained", board_doc.pours.len());
    }
    let fill_count: usize = board_doc.poured.iter().map(|poured| poured.fill_count).sum();
    if fill_count > 0 {
        imported.report.add("EasyEDA cached copper pour fill shapes left out", fill_count);
    }
    if !board_doc.dimensions.is_empty() {
        imported.report.add("EasyEDA board dimensions left out", board_doc.dimensions.len());
    }
    if !board_doc.primitives.regions.is_empty() {
        imported.report.add("EasyEDA board regions left out", board_doc.primitives.regions.len());
    }
    let rule_count = first.rows.iter().filter(|row| row.kind == "RULE" || row.kind == "RULE_SELECTOR").count();
    if rule_count > 0 {
        imported.report.add("EasyEDA board design rules and selectors left out; pad mask and paste expansions applied", rule_count);
    }
    let silk_opts = first.rows.iter().filter(|row| row.kind == "SILK_OPTS").count();
    if silk_opts > 0 {
        imported.report.add("EasyEDA silkscreen color settings left out", silk_opts);
    }
    if board_doc.rules.solder_mask_top.is_none() && board_doc.rules.solder_mask_bottom.is_none() {
        imported.report.note("EasyEDA solder-mask expansion rule missing; pad expansion defaults to zero");
    }
    if board_doc.rules.paste_top.is_none() && board_doc.rules.paste_bottom.is_none() {
        imported.report.note("EasyEDA paste expansion rule missing; pad expansion defaults to zero");
    }

    let (copper_codes, copper_count) = match copper_stack_codes(&board_doc) {
        Ok(result) => result,
        Err(reason) => {
            refusals.add(reason);
            refusals.flush_skips(&mut imported.report);
            return Err(refusals.into_error(&imported.report));
        }
    };
    let mut setup = BoardSetup::preset(copper_count as u64)?;
    let mut copper_ids = BTreeMap::new();
    for (code, facts) in copper_codes.iter().copied().zip(setup.copper_stack().map(|facts| facts.layer)) {
        copper_ids.insert(code, facts);
    }
    setup = match apply_stackup(setup, &board_doc, &copper_codes, &mut imported.report) {
        Ok(setup) => setup,
        Err(error) => {
            refusals.add(error);
            refusals.flush_skips(&mut imported.report);
            return Err(refusals.into_error(&imported.report));
        }
    };
    let mut layer_map = copper_ids.clone();
    for (code, purpose, side) in [
        (3u32, LayerPurpose::Silkscreen, Some(Side::Front)),
        (4, LayerPurpose::Silkscreen, Some(Side::Back)),
        (5, LayerPurpose::Mask, Some(Side::Front)),
        (6, LayerPurpose::Mask, Some(Side::Back)),
        (7, LayerPurpose::Paste, Some(Side::Front)),
        (8, LayerPurpose::Paste, Some(Side::Back)),
        (9, LayerPurpose::Fabrication, Some(Side::Front)),
        (10, LayerPurpose::Fabrication, Some(Side::Back)),
    ] {
        if let Some(layer) = setup.layers().iter().find(|layer| layer.purpose == purpose && layer.side == side) {
            layer_map.insert(code, layer.id);
        }
    }
    if let Some(layer) = setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Outline) {
        layer_map.insert(11, layer.id);
    }
    if let Some(layer) = setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front)) {
        layer_map.insert(3, layer.id);
    }
    if let Some(layer) = setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Back)) {
        layer_map.insert(4, layer.id);
    }
    // Add user layers only when board-level artwork actually uses them.
    let extra_codes: BTreeSet<u32> = board_doc
        .primitives
        .lines
        .iter()
        .map(|line| line.layer)
        .chain(board_doc.primitives.polys.iter().map(|poly| poly.layer))
        .chain(board_doc.primitives.fills.iter().map(|fill| fill.layer))
        .chain(board_doc.primitives.texts.iter().map(|text| text.layer))
        .chain(board_doc.primitives.arcs.iter().map(|arc| arc.layer))
        .filter(|code| !layer_map.contains_key(code) && *code != 12)
        .collect();
    for code in extra_codes {
        if copper_codes.contains(&code) {
            continue;
        }
        let (purpose, fallback) = if code == 14 { (LayerPurpose::Mechanical, "Mechanical") } else { (LayerPurpose::User, "User") };
        let source_name = board_doc
            .layers
            .get(&code)
            .map(|layer| layer.name.trim())
            .filter(|name| !name.is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control));
        let mut name = source_name.map(str::to_owned).unwrap_or_else(|| format!("{fallback} {code}"));
        if setup.layers().iter().any(|layer| layer.name.eq_ignore_ascii_case(&name)) {
            name = format!("{fallback} {code}");
        }
        if setup.layers().iter().any(|layer| layer.name.eq_ignore_ascii_case(&name)) {
            imported.report.add(&format!("board artwork on EasyEDA layer {code} left out"), 1);
            continue;
        }
        let previous_ids: BTreeSet<Uuid> = setup.layers().iter().map(|layer| layer.id).collect();
        match setup.with_added_technical_layer(name, purpose, None) {
            Ok(next) => {
                setup = next;
                // The new layer is the one id the previous setup did not have; other unmapped
                // layers (such as the preset courtyards) must not receive this artwork.
                let mut added = setup.layers().iter().filter(|layer| !previous_ids.contains(&layer.id));
                if let (Some(layer), None) = (added.next(), added.next()) {
                    layer_map.insert(code, layer.id);
                } else {
                    imported.report.add(&format!("board artwork on EasyEDA layer {code} left out"), 1);
                }
            }
            Err(_) => imported.report.add(&format!("board artwork on EasyEDA layer {code} left out"), 1),
        }
    }

    let scratch_id = crate::id_entropy::SeededScope::new(&[b"easyeda-board-identity", imported.project.id().as_bytes()]);
    let mut scratch = Session::default();
    scratch.open_snapshot(imported.project.clone());
    scratch.apply(board::identity::CREATE_BOARD, &serde_json::json!({"setup":setup,"expected_revision":scratch.revision()}))?;
    let mut project = scratch.open_project()?.clone();
    drop(scratch_id);
    let mut board = (*project.board).clone();
    let mut record_ids = RecordIds::new(project.id());
    let mut next = project.allocation_high_water();
    let mut drawing_items = DrawingBudget::default();
    let mut placement_pads = PlacementPadBudget::default();
    let mut tracks: Vec<Track> = Vec::new();
    let mut vias: Vec<Via> = Vec::new();
    let mut track_nets: Vec<(Uuid, String)> = Vec::new();
    let mut via_nets: Vec<(Uuid, String)> = Vec::new();
    let mut local_pad_nets: Vec<(u64, String, String)> = Vec::new();
    // Net already assigned to a placed footprint's pad, for conflict checks without rescanning.
    let mut assigned_pad_nets: BTreeMap<(u64, String), String> = BTreeMap::new();
    // Pads whose source rows name different nets: none of those nets is assigned, so file order
    // doesn't decide connectivity.
    let mut disputed_pads: BTreeSet<(u64, String)> = BTreeSet::new();
    // Resolve component attributes and referenced footprint documents.
    let mut attrs_by_parent = BTreeMap::<String, BTreeMap<String, Attr>>::new();
    for attr in &board_doc.attrs {
        if !attr.parent_id.is_empty() {
            attrs_by_parent.entry(attr.parent_id.clone()).or_default().insert(attr.key.clone(), attr.clone());
        }
    }
    let pad_net_rows = collect_pad_nets(&board_doc.pad_nets);
    // Keyed by (source footprint UUID, built for a bottom placement with swapped side rules) so a
    // generated variant can never alias another source footprint's own key.
    let mut definitions = BTreeMap::<DefinitionKey, FootprintDefinition>::new();
    let mut definition_pad_ids = BTreeMap::<DefinitionKey, BTreeMap<PadKey, String>>::new();
    let mut definition_layer4: BTreeMap<DefinitionKey, FootprintLayer4> = BTreeMap::new();
    // Build each referenced footprint definition once.
    let mut referenced_footprints = BTreeSet::new();
    // Components left out because their footprint can't be told apart; placement skips them too.
    let mut excluded_components = BTreeSet::<String>::new();
    for component in &board_doc.components {
        let attrs = attrs_by_parent.get(&component.id).cloned().unwrap_or_default();
        let explicit = attrs.get("Footprint").is_some_and(|attr| !attr.value.trim().is_empty());
        if !explicit && let Some(device) = attrs.get("Device").filter(|attr| ambiguous_devices.contains(&attr.value)) {
            refusals
                .skip(format!("component {}: device UUID {:?} is shared by DEVICE documents with different footprints", component.id, device.value));
            excluded_components.insert(component.id.clone());
            continue;
        }
        if let Some(fp) = resolve_component_footprint(&attrs, &devices) {
            referenced_footprints.insert(fp);
        }
    }
    let mut definition_owners = BTreeMap::<String, String>::new();
    for uuid in referenced_footprints {
        let Some(source_fp) = footprints.get(&uuid) else {
            continue;
        };
        let definition_key: DefinitionKey = (uuid.clone(), false);
        match build_footprint_definition(source_fp, &uuid, &board_doc, &board_doc.rules, &mut imported.report, &mut record_ids) {
            Ok(built) => {
                // Distinct source UUIDs can sanitize to one native id (`abc.def` and `abc_def`);
                // sharing one definition between different footprints would be silently wrong.
                if let Some(other) = definition_owners.insert(built.definition.id.clone(), uuid.clone()) {
                    refusals.skip(format!("footprints {other:?} and {uuid:?} map to the same native definition id {:?}", built.definition.id));
                    continue;
                }
                definition_pad_ids.insert(definition_key.clone(), built.pad_ids);
                definition_layer4.insert(definition_key.clone(), built.layer4);
                definitions.insert(definition_key.clone(), built.definition);
            }
            Err(reasons) => {
                for reason in reasons {
                    refusals.skip(reason);
                }
            }
        }
    }

    // Discover placement reference print settings before moving definitions into the board.
    let mut reference_styles = BTreeMap::<String, (board::reference::Text, Option<Point>)>::new();
    for component in &board_doc.components {
        if excluded_components.contains(&component.id) {
            continue;
        }
        let Some((designator, _, fp_uuid, _)) = component_identity(component, &attrs_by_parent, &devices) else {
            continue;
        };
        let Some(definition) = definitions.get(&(fp_uuid.clone(), false)) else { continue };
        let attrs = attrs_by_parent.get(&component.id).cloned().unwrap_or_default();
        let Some(attr) = attrs.get("Designator") else { continue };
        let Some(appearance) = reference_appearance(attr, component, definition, &mut imported.report) else {
            continue;
        };
        if appearance.visible != Some(true) {
            reference_styles.insert(component.id.clone(), (appearance, None));
            continue;
        }
        let Ok(origin) = geometry::point(SourcePoint { x: component.x, y: component.y }) else { continue };
        let Ok(rotation) = geometry::angle_degrees(component.angle) else { continue };
        let bottom = component.layer == 2;
        let Some((attr_x, attr_y)) = attr.x.zip(attr.y) else {
            reference_styles.insert(component.id.clone(), (appearance, None));
            continue;
        };
        let Ok(board_point) = geometry::point(SourcePoint { x: attr_x, y: attr_y }) else {
            reference_styles.insert(component.id.clone(), (appearance, None));
            continue;
        };
        let local = geometry::local_from_board(origin, rotation, bottom, board_point);
        let vertical = vertical_align(&attr.origin);
        let offset = definition
            .reference_offset_for_ink(&designator, board_silkscreen(&board), &appearance, local, vertical)
            .filter(|offset| *offset != board::DEFAULT_REFERENCE_OFFSET && board::valid_reference_offset(*offset));
        if offset.is_none() {
            imported.report.note("printed reference position could not be matched; automatic reference placement used");
        }
        reference_styles.insert(component.id.clone(), (appearance, offset));
    }

    // Place components in document order.
    progress.set_total(board_doc.components.len());
    for component in &board_doc.components {
        progress.advance()?;
        if excluded_components.contains(&component.id) {
            continue;
        }
        let Some((designator, _, fp_uuid, _)) = component_identity(component, &attrs_by_parent, &devices) else {
            refusals.skip(format!("component {}: missing designator or footprint", component.id));
            continue;
        };
        if let Err(why) = crate::schematic::check_reference(&designator) {
            refusals.skip(format!("component {:?}: {why}", designator));
            continue;
        }
        if !definitions.contains_key(&(fp_uuid.clone(), false)) {
            refusals.skip(format!("component {designator:?}: footprint {fp_uuid} is missing or was refused"));
            continue;
        }
        let bottom = match component.layer {
            1 => false,
            2 => true,
            other => {
                refusals.skip(format!("component {designator:?}: placement on unsupported EasyEDA layer {other}"));
                continue;
            }
        };
        // Board mask and paste rules are per physical side. A footprint is built with the top
        // rules, so a bottom placement uses a second definition built with the sides swapped
        // (its mounting side is the board bottom). Pad-level overrides stay as authored.
        let rules = &board_doc.rules;
        // A pad whose own top and bottom expansions differ also needs the swapped build.
        let pads_differ = footprints.get(&fp_uuid).is_some_and(|fp| {
            fp.primitives
                .pads
                .iter()
                .any(|pad| pad.top_solder_expansion != pad.bottom_solder_expansion || pad.top_paste_expansion != pad.bottom_paste_expansion)
        });
        let sides_differ = pads_differ || rules.solder_mask_top != rules.solder_mask_bottom || rules.paste_top != rules.paste_bottom;
        let use_variant = bottom && sides_differ;
        let variant: DefinitionKey = (fp_uuid.clone(), use_variant);
        // The native definition name of a generated variant; its native id is still checked for
        // collisions against every other definition below.
        let variant_name = if use_variant { format!("{fp_uuid}\u{1}bottom") } else { fp_uuid.clone() };
        if use_variant && !definitions.contains_key(&variant) {
            let Some(source_fp) = footprints.get(&fp_uuid) else { continue };
            // Mirror the pad overrides as well, so the mounting face reads the bottom values.
            let mut source_fp = source_fp.clone();
            for pad in &mut source_fp.primitives.pads {
                std::mem::swap(&mut pad.top_solder_expansion, &mut pad.bottom_solder_expansion);
                std::mem::swap(&mut pad.top_paste_expansion, &mut pad.bottom_paste_expansion);
            }
            let source_fp = &source_fp;
            let swapped = Rules {
                solder_mask_top: rules.solder_mask_bottom,
                solder_mask_bottom: rules.solder_mask_top,
                paste_top: rules.paste_bottom,
                paste_bottom: rules.paste_top,
            };
            match build_footprint_definition(source_fp, &variant_name, &board_doc, &swapped, &mut imported.report, &mut record_ids) {
                Ok(built) => {
                    if let Some(other) = definition_owners.insert(built.definition.id.clone(), variant_name.clone()) {
                        refusals.skip(format!(
                            "footprints {other:?} and {variant_name:?} map to the same native definition id {:?}",
                            built.definition.id
                        ));
                        continue;
                    }
                    definition_pad_ids.insert(variant.clone(), built.pad_ids);
                    definition_layer4.insert(variant.clone(), built.layer4);
                    definitions.insert(variant.clone(), built.definition);
                }
                Err(reasons) => {
                    for reason in reasons {
                        refusals.skip(reason);
                    }
                    continue;
                }
            }
        }
        let Some(pad_ids) = definition_pad_ids.get(&variant) else { continue };
        insert_shared_definition(&mut board, &definitions, &variant);
        let Some(definition) = definitions.get(&variant) else { continue };
        let origin = match geometry::point(SourcePoint { x: component.x, y: component.y }) {
            Ok(point) => point,
            Err(why) => {
                refusals.skip(format!("component {designator:?}: {why}"));
                continue;
            }
        };
        let rotation = match geometry::angle_whole_degrees(component.angle) {
            Ok(angle) => angle,
            Err(why) => {
                refusals.skip(format!("component {designator:?}: {why}"));
                continue;
            }
        };
        placement_pads.reserve(definition.pads.len())?;
        let next_id = next_identity(&mut next)?;
        let reference = reference_styles.remove(&component.id).or_else(|| {
            let attrs = attrs_by_parent.get(&component.id);
            let attr = attrs.and_then(|attrs| attrs.get("Designator"))?;
            let appearance = reference_appearance(attr, component, definition, &mut imported.report)?;
            Some((appearance, None))
        });
        let mut placed = board::Footprint::new(next_id, 0, 0, origin);
        placed.board_reference = Some(designator.clone());
        placed.library = Some(LIBRARY_NAME.to_owned());
        placed.definition.clone_from(&definition.id);
        placed.mapping = Some(BTreeMap::new());
        placed.unconnected_pads = definition.pads.iter().map(|pad| pad.number.clone()).collect();
        placed.rotation = rotation;
        placed.bottom = bottom;
        placed.locked = component.locked;
        if let Some((appearance, offset)) = reference {
            placed.reference_text = Some(appearance);
            placed.reference_offset = offset;
        }
        if let Err(why) = board.append(placed) {
            refusals.skip(format!("component {designator:?}: {why}"));
            continue;
        }
        // Apply PAD_NET assignments for this component.
        if let Some(rows) = pad_net_rows.get(&component.id) {
            for (pad_id, pad_number, net_name) in rows {
                if net_name.is_empty() {
                    continue;
                }
                let native_number = pad_ids.get(&PadKey::Id(pad_id.clone())).or_else(|| pad_ids.get(&PadKey::Number(pad_number.clone()))).cloned();
                let Some(native_number) = native_number else {
                    // The pad was left out of the footprint, which its own report line names.
                    let _ = (pad_number, pad_id);
                    imported.report.note(&format!("left out: component {designator:?}: net assignments to pads that were left out of its footprint"));
                    continue;
                };
                if disputed_pads.contains(&(next_id, native_number.clone())) {
                    continue;
                }
                if let Some(previous) = assigned_pad_nets.get(&(next_id, native_number.clone())) {
                    if previous != net_name {
                        refusals.skip(format!(
                            "component {designator:?}: pad {native_number} has conflicting nets {previous:?} and {net_name:?}; neither is assigned"
                        ));
                        assigned_pad_nets.remove(&(next_id, native_number.clone()));
                        disputed_pads.insert((next_id, native_number));
                    }
                    continue;
                }
                assigned_pad_nets.insert((next_id, native_number), net_name.clone());
            }
        }
        // Convert opposite-side footprint silkscreen (EasyEDA layer 4) to board drawings.
        if let Some(layer4) = definition_layer4.get(&variant) {
            emit_layer4_drawings(layer4, origin, rotation, bottom, &layer_map, &mut drawing_items, &mut record_ids, &mut imported.report)?;
        }
        // Visible non-designator attribute text (for example value expressions) is printed as
        // board silkscreen lettering at its authored position.
        if let Some(attrs) = attrs_by_parent.get(&component.id) {
            for (key, attr) in attrs {
                if drawing_items.exceeded {
                    break;
                }
                if key == "Designator" || !attr.value_visible {
                    continue;
                }
                let layer_code = match attr.layer {
                    3 => 3u32,
                    4 => 4u32,
                    _ => continue,
                };
                let Some((x, y)) = attr.x.zip(attr.y) else { continue };
                let Some(layer) = layer_map.get(&layer_code).copied() else { continue };
                let content = resolve_attribute(&attr.value, &attrs_by_parent, &devices, &component.id);
                if content.trim().is_empty() {
                    continue;
                }
                match make_board_text(
                    &content,
                    x,
                    y,
                    attr.font_size,
                    attr.stroke_width,
                    &attr.origin,
                    attr.angle,
                    attr.mirror,
                    layer,
                    &mut record_ids,
                    &format!("component text {key}"),
                ) {
                    Ok(drawing) => drawing_items.push(drawing),
                    Err(why) => imported.report.note(&format!("component {designator:?}: text {key:?} left out: {why}")),
                }
            }
        }
    }

    // The assignments that no conflict withdrew become the board-local pad nets.
    local_pad_nets.extend(assigned_pad_nets.iter().map(|((footprint, pad), net)| (*footprint, pad.clone(), net.clone())));

    // A net assignment for a component that does not exist would otherwise vanish silently.
    let placed_components: BTreeSet<&str> = board_doc.components.iter().map(|component| component.id.as_str()).collect();
    for (component_id, rows) in &pad_net_rows {
        if !placed_components.contains(component_id.as_str()) && rows.iter().any(|(_, _, net)| !net.is_empty()) {
            refusals.skip(format!("PAD_NET assigns a net to unknown component {component_id:?}"));
        }
    }

    // Standalone board pads become board-only single-pad footprints.
    let rules = board_doc.rules.clone();
    for (index, pad) in board_doc.primitives.pads.iter().enumerate() {
        progress.check()?;
        // A referenced footprint can sanitize to the same native id; skip past any taken key so
        // a standalone pad never replaces a placed footprint's definition.
        let mut definition_id = format!("board-pad-{:04}", index + 1);
        let mut attempt = 1usize;
        while definition_owners.contains_key(&definition_id) {
            attempt += 1;
            definition_id = format!("board-pad-{:04}-{attempt}", index + 1);
        }
        definition_owners.insert(definition_id.clone(), format!("standalone pad {}", index + 1));
        let pad_label: String = pad.number.trim().chars().filter(|character| !character.is_control()).take(120).collect();
        let pad_label = if pad_label.is_empty() { sanitize_locator(&pad.id) } else { pad_label };
        let mut definition = FootprintDefinition {
            format: definition::CURRENT_FORMAT.into(),
            library: LIBRARY_NAME.into(),
            id: definition_id.clone(),
            revision: 1,
            name: format!("Board pad {pad_label}"),
            license: "NOASSERTION".into(),
            source: definition::Source { kind: "easyeda-pro".into(), reference: "EasyEDA board pad".into(), locator: clip_locator(&pad.id) },
            pads: Vec::new(),
            non_plated_holes: Vec::new(),
            mechanical_slots: Vec::new(),
            user_layers: Vec::new(),
            layer_artwork: Vec::new(),
            fields: Vec::new(),
            process: None,
            net_ties: Vec::new(),
            jumper_groups: Vec::new(),
            rule_areas: Vec::new(),
            assets: Vec::new(),
            imported_body_models: Vec::new(),
            reference_images: Vec::new(),
            outline_cutouts: Vec::new(),
            outline_segments: Vec::new(),
            graphics: Vec::new(),
            artwork: Vec::new(),
            silkscreen: Vec::new(),
            reference: None,
            reference_offset: None,
            assembly_label: None,
            orientation: None,
            courtyard_required: false,
        };
        let converted = convert_pad(pad, &rules, &mut imported.report);
        match converted {
            Ok(mut converted) => {
                // The standalone pad becomes a single-pad definition placed at the pad's board
                // position, so its local pad, hole and slot geometry is centred at the origin
                // and keeps its own orientation instead of repeating the absolute coordinate.
                for hole in &mut converted.extra_non_plated {
                    hole.center = Point { x_nm: 0, y_nm: 0 };
                }
                for slot in &mut converted.extra_slots {
                    slot.center = Point { x_nm: 0, y_nm: 0 };
                }
                let Some(mut converted_pad) = converted.pad.take() else {
                    definition.non_plated_holes.append(&mut converted.extra_non_plated);
                    definition.mechanical_slots.append(&mut converted.extra_slots);
                    if !pad.net_name.is_empty() {
                        refusals.skip(format!("board pad {}: a non-plated hole cannot carry net {:?}", pad.id, pad.net_name));
                        continue;
                    }
                    if let Err(why) = definition.validate() {
                        refusals.skip(format!("board pad {}: {why}", pad.id));
                        continue;
                    }
                    let next_id = next_identity(&mut next)?;
                    let key = definition.key();
                    let origin = match geometry::point(pad.center) {
                        Ok(point) => point,
                        Err(why) => {
                            refusals.skip(format!("board pad {}: {why}", pad.id));
                            continue;
                        }
                    };
                    board.definitions.insert(key, Arc::new(definition));
                    let mut placed = board::Footprint::new(next_id, 0, 0, origin);
                    placed.board_reference = Some(format!("PAD{}", index + 1));
                    placed.library = Some(LIBRARY_NAME.to_owned());
                    placed.definition = definition_id;
                    placed.mapping = Some(BTreeMap::new());
                    placed.unconnected_pads = Vec::new();
                    placed.rotation = 0;
                    placed.locked = pad.locked;
                    if let Err(why) = board.append(placed) {
                        refusals.skip(format!("board pad {}: {why}", pad.id));
                    }
                    continue;
                };
                converted_pad.center = Point { x_nm: 0, y_nm: 0 };
                let number = if crate::schematic::PinNumber::new(&converted_pad.number).is_some() {
                    converted_pad.number.clone()
                } else {
                    imported.report.note("board pad with no valid pad number assigned native pad 1");
                    converted_pad.number = "1".to_owned();
                    "1".to_owned()
                };
                placement_pads.reserve(1)?;
                definition.pads.push(converted_pad);
                definition.non_plated_holes.append(&mut converted.extra_non_plated);
                definition.mechanical_slots.append(&mut converted.extra_slots);
                if let Err(why) = definition.validate() {
                    refusals.skip(format!("board pad {}: {why}", pad.id));
                    continue;
                }
                let next_id = next_identity(&mut next)?;
                let key = definition.key();
                let origin = match geometry::point(pad.center) {
                    Ok(point) => point,
                    Err(why) => {
                        refusals.skip(format!("board pad {}: {why}", pad.id));
                        continue;
                    }
                };
                board.definitions.insert(key, Arc::new(definition));
                let mut placed = board::Footprint::new(next_id, 0, 0, origin);
                placed.board_reference = Some(format!("PAD{}", index + 1));
                placed.library = Some(LIBRARY_NAME.to_owned());
                placed.definition = definition_id;
                placed.mapping = Some(BTreeMap::new());
                placed.unconnected_pads = vec![number.clone()];
                placed.rotation = 0;
                placed.locked = pad.locked;
                if let Err(why) = board.append(placed) {
                    refusals.skip(format!("board pad {}: {why}", pad.id));
                    continue;
                }
                if !pad.net_name.is_empty() {
                    local_pad_nets.push((next_id, number, pad.net_name.clone()));
                }
            }
            Err(why) => refusals.skip(format!("board pad {}: {why}", pad.id)),
        }
    }

    // Board lines: copper becomes tracks, other layers become board drawings.
    for line in &board_doc.primitives.lines {
        progress.check()?;
        if line.layer == 12 {
            refusals.skip(format!("board slot/cutout line {} is unsupported", line.id));
            continue;
        }
        if copper_codes.contains(&line.layer) {
            let Some(&layer) = copper_ids.get(&line.layer) else { continue };
            let converted = (|| -> Result<(), String> {
                let start = geometry::point(line.start)?;
                let end = geometry::point(line.end)?;
                let width_nm = geometry::length_nm(line.width)?;
                let id = record_ids.id("track", &(line.layer, width_nm, start, end)).map_err(|error| error.to_string())?;
                let track = Track { id, locked: line.locked, layer, width_nm, start, end };
                track.validate().map_err(|why| format!("track {}: {why}", line.id))?;
                if !line.net_name.is_empty() {
                    track_nets.push((id, line.net_name.clone()));
                }
                tracks.push(track);
                Ok(())
            })();
            if let Err(why) = converted {
                refusals.skip(format!("board line {}: {why}", line.id));
            }
        } else if let Some(&layer) = layer_map.get(&line.layer) {
            if drawing_items.exceeded {
                continue;
            }
            match make_straight_drawing(line.start, line.end, line.width, layer, line.layer == 11, &mut record_ids, "board line") {
                Ok(drawing) => drawing_items.push(drawing),
                // A board-outline line that cannot be represented would leave a wrong profile.
                Err(why) if line.layer == 11 => refusals.skip(format!("board outline line {}: {why}", line.id)),
                Err(why) => imported.report.note(&format!("board line {} left out: {why}", line.id)),
            }
        } else {
            imported.report.add(&format!("board line on EasyEDA layer {} left out", line.layer), 1);
        }
    }
    // Standalone arcs: support two-point circular arcs on copper or supported drawing layers.
    for arc in &board_doc.primitives.arcs {
        progress.check()?;
        if arc.layer == 12 {
            refusals.skip(format!("board slot/cutout arc {} is unsupported", arc.id));
            continue;
        }
        if drawing_items.exceeded {
            continue;
        }
        let converted = convert_standalone_arc(arc, &copper_codes, &copper_ids, &layer_map, &mut record_ids);
        match converted {
            Ok(ArcConversion::Arc) => {
                refusals.skip(format!("board arc {}: circular copper track arcs are not supported by this import slice", arc.id));
            }
            Ok(ArcConversion::Drawing(drawing)) => drawing_items.push(drawing),
            Err(why) => refusals.skip(format!("board arc {}: {why}", arc.id)),
        }
    }
    // Board polylines: outline, technical artwork or copper refusal.
    for poly in &board_doc.primitives.polys {
        progress.check()?;
        if poly.layer == 12 {
            refusals.skip(format!("board slot/cutout polyline {} is unsupported", poly.id));
            continue;
        }
        let is_outline = poly.poly_type == "BOARD_OUTLINE" || poly.layer == 11;
        if copper_codes.contains(&poly.layer) {
            refusals.skip(format!("board copper polyline {} is unsupported; use tracks or vias", poly.id));
            continue;
        }
        if drawing_items.exceeded {
            continue;
        }
        if is_outline {
            match exact_drawings_for_path(&poly.path, false, layer_map.get(&11).copied(), poly.width, true, &mut record_ids, "outline") {
                Ok((items, _)) => drawing_items.append(items),
                Err(why) => refusals.skip(format!("board outline polyline {}: {why}", poly.id)),
            }
        } else if let Some(&layer) = layer_map.get(&poly.layer) {
            match exact_drawings_for_path(&poly.path, false, Some(layer), poly.width, false, &mut record_ids, "board drawing") {
                Ok((items, curved)) => {
                    if curved {
                        imported.report.note(&format!("board polyline {} curves converted to straight chords", poly.id));
                    }
                    drawing_items.append(items);
                }
                Err(why) => imported.report.note(&format!("board polyline {} left out: {why}", poly.id)),
            }
        } else {
            imported.report.add(&format!("board polyline on EasyEDA layer {} left out", poly.layer), 1);
        }
    }
    // BOARD singleton outline rows.
    'outlines: for (index, complex) in board_doc.outline.iter().enumerate() {
        for (sub_index, path) in complex.0.iter().enumerate() {
            if drawing_items.exceeded {
                break 'outlines;
            }
            match exact_drawings_for_path(path, true, layer_map.get(&11).copied(), 0.0, true, &mut record_ids, "outline") {
                Ok((items, _)) => drawing_items.append(items),
                Err(why) => refusals.skip(format!("board outline {index}/{sub_index}: {why}")),
            }
        }
    }
    // Board fills: silkscreen fills become drawings; copper fills are refused; other layers report.
    for fill in &board_doc.primitives.fills {
        if fill.layer == 12 {
            // A multi-layer fill is a hole through the board. A closed contour inside the
            // outline is read as a cutout, so each contour is drawn on the outline layer.
            for (sub_index, path) in fill.path.0.iter().enumerate() {
                if drawing_items.exceeded {
                    break;
                }
                match exact_drawings_for_path(path, true, layer_map.get(&11).copied(), 0.0, true, &mut record_ids, "outline") {
                    Ok((items, _)) => {
                        drawing_items.append(items);
                        imported.report.note("EasyEDA multi-layer fills imported as board cutout contours");
                    }
                    Err(why) => refusals.skip(format!("board cutout fill {} subpath {sub_index}: {why}", fill.id)),
                }
            }
            continue;
        }
        if copper_codes.contains(&fill.layer) {
            refusals.skip(format!("board copper fill {} is unsupported", fill.id));
            continue;
        }
        let Some(&layer) = layer_map.get(&fill.layer) else {
            imported.report.add(&format!("board fill on EasyEDA layer {} left out", fill.layer), 1);
            continue;
        };
        if fill.layer != 3 && fill.layer != 4 {
            imported.report.add(&format!("board fill on EasyEDA layer {} left out", fill.layer), 1);
            continue;
        }
        if drawing_items.exceeded {
            continue;
        }
        if geometry::has_holes(&fill.path.0) {
            imported.report.note("board silkscreen fills with holes left out; a native fill is one contour");
            continue;
        }
        for (sub_index, path) in fill.path.0.iter().enumerate() {
            if drawing_items.exceeded {
                break;
            }
            match filled_drawing(path, layer, fill.width, fill.id.clone(), &mut record_ids, &mut imported.report) {
                Ok(drawing) => drawing_items.push(drawing),
                Err(why) => imported.report.note(&format!("board fill {} subpath {} left out: {why}", fill.id, sub_index)),
            }
        }
    }
    // Board text strings.
    for text in &board_doc.primitives.texts {
        // Copper lettering is conductive geometry; omitting it would change the board.
        if copper_codes.contains(&text.layer) {
            if !text.text.trim().is_empty() {
                refusals.skip(format!("board text {:?} on copper layer {} is unsupported", text.text, text.layer));
            }
            continue;
        }
        let Some(&layer) = layer_map.get(&text.layer) else {
            imported.report.add(&format!("board text on EasyEDA layer {} left out", text.layer), 1);
            continue;
        };
        if text.layer != 3 && text.layer != 4 {
            imported.report.add(&format!("board text on EasyEDA layer {} left out", text.layer), 1);
            continue;
        }
        if text.text.trim().is_empty() {
            continue;
        }
        if drawing_items.exceeded {
            continue;
        }
        match make_board_text(
            &text.text,
            text.x,
            text.y,
            Some(text.font_size),
            Some(text.stroke_width),
            &text.origin,
            text.angle,
            text.mirror,
            layer,
            &mut record_ids,
            "board text",
        ) {
            Ok(drawing) => drawing_items.push(drawing),
            Err(why) => imported.report.note(&format!("board text {:?} left out: {why}", text.text)),
        }
    }

    // Vias.
    for via in &board_doc.vias {
        progress.check()?;
        let converted = (|| -> Result<(), String> {
            if via.via_type != "NORMAL" && via.via_type != "SUTURE" {
                return Err(format!("unsupported via type {}", via.via_type));
            }
            // A NORMAL via keeps its all-layer span whatever its named rule; the native via has no
            // per-via solder-mask expansion, so an authored one is reported as omitted.
            if via.top_solder_expansion.is_some() || via.bottom_solder_expansion.is_some() {
                imported.report.add("via solder-mask expansion overrides left out", 1);
            }
            let at = geometry::point(via.center)?;
            let diameter_nm = geometry::length_nm(via.via_diameter)?;
            let drill_nm = geometry::length_nm(via.hole_diameter)?;
            let id = record_ids.id("via", &(at, diameter_nm, drill_nm)).map_err(|error| error.to_string())?;
            let native = Via {
                id,
                net_assignment: None,
                locked: via.locked,
                stitch_group: None,
                protection: None,
                // EasyEDA's NORMAL vias span every layer, so none is blind or buried.
                span: None,
                at,
                diameter_nm,
                drill_nm,
                test_points: Default::default(),
            };
            native.validate().map_err(|why| format!("via {}: {why}", via.id))?;
            if !via.net_name.is_empty() {
                via_nets.push((id, via.net_name.clone()));
            }
            vias.push(native);
            Ok(())
        })();
        if let Err(why) = converted {
            refusals.skip(format!("board via {}: {why}", via.id));
        }
    }

    // Add imported definitions and placements to the board snapshot, then validate.
    project.board = Arc::new(board);
    project.numeric_id_high_water = Some(next);
    if let Err(why) = board::padstack::validate_board(&project.board) {
        refusals.add(format!("imported footprints: {why}"));
    }
    pin_definitions(&mut project)?;
    // Board drawings.
    if drawing_items.exceeded {
        refusals.add("imported board drawings: board drawing resource limit exceeded".into());
    } else if !drawing_items.items.is_empty() {
        let mut drawings = Drawings { layers: Vec::new(), items: drawing_items.items };
        if let Err(why) = drawings.validate(&project) {
            refusals.add(format!("imported board drawings: {why}"));
        } else {
            Arc::make_mut(&mut project.board).drawings = Some(drawings);
        }
    }
    // Copper tracks and vias.
    if !tracks.is_empty() || !vias.is_empty() {
        match board::track::validate(&project, &mut tracks, &mut vias) {
            Ok(()) => {
                let board = Arc::make_mut(&mut project.board);
                board.tracks = tracks;
                board.vias = vias;
            }
            Err(why) => refusals.add(format!("imported routed copper: {why}")),
        }
    }
    // Local net assignments for standalone copper, pads and vias.
    refusals.flush_skips(&mut imported.report);
    if !refusals.is_empty() {
        return Err(refusals.into_error(&imported.report));
    }
    let all_net_names: BTreeSet<String> = local_pad_nets
        .iter()
        .map(|(_, _, net)| net.clone())
        .chain(track_nets.iter().map(|(_, net)| net.clone()))
        .chain(via_nets.iter().map(|(_, net)| net.clone()))
        .filter(|name| !name.is_empty())
        .collect();
    if all_net_names.iter().any(|name| name.len() > 4096) {
        return Err(CommandError::InvalidParams("An EasyEDA net name exceeds the native 4096-byte limit.".into()));
    }
    let net_ids: BTreeMap<String, u32> = all_net_names.into_iter().zip(1..).collect();
    let mut rows: Vec<LocalNetRow> = net_ids.iter().map(|(name, &id)| LocalNetRow::Net { id, name: name.clone() }).collect();
    for (footprint, pad, net) in &local_pad_nets {
        if let Some(&id) = net_ids.get(net) {
            rows.push(LocalNetRow::Pad { footprint: *footprint, pad: pad.clone(), net: id });
        }
    }
    for (object, net) in &track_nets {
        if let Some(&id) = net_ids.get(net) {
            rows.push(LocalNetRow::Copper { object: *object, net: id });
        }
    }
    for (object, net) in &via_nets {
        if let Some(&id) = net_ids.get(net) {
            rows.push(LocalNetRow::Copper { object: *object, net: id });
        }
    }
    if !rows.is_empty() {
        let board = &project.board;
        let nets = LocalNets::from_rows(rows, board).map_err(|why| CommandError::InvalidParams(format!("imported board nets: {why}")))?;
        Arc::make_mut(&mut project.board).local_nets = Arc::new(nets);
    }
    // Check that the resulting drawings form a usable profile when an outline was imported.
    if let Some(view) = project.boards().next()
        && let Err(error) = view.profile_drawings()
    {
        imported.report.note(&error);
    }
    imported.project = Arc::new(project);
    Ok(imported)
}

/// Report footprint records that decoding drops: anything but the primitives it reads and editor
/// metadata, such as images and dimensions.
fn note_unsupported_footprint_records(document: &Document, title: &str, report: &mut Report) {
    // Decoded primitives, then editor settings that are not footprint content.
    const DECODED_OR_METADATA: [&str; 27] = [
        "PAD",
        "LINE",
        "ARC",
        "POLY",
        "FILL",
        "STRING",
        "REGION",
        "ATTR",
        "DOCHEAD",
        "META",
        "CANVAS",
        "ACTIVE_LAYER",
        "LAYER",
        "ELE_PLACEHOLDER",
        "NET",
        "PARTITION",
        "GROUP",
        "D3_ATTRIBUTE",
        "FOOTPRINT_NET",
        "LAYER_PHYS",
        "PREFERENCE",
        "PRIMITIVE",
        "PANELIZE",
        "RULE",
        "RULE_SELECTOR",
        "RULE_TEMPLATE",
        "SILK_OPTS",
    ];
    let mut counts = BTreeMap::<&str, usize>::new();
    for row in &document.rows {
        if !DECODED_OR_METADATA.contains(&row.kind.as_str()) {
            *counts.entry(row.kind.as_str()).or_default() += 1;
        }
    }
    for (kind, count) in counts {
        report.add(&format!("footprint {title:?}: unsupported record type {kind:?} left out"), count);
    }
}

/// Count and report board record types that the importer does not implement or explicitly
/// ignore as editor metadata.
fn note_unsupported_board_records(document: &Document, report: &mut Report) {
    let ignored = [
        "DOCHEAD",
        "META",
        "CANVAS",
        "ACTIVE_LAYER",
        "LAYER",
        "LAYER_PHYS",
        "SILK_OPTS",
        "PREFERENCE",
        "PRIMITIVE",
        "RULE",
        "RULE_SELECTOR",
        "RULE_TEMPLATE",
        "PANELIZE",
        "PANELIZE_SIDE",
        "PANELIZE_STAMP",
        "ELE_PLACEHOLDER",
        "NET",
        "PARTITION",
        "GROUP",
        "D3_ATTRIBUTE",
        "PAD",
        "LINE",
        "ARC",
        "POLY",
        "FILL",
        "STRING",
        "REGION",
        "DIMENSION",
        "VIA",
        "POUR",
        "POURED",
        "COMPONENT",
        "ATTR",
        "PAD_NET",
        "BOARD",
        "FOOTPRINT_NET",
        "X_NET",
        "X_NET_GROUP",
        "FPC_FILL",
        "SHELL",
        "SHELL_CUT",
        "SHELL_ENTITY",
        "BOSS",
        "CREASE",
        "LAYER_FILL",
        "EQLEN_GRP",
    ];
    let mut counts = BTreeMap::<&str, usize>::new();
    for row in &document.rows {
        if !ignored.contains(&row.kind.as_str()) {
            *counts.entry(row.kind.as_str()).or_default() += 1;
        }
    }
    for (kind, count) in counts {
        report.add(&format!("unsupported EasyEDA board record type {kind:?} left out"), count);
    }
}

/// Derive the active copper stack order from the configured layers and primitives, returning
/// codes front to back and the copper count.
fn copper_stack_codes(board: &BoardDocument) -> Result<(Vec<u32>, usize), String> {
    let mut active_inner = BTreeSet::new();
    for code in 15u32..=46 {
        let used_layer = board.layers.get(&code).is_some_and(|layer| layer.used);
        let used_primitive = board.primitives.lines.iter().any(|item| item.layer == code)
            || board.primitives.arcs.iter().any(|item| item.layer == code)
            || board.primitives.polys.iter().any(|item| item.layer == code)
            || board.primitives.fills.iter().any(|item| item.layer == code)
            || board.primitives.texts.iter().any(|item| item.layer == code && !item.text.trim().is_empty())
            || board.pours.iter().any(|item| item.layer == code);
        if used_layer || used_primitive {
            active_inner.insert(code);
        }
    }
    let max_inner = active_inner.iter().next_back().copied().map(|code| code - 14).unwrap_or(0);
    if max_inner > 32 {
        return Err("EasyEDA board exposes more than 32 inner copper layers".into());
    }
    if !active_inner.is_empty() {
        let expected: BTreeSet<u32> = (15..=14 + max_inner).collect();
        if active_inner != expected {
            return Err("EasyEDA board uses non-contiguous inner copper layers".into());
        }
    }
    let count = 2 + max_inner as usize;
    if !count.is_multiple_of(2) {
        return Err(format!("EasyEDA board has {count} copper layers; native rigid stackups require an even copper count"));
    }
    if count > 64 {
        return Err("EasyEDA board exceeds native copper layer limits".into());
    }
    let mut codes = vec![1u32];
    codes.extend((1..=max_inner).map(|index| 14 + index));
    codes.push(2);
    // Verify physical stacking order when LAYER_PHYS zIndex is provided.
    let z = |code: u32| board.layer_phys.get(&code).map(|layer| layer.z_index);
    if codes.iter().all(|code| z(*code).is_some()) {
        let mut sorted = codes.clone();
        sorted.sort_by_key(|code| z(*code).unwrap_or(0));
        if sorted.first() != Some(&1) || sorted.last() != Some(&2) {
            return Err("EasyEDA physical stack order does not place top and bottom copper at the ends".into());
        }
        if sorted != codes {
            return Err("EasyEDA LAYER_PHYS orders inner copper layers differently from the native stackup".into());
        }
    }
    Ok((codes, count))
}

/// Apply authored copper/dielectric thicknesses, material dielectric data and solder-mask
/// entries from `LAYER_PHYS` rows to the native setup.
fn apply_stackup(setup: BoardSetup, board: &BoardDocument, copper_codes: &[u32], report: &mut Report) -> Result<BoardSetup, String> {
    let mut stack = setup.stackup().clone();
    let mut materials: Vec<board::materials::Material> = Vec::new();
    // EasyEDA `LAYER_PHYS` thicknesses are authored in mil, like board coordinates.
    let thickness_nm = |phys: &LayerPhys| -> Option<i64> {
        if !phys.thickness.is_finite() || phys.thickness <= 0.0 {
            return None;
        }
        let nm = (phys.thickness * 25_400.0).round();
        (1.0..=100_000_000.0).contains(&nm).then_some(nm as i64)
    };
    let material_ref = |name: &str,
                        phys: Option<&LayerPhys>,
                        materials: &mut Vec<board::materials::Material>|
     -> Result<Option<board::materials::MaterialRef>, String> {
        let clean: String = name.trim().chars().filter(|character| !character.is_control()).take(80).collect();
        if clean.is_empty() {
            return Ok(None);
        }
        let (dk, df) = phys.map_or((None, None), |phys| {
            let dk = phys
                .permittivity
                .filter(|value| value.is_finite() && *value >= 1.0 && *value <= 1000.0)
                .map(|value| (value * 1_000_000.0).round() as u32);
            let df = phys
                .loss_tangent
                .filter(|value| value.is_finite() && *value >= 0.0 && *value <= 1.0)
                .map(|value| (value * 1_000_000.0).round() as u32);
            (dk, df)
        });
        // Reuse a material only when its authored properties match; one name with different
        // permittivity or loss gets a distinct native material so neither value is lost.
        let properties = |material: &board::materials::Material| {
            material.dielectric.first().map_or((None, None), |report| (report.dk_millionths, report.df_millionths))
        };
        let mut unique = clean.clone();
        let mut suffix = 1usize;
        while let Some(existing) = materials.iter().find(|material| material.name == unique) {
            if properties(existing) == (dk, df) {
                return Ok(Some(existing.reference()));
            }
            suffix += 1;
            let tag = format!(" ({suffix})");
            unique = format!("{}{tag}", clean.chars().take(80usize.saturating_sub(tag.chars().count())).collect::<String>());
        }
        let mut material = board::materials::Material::new(unique).map_err(|error| error.to_string())?;
        let source = board::materials::Source { document: "EasyEDA Pro LAYER_PHYS".into(), revision: None, locator: None };
        material.source = Some(source.clone());
        {
            if dk.is_some() || df.is_some() {
                material.dielectric.push(board::materials::DielectricReport {
                    dk_millionths: dk,
                    df_millionths: df,
                    frequency_hz: None,
                    method: None,
                    value_kind: None,
                    basis: board::materials::ReportBasis::Typical,
                    source,
                    temperature_milli_c: None,
                    axis: None,
                    glass_construction: None,
                    resin_content_ppm: None,
                    specimen_thickness_nm: None,
                });
            }
        }
        let reference = material.reference();
        materials.push(material);
        Ok(Some(reference))
    };
    let copper_z: Vec<(u32, i64)> =
        copper_codes.iter().map(|&code| (code, board.layer_phys.get(&code).map(|phys| phys.z_index).unwrap_or(code as i64))).collect();
    // Copper strata are at even indexes in the alternating native profile.
    for (index, &(code, _)) in copper_z.iter().enumerate() {
        let stratum_index = index * 2;
        if let Some(phys) = board.layer_phys.get(&code)
            && let Some(Stratum::Copper { thickness_nm: target, .. }) = stack.strata.get_mut(stratum_index)
        {
            *target = thickness_nm(phys);
        }
    }
    // Dielectric gaps between adjacent copper.
    for index in 0..copper_z.len().saturating_sub(1) {
        let (_, z0) = copper_z[index];
        let (_, z1) = copper_z[index + 1];
        let mut substrates: Vec<&LayerPhys> = board
            .layer_phys
            .values()
            .filter(|phys| {
                !copper_codes.contains(&phys.code)
                    && phys.z_index > z0
                    && phys.z_index < z1
                    && board.layers.get(&phys.code).is_none_or(|layer| matches!(layer.layer_type.as_str(), "SUBSTRATE" | "SIGNAL" | "PLANE"))
                    && !matches!(phys.code, 3..=10 | 11..=14 | 47 | 48..=57 | 58 | 59)
            })
            .collect();
        substrates.sort_by_key(|phys| phys.z_index);
        let stratum_index = index * 2 + 1;
        let Some(Stratum::Dielectric { thickness_nm: target, material, construction, .. }) = stack.strata.get_mut(stratum_index) else { continue };
        if substrates.is_empty() {
            report.note("EasyEDA dielectric thickness between copper layers not specified");
            continue;
        }
        if substrates.len() > 1 {
            report.note("multiple EasyEDA dielectric rows between copper layers combined into one native dielectric stratum");
        }
        let total: Option<i64> = substrates.iter().map(|phys| thickness_nm(phys)).collect::<Option<Vec<_>>>().map(|values| values.into_iter().sum());
        *target = total;
        let primary = substrates[0];
        let name = primary
            .material
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| board.layers.get(&primary.code).map(|layer| layer.name.clone()).unwrap_or_else(|| "FR4".into()));
        let clean: String = name.trim().chars().filter(|character| !character.is_control()).take(80).collect();
        if !clean.is_empty() {
            *material = Some(clean.clone());
            let reference = material_ref(&clean, Some(primary), &mut materials)?;
            *construction = Some(board::materials::Construction::Core { material: reference, glass_construction: None });
        }
    }
    // Solder mask surface entries.
    let mask = |code: u32| -> Option<board::setup::SolderMask> {
        let phys = board.layer_phys.get(&code)?;
        let thickness = thickness_nm(phys)?;
        let dk = phys.permittivity.filter(|value| value.is_finite() && *value > 1.0 && *value <= 1000.0)?;
        let dk_millionths = (dk * 1_000_000.0).round() as u32;
        if !(1_000_001..=1_000_000_000).contains(&dk_millionths) {
            return None;
        }
        let df_millionths =
            phys.loss_tangent.filter(|value| value.is_finite() && *value >= 0.0 && *value <= 1.0).map(|value| (value * 1_000_000.0).round() as u32);
        Some(board::setup::SolderMask {
            thickness_nm: thickness,
            dk_millionths,
            df_millionths,
            material: None,
            source: Some(board::materials::Source { document: "EasyEDA Pro LAYER_PHYS".into(), revision: None, locator: None }),
        })
    };
    stack.front_solder_mask = mask(5);
    stack.back_solder_mask = mask(6);
    if stack.finished_thickness_nm.is_none() {
        report.note("final board thickness not specified; native finished thickness left unknown");
    }
    setup.with_physical_stackup(stack, materials).map_err(|error| format!("EasyEDA stackup: {error}"))
}

/// Source objects on EasyEDA footprint layer 4 (opposite-side silkscreen).
struct FootprintLayer4 {
    items: Vec<Layer4Item>,
}

enum Layer4Item {
    Path { path: SinglePath, width: f64, filled: bool },
    Text(SourceText),
}

impl FootprintLayer4 {
    /// Collect footprint primitives authored on layer 4 so each placement can draw them on the
    /// board side opposite the component's mounting face.
    fn from_footprint(footprint: &FootprintDocument, report: &mut Report) -> Self {
        let mut items = Vec::new();
        for poly in footprint.primitives.polys.iter().filter(|poly| poly.layer == 4) {
            items.push(Layer4Item::Path { path: poly.path.clone(), width: poly.width, filled: false });
        }
        for fill in footprint.primitives.fills.iter().filter(|fill| fill.layer == 4) {
            if geometry::has_holes(&fill.path.0) {
                report.note("footprint opposite-side silkscreen fills with holes left out; a native fill is one contour");
                continue;
            }
            for path in &fill.path.0 {
                items.push(Layer4Item::Path { path: path.clone(), width: fill.width, filled: true });
            }
        }
        for line in footprint.primitives.lines.iter().filter(|line| line.layer == 4) {
            items.push(Layer4Item::Path {
                path: SinglePath::Vertices { start: line.start, segments: vec![pcbcraft_easyeda::pcb::PathSegment::Line { to: line.end }] },
                width: line.width,
                filled: false,
            });
        }
        for arc in footprint.primitives.arcs.iter().filter(|arc| arc.layer == 4) {
            items.push(Layer4Item::Path {
                path: SinglePath::Vertices {
                    start: arc.start,
                    segments: vec![pcbcraft_easyeda::pcb::PathSegment::Arc { to: arc.end, sweep_degrees: arc.angle }],
                },
                width: arc.width,
                filled: false,
            });
        }
        for text in footprint.primitives.texts.iter().filter(|text| text.layer == 4) {
            items.push(Layer4Item::Text(text.clone()));
        }
        Self { items }
    }
}

/// Convert opposite-side footprint silkscreen to board drawings at each placement.
#[allow(clippy::too_many_arguments)]
fn emit_layer4_drawings(
    layer4: &FootprintLayer4,
    origin: Point,
    rotation: u16,
    bottom: bool,
    layer_map: &BTreeMap<u32, Uuid>,
    items: &mut DrawingBudget,
    ids: &mut RecordIds,
    report: &mut Report,
) -> Result<(), CommandError> {
    let physical_code = if bottom { 3u32 } else { 4u32 };
    if items.exceeded {
        return Ok(());
    }
    let Some(&layer) = layer_map.get(&physical_code) else {
        report.add("footprint opposite-side silkscreen left out because no silkscreen layer is available", layer4.items.len());
        return Ok(());
    };
    for item in &layer4.items {
        if items.exceeded {
            break;
        }
        match item {
            Layer4Item::Path { path, width, filled } => {
                // A filled contour cannot hold circular edges, so it is flattened within the
                // chord tolerance; strokes keep their exact arcs.
                let exact_result = if *filled {
                    geometry::flatten(path, true).map(|flat| geometry::ExactPath {
                        points: flat.points,
                        arcs: Vec::new(),
                        closed: true,
                        curved_approximated: flat.curved,
                    })
                } else {
                    geometry::exact(path, false)
                };
                let exact_path = match exact_result {
                    Ok(path) => path,
                    Err(why) => {
                        report.note(&format!("footprint opposite-side silkscreen path left out: {why}"));
                        continue;
                    }
                };
                let placed = if bottom {
                    geometry::place_exact(origin, rotation, true, &exact_path)
                } else {
                    geometry::place_exact(origin, rotation, false, &exact_path)
                };
                let stroke = geometry::length_nm(*width)
                    .ok()
                    .filter(|width| (crate::board::track::MIN_WIDTH_NM..=crate::board::track::MAX_WIDTH_NM).contains(width));
                let mut drawing = Drawing {
                    id: Uuid::nil(),
                    layer,
                    points: placed.points,
                    closed: placed.closed || *filled,
                    filled: *filled,
                    stroke_nm: if *filled && stroke.is_none() { None } else { stroke },
                    arcs: placed.arcs,
                    text: None,
                    code: None,
                };
                if *filled && drawing.points.first() == drawing.points.last() && drawing.points.len() > 1 {
                    drawing.points.pop();
                }
                drawing.id = ids.drawing(if physical_code == 3 { "silkscreen-front" } else { "silkscreen-back" }, &drawing)?;
                if let Err(why) = drawing.validate() {
                    report.note(&format!("footprint opposite-side silkscreen path left out: {why}"));
                    continue;
                }
                items.push(drawing);
                if placed.curved_approximated {
                    report.note("footprint curved opposite-side silkscreen converted to straight chords");
                }
            }
            Layer4Item::Text(text) => {
                if text.text.trim().is_empty() {
                    continue;
                }
                let absolute_angle = if bottom { rotation as f64 + 360.0 - text.angle } else { rotation as f64 + text.angle };
                let local = match geometry::point(SourcePoint { x: text.x, y: text.y }) {
                    Ok(point) => point,
                    Err(why) => {
                        report.note(&format!("footprint opposite-side text {:?} left out: {why}", text.text));
                        continue;
                    }
                };
                let anchor = geometry::place_local(origin, rotation, bottom, local);
                let appearance = DrawingText {
                    content: text.text.clone(),
                    height_nm: match geometry::length_nm(text.font_size) {
                        Ok(height) => height,
                        Err(why) => {
                            report.note(&format!("footprint opposite-side text {:?} left out: {why}", text.text));
                            continue;
                        }
                    },
                    width_nm: match geometry::length_nm(text.font_size) {
                        Ok(width) => width,
                        Err(why) => {
                            report.note(&format!("footprint opposite-side text {:?} left out: {why}", text.text));
                            continue;
                        }
                    },
                    rotation_mdeg: match geometry::angle_mdeg(absolute_angle) {
                        Ok(angle) => angle,
                        Err(why) => {
                            report.note(&format!("footprint opposite-side text {:?} left out: {why}", text.text));
                            continue;
                        }
                    },
                    horizontal: horizontal_align(&text.origin),
                    vertical: vertical_align(&text.origin),
                    mirrored: bottom ^ text.mirror,
                };
                let stroke = match geometry::length_nm(text.stroke_width) {
                    Ok(stroke) => stroke,
                    Err(why) => {
                        report.note(&format!("footprint opposite-side text {:?} left out: {why}", text.text));
                        continue;
                    }
                };
                let mut drawing = Drawing {
                    id: Uuid::nil(),
                    layer,
                    points: vec![anchor],
                    closed: false,
                    filled: false,
                    stroke_nm: Some(stroke),
                    arcs: Vec::new(),
                    text: Some(appearance),
                    code: None,
                };
                drawing.id = ids.drawing(if physical_code == 3 { "silkscreen-front" } else { "silkscreen-back" }, &drawing)?;
                if let Err(why) = drawing.validate() {
                    report.note(&format!("footprint opposite-side text {:?} left out: {why}", text.text));
                    continue;
                }
                items.push(drawing);
            }
        }
    }
    Ok(())
}

/// A converted footprint pad plus any non-plated holes or slots it contributes.
struct ConvertedPad {
    pad: Option<RectPad>,
    extra_non_plated: Vec<CircularNpth>,
    extra_slots: Vec<board::slot::MechanicalSlot>,
}

/// The native angle of a pad's slot, whose length runs along x at angle zero. EasyEDA gives a hole's
/// width and height like a pad's, so a slot that is taller than wide runs along y.
fn slot_angle(pad: &Pad, hole: &pcbcraft_easyeda::pcb::HoleDef) -> Result<u32, String> {
    let upright = if hole.height > hole.width { 90.0 } else { 0.0 };
    geometry::angle_mdeg(pad.angle + pad.relative_angle + upright)
}

/// Convert one EasyEDA pad to a native physical land with holes and process apertures.
fn convert_pad(pad: &Pad, rules: &Rules, report: &mut Report) -> Result<ConvertedPad, String> {
    if !pad.special_pad.is_empty() {
        return Err("layer-specific specialPad shapes are unsupported".into());
    }
    if pad.pad_type != "NORMAL" {
        return Err(format!("pad function {} is unsupported", pad.pad_type));
    }
    let center = geometry::point(pad.center)?;
    let rotation = geometry::angle_whole_degrees(pad.angle)?;
    let (width_nm, height_nm, mut shape, corner_radius_nm) = pad_geometry(&pad.default_pad, center, report)?;
    let mut extra_non_plated = Vec::new();
    let mut extra_slots = Vec::new();
    let mut drill_nm = None;
    let mut plated_slot = None;
    let mut copper = CopperBinding::ComponentSide;
    let hole = pad.hole.as_ref().filter(|hole| hole.width > 0.0 || hole.height > 0.0);
    match (pad.layer, hole) {
        (1, None) => {}
        (2, _) => return Err("footprint pads on the opposite copper layer are unsupported".into()),
        (12, Some(hole)) => {
            // EasyEDA stores sub-micron drawing noise (up to 0.01 mil) as a hole offset. Under
            // 0.02 mil (0.5 µm), far below any fabrication tolerance, the hole is centered and
            // the report says so; a real offset still can't be represented.
            const NEGLIGIBLE_OFFSET: f64 = 0.02;
            if pad.offset.x.abs() > NEGLIGIBLE_OFFSET || pad.offset.y.abs() > NEGLIGIBLE_OFFSET {
                return Err("offset pad holes are unsupported".into());
            }
            if pad.offset.x != 0.0 || pad.offset.y != 0.0 {
                report.note("pad hole offsets under 0.5 µm treated as centered");
            }
            match hole.hole_type.as_str() {
                "ROUND" => {
                    if (hole.width - hole.height).abs() > 1e-6 || hole.width <= 0.0 {
                        return Err("round hole needs equal positive width and height".into());
                    }
                    let diameter = geometry::length_nm(hole.width)?;
                    if pad.plated {
                        if diameter >= width_nm.min(height_nm) {
                            // A plated hole with no copper ring has nothing a native plated drill
                            // could carry. It becomes a mechanical hole, and the lost plating is
                            // reported rather than hidden.
                            extra_non_plated.push(CircularNpth { center, diameter_nm: diameter, machining: Vec::new(), finished_hole: None });
                            report.note(
                                "plated EasyEDA holes without an annular ring converted to non-plated mechanical holes; their plating is not kept",
                            );
                            return Ok(ConvertedPad { pad: None, extra_non_plated, extra_slots });
                        }
                        drill_nm = Some(diameter);
                        copper = CopperBinding::AllCopper;
                    } else {
                        extra_non_plated.push(CircularNpth { center, diameter_nm: diameter, machining: Vec::new(), finished_hole: None });
                        report.note("unplated EasyEDA round pad converted to a non-plated mechanical hole");
                        return Ok(ConvertedPad { pad: None, extra_non_plated, extra_slots });
                    }
                }
                "SLOT" => {
                    if !pad.plated {
                        let length = geometry::length_nm(hole.width.max(hole.height))?;
                        let width = geometry::length_nm(hole.width.min(hole.height))?;
                        let angle = slot_angle(pad, hole)?;
                        extra_slots.push(board::slot::MechanicalSlot {
                            center,
                            width_nm: width,
                            length_nm: length,
                            rotation_mdeg: angle,
                            mounting_mask: true,
                            opposite_mask: true,
                        });
                        report.note("unplated EasyEDA slotted pad converted to a non-plated mechanical slot");
                        return Ok(ConvertedPad { pad: None, extra_non_plated, extra_slots });
                    } else {
                        let length = geometry::length_nm(hole.width.max(hole.height))?;
                        let width = geometry::length_nm(hole.width.min(hole.height))?;
                        let angle = slot_angle(pad, hole)?;
                        plated_slot = Some(PlatedSlot::new(width, length, angle).map_err(|error| error.to_string())?);
                        copper = CopperBinding::AllCopper;
                    }
                }
                "RECT" | "ROUND_RECT" => return Err(format!("hole shape {} is unsupported", hole.hole_type)),
                other => return Err(format!("unknown hole type {other}")),
            }
        }
        (12, None) => return Err("multi-layer pad has no hole".into()),
        (other, _) => return Err(format!("pad on unsupported EasyEDA layer {other}")),
    }
    let mask_top = pad.top_solder_expansion.or(rules.solder_mask_top);
    let mask_bottom = pad.bottom_solder_expansion.or(rules.solder_mask_bottom);
    let paste_top = pad.top_paste_expansion.or(rules.paste_top);
    let mut stack = PadStack::default();
    let mut any_stack = false;
    let land = LandGeometry { width_nm, height_nm, rotation, shape: shape.clone(), corner_radius_nm };
    let add_mask = |margin: Option<f64>, mounting: bool, stack: &mut PadStack| -> Result<(), String> {
        let Some(margin) = margin else { return Ok(()) };
        if margin.abs() < 1e-9 {
            return Ok(());
        }
        let margin_nm = geometry::length_nm(margin)?;
        let opening = if fully_eroded(&land, margin_nm) {
            None
        } else {
            crate::board::pad_process::offset_aperture(land.clone(), margin_nm, 0.0).map_err(|why| format!("solder mask expansion: {why}"))?
        };
        let feature = match opening {
            Some(geometry) => LayerFeature::Shape { land: OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } } },
            None => LayerFeature::Omitted,
        };
        if mounting {
            stack.mounting_mask = Some(feature);
        } else {
            stack.opposite_mask = Some(feature);
        }
        Ok(())
    };
    if copper == CopperBinding::ComponentSide {
        add_mask(mask_top, true, &mut stack)?;
        any_stack = any_stack || stack.mounting_mask.is_some();
        // Paste aperture exists only for surface pads; it follows the copper land unless overridden.
        if let Some(margin) = paste_top.filter(|margin| margin.abs() > 1e-9) {
            let margin_nm = geometry::length_nm(margin)?;
            let opening = if fully_eroded(&land, margin_nm) {
                None
            } else {
                crate::board::pad_process::offset_aperture(land.clone(), margin_nm, 0.0).map_err(|why| format!("paste expansion: {why}"))?
            };
            stack.mounting_paste = Some(match opening {
                Some(geometry) => LayerFeature::Shape { land: OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } } },
                None => LayerFeature::Omitted,
            });
            any_stack = true;
        }
    } else {
        add_mask(mask_top, true, &mut stack)?;
        add_mask(mask_bottom, false, &mut stack)?;
        any_stack = any_stack || stack.mounting_mask.is_some() || stack.opposite_mask.is_some();
    }
    if !pad.unused_inner_layers.is_empty() {
        for &code in &pad.unused_inner_layers {
            if (15..=46).contains(&code) {
                let index = u8::try_from(code - 14).map_err(|_| "unused inner layer index out of range".to_string())?;
                stack.copper.push(CopperOverride { layer: CopperSelector::Inner { index }, feature: LayerFeature::Omitted });
                any_stack = true;
            }
        }
        if pad.unused_inner_layers.iter().any(|code| !(15..=46).contains(code)) {
            return Err("unusedInnerLayers contains a non-inner layer code".into());
        }
    }
    let process = pad_process(pad)?;
    if !any_stack {
        stack = PadStack::default();
    }
    if mask_top.is_none() && pad.layer != 12 {
        report.note("pad without an authored solder-mask expansion follows the zero default");
    }
    let rect = RectPad {
        number: pad.number.clone(),
        center,
        width_nm,
        height_nm,
        rotation,
        shape: std::mem::replace(&mut shape, PadShape::Rectangle),
        copper,
        corner_radius_nm,
        drill_nm,
        plated_slot,
        machining: Vec::new(),
        finished_hole: None,
        opposite_copper: None,
        pad_stack: any_stack.then(|| Box::new(stack)),
        process: process.filter(|process| *process != Process::default()),
        castellated: false,
    };
    Ok(ConvertedPad { pad: Some(rect), extra_non_plated, extra_slots })
}

/// Convert an authored EasyEDA pad process override (thermal connection intent).
fn pad_process(pad: &Pad) -> Result<Option<Process>, String> {
    let mut process = Process::default();
    if let Some(mode) = &pad.connect_mode {
        process.zone_connection = match mode.as_str() {
            "DIVERGENCE" => Some(crate::board::pad_process::Connection::Thermal),
            "DIRECT" => Some(crate::board::pad_process::Connection::Solid),
            "NON_CONNECT" => Some(crate::board::pad_process::Connection::None),
            other => return Err(format!("unknown pad connection mode {other}")),
        };
    }
    if let Some(space) = pad.spoke_space {
        process.thermal_gap_nm = Some(geometry::length_nm(space)?);
    }
    if let Some(width) = pad.spoke_width {
        process.thermal_spoke_width_nm = Some(geometry::length_nm(width)?);
    }
    if let Some(angle) = pad.spoke_angle {
        process.thermal_spoke_angle_mdeg = Some(geometry::angle_mdeg(angle)?);
    }
    Ok((process != Process::default()).then_some(process))
}

/// Whether a negative expansion of `margin_nm` shrinks the land's opening to nothing.
///
/// A polygon is eroded away once its narrower extent is no more than twice the margin, because
/// its largest inscribed circle is at most half that extent. The opening is then omitted, as
/// for any other land shape, rather than refused as an erosion the native pad can't hold.
fn fully_eroded(land: &LandGeometry, margin_nm: i64) -> bool {
    margin_nm < 0 && land.shape.is_polygon() && land.width_nm.min(land.height_nm).saturating_add(margin_nm.saturating_mul(2)) <= 0
}

/// The most points a native polygon pad outline holds.
const MAX_PAD_POLYGON_POINTS: usize = 32;
/// The coarsest simplification of a polygon pad outline that is still accepted, in nanometers.
const MAX_PAD_SIMPLIFY_NM: f64 = 25_000.0;

/// Perpendicular distance in nanometers from `p` to the line through `a` and `b`.
fn line_distance(p: Point, a: Point, b: Point) -> f64 {
    let (px, py, ax, ay, bx, by) = (p.x_nm as f64, p.y_nm as f64, a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
    let (dx, dy) = (bx - ax, by - ay);
    let length = dx.hypot(dy);
    if length == 0.0 { (px - ax).hypot(py - ay) } else { ((px - ax) * dy - (py - ay) * dx).abs() / length }
}

/// Keep the points of `points[from..=to]` that lie farther than `tolerance` from the chord
/// (Ramer–Douglas–Peucker), marking them in `keep`.
fn mark_far_points(points: &[Point], from: usize, to: usize, tolerance: f64, keep: &mut [bool]) {
    if to <= from + 1 {
        return;
    }
    let (mut far, mut distance) = (from, 0.0);
    for index in from + 1..to {
        let d = line_distance(points[index], points[from], points[to]);
        if d > distance {
            (far, distance) = (index, d);
        }
    }
    if distance > tolerance {
        keep[far] = true;
        mark_far_points(points, from, far, tolerance, keep);
        mark_far_points(points, far, to, tolerance, keep);
    }
}

/// Reduce a closed outline to at most [`MAX_PAD_POLYGON_POINTS`] points, widening the tolerance
/// from 10 µm until it fits. Returns the points and the tolerance used, or `None` when the
/// outline needs more than [`MAX_PAD_SIMPLIFY_NM`] of deviation to fit.
fn simplify_closed(points: &[Point]) -> Option<(Vec<Point>, f64)> {
    if points.len() <= MAX_PAD_POLYGON_POINTS {
        return Some((points.to_vec(), 0.0));
    }
    // Split the loop at the point farthest from the first, so both halves are open paths.
    let first = points[0];
    let split = (1..points.len()).max_by_key(|&index| {
        let p = points[index];
        (p.x_nm - first.x_nm).abs().max((p.y_nm - first.y_nm).abs())
    })?;
    let mut tolerance = 10_000.0;
    while tolerance <= MAX_PAD_SIMPLIFY_NM {
        let mut keep = vec![false; points.len()];
        keep[0] = true;
        keep[split] = true;
        mark_far_points(points, 0, split, tolerance, &mut keep);
        let mut closed = points.to_vec();
        closed.push(first);
        mark_far_points(&closed, split, points.len(), tolerance, &mut keep);
        let kept: Vec<Point> = points.iter().zip(&keep).filter(|(_, keep)| **keep).map(|(p, _)| *p).collect();
        if kept.len() <= MAX_PAD_POLYGON_POINTS {
            return Some((kept, tolerance));
        }
        tolerance *= 1.5;
    }
    None
}

/// Decode a pad land shape into native dimensions, shape and corner radius.
///
/// A polygon land is taken relative to the pad `center`, flattened to chords within 10 µm and,
/// when it still has more than 32 points, simplified by at most 25 µm; the report counts that.
fn pad_geometry(def: &PadDef, center: Point, report: &mut Report) -> Result<(i64, i64, PadShape, i64), String> {
    match def {
        PadDef::Ellipse { width, height } => {
            if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                return Err("pad width and height must be positive".into());
            }
            let width_nm = geometry::length_nm(*width)?;
            let height_nm = geometry::length_nm(*height)?;
            let shape = if width_nm == height_nm { PadShape::Circle } else { PadShape::Oval };
            Ok((width_nm, height_nm, shape, 0))
        }
        PadDef::Rect { width, height, radius } => {
            if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                return Err("pad width and height must be positive".into());
            }
            if !radius.is_finite() || *radius < 0.0 {
                return Err("pad corner radius must be non-negative".into());
            }
            let width_nm = geometry::length_nm(*width)?;
            let height_nm = geometry::length_nm(*height)?;
            if *radius <= 0.0 {
                return Ok((width_nm, height_nm, PadShape::Rectangle, 0));
            }
            let radius_nm = geometry::length_nm(*radius)?;
            let limit = width_nm.min(height_nm) / 2;
            if radius_nm >= limit {
                let shape = if width_nm == height_nm { PadShape::Circle } else { PadShape::Oval };
                return Ok((width_nm, height_nm, shape, 0));
            }
            Ok((width_nm, height_nm, PadShape::RoundedRectangle, radius_nm))
        }
        PadDef::Oval { width, height } => {
            if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                return Err("pad width and height must be positive".into());
            }
            Ok((geometry::length_nm(*width)?, geometry::length_nm(*height)?, PadShape::Oval, 0))
        }
        PadDef::Polygon { path } => {
            let flat = geometry::flatten(path, true)?;
            if flat.points.len() < 3 {
                return Err("a polygon pad needs at least three points".into());
            }
            let relative: Vec<Point> = flat.points.iter().map(|p| Point { x_nm: p.x_nm - center.x_nm, y_nm: p.y_nm - center.y_nm }).collect();
            let Some((points, tolerance)) = simplify_closed(&relative) else {
                return Err(format!(
                    "polygon pad outline can't be reduced to {MAX_PAD_POLYGON_POINTS} points within {} µm",
                    MAX_PAD_SIMPLIFY_NM / 1000.0
                ));
            };
            if tolerance > 0.0 {
                report.note("polygon pad outlines simplified to 32 points within 25 µm");
            }
            let span = |axis: fn(&Point) -> i64| points.iter().map(|p| axis(p).abs()).max().unwrap_or_default().saturating_mul(2);
            let (width_nm, height_nm) = (span(|p| p.x_nm), span(|p| p.y_nm));
            if !PadShape::valid_polygon(&points, 0) {
                return Err("polygon pad outline must be a simple polygon within the native pad bounds".into());
            }
            Ok((width_nm, height_nm, PadShape::Polygon { points: points.into(), stroke_nm: 0 }, 0))
        }
    }
}

/// What a `PAD_NET` row can name a footprint pad by. Source ids and pad numbers are separate
/// kinds, so no source id can stand in for another pad's number.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PadKey {
    Id(String),
    Number(String),
}

/// A footprint definition and its local pad-id mapping plus opposite-side silkscreen source.
struct BuiltFootprint {
    definition: FootprintDefinition,
    pad_ids: BTreeMap<PadKey, String>,
    layer4: FootprintLayer4,
}

/// Build one native footprint definition from a source footprint document.
fn build_footprint_definition(
    source: &FootprintDocument,
    uuid: &str,
    board: &BoardDocument,
    rules: &Rules,
    report: &mut Report,
    _record_ids: &mut RecordIds,
) -> Result<BuiltFootprint, Vec<String>> {
    let mut refusals = Vec::new();
    let fallback_id = format!("fp-{}", sanitize_locator(uuid));
    let id = definition_id(uuid, &fallback_id);
    let title = clean_label(&source.title, uuid);
    let mut definition = FootprintDefinition {
        format: definition::CURRENT_FORMAT.into(),
        library: LIBRARY_NAME.into(),
        id: id.clone(),
        revision: 1,
        name: title.clone(),
        license: "NOASSERTION".into(),
        source: definition::Source {
            kind: "easyeda-pro".into(),
            reference: clean_label(&source.title, "EasyEDA footprint"),
            locator: clip_locator(uuid),
        },
        pads: Vec::new(),
        non_plated_holes: Vec::new(),
        mechanical_slots: Vec::new(),
        user_layers: Vec::new(),
        layer_artwork: Vec::new(),
        fields: Vec::new(),
        process: None,
        net_ties: Vec::new(),
        jumper_groups: Vec::new(),
        rule_areas: Vec::new(),
        assets: Vec::new(),
        imported_body_models: Vec::new(),
        reference_images: Vec::new(),
        outline_cutouts: Vec::new(),
        outline_segments: Vec::new(),
        graphics: Vec::new(),
        artwork: Vec::new(),
        silkscreen: Vec::new(),
        reference: Some("pcbcraft-technical-1".into()),
        reference_offset: None,
        assembly_label: None,
        orientation: None,
        courtyard_required: false,
    };
    let mut pad_ids = BTreeMap::new();
    let mut used_numbers = BTreeSet::new();
    let mut pad_counts = BTreeMap::<String, usize>::new();
    for pad in &source.primitives.pads {
        *pad_counts.entry(pad.number.clone()).or_default() += 1;
    }
    let mut next_fallback = 1usize;
    let mut dropped_pads = 0usize;
    for (index, pad) in source.primitives.pads.iter().enumerate() {
        let converted = convert_pad(pad, rules, report);
        match converted {
            Ok(converted) => {
                let mut number = pad.number.clone();
                let valid = crate::schematic::PinNumber::new(&number).is_some();
                let duplicate = pad_counts.get(&pad.number).copied().unwrap_or(0) > 1;
                if !valid || duplicate || !used_numbers.insert(number.clone()) {
                    // One counter advances across the footprint, so earlier candidates are not rescanned.
                    let fallback_limit = 2 * source.primitives.pads.len() + 8;
                    let mut fallback = None;
                    while next_fallback <= fallback_limit {
                        let candidate = format!("P{next_fallback}");
                        next_fallback += 1;
                        if crate::schematic::PinNumber::new(&candidate).is_some()
                            && !used_numbers.contains(&candidate)
                            && !pad_counts.contains_key(&candidate)
                        {
                            fallback = Some(candidate);
                            break;
                        }
                    }
                    let Some(fallback) = fallback else {
                        refusals.push(format!("footprint {title:?}: pad {:?} has no unused physical pad identity", pad.number));
                        continue;
                    };
                    number = fallback;
                    used_numbers.insert(number.clone());
                    report.note("EasyEDA pad with an invalid or duplicate number renamed to a native pad identity");
                }
                if let Some(mut rect) = converted.pad {
                    rect.number = number.clone();
                    pad_ids.insert(PadKey::Id(pad.id.clone()), number.clone());
                    // The number fallback is only safe when the source number names exactly one land.
                    if !duplicate {
                        pad_ids.entry(PadKey::Number(pad.number.clone())).or_insert(number);
                    }
                    definition.pads.push(rect);
                }
                definition.non_plated_holes.extend(converted.extra_non_plated);
                definition.mechanical_slots.extend(converted.extra_slots);
            }
            // One pad that can't be represented is left out and reported; the footprint keeps
            // its other pads. A footprint left with no pad at all is refused below.
            Err(why) => {
                dropped_pads += 1;
                // Grouped by cause, so a footprint with many alike pads is one line with a count.
                let _ = index;
                report.note(&format!("left out: footprint {title:?}: pads that {why}"));
            }
        }
    }
    if dropped_pads > 0 && definition.pads.is_empty() {
        refusals.push(format!("footprint {title:?}: none of its {dropped_pads} pads can be represented"));
    }
    if !source.primitives.regions.is_empty() {
        report.add(&format!("footprint {title:?}: regions left out"), source.primitives.regions.len());
    }
    let mut layer4 = FootprintLayer4::from_footprint(source, report);
    // Convert supported footprint primitives layer by layer.
    let mut unsupported_layers = BTreeMap::<u32, usize>::new();
    let note_layer = |layer: u32, name: &str, count: usize, report: &mut Report| {
        report.add(&format!("footprint {title:?}: graphics on EasyEDA layer {layer} ({name}) left out"), count);
    };
    let layer_name = |code: u32| board.layers.get(&code).map(|layer| layer.name.as_str()).unwrap_or("footprint layer");
    for poly in &source.primitives.polys {
        match poly.layer {
            3 => match footprint_graphic_from_path(&poly.path, poly.width, false, report) {
                Ok(graphics) => {
                    for graphic in graphics {
                        let artwork = Artwork::new(GraphicPurpose::Silkscreen, graphic);
                        if let Err(why) = artwork.validate_fill() {
                            report.note(&format!("footprint {title:?}: silkscreen graphic left out: {why}"));
                        } else {
                            definition.artwork.push(artwork);
                        }
                    }
                }
                Err(why) => report.note(&format!("footprint {title:?}: silkscreen polyline left out: {why}")),
            },
            4 => { /* handled per placement */ }
            5..=8 => {
                let purpose = match poly.layer {
                    5 | 6 => board::user_artwork::TechnicalPurpose::Mask,
                    _ => board::user_artwork::TechnicalPurpose::Paste,
                };
                let side =
                    if matches!(poly.layer, 5 | 7) { board::user_artwork::LocalSide::Mounting } else { board::user_artwork::LocalSide::Opposite };
                match footprint_graphic_from_path(&poly.path, poly.width, false, report) {
                    Ok(graphics) => {
                        for graphic in graphics {
                            let item = board::user_artwork::Artwork::Shape {
                                layer: board::user_artwork::LayerRef::Technical { purpose, side },
                                shape: graphic,
                            };
                            if let Err(why) = item.validate() {
                                report.note(&format!("footprint {title:?}: layer {} graphic left out: {why}", poly.layer));
                            } else {
                                definition.layer_artwork.push(item);
                            }
                        }
                    }
                    Err(why) => report.note(&format!("footprint {title:?}: layer {} graphic left out: {why}", poly.layer)),
                }
            }
            48 => match footprint_graphic_from_path(&poly.path, poly.width, false, report) {
                Ok(graphics) => {
                    for graphic in graphics {
                        let artwork = Artwork::new(GraphicPurpose::Fabrication, graphic);
                        if let Err(why) = artwork.validate_fill() {
                            report.note(&format!("footprint {title:?}: fabrication graphic left out: {why}"));
                        } else {
                            definition.artwork.push(artwork);
                        }
                    }
                }
                Err(why) => report.note(&format!("footprint {title:?}: fabrication outline left out: {why}")),
            },
            other => *unsupported_layers.entry(other).or_default() += 1,
        }
    }
    for fill in &source.primitives.fills {
        match fill.layer {
            3 | 5..=8 if fill.fill_style == "SOLID" && geometry::has_holes(&fill.path.0) => {
                report.note(&format!("footprint {title:?}: layer {} fills with holes left out; a native fill is one contour", fill.layer));
            }
            3 | 7 | 8 | 5 | 6 | 48 => {
                for path in &fill.path.0 {
                    let graphic = match footprint_graphic_from_path(path, fill.width, fill.fill_style == "SOLID", report) {
                        Ok(mut graphics) if graphics.len() == 1 => graphics.remove(0),
                        Ok(_) => {
                            report.note(&format!("footprint {title:?}: multi-part fill left out"));
                            continue;
                        }
                        Err(why) => {
                            report.note(&format!("footprint {title:?}: fill on layer {} left out: {why}", fill.layer));
                            continue;
                        }
                    };
                    let solid = fill.fill_style == "SOLID";
                    match fill.layer {
                        3 => {
                            let artwork =
                                Artwork::new(GraphicPurpose::Silkscreen, Graphic { fill: if solid { Fill::Solid } else { Fill::None }, ..graphic });
                            if let Err(why) = artwork.validate_fill() {
                                report.note(&format!("footprint {title:?}: silkscreen fill left out: {why}"));
                            } else {
                                definition.artwork.push(artwork);
                            }
                        }
                        48 => {
                            if solid {
                                report.note(&format!("footprint {title:?}: filled fabrication graphic left out"));
                            } else {
                                let artwork = Artwork::new(GraphicPurpose::Fabrication, graphic);
                                if let Err(why) = artwork.validate_fill() {
                                    report.note(&format!("footprint {title:?}: fabrication fill left out: {why}"));
                                } else {
                                    definition.artwork.push(artwork);
                                }
                            }
                        }
                        layer @ 5..=8 => {
                            let purpose = if matches!(layer, 5 | 6) {
                                board::user_artwork::TechnicalPurpose::Mask
                            } else {
                                board::user_artwork::TechnicalPurpose::Paste
                            };
                            let side = if matches!(layer, 5 | 7) {
                                board::user_artwork::LocalSide::Mounting
                            } else {
                                board::user_artwork::LocalSide::Opposite
                            };
                            let item = board::user_artwork::Artwork::Shape {
                                layer: board::user_artwork::LayerRef::Technical { purpose, side },
                                shape: Graphic { fill: if solid { Fill::Solid } else { Fill::None }, ..graphic },
                            };
                            if let Err(why) = item.validate() {
                                report.note(&format!("footprint {title:?}: layer {layer} fill left out: {why}"));
                            } else {
                                definition.layer_artwork.push(item);
                            }
                        }
                        _ => {}
                    }
                }
            }
            4 => { /* handled per placement */ }
            other => *unsupported_layers.entry(other).or_default() += 1,
        }
    }
    for line in &source.primitives.lines {
        match line.layer {
            3 => {
                let path = SinglePath::Vertices { start: line.start, segments: vec![pcbcraft_easyeda::pcb::PathSegment::Line { to: line.end }] };
                match footprint_graphic_from_path(&path, line.width, false, report) {
                    Ok(graphics) => {
                        for graphic in graphics {
                            let artwork = Artwork::new(GraphicPurpose::Silkscreen, graphic);
                            if artwork.validate_fill().is_ok() {
                                definition.artwork.push(artwork);
                            }
                        }
                    }
                    Err(why) => report.note(&format!("footprint {title:?}: silkscreen line left out: {why}")),
                }
            }
            4 => {}
            other => *unsupported_layers.entry(other).or_default() += 1,
        }
    }
    for arc in &source.primitives.arcs {
        let path = SinglePath::Vertices {
            start: arc.start,
            segments: vec![pcbcraft_easyeda::pcb::PathSegment::Arc { to: arc.end, sweep_degrees: arc.angle }],
        };
        match arc.layer {
            3 => match footprint_graphic_from_path(&path, arc.width, false, report) {
                Ok(graphics) => {
                    for graphic in graphics {
                        let artwork = Artwork::new(GraphicPurpose::Silkscreen, graphic);
                        if artwork.validate_fill().is_ok() {
                            definition.artwork.push(artwork);
                        }
                    }
                }
                Err(why) => report.note(&format!("footprint {title:?}: silkscreen arc left out: {why}")),
            },
            4 => {}
            other => *unsupported_layers.entry(other).or_default() += 1,
        }
    }
    for text in &source.primitives.texts {
        if text.layer == 4 {
            continue;
        }
        if text.layer != 3 {
            *unsupported_layers.entry(text.layer).or_default() += 1;
            continue;
        }
        if text.text.trim().is_empty() {
            continue;
        }
        match footprint_text_graphic(text, report) {
            Ok(Some(graphic)) => {
                let artwork = Artwork::new(GraphicPurpose::Silkscreen, graphic);
                if let Err(why) = artwork.validate_fill() {
                    report.note(&format!("footprint {title:?}: silkscreen text left out: {why}"));
                } else {
                    definition.artwork.push(artwork);
                }
            }
            Ok(None) => {}
            Err(why) => report.note(&format!("footprint {title:?}: silkscreen text {:?} left out: {why}", text.text)),
        }
    }
    for (layer, count) in unsupported_layers {
        // Copper cannot be dropped silently: the footprint would lose conductive geometry.
        if matches!(layer, 1 | 2 | 15..=46) {
            refusals.push(format!("footprint {title:?}: {count} primitive(s) on copper layer {layer} cannot be represented"));
            continue;
        }
        let name = layer_name(layer).to_owned();
        note_layer(layer, &name, count, report);
    }
    // If there are no items on layer 4, clear so no per-placement work is done.
    if layer4.items.is_empty() {
        layer4 = FootprintLayer4 { items: Vec::new() };
    }
    definition.format = definition::write_format(&definition.pads, &definition.non_plated_holes, &definition.artwork, &definition.rule_areas).into();
    if let Err(why) = definition.validate() {
        refusals.push(format!("footprint {title:?}: {why}"));
    }
    if refusals.is_empty() { Ok(BuiltFootprint { definition, pad_ids, layer4 }) } else { Err(refusals) }
}

/// Sanitize part of a source identifier for use in a native definition id.
fn sanitize_locator(raw: &str) -> String {
    let mut out = String::new();
    for character in raw.chars().take(48) {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else {
            out.push('-');
        }
    }
    if out.trim_matches('-').is_empty() { "item".into() } else { out.trim_matches('-').to_owned() }
}

/// Clip source provenance to fit native Source limits.
fn clip_locator(raw: &str) -> String {
    let cleaned: String = raw.trim().chars().filter(|character| !character.is_control()).take(1024).collect();
    if cleaned.is_empty() { "record".into() } else { cleaned }
}

/// Convert one footprint path into one or more native library graphics.
fn footprint_graphic_from_path(path: &SinglePath, width: f64, filled: bool, report: &mut Report) -> Result<Vec<Graphic>, String> {
    let stroke_nm = geometry::length_nm(width)?;
    if !(0..=2_000_000).contains(&stroke_nm) {
        return Err("stroke width lies outside native library graphic limits".into());
    }
    // Exact circle path becomes a native circle graphic.
    if let SinglePath::Circle { center, radius } = path {
        let center_native = geometry::point(*center)?;
        let radius_nm = geometry::length_nm(*radius)?;
        if radius_nm <= 0 {
            return Err("circle radius must be positive".into());
        }
        return Ok(vec![Graphic {
            geometry: Geometry::Circle { center: center_native, radius_nm },
            stroke_nm,
            fill: if filled { Fill::Solid } else { Fill::None },
        }]);
    }
    if let SinglePath::Rect { x, y, width: w, height: h, rotation_degrees, corner_radius } = path
        && rotation_degrees.abs() < 1e-9
        && *corner_radius == 0.0
    {
        let min = geometry::point(SourcePoint { x: *x, y: *y })?;
        let max = geometry::point(SourcePoint { x: x + w, y: y - h })?;
        let (min, max) = (
            Point { x_nm: min.x_nm.min(max.x_nm), y_nm: min.y_nm.min(max.y_nm) },
            Point { x_nm: min.x_nm.max(max.x_nm), y_nm: min.y_nm.max(max.y_nm) },
        );
        return Ok(vec![Graphic { geometry: Geometry::Rectangle { min, max }, stroke_nm, fill: if filled { Fill::Solid } else { Fill::None } }]);
    }
    // Full-circle multi-arc path becomes a native circle.
    if let SinglePath::Vertices { segments, .. } = path
        && segments.len() >= 2
        && segments.iter().all(|segment| matches!(segment, pcbcraft_easyeda::pcb::PathSegment::Arc { .. }))
        && let Some(graphic) = full_circle_graphic(path, stroke_nm, filled)
    {
        return Ok(vec![graphic]);
    }
    let flattened = geometry::flatten(path, filled)?;
    if flattened.curved {
        report.note("footprint curved artwork converted to chords within 10 µm");
    }
    if flattened.points.len() > 64 {
        return Err("flattened path exceeds the 64-point native graphic limit".into());
    }
    if flattened.closed && flattened.points.len() < 3 {
        return Err("closed path needs at least three distinct points".into());
    }
    if !flattened.closed && flattened.points.len() < 2 {
        return Err("open path needs at least two distinct points".into());
    }
    Ok(vec![Graphic {
        geometry: Geometry::Polyline { points: flattened.points, closed: flattened.closed },
        stroke_nm,
        fill: if filled && flattened.closed { Fill::Solid } else { Fill::None },
    }])
}

/// Recognize a closed path made only of circular arcs on one circle.
fn full_circle_graphic(path: &SinglePath, stroke_nm: i64, filled: bool) -> Option<Graphic> {
    let SinglePath::Vertices { start, segments } = path else { return None };
    let mut current = *start;
    let mut centers: Vec<Point> = Vec::new();
    let mut sweep = 0.0;
    let mut direction = 0.0f64;
    for segment in segments {
        let pcbcraft_easyeda::pcb::PathSegment::Arc { to, sweep_degrees } = segment else { return None };
        // A retraced arc (opposite direction) is not a revolution.
        if direction != 0.0 && direction.signum() != sweep_degrees.signum() {
            return None;
        }
        direction = *sweep_degrees;
        centers.push(geometry::circle_center(current, *to, *sweep_degrees).ok()?);
        sweep += sweep_degrees.abs();
        current = *to;
    }
    // The revolution must return to where it started.
    if (current.x - start.x).abs() > 1e-6 || (current.y - start.y).abs() > 1e-6 {
        return None;
    }
    if (sweep - 360.0).abs() > 1.0
        || centers.windows(2).any(|pair| pair[0].x_nm.abs_diff(pair[1].x_nm) > 2 || pair[0].y_nm.abs_diff(pair[1].y_nm) > 2)
    {
        return None;
    }
    let center = centers.first().copied()?;
    let start_native = geometry::point(*start).ok()?;
    let radius_nm = ((start_native.x_nm - center.x_nm) as f64).hypot((start_native.y_nm - center.y_nm) as f64).round() as i64;
    (radius_nm > 0).then_some(Graphic {
        geometry: Geometry::Circle { center, radius_nm },
        stroke_nm,
        fill: if filled { Fill::Solid } else { Fill::None },
    })
}

/// Convert one footprint text to a native library Graphic text.
fn footprint_text_graphic(text: &SourceText, report: &mut Report) -> Result<Option<Graphic>, String> {
    let height_nm = geometry::length_nm(text.font_size)?;
    let stroke_nm = geometry::length_nm(text.stroke_width)?;
    let mut at = geometry::point(SourcePoint { x: text.x, y: text.y })?;
    match text.origin.rsplit('_').next().unwrap_or("BOTTOM") {
        "BOTTOM" => at.y_nm = at.y_nm.saturating_sub(height_nm / 2),
        "TOP" => at.y_nm = at.y_nm.saturating_add(height_nm / 2),
        _ => {}
    }
    if text.text.chars().count() > 128 || text.text.chars().any(char::is_control) {
        report.note("footprint text longer than 128 characters or containing control characters left out");
        return Ok(None);
    }
    Ok(Some(Graphic {
        geometry: Geometry::Text {
            at,
            text: text.text.clone(),
            height_nm,
            rotation: geometry::angle_degrees(text.angle)?,
            align: horizontal_align(&text.origin),
        },
        stroke_nm,
        fill: Fill::None,
    }))
}

/// Resolve the component's printed reference appearance and local offset data.
fn reference_appearance(
    attr: &Attr,
    component: &Component,
    _definition: &FootprintDefinition,
    report: &mut Report,
) -> Option<board::reference::Text> {
    let visible = attr.value_visible;
    let size = match (attr.font_size, attr.stroke_width) {
        (Some(height), Some(stroke)) => match (geometry::length_nm(height), geometry::length_nm(stroke)) {
            (Ok(height_nm), Ok(stroke_width_nm)) => Some(board::reference::Size { height_nm, stroke_width_nm }),
            _ => None,
        },
        _ => None,
    };
    let rotation = geometry::angle_degrees(attr.angle - component.angle).ok();
    let appearance = board::reference::Text {
        text: None,
        font: Some("pcbcraft-technical-1".into()),
        size,
        rotation,
        align: Some(horizontal_align(&attr.origin)),
        visible: Some(visible),
    };
    if appearance.validate().is_err() {
        // Keep only the visibility: an invalid size or rotation would fail placement validation
        // even when the text is hidden.
        if visible {
            report.note("EasyEDA printed reference text with unsupported dimensions or rotation left out");
        }
        return Some(board::reference::Text { text: None, font: None, size: None, rotation: None, align: None, visible: Some(false) });
    }
    Some(appearance)
}

/// Map EasyEDA alignment text to native horizontal alignment.
fn horizontal_align(origin: &str) -> TextAlign {
    if origin.starts_with("CENTER") {
        TextAlign::Middle
    } else if origin.starts_with("RIGHT") {
        TextAlign::End
    } else {
        TextAlign::Start
    }
}

/// Map EasyEDA alignment text to native vertical alignment.
fn vertical_align(origin: &str) -> VerticalAlign {
    match origin.rsplit('_').next().unwrap_or("BOTTOM") {
        "TOP" => VerticalAlign::Top,
        "MIDDLE" => VerticalAlign::Middle,
        _ => VerticalAlign::Bottom,
    }
}

/// Resolve a component field expression such as `={Value}` through device or component
/// attributes.
fn resolve_attribute(
    value: &str,
    attrs_by_parent: &BTreeMap<String, BTreeMap<String, Attr>>,
    devices: &BTreeMap<String, DeviceDocument>,
    component_id: &str,
) -> String {
    let Some(inner) = value.strip_prefix("={").and_then(|rest| rest.strip_suffix('}')) else {
        return value.to_owned();
    };
    if let Some(device_id) = attrs_by_parent.get(component_id).and_then(|attrs| attrs.get("Device")).map(|attr| attr.value.as_str())
        && let Some(device) = devices.get(device_id)
        && let Some(found) = device.attributes.get(inner)
    {
        return found.clone();
    }
    attrs_by_parent.get(component_id).and_then(|attrs| attrs.get(inner)).map(|attr| attr.value.clone()).unwrap_or_else(|| value.to_owned())
}

/// Resolve a component's designator, footprint document id and device document id.
fn resolve_component_footprint(attrs: &BTreeMap<String, Attr>, devices: &BTreeMap<String, DeviceDocument>) -> Option<String> {
    if let Some(attr) = attrs.get("Footprint")
        && !attr.value.trim().is_empty()
    {
        return Some(attr.value.clone());
    }
    let device_id = attrs.get("Device")?.value.as_str();
    devices.get(device_id).and_then(|device| device.attributes.get("Footprint")).cloned()
}

/// Resolve a component's designator, footprint attribute and referenced footprint UUID.
fn component_identity(
    component: &Component,
    attrs_by_parent: &BTreeMap<String, BTreeMap<String, Attr>>,
    devices: &BTreeMap<String, DeviceDocument>,
) -> Option<(String, String, String, String)> {
    let attrs = attrs_by_parent.get(&component.id)?;
    let designator = attrs.get("Designator")?.value.trim().to_owned();
    let device_id = attrs.get("Device").map(|attr| attr.value.clone()).unwrap_or_default();
    let footprint = resolve_component_footprint(attrs, devices)?;
    Some((designator, attrs.get("Footprint").map(|attr| attr.value.clone()).unwrap_or_default(), footprint, device_id))
}

/// Retained board drawings with a running tally against the native aggregate limits, so an
/// oversized import stops retaining artwork instead of accumulating it before validation.
#[derive(Default)]
struct DrawingBudget {
    items: Vec<Drawing>,
    stroked_points: usize,
    filled_points: usize,
    text_chars: usize,
    /// Set once a drawing would have exceeded the native item, point or text limits.
    exceeded: bool,
}

impl DrawingBudget {
    /// Retain `drawing` unless it would exceed the native item, point or text limits; once
    /// exceeded, nothing more is kept and the final validation reports the refusal.
    fn push(&mut self, drawing: Drawing) {
        if self.exceeded {
            return;
        }
        let (stroked, filled) = if drawing.filled { (0, drawing.points.len()) } else { (drawing.points.len(), 0) };
        let text_chars = drawing.text.as_ref().map_or(0, |text| text.content.chars().count());
        if self.items.len() >= board::drawing::MAX_ITEMS
            || self.stroked_points + stroked > board::drawing::MAX_TOTAL_POINTS
            || self.filled_points + filled > board::drawing::MAX_TOTAL_FILLED_POINTS
            || self.text_chars.saturating_add(text_chars) > board::drawing::MAX_TOTAL_TEXT_CHARS
        {
            self.exceeded = true;
            return;
        }
        self.stroked_points += stroked;
        self.filled_points += filled;
        self.text_chars += text_chars;
        self.items.push(drawing);
    }

    /// Retain each drawing in order under the same limits as [`DrawingBudget::push`].
    fn append(&mut self, drawings: Vec<Drawing>) {
        for drawing in drawings {
            self.push(drawing);
        }
    }
}

/// Running total of pad references copied onto board placements.
#[derive(Default)]
struct PlacementPadBudget {
    used: usize,
}

impl PlacementPadBudget {
    /// Reserve `pads` references for one placement, refusing before any pad-number list is copied
    /// once the cumulative total would exceed [`MAX_PLACEMENT_PADS`].
    fn reserve(&mut self, pads: usize) -> Result<(), CommandError> {
        let Some(total) = self.used.checked_add(pads).filter(|total| *total <= MAX_PLACEMENT_PADS) else {
            return Err(CommandError::CapExceeded(format!(
                "This EasyEDA board's placements hold more than {MAX_PLACEMENT_PADS} pad references in total; an import takes at most that for now."
            )));
        };
        self.used = total;
        Ok(())
    }
}

/// Source footprint UUID plus whether the definition is the bottom-placement variant built with
/// swapped side rules. Keeping the side in the key means generated variants never alias a source UUID.
type DefinitionKey = (String, bool);

/// Insert a definition into the board exactly once, keyed by source footprint UUID and variant side.
fn insert_shared_definition(board: &mut board::Board, definitions: &BTreeMap<DefinitionKey, FootprintDefinition>, key: &DefinitionKey) {
    let Some(definition) = definitions.get(key) else { return };
    let key = definition.key();
    board.definitions.entry(key).or_insert_with(|| Arc::new(definition.clone()));
}

/// Allocate the next native numeric footprint placement id.
fn next_identity(next: &mut u64) -> Result<u64, CommandError> {
    let id = next
        .checked_add(1)
        .filter(|id| *id <= crate::MAX_OBJECT_ID)
        .ok_or_else(|| CommandError::CapExceeded("no remaining footprint identities".into()))?;
    *next = id;
    Ok(id)
}

/// Collect active `PAD_NET` rows by component ID as `(pad id, pad number, net name)`.
///
/// Exact repeated rows are dropped in constant time per row through a set of complete tuples;
/// distinct rows keep file order, including rows that name different nets for one pad so the
/// converter's conflict check refuses them instead of silently taking the last one.
fn collect_pad_nets(rows: &[PadNet]) -> BTreeMap<String, Vec<(String, String, String)>> {
    let mut result: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
    let mut seen: BTreeSet<(&str, &str, &str, &str)> = BTreeSet::new();
    for row in rows {
        let key = (row.component_id.as_str(), row.pad_id.as_str(), row.pad_number.as_str(), row.net_name.as_str());
        if seen.insert(key) {
            result.entry(row.component_id.clone()).or_default().push((row.pad_id.clone(), row.pad_number.clone(), row.net_name.clone()));
        }
    }
    result
}

/// Pin all imported definitions under a digest library name.
fn pin_definitions(project: &mut Project) -> Result<(), CommandError> {
    use sha2::{Digest, Sha256};
    let definitions: Vec<_> = project.board.definitions.values().collect();
    let content = serde_json::to_vec(&definitions).map_err(|error| CommandError::Unavailable(format!("imported footprint pin: {error}")))?;
    let digest = format!("{:x}", Sha256::digest(content));
    Arc::make_mut(&mut project.board).rename_library(&format!("easyeda-{}", &digest[..32]));
    Ok(())
}

/// Native board silkscreen settings used for printed reference calibration.
fn board_silkscreen(board: &board::Board) -> board::silkscreen::Settings {
    board.silkscreen.unwrap_or_default()
}

/// Make a board text drawing for a source text record.
#[allow(clippy::too_many_arguments)]
fn make_board_text(
    content: &str,
    x: f64,
    y: f64,
    font_size: Option<f64>,
    stroke_width: Option<f64>,
    origin: &str,
    angle: f64,
    mirror: bool,
    layer: Uuid,
    ids: &mut RecordIds,
    kind: &str,
) -> Result<Drawing, String> {
    let Some(font_size) = font_size else { return Err("font size is missing".into()) };
    let Some(stroke_width) = stroke_width else { return Err("stroke width is missing".into()) };
    let height_nm = geometry::length_nm(font_size)?;
    let stroke_nm = geometry::length_nm(stroke_width)?;
    let anchor = geometry::point(SourcePoint { x, y })?;
    let style = DrawingText {
        content: content.to_owned(),
        height_nm,
        width_nm: height_nm,
        rotation_mdeg: geometry::angle_mdeg(angle)?,
        horizontal: horizontal_align(origin),
        vertical: vertical_align(origin),
        mirrored: mirror,
    };
    let mut drawing = Drawing {
        id: Uuid::nil(),
        layer,
        points: vec![anchor],
        closed: false,
        filled: false,
        stroke_nm: Some(stroke_nm),
        arcs: Vec::new(),
        text: Some(style),
        code: None,
    };
    drawing.id = ids.drawing(kind, &drawing).map_err(|error| error.to_string())?;
    drawing.validate()?;
    Ok(drawing)
}

/// Convert a straight board line into a native drawing (or open outline segment).
fn make_straight_drawing(
    start: SourcePoint,
    end: SourcePoint,
    width: f64,
    layer: Uuid,
    outline: bool,
    ids: &mut RecordIds,
    kind: &str,
) -> Result<Drawing, String> {
    let start = geometry::point(start)?;
    let end = geometry::point(end)?;
    if start == end {
        return Err("zero-length line".into());
    }
    let width_nm = geometry::length_nm(width)?;
    let stroke = if outline && width_nm <= 0 { None } else { Some(width_nm) };
    let mut drawing = Drawing {
        id: Uuid::nil(),
        layer,
        points: vec![start, end],
        closed: false,
        filled: false,
        stroke_nm: stroke,
        arcs: Vec::new(),
        text: None,
        code: None,
    };
    drawing.id = ids.drawing(kind, &drawing).map_err(|error| error.to_string())?;
    drawing.validate()?;
    Ok(drawing)
}

/// Convert one source path into one or more exact board drawings. The flag is true when a cubic
/// segment was approximated by chords (an outline refuses that instead), so callers can report it.
#[allow(clippy::too_many_arguments)]
fn exact_drawings_for_path(
    path: &SinglePath,
    force_closed: bool,
    layer: Option<Uuid>,
    width: f64,
    outline: bool,
    ids: &mut RecordIds,
    kind: &str,
) -> Result<(Vec<Drawing>, bool), String> {
    let Some(layer) = layer else { return Err("no native layer maps to this EasyEDA layer".into()) };
    let exact = geometry::exact(path, force_closed)?;
    if outline && exact.curved_approximated {
        return Err("a cubic curve in the board outline cannot be represented exactly".into());
    }
    if exact.points.len() > 256 {
        return Err("path exceeds the native 256-point drawing limit".into());
    }
    let curved = exact.curved_approximated;
    let stroke_nm = geometry::length_nm(width)?;
    let stroke = if outline && stroke_nm <= 0 { None } else { Some(stroke_nm) };
    let mut drawing = Drawing {
        id: Uuid::nil(),
        layer,
        points: exact.points,
        closed: exact.closed,
        filled: false,
        stroke_nm: stroke,
        arcs: exact.arcs,
        text: None,
        code: None,
    };
    drawing.id = ids.drawing(kind, &drawing).map_err(|error| error.to_string())?;
    drawing.validate()?;
    Ok((vec![drawing], curved))
}

/// Convert one filled source subpath into a native filled silkscreen drawing.
fn filled_drawing(
    path: &SinglePath,
    layer: Uuid,
    width: f64,
    _source_id: String,
    ids: &mut RecordIds,
    report: &mut Report,
) -> Result<Drawing, String> {
    let flattened = geometry::flatten(path, true)?;
    if flattened.curved {
        report.note("board filled artwork curves converted to chords within 10 µm");
    }
    let mut points = flattened.points;
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    if points.len() > 2048 {
        return Err("fill exceeds the native 2048-point limit".into());
    }
    let width_nm = geometry::length_nm(width).unwrap_or(0);
    let stroke_nm = (crate::board::track::MIN_WIDTH_NM..=crate::board::track::MAX_WIDTH_NM).contains(&width_nm).then_some(width_nm);
    let mut drawing = Drawing { id: Uuid::nil(), layer, points, closed: true, filled: true, stroke_nm, arcs: Vec::new(), text: None, code: None };
    drawing.id = ids.drawing("fill", &drawing).map_err(|error| error.to_string())?;
    drawing.validate()?;
    Ok(drawing)
}

/// Result of converting a standalone board arc record.
enum ArcConversion {
    /// A validated copper arc track; this import slice rejects it rather than changing routing.
    Arc,
    Drawing(Drawing),
}

/// Convert an EasyEDA standalone board arc in the supported two-point circular form.
fn convert_standalone_arc(
    arc: &pcb::Arc,
    copper_codes: &[u32],
    copper_ids: &BTreeMap<u32, Uuid>,
    layer_map: &BTreeMap<u32, Uuid>,
    ids: &mut RecordIds,
) -> Result<ArcConversion, String> {
    if arc.arc_type != "DOT" {
        return Err(format!("arc type {} is unsupported", arc.arc_type));
    }
    let path =
        SinglePath::Vertices { start: arc.start, segments: vec![pcbcraft_easyeda::pcb::PathSegment::Arc { to: arc.end, sweep_degrees: arc.angle }] };
    if copper_codes.contains(&arc.layer) {
        let Some(&layer) = copper_ids.get(&arc.layer) else { return Err("copper arc layer is missing".into()) };
        let exact = geometry::exact(&path, false)?;
        if exact.points.len() != 2 || exact.arcs.len() != 1 {
            return Err("copper arc could not be resolved to one circular arc".into());
        }
        let width_nm = geometry::length_nm(arc.width)?;
        let id = ids.id("arc", &(arc.layer, width_nm, exact.points[0], exact.points[1], exact.arcs[0].center)).map_err(|error| error.to_string())?;
        let track = board::arc::ArcTrack {
            id,
            layer,
            width_nm,
            center: exact.arcs[0].center,
            start: exact.points[0],
            end: exact.points[1],
            direction: exact.arcs[0].direction,
        };
        track.validate()?;
        return Ok(ArcConversion::Arc);
    }
    let Some(&layer) = layer_map.get(&arc.layer) else { return Err("arc layer is unsupported".into()) };
    let (mut drawings, _) = exact_drawings_for_path(&path, false, Some(layer), arc.width, arc.layer == 11, ids, "board arc")?;
    let drawing = drawings.pop().ok_or("arc produced no drawing")?;
    Ok(ArcConversion::Drawing(drawing))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    /// The refusal text, or the import report's lines when the item was left out and the rest imported.
    fn outcome(result: Result<crate::easyeda_import::Imported, crate::CommandError>) -> String {
        match result {
            Err(error) => error.to_string(),
            Ok(imported) => imported.report.notes().map(|(what, count)| format!("{what} ({count}x)")).collect::<Vec<_>>().join("\n"),
        }
    }

    /// Minimal routed two-layer board: stackup, soldermask expansion, standalone through pad,
    /// copper track and via with a local net, omitted pour/fill records and a rectangular outline.
    const MINIMAL_BOARD: &str = concat!(
        r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#,
        "\n",
        r#"{"type":"META","ticket":2,"id":"META"}||{"title":"Minimal Board"}|"#,
        "\n",
        r#"{"type":"LAYER_PHYS","ticket":3,"id":"[\"LAYER_PHYS\",1]"}||{"material":null,"thickness":1.4,"permittivity":null,"lossTangent":null,"isKeepIsland":true,"zIndex":1000}|"#,
        "\n",
        r#"{"type":"LAYER_PHYS","ticket":4,"id":"[\"LAYER_PHYS\",361]"}||{"material":"FR4","thickness":59,"permittivity":4.5,"lossTangent":0.02,"isKeepIsland":true,"zIndex":1001}|"#,
        "\n",
        r#"{"type":"LAYER_PHYS","ticket":5,"id":"[\"LAYER_PHYS\",2]"}||{"material":null,"thickness":1.4,"permittivity":null,"lossTangent":null,"isKeepIsland":true,"zIndex":9000}|"#,
        "\n",
        r#"{"type":"RULE","ticket":6,"id":"[\"RULE\",\"SOLDER\",\"solderMaskExpansion\"]"}||{"ruleState":"DEFAULT","ruleContext":{"unit":"mm","padTopExpan":2,"padBotExpan":2}}|"#,
        "\n",
        r#"{"type":"PAD","ticket":7,"id":"pad-main"}||{"layerId":12,"num":"1","centerX":50,"centerY":25,"padAngle":0,"hole":{"holeType":"ROUND","width":12,"height":12},"defaultPad":{"padType":"ELLIPSE","width":24,"height":24},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"plated":true,"padType":"NORMAL","netName":"SIG","unusedInnerLayers":[]}|"#,
        "\n",
        r#"{"type":"LINE","ticket":8,"id":"line-main"}||{"layerId":1,"netName":"SIG","startX":10,"startY":10,"endX":30,"endY":10,"width":10}|"#,
        "\n",
        r#"{"type":"VIA","ticket":9,"id":"via-main"}||{"netName":"SIG","ruleName":"","centerX":40,"centerY":25,"holeDiameter":12,"viaDiameter":24,"viaType":"NORMAL"}|"#,
        "\n",
        r#"{"type":"POUR","ticket":10,"id":"pour-main"}||{"layerId":1,"netName":"GND","width":10,"pourType":{"pourType":"SOLID"},"name":"GND","order":1,"path":["R",0,0,100,50,0,0],"keepIsland":true}|"#,
        "\n",
        r#"{"type":"POURED","ticket":11,"id":"[\"POURED\",\"pour-main\"]"}||{"pourFill":[{"x":1},{"x":2}]}|"#,
        "\n",
        r#"{"type":"BOARD","ticket":12,"id":"BOARD"}||{"path":["R",0,50,100,50,0,0]}|"#,
        "\n",
    );

    /// A board with one placed component, one surface pad with a local net and opposite-side
    /// footprint silkscreen text.
    const PLACED_FOOTPRINT: &str = concat!(
        r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"1111111111111111"}|"#,
        "\n",
        r#"{"type":"COMPONENT","ticket":2,"id":"comp1"}||{"layerId":1,"x":50,"y":25,"angle":0,"locked":false}|"#,
        "\n",
        r#"{"type":"ATTR","ticket":3,"id":"attr-designator"}||{"parentId":"comp1","layerId":3,"key":"Designator","value":"R1","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#,
        "\n",
        r#"{"type":"ATTR","ticket":4,"id":"attr-footprint"}||{"parentId":"comp1","layerId":3,"key":"Footprint","value":"fp1234567890abcdef","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#,
        "\n",
        r#"{"type":"PAD_NET","ticket":5,"id":"[\"PAD_NET\",\"comp1\",\"1\",\"pad-a\"]"}||{"padNet":"SIG"}|"#,
        "\n",
        r#"{"type":"DOCHEAD","ticket":10}||{"docType":"FOOTPRINT","uuid":"fp1234567890abcdef"}|"#,
        "\n",
        r#"{"type":"PAD","ticket":11,"id":"pad-a"}||{"layerId":1,"num":"1","centerX":0,"centerY":0,"padAngle":0,"defaultPad":{"padType":"RECT","width":40,"height":20},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"padType":"NORMAL","unusedInnerLayers":[]}|"#,
        "\n",
        r#"{"type":"STRING","ticket":12,"id":"silk-back"}||{"layerId":4,"x":0,"y":5,"text":"BACK","fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"reverse":false,"expansion":0,"mirror":false,"locked":false}|"#,
        "\n",
    );

    #[test]
    fn empty_board_imports_as_an_empty_native_board() {
        let text = concat!(
            r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"31f319b05b809dbb"}|"#,
            "\n",
            r#"{"type":"META","ticket":2,"id":"META"}||{"title":"Empty"}|"#,
            "\n",
        );
        let imported = import_standalone("Empty", text).unwrap();
        assert_eq!(imported.project.name, "Empty");
        let view = imported.project.boards().next().unwrap();
        assert!(view.tracks().is_empty());
        assert!(view.vias().is_empty());
        assert_eq!(view.footprints().count(), 0);
    }

    #[test]
    fn board_primitives_round_trip_with_local_nets_and_reports() {
        let imported = import_standalone("Minimal", MINIMAL_BOARD).unwrap();
        let project = &imported.project;
        assert_eq!(project.name, "Minimal");
        let view = project.boards().next().unwrap();
        assert_eq!(view.tracks().len(), 1);
        assert_eq!(view.vias().len(), 1);
        assert_eq!(view.footprints().count(), 1);
        assert_eq!(view.footprints().next().unwrap().pads.len(), 1);
        assert!(view.outline_bounds().is_some());
        // LAYER_PHYS thickness is mil: 1.4 mil copper and 59 mil FR4 become nanometres.
        let setup = view.setup().unwrap();
        assert_eq!(setup.stackup().strata[0].thickness_nm(), Some(35_560));
        assert_eq!(setup.stackup().strata[1].thickness_nm(), Some(1_498_600));
        assert_eq!(setup.stackup().strata[2].thickness_nm(), Some(35_560));
        assert_eq!(setup.copper_stack().count(), 2);
        // Local nets cover the standalone pad, track and via with the source name.
        let names: BTreeSet<&str> = project
            .board
            .local_nets
            .rows()
            .iter()
            .filter_map(|row| match row {
                LocalNetRow::Net { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, BTreeSet::from(["SIG"]));
        assert_eq!(project.board.local_nets.rows().iter().filter(|row| matches!(row, LocalNetRow::Pad { .. })).count(), 1);
        assert_eq!(project.board.local_nets.rows().iter().filter(|row| matches!(row, LocalNetRow::Copper { .. })).count(), 2);
        let notes: BTreeMap<&str, usize> = imported.report.notes().collect();
        assert_eq!(notes.get("EasyEDA copper pour outlines left out; tracks, vias and pad nets retained"), Some(&1));
        assert_eq!(notes.get("EasyEDA cached copper pour fill shapes left out"), Some(&2));
    }

    #[test]
    fn placed_footprint_and_opposite_silkscreen_convert() {
        let imported = import_standalone("Placed", PLACED_FOOTPRINT).unwrap();
        let project = &imported.project;
        let view = project.boards().next().unwrap();
        let footprints: Vec<_> = view.footprints().collect();
        assert_eq!(footprints.len(), 1);
        assert_eq!(footprints[0].reference, "R1");
        assert_eq!(footprints[0].pads.len(), 1);
        assert_eq!(footprints[0].pads[0].net.as_deref(), Some("SIG"));
        let bottom = view.drawings().into_iter().find(|drawing| drawing.text.as_ref().is_some_and(|text| text.content == "BACK")).unwrap();
        let layer = view.layers().into_iter().find(|layer| layer.id == bottom.layer).unwrap();
        assert_eq!(layer.purpose, LayerPurpose::Silkscreen);
        assert_eq!(layer.side, Some(Side::Back));
    }

    #[test]
    fn same_source_produces_the_same_identities() {
        let first = import_standalone("Repeatable", MINIMAL_BOARD).unwrap();
        let second = import_standalone("Repeatable", MINIMAL_BOARD).unwrap();
        assert_eq!(first.project.id(), second.project.id());
        let first_view = first.project.boards().next().unwrap();
        let second_view = second.project.boards().next().unwrap();
        assert_eq!(first_view.tracks()[0].id, second_view.tracks()[0].id);
        assert_eq!(first_view.vias()[0].id, second_view.vias()[0].id);
        assert_eq!(first_view.footprints().next().unwrap().id, second_view.footprints().next().unwrap().id);
    }

    #[test]
    fn an_unsupported_copper_fill_is_left_out_and_reported_while_the_rest_imports() {
        let text = format!(
            "{}{}\n",
            MINIMAL_BOARD,
            r#"{"type":"FILL","ticket":13,"id":"fill-bad"}||{"layerId":1,"netName":"SIG","width":10,"fillStyle":"SOLID","path":[0,0,"L",10,0,10,10,0,0]}|"#
        );
        let mut session = Session::default();
        session.execute("project.new", &serde_json::json!({"name":"Keep"})).unwrap();
        let before = session.snapshot().unwrap();
        let reply = session.execute(IMPORT, &serde_json::json!({"name":"Broken","text":text})).unwrap();
        let report = reply["report"].to_string();
        assert!(report.contains("left out: board copper fill fill-bad is unsupported"), "{report}");
        assert!(!Arc::ptr_eq(&before, &session.snapshot().unwrap()), "the rest of the board is imported");
    }

    #[test]
    fn duplicate_footprint_uuids_are_refused() {
        let text = format!(
            "{PLACED_FOOTPRINT}{}\n{}\n",
            r#"{"type":"DOCHEAD","ticket":20}||{"docType":"FOOTPRINT","uuid":"fp1234567890abcdef"}|"#,
            r#"{"type":"PAD","ticket":21,"id":"pad-a"}||{"layerId":1,"num":"1","centerX":0,"centerY":0,"padAngle":0,"defaultPad":{"padType":"RECT","width":80,"height":80},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"padType":"NORMAL","unusedInnerLayers":[]}|"#
        );
        let error = outcome(import_standalone("Dup", &text));
        assert!(error.contains("duplicate footprint UUID"), "{error}");
    }

    #[test]
    fn a_pad_with_conflicting_net_rows_gets_neither_net() {
        let conflicting = PLACED_FOOTPRINT.replace(
            r#"{"type":"DOCHEAD","ticket":10}"#,
            concat!(
                r#"{"type":"PAD_NET","ticket":6,"id":"[\"PAD_NET\",\"comp1\",\"1\",\"other\"]"}||{"padNet":"OTHER"}|"#,
                "\n",
                r#"{"type":"DOCHEAD","ticket":10}"#
            ),
        );
        let imported = import_standalone("Conflict", &conflicting).unwrap();
        let report = outcome(Ok(imported));
        assert!(report.contains("conflicting nets") && report.contains("neither is assigned"), "{report}");
        let single = outcome(import_standalone("Single", PLACED_FOOTPRINT));
        assert!(!single.contains("conflicting nets"), "{single}");
    }

    #[test]
    fn skipped_images_and_footprint_graphics_are_reported() {
        let text = PLACED_FOOTPRINT.replace(
            r#"{"type":"DOCHEAD","ticket":10}"#,
            concat!(r#"{"type":"IMAGE","ticket":7,"id":"logo"}||{"layerId":3}|"#, "\n", r#"{"type":"DOCHEAD","ticket":10}"#),
        ) + concat!(r#"{"type":"IMAGE","ticket":13,"id":"art"}||{"layerId":3}|"#, "\n");
        let report = outcome(import_standalone("Images", &text));
        assert!(report.contains("unsupported EasyEDA board record type \"IMAGE\" left out"), "{report}");
        assert!(report.contains("footprint \"") && report.contains("unsupported record type \"IMAGE\" left out"), "{report}");
    }

    #[test]
    fn repeated_pad_net_rows_collapse_and_conflicts_survive() {
        let row = |pad: &str, net: &str| PadNet {
            id: String::new(),
            component_id: "c".into(),
            pad_id: pad.into(),
            pad_number: "1".into(),
            net_name: net.into(),
        };
        let rows = [row("a", "N1"), row("a", "N1"), row("a", "N2"), row("b", "N1"), row("a", "N2")];
        let collected = collect_pad_nets(&rows);
        assert_eq!(
            collected["c"],
            vec![
                ("a".to_owned(), "1".to_owned(), "N1".to_owned()),
                ("a".to_owned(), "1".to_owned(), "N2".to_owned()),
                ("b".to_owned(), "1".to_owned(), "N1".to_owned()),
            ]
        );
    }

    #[test]
    fn bottom_variant_does_not_alias_a_source_footprint_uuid() {
        // A second source footprint named like the generated bottom variant of the first one.
        let text = PLACED_FOOTPRINT.replace(r#""layerId":1,"x":50"#, r#""layerId":2,"x":50"#);
        let text = format!(
            "{text}{}\n{}\n{}\n",
            r#"{"type":"RULE","ticket":30,"id":"[\"RULE\",\"SOLDER\",\"solderMaskExpansion\"]"}||{"ruleState":"DEFAULT","ruleContext":{"unit":"mm","padTopExpan":2,"padBotExpan":4}}|"#,
            r#"{"type":"DOCHEAD","ticket":31}||{"docType":"FOOTPRINT","uuid":"fp1234567890abcdef\u0001bottom"}|"#,
            r#"{"type":"PAD","ticket":32,"id":"pad-z"}||{"layerId":1,"num":"1","centerX":0,"centerY":0,"padAngle":0,"defaultPad":{"padType":"RECT","width":80,"height":80},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"padType":"NORMAL","unusedInnerLayers":[]}|"#
        );
        // The decoy is referenced by no component, so the placement must use its own geometry.
        let imported = import_standalone("Alias", &text).unwrap();
        let view = imported.project.boards().next().unwrap();
        let placed = view.footprints().next().unwrap();
        assert_eq!(placed.pads.len(), 1);
        assert!(placed.bottom);
    }

    /// Append one record line to the minimal board.
    fn with_record(record: &str) -> String {
        format!("{MINIMAL_BOARD}{record}\n")
    }

    /// A polygon pad becomes a native polygon land, simplified to at most 32 points and counted.
    #[test]
    fn a_polygon_pad_with_many_points_is_simplified_and_reported() {
        let mut report = Report::default();
        let path = SinglePath::Circle { center: pcbcraft_easyeda::pcb::Point { x: 100.0, y: -25.0 }, radius: 25.0 };
        let center = geometry::point(SourcePoint { x: 100.0, y: -25.0 }).unwrap();
        let (width, height, shape, _) = pad_geometry(&PadDef::Polygon { path }, center, &mut report).unwrap();
        let PadShape::Polygon { points, stroke_nm } = shape else { panic!("not a polygon land") };
        assert!((3..=MAX_PAD_POLYGON_POINTS).contains(&points.len()), "{} points", points.len());
        assert_eq!(stroke_nm, 0);
        // A 25 mil radius is about 0.635 mm, so the land spans about 1.27 mm around the pad center.
        assert!((1_200_000..=1_300_000).contains(&width) && (1_200_000..=1_300_000).contains(&height), "{width} x {height}");
        assert_eq!(report.notes().filter(|(what, _)| what.contains("polygon pad outlines simplified")).count(), 1);
    }

    /// A polygon land whose narrow side is no wider than twice a negative expansion has no opening
    /// left; a wider one still has a (smaller) opening to compute.
    #[test]
    fn a_polygon_land_eroded_past_its_narrow_side_has_no_opening() {
        let square = vec![Point { x_nm: -800_000, y_nm: -1_450_000 }, Point { x_nm: 800_000, y_nm: -1_450_000 }, Point { x_nm: 0, y_nm: 1_450_000 }];
        let land = LandGeometry {
            width_nm: 1_600_000,
            height_nm: 2_900_000,
            rotation: 0,
            shape: PadShape::Polygon { points: square.into(), stroke_nm: 0 },
            corner_radius_nm: 0,
        };
        assert!(fully_eroded(&land, -1_000_000));
        assert!(!fully_eroded(&land, -500_000));
        assert!(!fully_eroded(&land, 1_000_000), "a positive expansion never erodes");
    }

    /// A multi-layer fill is a hole through the board: it is drawn as a closed outline contour.
    #[test]
    fn a_multi_layer_fill_becomes_a_board_cutout_contour() {
        let text = with_record(
            r#"{"type":"FILL","ticket":13,"id":"hole"}||{"layerId":12,"netName":"","width":1,"fillStyle":"SOLID","path":[[10,-10,"L",10,-30,30,-30,30,-10,10,-10]]}|"#,
        );
        let report = outcome(import_standalone("Cut", &text));
        assert!(report.contains("multi-layer fills imported as board cutout contours (1x)"), "{report}");
        assert!(!report.contains("left out: board"), "{report}");
    }

    #[test]
    fn unsupported_via_type_is_refused_and_named() {
        let text = with_record(
            r#"{"type":"VIA","ticket":13,"id":"via-bad"}||{"netName":"SIG","ruleName":"","centerX":60,"centerY":25,"holeDiameter":12,"viaDiameter":24,"viaType":"BLIND"}|"#,
        );
        let error = outcome(import_standalone("Bad", &text));
        assert!(error.contains("board via via-bad: unsupported via type BLIND"), "{error}");
    }

    #[test]
    fn fractional_pad_rotation_slot_layers_and_orphan_pad_nets_are_refused() {
        let rotated = MINIMAL_BOARD.replace(r#""padAngle":0"#, r#""padAngle":22.5"#);
        let error = outcome(import_standalone("Bad", &rotated));
        assert!(error.contains("not a whole number of degrees"), "{error}");

        let slot_line = with_record(
            r#"{"type":"LINE","ticket":13,"id":"slot-line"}||{"layerId":12,"netName":"","startX":0,"startY":0,"endX":10,"endY":0,"width":4}|"#,
        );
        let error = outcome(import_standalone("Bad", &slot_line));
        assert!(error.contains("slot/cutout line slot-line"), "{error}");

        let orphan = with_record(r#"{"type":"PAD_NET","ticket":13,"id":"[\"PAD_NET\",\"ghost\",\"1\",\"p\"]"}||{"padNet":"SIG"}|"#);
        let error = outcome(import_standalone("Bad", &orphan));
        assert!(error.contains("unknown component \"ghost\""), "{error}");
    }

    #[test]
    fn unsupported_pad_function_is_refused_and_named() {
        let text = MINIMAL_BOARD.replace(r#""padType":"NORMAL""#, r#""padType":"TEST""#);
        let error = outcome(import_standalone("Bad", &text));
        assert!(error.contains("board pad pad-main: pad function TEST is unsupported"), "{error}");
    }

    #[test]
    fn unknown_record_types_are_reported_not_refused() {
        let text = with_record(r#"{"type":"FUTURE_THING","ticket":13,"id":"x"}||{"a":1}|"#);
        let imported = import_standalone("Future", &text).unwrap();
        let notes: BTreeMap<&str, usize> = imported.report.notes().collect();
        assert_eq!(notes.get("unsupported EasyEDA board record type \"FUTURE_THING\" left out"), Some(&1));
        assert_eq!(imported.project.boards().next().unwrap().tracks().len(), 1);
    }

    /// A canceled import ends with an error instead of building a project.
    #[test]
    fn a_canceled_import_stops() {
        let progress = Progress::default();
        progress.cancel();
        assert!(matches!(progress.advance(), Err(CommandError::Unavailable(_))));
        // A board with nothing to count still ends canceled rather than succeeding.
        let empty = "{\"type\":\"DOCHEAD\",\"ticket\":1}||{\"docType\":\"PCB\",\"uuid\":\"pcb\"}|\n";
        assert!(import_standalone_with_progress("empty", empty, &progress).is_err_and(|error| error.to_string().contains("canceled")));
    }

    #[test]
    fn unreadable_and_oversized_text_is_rejected() {
        assert!(matches!(import_standalone("Bad", "not a row"), Err(CommandError::InvalidParams(_))));
        // A file may be as large as the reader allows; only the command's `text` is held to less.
        let large = " ".repeat(MAX_TEXT_BYTES + 1);
        assert!(!matches!(import_standalone("Large", &large), Err(CommandError::CapExceeded(_))));
        let mut session = Session::default();
        assert!(session.apply(IMPORT, &serde_json::json!({"text": large})).is_err());
        let huge = " ".repeat(pcbcraft_easyeda::MAX_EPRU_BYTES + 1);
        assert!(matches!(import_standalone("Big", &huge), Err(CommandError::CapExceeded(_))));
        assert!(matches!(import_archive("Bad", b"not a zip"), Err(CommandError::InvalidParams(_))));
    }

    #[test]
    fn archive_import_matches_the_row_database_import() {
        use std::io::Write;
        use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
        let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("project2.json", options).unwrap();
        writer.write_all(br#"{"title":"Minimal Board"}"#).unwrap();
        writer.start_file("Minimal.epru", options).unwrap();
        writer.write_all(MINIMAL_BOARD.as_bytes()).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let imported = import_archive("Minimal", &bytes).unwrap();
        let view = imported.project.boards().next().unwrap();
        assert_eq!(view.tracks().len(), 1);
        assert_eq!(view.vias().len(), 1);
        assert!(view.outline_bounds().is_some());
    }

    #[test]
    fn the_command_replaces_the_project_as_one_undoable_change() {
        let mut session = Session::default();
        session.execute("project.new", &serde_json::json!({"name":"Before"})).unwrap();
        let result = session.execute(IMPORT, &serde_json::json!({"name":"Minimal","text":MINIMAL_BOARD})).unwrap();
        assert!(result["report"].is_array(), "{result}");
        assert_eq!(session.snapshot().unwrap().name, "Minimal");
        session.execute("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(session.snapshot().unwrap().name, "Before");
    }

    #[test]
    fn undo_of_a_replacement_restores_the_replacement_flag() {
        let mut session = Session::default();
        session.execute("project.new", &serde_json::json!({"name":"Before"})).unwrap();
        session.open_snapshot(session.snapshot().unwrap());
        assert!(!session.project_was_replaced());
        session.execute("project.rename", &serde_json::json!({"name":"Edited"})).unwrap();
        assert!(!session.project_was_replaced());
        session.execute(IMPORT, &serde_json::json!({"name":"Minimal","text":MINIMAL_BOARD})).unwrap();
        assert!(session.project_was_replaced());
        session.execute("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(session.snapshot().unwrap().name, "Edited");
        assert!(!session.project_was_replaced());
        session.execute("edit.redo", &serde_json::Value::Null).unwrap();
        assert_eq!(session.snapshot().unwrap().name, "Minimal");
        assert!(session.project_was_replaced());
    }

    #[test]
    fn placement_pad_budget_refuses_cumulative_copies() {
        let mut budget = PlacementPadBudget::default();
        assert!(budget.reserve(MAX_PLACEMENT_PADS).is_ok());
        let error = budget.reserve(1).unwrap_err();
        assert!(matches!(error, CommandError::CapExceeded(_)), "{error}");
        assert!(error.to_string().contains("pad references"), "{error}");
    }

    #[test]
    fn reused_large_footprint_over_the_placement_pad_budget_is_refused() {
        const COMPONENT: &str = r#"{"type":"COMPONENT","ticket":2,"id":"comp1"}||{"layerId":1,"x":50,"y":25,"angle":0,"locked":false}|"#;
        const DESIGNATOR: &str = r#"{"type":"ATTR","ticket":3,"id":"attr-designator"}||{"parentId":"comp1","layerId":3,"key":"Designator","value":"R1","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#;
        const FOOTPRINT_ATTR: &str = r#"{"type":"ATTR","ticket":4,"id":"attr-footprint"}||{"parentId":"comp1","layerId":3,"key":"Footprint","value":"fp1234567890abcdef","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#;
        const PAD: &str = r#"{"type":"PAD","ticket":11,"id":"pad-a"}||{"layerId":1,"num":"1","centerX":0,"centerY":0,"padAngle":0,"defaultPad":{"padType":"RECT","width":40,"height":20},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"padType":"NORMAL","unusedInnerLayers":[]}|"#;
        let component_count = MAX_PLACEMENT_PADS / board::definition::MAX_PADS + 1;
        let mut text = String::from(r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#);
        text.push('\n');
        for index in 1..=component_count {
            let ticket = index * 4;
            let component = COMPONENT
                .replace(r#""ticket":2,"#, &format!(r#""ticket":{},"#, ticket + 10))
                .replace(r#""id":"comp1""#, &format!(r#""id":"comp{index}""#));
            let designator = DESIGNATOR
                .replace(r#""ticket":3,"#, &format!(r#""ticket":{},"#, ticket + 11))
                .replace(r#""parentId":"comp1""#, &format!(r#""parentId":"comp{index}""#))
                .replace(r#""id":"attr-designator""#, &format!(r#""id":"attr-designator-{index}""#))
                .replace(r#""value":"R1""#, &format!(r#""value":"R{index}""#));
            let footprint_attr = FOOTPRINT_ATTR
                .replace(r#""ticket":4,"#, &format!(r#""ticket":{},"#, ticket + 12))
                .replace(r#""parentId":"comp1""#, &format!(r#""parentId":"comp{index}""#))
                .replace(r#""id":"attr-footprint""#, &format!(r#""id":"attr-footprint-{index}""#));
            text.push_str(&component);
            text.push('\n');
            text.push_str(&designator);
            text.push('\n');
            text.push_str(&footprint_attr);
            text.push('\n');
        }
        text.push_str(r#"{"type":"DOCHEAD","ticket":1000000}||{"docType":"FOOTPRINT","uuid":"fp1234567890abcdef"}|"#);
        text.push('\n');
        for pad in 1..=board::definition::MAX_PADS {
            let row = PAD
                .replace(r#""ticket":11,"#, &format!(r#""ticket":{},"#, 1_000_000 + pad))
                .replace(r#""id":"pad-a""#, &format!(r#""id":"pad-{pad}""#))
                .replace(r#""num":"1""#, &format!(r#""num":"{pad}""#));
            text.push_str(&row);
            text.push('\n');
        }
        let error = import_standalone("Repeated footprint", &text).unwrap_err();
        assert!(matches!(error, CommandError::CapExceeded(_)), "{error}");
        assert!(error.to_string().contains("pad references"), "{error}");
    }

    #[test]
    fn clip_name_flattens_control_characters() {
        assert_eq!(clip_name("  Line one\nline\ttwo  "), "Line one line two");
        assert_eq!(clip_name("\n\r"), "Imported");
        assert_eq!(clip_name("Plain"), "Plain");
        assert!(import_standalone("Bad\nName", MINIMAL_BOARD).is_ok());
    }

    #[test]
    fn ambiguous_device_footprint_is_refused_unless_explicit() {
        let device = |footprint: &str| {
            let meta = format!(r#"{{"type":"META","ticket":21,"id":"META"}}||{{"title":"D","attributes":{{"Footprint":"{footprint}"}}}}|"#);
            format!("{}\n{meta}\n", r#"{"type":"DOCHEAD","ticket":20}||{"docType":"DEVICE","uuid":"dev1"}|"#)
        };
        let placed = PLACED_FOOTPRINT.replace(r#""key":"Footprint","value":"fp1234567890abcdef""#, r#""key":"Device","value":"dev1""#);
        let single = format!("{placed}{}", device("fp1234567890abcdef"));
        assert!(import_standalone("One", &single).is_ok());
        let both = format!("{single}{}", device("fp-other"));
        let error = outcome(import_standalone("Two", &both));
        assert!(error.contains("shared by DEVICE documents"), "{error}");
        // An explicit Footprint attribute does not depend on the device lookup.
        let explicit = format!("{PLACED_FOOTPRINT}{}{}", device("fp1234567890abcdef"), device("fp-other"));
        assert!(import_standalone("Explicit", &explicit).is_ok());
    }

    #[test]
    fn ambiguous_device_footprints_keep_device_attributes_for_text() {
        let footprint_doc = r#"{"type":"DOCHEAD","ticket":10}||{"docType":"FOOTPRINT","uuid":"fp1234567890abcdef"}|"#;
        let placed = PLACED_FOOTPRINT.replace(
            footprint_doc,
            &format!(
                "{}\n{}\n{footprint_doc}",
                r#"{"type":"ATTR","ticket":20,"id":"attr-device"}||{"parentId":"comp1","layerId":3,"key":"Device","value":"dev1","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#,
                r#"{"type":"ATTR","ticket":21,"id":"attr-value"}||{"parentId":"comp1","layerId":3,"key":"Value","value":"={Value}","valueVisible":true,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false,"x":1,"y":2}|"#,
            ),
        );
        let text = format!(
            "{placed}{}\n{}\n{}\n{}\n",
            r#"{"type":"DOCHEAD","ticket":22}||{"docType":"DEVICE","uuid":"dev1"}|"#,
            r#"{"type":"META","ticket":23,"id":"META"}||{"title":"First","attributes":{"Footprint":"fp1234567890abcdef","Value":"FIRST"}}|"#,
            r#"{"type":"DOCHEAD","ticket":24}||{"docType":"DEVICE","uuid":"dev1"}|"#,
            r#"{"type":"META","ticket":25,"id":"META"}||{"title":"Second","attributes":{"Footprint":"fp-other","Value":"SECOND"}}|"#,
        );
        let imported = import_standalone("Device Text", &text).unwrap();
        let view = imported.project.boards().next().unwrap();
        let texts: Vec<_> = view.drawings().into_iter().filter_map(|drawing| drawing.text.map(|text| text.content)).collect();
        assert!(texts.iter().any(|content| content == "SECOND"), "{texts:?}");
        assert!(!texts.iter().any(|content| content == "={Value}" || content == "FIRST"), "{texts:?}");
    }

    #[test]
    fn drawing_budget_stops_retaining_past_the_item_limit() {
        let drawing = |index: usize| Drawing {
            id: Uuid::from_u128(index as u128 + 1),
            layer: Uuid::from_u128(1),
            points: vec![Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1, y_nm: 1 }],
            closed: false,
            filled: false,
            stroke_nm: Some(100_000),
            arcs: Vec::new(),
            text: None,
            code: None,
        };
        let mut budget = DrawingBudget::default();
        for index in 0..board::drawing::MAX_ITEMS + 10 {
            budget.push(drawing(index));
        }
        assert!(budget.exceeded);
        assert_eq!(budget.items.len(), board::drawing::MAX_ITEMS);
    }

    #[test]
    fn drawing_budget_counts_text_characters_and_stops() {
        let text_drawing = |index: usize, content: &str| Drawing {
            id: Uuid::from_u128(index as u128 + 1),
            layer: Uuid::from_u128(1),
            points: vec![Point { x_nm: 0, y_nm: 0 }],
            closed: false,
            filled: false,
            stroke_nm: Some(100_000),
            arcs: Vec::new(),
            text: Some(DrawingText {
                content: content.to_owned(),
                height_nm: 1_000_000,
                width_nm: 1_000_000,
                rotation_mdeg: 0,
                horizontal: TextAlign::Middle,
                vertical: VerticalAlign::Middle,
                mirrored: false,
            }),
            code: None,
        };
        let mut budget = DrawingBudget::default();
        budget.push(text_drawing(1, &"é".repeat(4096)));
        assert!(!budget.exceeded);
        assert_eq!(budget.items.len(), 1);
        budget.push(text_drawing(2, "x"));
        assert!(budget.exceeded);
        assert_eq!(budget.items.len(), 1);
        budget.push(text_drawing(3, "y"));
        assert_eq!(budget.items.len(), 1);
    }

    #[test]
    fn unnamed_inner_copper_lettering_is_refused() {
        let text = with_record(
            r#"{"type":"STRING","ticket":13,"id":"inner-text"}||{"layerId":15,"x":0,"y":0,"text":"HI","fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"reverse":false,"expansion":0,"mirror":false,"locked":false}|"#,
        );
        let error = outcome(import_standalone("Inner", &text));
        assert!(error.contains("copper") || error.contains("inner"), "{error}");
    }

    #[test]
    fn curved_non_outline_polyline_reports_chord_conversion() {
        let text =
            with_record(r#"{"type":"POLY","ticket":13,"id":"curvy"}||{"layerId":3,"netName":"","width":10,"path":[0,0,"C",10,0,20,10,30,10]}|"#);
        let imported = import_standalone("Curvy", &text).unwrap();
        assert!(format!("{:?}", imported.report).contains("straight chords"), "{:?}", imported.report);
    }

    /// A slot's length runs along the longer side of its hole, plated or not.
    #[test]
    fn a_slot_taller_than_wide_runs_along_y() {
        let slot = |width: u32, height: u32, plated: bool| {
            let record = format!(
                r#"{{"type":"PAD","ticket":70,"id":"slot"}}||{{"layerId":12,"num":"9","centerX":70,"centerY":25,"padAngle":0,"hole":{{"holeType":"SLOT","width":{width},"height":{height}}},"defaultPad":{{"padType":"OVAL","width":{},"height":{}}},"plated":{plated}}}|"#,
                width + 20,
                height + 20
            );
            let imported = import_standalone("Slot", &with_record(&record)).unwrap();
            let definitions = imported.project.board.definitions.values();
            let angles: Vec<u32> = definitions
                .flat_map(|definition| {
                    let plated = definition.pads.iter().filter_map(|pad| pad.plated_slot.as_ref()).map(|slot| slot.dimensions().2);
                    plated.chain(definition.mechanical_slots.iter().map(|slot| slot.rotation_mdeg)).collect::<Vec<_>>()
                })
                .collect();
            angles
        };
        for plated in [false, true] {
            assert_eq!(slot(60, 20, plated), [0], "plated {plated}");
            assert_eq!(slot(20, 60, plated), [90_000], "plated {plated}");
        }
    }

    /// One bad item record is named and left out; the board around it still imports.
    #[test]
    fn a_malformed_item_record_is_left_out_and_the_board_imports() {
        for (kind, body) in [
            ("REGION", r#"{"layerId":1,"path":["R",0,0,1,1,0,0]}"#),
            ("DIMENSION", r#"{"layerId":3}"#),
            ("PAD", r#"{"layerId":1,"num":"9","centerX":5,"centerY":5,"defaultPad":{"padType":"NGON","width":5,"height":5}}"#),
        ] {
            let imported = import_standalone("Bad", &with_record(&format!(r#"{{"type":"{kind}","ticket":70,"id":"bad"}}||{body}|"#))).unwrap();
            assert_eq!(imported.project.boards().next().unwrap().tracks().len(), 1);
            assert!(imported.report.notes().any(|(note, _)| note.contains(&format!("left out: board {kind} record bad"))), "{kind}");
        }
    }

    /// The circle direction flag and numeric flags of the format reference are read.
    #[test]
    fn documented_circle_and_numeric_flags_are_read() {
        let record = r#"{"type":"POLY","ticket":70,"id":"c"}||{"layerId":3,"width":5,"locked":1,"path":["CIRCLE",50,25,5,1]}|"#;
        let report = outcome(import_standalone("Circle", &with_record(record)));
        assert!(!report.contains("record c") && !report.contains("polyline c"), "{report}");
    }

    /// A fill's hole is never filled in; pieces that lie apart are still drawn.
    #[test]
    fn a_silkscreen_fill_with_a_hole_is_left_out() {
        let filled = |second: &str| {
            let record = format!(
                r#"{{"type":"FILL","ticket":70,"id":"f"}}||{{"layerId":3,"width":0,"path":[[10,10,"L",40,10,40,40,10,40,10,10],{second}]}}|"#
            );
            let imported = import_standalone("Fill", &with_record(&record)).unwrap();
            let count = imported.project.boards().next().unwrap().drawings().iter().filter(|drawing| drawing.filled).count();
            (count, outcome(Ok(imported)).contains("fills with holes left out"))
        };
        assert_eq!(filled(r#"[20,20,"L",30,20,30,30,20,30,20,20]"#), (0, true));
        assert_eq!(filled(r#"[60,20,"L",70,20,70,30,60,30,60,20]"#), (2, false));
    }
}
