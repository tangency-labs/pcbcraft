//! Validated native source snapshots and a disposable catalog, independent of project history.
mod compare;
mod deletion;
mod export;
mod fetch_part;
use fetch_part::ReviewedPart;
pub use fetch_part::{PartFetch, PartPreview};
pub mod inventory;
pub mod lifecycle;
mod local_footprint;
mod local_symbol;
mod model_assets;
pub use model_assets::ModelAssetError;
mod read_symbol;
mod reference_images;
mod updates;
pub mod where_used;
use super::parts::{Category, ManufacturerPart, ModelRecord, PartDefinition, Reference};
use super::{parse_manifest, parse_symbol, saved_copy};
use crate::{Command, CommandError, Param, ParamKind, Session, board::definition::FootprintDefinition, schematic::SymbolDefinition};
pub use compare::compare as compare_parts;
pub use deletion::ItemRemoval;
pub use export::Export;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};
pub(crate) use updates::adopt::Preview as AdoptionPreview;
pub use updates::adopt::{AdoptionJob, AdoptionPreparation, PreparedAdoption, WORK_BUDGET};
pub(crate) use updates::adoption::COMMAND as FOOTPRINT_REVISION_COMMAND;
pub use updates::adoption::{
    APPLY_FOOTPRINT_REVISION, APPLY_FOOTPRINT_REVISIONS, FootprintRevisionJob, MAX_FOOTPRINT_REVISIONS, PreparedFootprintRevision,
    is_footprint_revision,
};
pub(crate) use updates::adoption::{
    BATCH_COMMAND as FOOTPRINT_REVISIONS_COMMAND, UpdatesRefusal as FootprintRevisionUpdatesRefusal,
    updates_schema as footprint_revision_updates_schema, validate_updates as validate_footprint_revision_updates,
};

/// Maximum files in a source, including its manifest.
pub const MAX_FILES: usize = 8192;
/// Maximum UTF-8 bytes in one native file.
pub const MAX_FILE_BYTES: usize = 1 << 20;
/// Maximum UTF-8 bytes in one source snapshot.
pub const MAX_SOURCE_BYTES: usize = 32 << 20;
/// Maximum UTF-8 bytes of native documents the catalog retains across all its sources,
/// measured as [`MAX_SOURCE_BYTES`] is: 32 full sources, the most the former 32-source limit allowed.
pub const MAX_CATALOG_BYTES: usize = 32 * MAX_SOURCE_BYTES;
/// Native relative paths and UTF-8 file contents; filesystem adapters never enter the engine.
pub type Documents = BTreeMap<String, String>;
/// Install a bounded native snapshot without editing any pinned project definitions.
pub const LOAD: &str = "library.load_source";
/// Remove an external source from browsing; bundled sources and pinned definitions remain intact.
pub const REMOVE: &str = "library.remove_source";
/// Inspect loaded sources, provenance and per-file validation/conflict diagnostics.
pub const LIST: &str = "library.list_sources";
/// Search the latest unambiguous revision of each native record kind across sources.
pub const SEARCH: &str = "library.search";
/// Inspect later loaded revisions without changing project pins or history.
pub const AVAILABLE_REVISIONS: &str = "library.available_revisions";
/// Review selected instances' updates that keep every connection, without editing the project.
pub const PREVIEW_ADOPTION: &str = "library.preview_adoption";
/// Advance selected instances' immutable pins in one revision-checked edit.
pub const SAVE_PROJECT_ITEM: &str = "library.save_project_item";
pub const APPLY_ADOPTION: &str = "library.apply_adoption";

const ADOPTION_INSTANCES: Param =
    Param { name: "instances", summary: "Unique part instance IDs from available revisions", required: true, kind: ParamKind::PartIds };

/// List the current project's actual uses of one exact native item revision.
pub const WHERE_USED: &str = "library.where_used";
/// Read-only pad geometry and endpoint preview for one placed part instance.
pub const PREVIEW_FOOTPRINT_REVISION: &str = "library.preview_footprint_revision";
/// Validate a forked footprint variant for one part instance without editing the project.
pub const PREVIEW_LOCAL_FOOTPRINT: &str = "library.preview_local_footprint";
/// Apply a validated project-local footprint variant to one part instance in one undo step.
pub const APPLY_LOCAL_FOOTPRINT: &str = "library.apply_local_footprint";
/// Validate a forked symbol variant for selected part instances without editing the project.
pub const PREVIEW_LOCAL_SYMBOL: &str = "library.preview_local_symbol";
/// Apply a validated Project-only symbol variant to selected part instances in one undo step.
pub const APPLY_LOCAL_SYMBOL: &str = "library.apply_local_symbol";
const LOCAL_SYMBOL_INSTANCES: Param =
    Param { name: "instances", summary: "Unique part instance IDs that share the forked symbol", required: true, kind: ParamKind::PartIds };
/// Resolve a part's exact dependencies and validate its typed values and complete package maps.
pub const RESOLVE_PART: &str = "library.resolve_part";
/// Read the terminal map of a specific package on an exact published generic part.
pub const PART_PIN_MAP: &str = "library.part_pin_map";
/// Review package terminal-to-pad maps and inspect all pads and terminals in natural order.
pub const REVIEW_PACKAGE_MAP: &str = "library.review_package_map";
/// Read one symbol definition's pins, drawings and default fields from a loaded library record
/// or a placed symbol's pinned definition, without editing the project.
pub const READ_SYMBOL: &str = "library.read_symbol";
/// Normalize typed quantity input into the canonical base-unit representation.
pub const PARSE_QUANTITY: &str = "library.parse_quantity";
/// Compare two loaded candidates of one category or of different ones: values, packages and typed requirement findings.
pub const COMPARE_PARTS: &str = "library.compare_parts";
/// Prepare validated native revision documents; only a host can confirm a durable publication.
pub const PREPARE_PART_PUBLICATION: &str = "library.prepare_part_publication";
/// Prepare drawing documents through the same durable host boundary.
pub const PREPARE_PUBLICATION: &str = "library.prepare_publication";
/// Validate a new category or a later category revision into immutable documents with a field
/// review and the destination parts that pin the base revision; only a host writes them.
pub const PREPARE_CATEGORY_PUBLICATION: &str = "library.prepare_category_publication";
/// Validate inline STEP bytes and metadata into a model record and its asset; only a host writes them.
pub const PREPARE_MODEL_IMPORT: &str = "library.prepare_model_import";
/// Validate an explicit draft pin remap and inspect current placed nets without changing a project.
pub const PREVIEW_PIN_REMAP: &str = "library.preview_pin_remap";
/// Parse and validate a CSV/TSV pin table without creating pins or changing any document.
pub const PREVIEW_PIN_TABLE: &str = "library.preview_pin_table";
/// Lay out a validated CSV/TSV pin table as symbol units and return the draft without writing it.
pub const GENERATE_SYMBOL_FROM_PIN_TABLE: &str = "library.generate_symbol_from_pin_table";
/// Compare a footprint's surface pads against IPC-7351 lands computed from package dimensions.
pub const CHECK_LAND_PATTERN_DEVIATION: &str = "library.check_land_pattern_deviation";
/// Generate a new footprint draft from IPC-7351 lands computed from package dimensions.
pub const GENERATE_LAND_PATTERN_FOOTPRINT: &str = "library.generate_land_pattern_footprint";
/// Read a BSDL file as a pin table and map named packages to exact footprints without writing anything.
pub const PREVIEW_BSDL: &str = "library.preview_bsdl";
/// List the built-in package presets a land pattern footprint can start from.
pub const LAND_PATTERN_PRESETS: &str = "library.land_pattern_presets";

/// Accept missing legacy attribution only when every definition field otherwise matches.
/// Complete source definitions still compare their full content, including provenance.
pub(crate) fn matches_pinned(pinned: &SymbolDefinition, selected: &SymbolDefinition) -> bool {
    same_saved_symbol(pinned, selected, pinned.provenance.is_some())
}

/// Compare the exact saved-copy content of two symbols without serializing JSON.
pub(super) fn same_saved_symbol(a: &SymbolDefinition, b: &SymbolDefinition, compare_provenance: bool) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    if !same_symbol_header(a, b, compare_provenance) || a.pins.len() != b.pins.len() || a.units.len() != b.units.len() {
        return false;
    }
    a.pins.iter().zip(&b.pins).all(|(x, y)| same_saved_terminal(x, y))
        && a.units.iter().zip(&b.units).all(|(x, y)| {
            x.unit == y.unit
                && x.drawing == y.drawing
                && x.pins.len() == y.pins.len()
                && x.pins.iter().zip(&y.pins).all(|(p, q)| same_saved_unit_pin(p, q))
        })
}

fn same_symbol_header(a: &SymbolDefinition, b: &SymbolDefinition, compare_provenance: bool) -> bool {
    let SymbolDefinition {
        provenance: _,
        library: _,
        id: _,
        name: _,
        revision: _,
        format_version: _,
        behavior: _,
        defaults: _,
        category: _,
        source: _,
        simulation: _,
        reference_prefix: _,
        value: _,
        pins: _,
        units: _,
        swap_groups: _,
    } = a;
    (!compare_provenance || a.provenance == b.provenance)
        && a.library == b.library
        && a.format() == b.format()
        && a.id == b.id
        && a.revision == b.revision
        && a.name == b.name
        && a.reference_prefix == b.reference_prefix
        && a.value == b.value
        && a.behavior == b.behavior
        && a.defaults == b.defaults
        && a.category == b.category
        && a.swap_groups == b.swap_groups
        && a.simulation == b.simulation
        && a.source == b.source
}

fn same_saved_terminal(a: &crate::schematic::PinDefinition, b: &crate::schematic::PinDefinition) -> bool {
    a.number == b.number && a.name == b.name && a.electrical_type == b.electrical_type && a.alternates == b.alternates
}

fn same_saved_unit_pin(a: &crate::schematic::PinDefinition, b: &crate::schematic::PinDefinition) -> bool {
    a.number == b.number && a.offset == b.offset && a.appearance == b.appearance
}

/// Work-unit budget shared across cooperative library discovery and adoption steps.
/// Concrete `Send + Sync` type so all cooperative futures remain `Send` without generic bounds.
#[derive(Clone, Default)]
pub(crate) struct WorkMeter {
    remaining: Arc<std::sync::atomic::AtomicUsize>,
    unlimited: bool,
    #[cfg(test)]
    candidate_inventory: Arc<std::sync::atomic::AtomicBool>,
}

impl WorkMeter {
    /// Synchronous callers do not suspend or need budget refills.
    pub(crate) fn unlimited() -> Self {
        Self { unlimited: true, ..Self::default() }
    }

    /// Refill the shared budget before polling a cooperative operation.
    pub(crate) fn set_budget(&self, budget: usize) {
        self.remaining.store(budget.max(1), std::sync::atomic::Ordering::Relaxed);
    }

    /// Unless unlimited, suspend for one poll on exhaustion, then subtract the charge
    /// from the caller's refilled budget, saturating at zero for oversized operations.
    pub(crate) async fn charge(&self, units: usize) {
        if self.unlimited {
            return;
        }
        let units = units.max(1);
        let rem = self.remaining.load(std::sync::atomic::Ordering::Relaxed);
        if rem >= units {
            self.remaining.store(rem - units, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        self.remaining.store(0, std::sync::atomic::Ordering::Relaxed);
        let mut yielded = false;
        std::future::poll_fn(|_| if std::mem::replace(&mut yielded, true) { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }).await;
        let refilled = self.remaining.load(std::sync::atomic::Ordering::Relaxed);
        self.remaining.store(refilled.saturating_sub(units), std::sync::atomic::Ordering::Relaxed);
    }
}

/// Cooperative saved-symbol comparison that charges work per chunk of terminals, drawing shapes and pins.
pub(super) async fn same_saved_symbol_cooperative(a: &SymbolDefinition, b: &SymbolDefinition, compare_provenance: bool, meter: &WorkMeter) -> bool {
    if std::ptr::eq(a, b) {
        meter.charge(1).await;
        return true;
    }
    meter.charge(1).await;
    if !same_symbol_header(a, b, compare_provenance) || a.pins.len() != b.pins.len() || a.units.len() != b.units.len() {
        return false;
    }
    let mut pending = 0usize;
    for (x, y) in a.pins.iter().zip(&b.pins) {
        if !same_saved_terminal(x, y) {
            return false;
        }
        pending += 1;
        if pending >= 32 {
            meter.charge(pending).await;
            pending = 0;
        }
    }
    for (x, y) in a.units.iter().zip(&b.units) {
        if x.unit != y.unit || x.drawing.len() != y.drawing.len() || x.pins.len() != y.pins.len() {
            return false;
        }
        for (s1, s2) in x.drawing.iter().zip(&y.drawing) {
            if s1 != s2 {
                return false;
            }
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        for (p1, p2) in x.pins.iter().zip(&y.pins) {
            if !same_saved_unit_pin(p1, p2) {
                return false;
            }
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
    }
    if pending > 0 {
        meter.charge(pending).await;
    }
    true
}

/// Cooperative slice equality in bounded 32-item batches.
async fn same_slice_cooperative<T: PartialEq>(a: &[T], b: &[T], meter: &WorkMeter) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut pending = 0usize;
    for (x, y) in a.iter().zip(b) {
        if x != y {
            return false;
        }
        pending += 1;
        if pending >= 32 {
            meter.charge(pending).await;
            pending = 0;
        }
    }
    if pending > 0 {
        meter.charge(pending).await;
    }
    true
}

/// Cooperative footprint comparison across all fields, pads, holes, graphics, artwork and silkscreen.
pub(super) async fn same_footprint_cooperative(a: &FootprintDefinition, b: &FootprintDefinition, meter: &WorkMeter) -> bool {
    if std::ptr::eq(a, b) {
        meter.charge(1).await;
        return true;
    }
    meter.charge(1).await;
    let FootprintDefinition {
        format: _,
        library: _,
        id: _,
        revision: _,
        name: _,
        license: _,
        source: _,
        pads: _,
        non_plated_holes: _,
        mechanical_slots: _,
        user_layers: _,
        layer_artwork: _,
        fields: _,
        process: _,
        net_ties: _,
        jumper_groups: _,
        rule_areas: _,
        assets: _,
        imported_body_models: _,
        reference_images: _,
        outline_cutouts: _,
        outline_segments: _,
        graphics: _,
        artwork: _,
        silkscreen: _,
        reference: _,
        reference_offset: _,
        assembly_label: _,
        orientation: _,
        courtyard_required: _,
    } = a;
    if a.format != b.format
        || a.library != b.library
        || a.id != b.id
        || a.revision != b.revision
        || a.name != b.name
        || a.license != b.license
        || a.source != b.source
        || a.process != b.process
        || a.reference != b.reference
        || a.reference_offset != b.reference_offset
        || a.assembly_label != b.assembly_label
        || a.courtyard_required != b.courtyard_required
        || a.orientation != b.orientation
    {
        return false;
    }
    same_slice_cooperative(&a.pads, &b.pads, meter).await
        && same_slice_cooperative(&a.non_plated_holes, &b.non_plated_holes, meter).await
        && same_slice_cooperative(&a.mechanical_slots, &b.mechanical_slots, meter).await
        && same_slice_cooperative(&a.user_layers, &b.user_layers, meter).await
        && same_slice_cooperative(&a.layer_artwork, &b.layer_artwork, meter).await
        && same_slice_cooperative(&a.fields, &b.fields, meter).await
        && same_slice_cooperative(&a.net_ties, &b.net_ties, meter).await
        && same_slice_cooperative(&a.jumper_groups, &b.jumper_groups, meter).await
        && same_slice_cooperative(&a.rule_areas, &b.rule_areas, meter).await
        && same_slice_cooperative(&a.assets, &b.assets, meter).await
        && same_slice_cooperative(&a.imported_body_models, &b.imported_body_models, meter).await
        && same_slice_cooperative(&a.reference_images, &b.reference_images, meter).await
        && same_slice_cooperative(&a.outline_cutouts, &b.outline_cutouts, meter).await
        && same_slice_cooperative(&a.outline_segments, &b.outline_segments, meter).await
        && same_slice_cooperative(&a.graphics, &b.graphics, meter).await
        && same_slice_cooperative(&a.artwork, &b.artwork, meter).await
        && same_slice_cooperative(&a.silkscreen, &b.silkscreen, meter).await
}

/// Inventory compares the complete record. Adoption allows a new revision and reviews the name,
/// symbol and package models separately; the format follows those bindings. Neither mode permits
/// a change to capacitor polarity, even if the terminal IDs and package mappings stay the same.
pub(super) async fn same_part_cooperative(a: &PartDefinition, b: &PartDefinition, adoption: bool, meter: &WorkMeter) -> bool {
    if std::ptr::eq(a, b) {
        meter.charge(1).await;
        return true;
    }
    meter.charge(1).await;
    let PartDefinition {
        format: _,
        library: _,
        id: _,
        revision: _,
        name: _,
        license: _,
        source: _,
        symbol: _,
        category: _,
        fixed_parameters: _,
        packages: _,
        terminal_ratings: _,
        capacitor_polarity: _,
        description: _,
        keywords: _,
        links: _,
    } = a;
    if a.library != b.library
        || a.id != b.id
        || (!adoption && (a.format != b.format || a.revision != b.revision || a.name != b.name || a.symbol != b.symbol))
        || a.license != b.license
        || a.source != b.source
        || a.category != b.category
        || a.description != b.description
        || a.keywords != b.keywords
        || a.links != b.links
        || a.fixed_parameters != b.fixed_parameters
        || a.capacitor_polarity != b.capacitor_polarity
        || a.terminal_ratings.len() != b.terminal_ratings.len()
        || a.packages.len() != b.packages.len()
    {
        return false;
    }
    let mut pending = 0usize;
    for (x, y) in a.terminal_ratings.iter().zip(&b.terminal_ratings) {
        if x != y {
            return false;
        }
        pending += 1;
        if pending >= 32 {
            meter.charge(pending).await;
            pending = 0;
        }
    }
    for ((ka, pa), (kb, pb)) in a.packages.iter().zip(&b.packages) {
        if ka != kb
            || pa.name != pb.name
            || (!adoption && pa.model != pb.model)
            || pa.footprint != pb.footprint
            || pa.mapping.len() != pb.mapping.len()
            || pa.unconnected_pads.len() != pb.unconnected_pads.len()
        {
            return false;
        }
        for ((ta, pads_a), (tb, pads_b)) in pa.mapping.iter().zip(&pb.mapping) {
            if ta != tb || pads_a != pads_b {
                return false;
            }
            pending += 1 + pads_a.len();
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        for (ua, ub) in pa.unconnected_pads.iter().zip(&pb.unconnected_pads) {
            if ua != ub {
                return false;
            }
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
    }
    if pending > 0 {
        meter.charge(pending).await;
    }
    true
}

/// Cooperative exact-content comparison across all native item kinds without allocating JSON trees.
async fn same_definition_cooperative(a: &Definition, b: &Definition, legacy_symbol_provenance: bool, meter: &WorkMeter) -> bool {
    match (a, b) {
        (Definition::Symbol(x), Definition::Symbol(y)) => {
            let compare_provenance = !legacy_symbol_provenance || x.provenance.is_some();
            same_saved_symbol_cooperative(x, y, compare_provenance, meter).await
        }
        (Definition::Footprint(x), Definition::Footprint(y)) => same_footprint_cooperative(x, y, meter).await,
        (Definition::Part(x), Definition::Part(y)) => same_part_cooperative(x, y, false, meter).await,
        (Definition::Category(x), Definition::Category(y)) => {
            meter.charge(1 + x.fields.len()).await;
            Arc::ptr_eq(x, y) || x == y
        }
        (Definition::ManufacturerPart(x), Definition::ManufacturerPart(y)) => {
            meter.charge(1 + x.specifications.len()).await;
            Arc::ptr_eq(x, y) || x == y
        }
        (Definition::Model(x), Definition::Model(y)) => {
            meter.charge(1).await;
            Arc::ptr_eq(x, y) || x == y
        }
        _ => {
            meter.charge(1).await;
            false
        }
    }
}

fn definition_canonical(definition: &Definition) -> Value {
    match definition {
        Definition::Symbol(value) => serde_json::to_value(saved_copy(value)),
        Definition::Footprint(value) => serde_json::to_value(value.as_ref()),
        Definition::Part(value) => serde_json::to_value(value.as_ref()),
        Definition::Category(value) => serde_json::to_value(value.as_ref()),
        Definition::ManufacturerPart(value) => serde_json::to_value(value.as_ref()),
        Definition::Model(value) => serde_json::to_value(value.as_ref()),
    }
    .unwrap_or(Value::Null)
}

/// Hash all definition data and portable attribution, regardless of its delivery adapter.
pub fn symbol_digest(symbol: &SymbolDefinition) -> Result<String, String> {
    serde_json::to_value(saved_copy(symbol)).map(|value| format!("{:x}", Sha256::digest(value.to_string().as_bytes()))).map_err(|e| e.to_string())
}

const SOURCE: Param = Param {
    name: "source",
    summary: "Personal source ID, independent of the library ID or folder path",
    required: true,
    kind: ParamKind::LibrarySource,
};
pub(crate) const COMMANDS: [Command; 32] = [
    Command {
        id: PREVIEW_PIN_REMAP,
        title: "Preview symbol pin remap",
        summary: "Prepare a simultaneous draft remap and report current placed nets and native part maps. No save, project edit or history step.",
        params: &[
            Param { name: "item", summary: "Captured native authoring envelope", required: true, kind: ParamKind::AuthoringItem },
            Param { name: "pins", summary: "Explicit unit/object to new terminal correspondences", required: true, kind: ParamKind::PinRemaps },
            Param {
                name: "base_revision",
                summary: "Canonical decimal published revision string; omit for an unassociated draft",
                required: false,
                kind: ParamKind::RemapBaseRevision,
            },
        ],
    },
    Command {
        id: PREPARE_PUBLICATION,
        title: "Prepare library publication",
        summary: "Validate a captured authoring draft and return immutable native documents. No files are written and no save is confirmed.",
        params: &[
            Param { name: "item", summary: "Captured native authoring envelope", required: true, kind: ParamKind::AuthoringItem },
            Param {
                name: "documents",
                summary: "Transported destination documents including library.json; no filesystem paths",
                required: true,
                kind: ParamKind::LibraryDocuments,
            },
            Param {
                name: "base_revision",
                summary: "Published revision on which this edit is based",
                required: false,
                kind: ParamKind::DefinitionRevision,
            },
            Param {
                name: "allow_older",
                summary: "Confirm that publishing an older edit may omit intervening changes",
                required: false,
                kind: ParamKind::Flag,
            },
            Param {
                name: "copy",
                summary: "Prepare a derivative under a new identity, preserving the original published item",
                required: false,
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: LOAD,
        title: "Load library source",
        summary: "Load native UTF-8 documents into the session catalog. No project change or undo step.",
        params: &[
            SOURCE,
            Param {
                name: "documents",
                summary: "library.json and flat symbols, footprints, categories and parts JSON documents",
                required: true,
                kind: ParamKind::LibraryDocuments,
            },
        ],
    },
    Command {
        id: REMOVE,
        title: "Remove library source",
        summary: "Remove an external source from the catalog, preserving bundled sources and pinned project copies.",
        params: &[SOURCE],
    },
    Command {
        id: LIST,
        title: "List library sources",
        summary: "Inspect source identities, counts and validation/conflict diagnostics.",
        params: &[],
    },
    Command {
        id: SEARCH,
        title: "Search libraries",
        summary: "Search native records, excluding conflicts; latest revisions by default, older revisions on request.",
        params: &[
            Param {
                name: "query",
                summary: "Search name, item/library ID, symbol prefix or manufacturer/MPN",
                required: false,
                kind: ParamKind::LibraryQuery,
            },
            Param {
                name: "kind",
                summary: "symbol, footprint, category, part, manufacturer_part or model; omit for all",
                required: false,
                kind: ParamKind::LibraryKind,
            },
            Param {
                name: "include_older",
                summary: "Include individually addressable older revisions; default is latest only",
                required: false,
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: RESOLVE_PART,
        title: "Resolve native part",
        summary: "Inspect one exact part and validate all dependencies without editing a project or fetching sources.",
        params: &[
            Param { name: "library", summary: "Exact library identity", required: true, kind: ParamKind::LibrarySource },
            Param { name: "definition", summary: "Exact native part identity", required: true, kind: ParamKind::LibrarySource },
            Param { name: "definition_revision", summary: "Pinned part revision", required: true, kind: ParamKind::DefinitionRevision },
        ],
    },
    Command {
        id: PART_PIN_MAP,
        title: "Read Part Pin Map",
        summary: "Read a published package's pin map. Return names, electrical types and pad IDs in native symbol order, plus unconnected pads.",
        params: &[
            Param { name: "library", summary: "Exact library identity", required: true, kind: ParamKind::LibrarySource },
            Param { name: "definition", summary: "Exact native part identity", required: true, kind: ParamKind::LibrarySource },
            Param { name: "definition_revision", summary: "Pinned part revision", required: true, kind: ParamKind::DefinitionRevision },
            Param { name: "package", summary: "Package ID in this part definition", required: true, kind: ParamKind::LibrarySource },
        ],
    },
    Command {
        id: REVIEW_PACKAGE_MAP,
        title: "Review part package map",
        summary: "Review a part's package terminal-to-pad maps. Inspects every pad and terminal of a loaded part or draft in natural order with one bounded findings list per package. A draft holds at most 64 packages with terminal and pad IDs of at most 64 bytes, and the selected packages share one inventory budget; name `package` to review a large package alone. Read-only; no project edit or undo step.",
        params: &[
            Param {
                name: "library",
                summary: "Exact library identity when reviewing a loaded catalog part",
                required: false,
                kind: ParamKind::LibrarySource,
            },
            Param {
                name: "definition",
                summary: "Exact native part identity when reviewing a loaded catalog part",
                required: false,
                kind: ParamKind::LibrarySource,
            },
            Param {
                name: "definition_revision",
                summary: "Pinned part revision when reviewing a loaded catalog part",
                required: false,
                kind: ParamKind::DefinitionRevision,
            },
            Param {
                name: "record",
                summary: "Captured native generic part draft to review against loaded symbol and footprint definitions",
                required: false,
                kind: ParamKind::PartDraft,
            },
            Param {
                name: "package",
                summary: "Optional package variant ID; omit to review every package on the part within one inventory budget",
                required: false,
                kind: ParamKind::LibrarySource,
            },
        ],
    },
    Command {
        id: READ_SYMBOL,
        title: "Read symbol definition",
        summary: "Return one symbol's pins, drawings and default fields in nanometres, by library record or placed symbol. No project edit.",
        params: &[
            Param { name: "library", summary: "Exact library identity; use with definition", required: false, kind: ParamKind::LibrarySource },
            Param { name: "definition", summary: "Exact native symbol identity", required: false, kind: ParamKind::LibrarySource },
            Param { name: "definition_revision", summary: "Exact symbol revision", required: false, kind: ParamKind::DefinitionRevision },
            Param {
                name: "symbol",
                summary: "Placed symbol ID; reads the definition pinned in the project instead",
                required: false,
                kind: ParamKind::SymbolId,
            },
        ],
    },
    Command {
        id: AVAILABLE_REVISIONS,
        title: "List available library revisions",
        summary: "Compare existing project instances with loaded native revisions. No adoption or network access; availability is not compatibility.",
        params: &[],
    },
    Command {
        id: PREVIEW_ADOPTION,
        title: "Preview library adoption",
        summary: "Review drawing, name and default-value changes for selected instances; changed connections are refused. No project edit.",
        params: &[
            ADOPTION_INSTANCES,
            crate::EXPECTED_REVISION,
            Param {
                name: "note_offset",
                summary: "Continue publisher notes at next_note_offset with the same preview token and selection, before applying",
                required: false,
                kind: ParamKind::PageOffset,
            },
            Param { name: "preview", summary: "Pending review token for note_offset only", required: false, kind: ParamKind::LibraryDigest },
        ],
    },
    Command {
        id: SAVE_PROJECT_ITEM,
        title: "Save project library item",
        summary: "Save a new item or revision to the imported project library without changing placed instances.",
        params: &[
            crate::EXPECTED_REVISION,
            Param {
                name: "draft",
                summary: "Project UUID (owner), optional exact base key, kind and native body",
                required: true,
                kind: ParamKind::ProjectLibraryDraft,
            },
        ],
    },
    Command {
        id: APPLY_ADOPTION,
        title: "Apply library adoption",
        summary: "Adopt the reviewed updates in one project transaction.",
        params: &[
            ADOPTION_INSTANCES,
            crate::EXPECTED_REVISION,
            Param { name: "preview", summary: "Confirmation from library.preview_adoption", required: true, kind: ParamKind::LibraryDigest },
        ],
    },
    Command {
        id: PREVIEW_FOOTPRINT_REVISION,
        title: "Preview footprint revision",
        summary: "Compare a placed footprint with its latest library revision without editing the board or resolving pad maps.",
        params: &[
            Param { name: "board", summary: "Explicit physical board ID", required: true, kind: ParamKind::BoardId },
            Param { name: "part_instance", summary: "Part instance ID from library.available_revisions", required: true, kind: ParamKind::Text },
            Param { name: "pad", summary: "Limit the preview to this exact pad number", required: false, kind: ParamKind::Text },
        ],
    },
    Command {
        id: PARSE_QUANTITY,
        title: "Normalize typed quantity",
        summary: "Convert unit-aware input to an exact canonical base-unit value, without editing a project.",
        params: &[
            Param {
                name: "quantity",
                summary: "Declared physical quantity from the category field",
                required: true,
                kind: ParamKind::LibraryQuantity,
            },
            Param {
                name: "value",
                summary: "Decimal input with an optional compatible unit or SI prefix",
                required: true,
                kind: ParamKind::LibraryQuery,
            },
        ],
    },
    Command {
        id: COMPARE_PARTS,
        title: "Compare native candidates",
        summary: "Show two loaded parts or manufacturer parts side by side, of one category or of different ones: canonical values, packages and typed requirement findings. Each category's own fields show on its side. Missing values stay unknown. No project edit.",
        params: &[
            Param {
                name: "candidates",
                summary: "Exactly two part or manufacturer_part item keys",
                required: true,
                kind: ParamKind::CompareCandidates,
            },
            Param {
                name: "requirements",
                summary: "Typed requirements keyed by category field ID",
                required: false,
                kind: ParamKind::CompareRequirements,
            },
            Param {
                name: "present",
                summary: "Category field IDs that must have a value; a missing value stays unknown",
                required: false,
                kind: ParamKind::CompareFields,
            },
        ],
    },
    Command {
        id: PREPARE_PART_PUBLICATION,
        title: "Prepare part publication",
        summary: "Resolve a native part or orderable draft to immutable publication bytes, without paths or a project edit.",
        params: &[
            Param { name: "record", summary: "Captured native part or manufacturer record", required: true, kind: ParamKind::PartDraft },
            Param {
                name: "documents",
                summary: "Destination native documents including library.json",
                required: true,
                kind: ParamKind::LibraryDocuments,
            },
            Param {
                name: "base_revision",
                summary: "Published revision on which this draft is based",
                required: false,
                kind: ParamKind::DefinitionRevision,
            },
            Param { name: "allow_older", summary: "Confirm publication without merging a newer revision", required: false, kind: ParamKind::Flag },
            Param { name: "copy", summary: "Publish a derivative under a fresh item identity", required: false, kind: ParamKind::Flag },
        ],
    },
    Command {
        id: PREPARE_CATEGORY_PUBLICATION,
        title: "Prepare category publication",
        summary: "Validate a new category or the next revision of one into an immutable native document, listing field changes and the destination parts that pin the base revision. No files are written and no part is rewritten.",
        params: &[
            Param {
                name: "category",
                summary: "Complete pcbcraft-category/1 record; its library is user or the destination and its revision is replaced",
                required: true,
                kind: ParamKind::CategoryDraft,
            },
            Param {
                name: "documents",
                summary: "Destination native documents including library.json and the base revision's dependent parts",
                required: true,
                kind: ParamKind::LibraryDocuments,
            },
            Param {
                name: "base_revision",
                summary: "Latest published revision this edit is based on; omit to create a new category",
                required: false,
                kind: ParamKind::DefinitionRevision,
            },
        ],
    },
    Command {
        id: PREPARE_MODEL_IMPORT,
        title: "Prepare 3D model import",
        summary: "Read inline STEP bytes and return a validated model record and its asset identity for a native library, with an inspection of what the reader saw: solid count, file length units and the bounding box in the model frame. Headless only; the bytes are not echoed, and no files are written or paths accepted.",
        params: &[
            Param {
                name: "documents",
                summary: "Destination native documents including library.json",
                required: true,
                kind: ParamKind::LibraryDocuments,
            },
            Param { name: "metadata", summary: "Model record metadata", required: true, kind: ParamKind::ModelMetadata },
            Param {
                name: "step_base64",
                summary: "The STEP file as standard padded base64, at most 8 MiB decoded; use app.library_import_model for larger files",
                required: true,
                kind: ParamKind::StepBase64,
            },
            Param {
                name: "base_revision",
                summary: "Published revision of this model ID on which this import is based",
                required: false,
                kind: ParamKind::DefinitionRevision,
            },
            Param { name: "allow_older", summary: "Confirm importing without basing on the latest revision", required: false, kind: ParamKind::Flag },
        ],
    },
    Command {
        id: PREVIEW_PIN_TABLE,
        title: "Preview symbol pin table",
        summary: "Preview a CSV or TSV pin table. Report per-row findings, unit layout estimates and an optional re-import diff against an existing symbol. Creates no pins and changes no document.",
        params: &[
            Param {
                name: "text",
                summary: "CSV or TSV pin table text, at most 262,144 UTF-8 bytes (256 KiB)",
                required: true,
                kind: ParamKind::PinTableText,
            },
            Param {
                name: "delimiter",
                summary: "Field delimiter: auto, comma, tab or semicolon",
                required: false,
                kind: ParamKind::PinTableDelimiter,
            },
            Param {
                name: "has_header",
                summary: "Whether the first non-empty row contains column headers (default true)",
                required: false,
                kind: ParamKind::Flag,
            },
            Param {
                name: "mapping",
                summary: "Optional complete column mapping replacing header auto-detection: zero-based indices for number (single index or list of 1-8 indices with optional number_separator), name, electrical_type, unit and side; omitted or out-of-range fields stay unmapped, and the reply echoes mapping and guessed_columns",
                required: false,
                kind: ParamKind::PinTableMapping,
            },
            Param {
                name: "item",
                summary: "Optional captured native symbol authoring envelope to diff the validated pin table against",
                required: false,
                kind: ParamKind::AuthoringItem,
            },
        ],
    },
    Command {
        id: GENERATE_SYMBOL_FROM_PIN_TABLE,
        title: "Generate symbol from pin table",
        summary: "Generate an unsaved symbol item from a pin table. Takes the same input and runs the same validation as library.preview_pin_table, then the Symbol Editor's Generate symbol action. Returns the authoring item in item and the unit layout in draft, with each body and its pins on their stated sides. A table with findings returns them with null item and draft; a side with more pins than a unit can place is refused with the unit and side named. Creates no document and writes no file.",
        params: &[
            Param {
                name: "text",
                summary: "CSV or TSV pin table text, at most 262,144 UTF-8 bytes (256 KiB)",
                required: true,
                kind: ParamKind::PinTableText,
            },
            Param {
                name: "delimiter",
                summary: "Field delimiter: auto, comma, tab or semicolon",
                required: false,
                kind: ParamKind::PinTableDelimiter,
            },
            Param {
                name: "has_header",
                summary: "Whether the first non-empty row contains column headers (default true)",
                required: false,
                kind: ParamKind::Flag,
            },
            Param {
                name: "mapping",
                summary: "Optional complete column mapping replacing header auto-detection: zero-based indices for number (single index or list of 1-8 indices with optional number_separator), name, electrical_type, unit and side; omitted or out-of-range fields stay unmapped, and the reply echoes mapping and guessed_columns",
                required: false,
                kind: ParamKind::PinTableMapping,
            },
        ],
    },
    Command {
        id: CHECK_LAND_PATTERN_DEVIATION,
        title: "Check land pattern deviation",
        summary: "Check footprint pads against IPC-7351 lands. Compares each surface pad against lands computed from package dimensions. Read-only; changes no document or project.",
        params: &[
            Param {
                name: "item",
                summary: "Captured footprint authoring envelope; provide either `item` or `library`, `definition` and `definition_revision`",
                required: false,
                kind: ParamKind::AuthoringItem,
            },
            Param {
                name: "library",
                summary: "Exact library identity of a loaded footprint; requires `definition` and `definition_revision`",
                required: false,
                kind: ParamKind::LibrarySource,
            },
            Param {
                name: "definition",
                summary: "Exact footprint identity in `library`; requires `library` and `definition_revision`",
                required: false,
                kind: ParamKind::LibrarySource,
            },
            Param {
                name: "definition_revision",
                summary: "Exact footprint revision in `library`; requires `library` and `definition`",
                required: false,
                kind: ParamKind::DefinitionRevision,
            },
            Param {
                name: "input",
                summary: "IPC-7351 package family, density level, dimension limits (nm) and fabrication/placement tolerances (nm)",
                required: true,
                kind: ParamKind::LandPatternInput,
            },
            Param {
                name: "tolerance_nm",
                summary: "Optional non-negative maximum allowed deviation (nm) to evaluate `within_tolerance`",
                required: false,
                kind: ParamKind::LandPatternTolerance,
            },
        ],
    },
    Command {
        id: GENERATE_LAND_PATTERN_FOOTPRINT,
        title: "Generate footprint from land pattern",
        summary: "Create a footprint draft from IPC-7351 lands. Builds pads, fabrication outline, courtyard and silkscreen from package dimensions or a built-in package preset. Returns an unsaved authoring item; changes no library, document or project.",
        params: &[
            Param {
                name: "input",
                summary: "IPC-7351 package family, density level, dimension limits (nm) and fabrication/placement tolerances (nm); gull-wing needs body_width. Provide either `input` or `preset`",
                required: false,
                kind: ParamKind::LandPatternInput,
            },
            Param {
                name: "preset",
                summary: "Built-in package preset id from library.land_pattern_presets with density level and fabrication/placement tolerances (nm); provide either `input` or `preset`",
                required: false,
                kind: ParamKind::LandPatternPreset,
            },
            Param {
                name: "footprint",
                summary: "New footprint id and display name, gull-wing body_length limits (nm) unless a preset sets them, optional reference_prefix (at most 4 UTF-8 bytes) and default_value (at most 256 UTF-8 bytes)",
                required: true,
                kind: ParamKind::LandPatternFootprint,
            },
        ],
    },
    Command {
        id: LAND_PATTERN_PRESETS,
        title: "List land pattern package presets",
        summary: "List built-in chip, SOIC, TSSOP and SOT-23-6 package presets for land pattern footprints. Returns each preset's id, revision, name, license, dimension limits (nm) and data sheet source. Read-only; needs no project.",
        params: &[],
    },
    Command {
        id: WHERE_USED,
        title: "Find library item uses",
        summary: "List instances of one exact native item revision in the open project without editing it.",
        params: &[
            Param { name: "library", summary: "Exact library identity", required: true, kind: ParamKind::LibrarySource },
            Param { name: "kind", summary: "Native item kind", required: true, kind: ParamKind::LibraryKind },
            Param { name: "definition", summary: "Exact item identity", required: true, kind: ParamKind::LibrarySource },
            Param { name: "definition_revision", summary: "Exact item revision", required: true, kind: ParamKind::DefinitionRevision },
        ],
    },
    Command {
        id: super::check::CHECK,
        title: "Check library items",
        summary: "Report typed pad-number, package-map, annular-ring, paste coverage and area-ratio, courtyard, silkscreen and pin-1 findings for transported documents and optional drafts. No files, project edit or history step.",
        params: &[
            Param {
                name: "documents",
                summary: "Native relative paths to document text. Nonempty maps require library.json; use an empty map for drafts alone. UTF-8 limits: 128 bytes per filename, 1 MiB per file, 32 MiB total.",
                required: true,
                kind: ParamKind::CheckDocuments,
            },
            Param { name: "item", summary: "Captured footprint authoring envelope", required: false, kind: ParamKind::AuthoringItem },
            Param { name: "record", summary: "Captured native generic part draft", required: false, kind: ParamKind::PartDraft },
            Param { name: "stage", summary: "Run only rules for edit (default), publish or place", required: false, kind: ParamKind::CheckStage },
            Param {
                name: "severity",
                summary: "Severity per rule ID for this run; required rules go no lower than warning",
                required: false,
                kind: ParamKind::CheckSeverities,
            },
            Param {
                name: "paste",
                summary: "Paste coverage band (ppm), stencil thickness (nm), minimum area ratio (per_mille) and optional explicit exposed pads",
                required: false,
                kind: ParamKind::CheckPaste,
            },
        ],
    },
    Command {
        id: PREVIEW_LOCAL_FOOTPRINT,
        title: "Preview Project-only footprint variant",
        summary: "Preview a Project-only footprint variant for one part. Validates a forked footprint draft without editing the project or any external library.",
        params: &[
            Param { name: "part_instance", summary: "Target part instance ID", required: true, kind: ParamKind::Text },
            Param { name: "item", summary: "Captured native footprint authoring envelope", required: true, kind: ParamKind::AuthoringItem },
            Param {
                name: "expected_revision",
                summary: "Optional project revision check before previewing",
                required: false,
                kind: ParamKind::Revision,
            },
        ],
    },
    Command {
        id: APPLY_LOCAL_FOOTPRINT,
        title: "Apply Project-only footprint variant",
        summary: "Apply a Project-only footprint variant to one part. Pins a local footprint (and derived local part when applicable) in one undoable edit.",
        params: &[
            Param { name: "part_instance", summary: "Target part instance ID", required: true, kind: ParamKind::Text },
            Param { name: "item", summary: "Captured native footprint authoring envelope", required: true, kind: ParamKind::AuthoringItem },
            crate::EXPECTED_REVISION,
        ],
    },
    Command {
        id: PREVIEW_LOCAL_SYMBOL,
        title: "Preview Project-only symbol variant",
        summary: "Preview a Project-only symbol variant. Validates a forked symbol draft for part instances sharing its symbol without editing the project or any external library.",
        params: &[
            LOCAL_SYMBOL_INSTANCES,
            Param { name: "item", summary: "Captured native symbol authoring envelope", required: true, kind: ParamKind::AuthoringItem },
            Param {
                name: "expected_revision",
                summary: "Optional project revision check before previewing",
                required: false,
                kind: ParamKind::Revision,
            },
        ],
    },
    Command {
        id: APPLY_LOCAL_SYMBOL,
        title: "Apply Project-only symbol variant",
        summary: "Apply a Project-only symbol variant. Pins a local symbol (and derived local parts when applicable) to part instances sharing its symbol in one undoable edit.",
        params: &[
            LOCAL_SYMBOL_INSTANCES,
            Param { name: "item", summary: "Captured native symbol authoring envelope", required: true, kind: ParamKind::AuthoringItem },
            crate::EXPECTED_REVISION,
        ],
    },
    Command {
        id: PREVIEW_BSDL,
        title: "Preview BSDL pin table",
        summary: "Read a BSDL (IEEE 1149.1) file as a typed pin table. Produces one pin per port bit, typed from its port mode, previewed like library.preview_pin_table and returned as pin_table text that library.generate_symbol_from_pin_table accepts. Each PIN_MAP_STRING package named in footprints is mapped to that exact loaded footprint revision in one step; every other package is listed in not_mapped and no package is guessed. Creates no document and writes no file.",
        params: &[
            Param { name: "text", summary: "BSDL file text, at most 1,048,576 UTF-8 bytes (1 MiB)", required: true, kind: ParamKind::BsdlText },
            Param {
                name: "footprints",
                summary: "Optional map from PIN_MAP_STRING package name (case-insensitive) to an exact loaded footprint {library, id, revision}; at most 64 packages",
                required: false,
                kind: ParamKind::BsdlFootprints,
            },
        ],
    },
];

/// Attribution pinned with an external or project-local symbol. Personal source IDs and machine paths stay out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub library_name: String,
    pub license: String,
    /// Origin symbol identity and revision recorded when this symbol is a project-local variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Reference>,
}
impl Provenance {
    /// Reject non-object containers, explicit null origins and unknown fields before adopting provenance.
    pub(super) fn from_json(value: Value) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("symbol provenance must be a JSON object".into());
        };
        if let Some(origin) = object.get("origin")
            && !origin.is_object()
        {
            return Err("symbol provenance origin must be a JSON object".into());
        }
        let provenance: Self = serde_json::from_value(value).map_err(|error| error.to_string())?;
        provenance.validate()?;
        Ok(provenance)
    }

    /// Match the manifest's single-line bounds before adopting a saved attribution record.
    pub(super) fn validate(&self) -> Result<(), String> {
        super::check_text("library name", &self.library_name, 64)?;
        super::check_text("license", &self.license, 128)?;
        if let Some(origin) = &self.origin {
            origin.validate()?;
        }
        Ok(())
    }
}

/// Item kind is part of identity: a symbol and a footprint may share an item ID.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Symbol,
    Footprint,
    Category,
    Part,
    ManufacturerPart,
    Model,
}

/// An exact native item revision, independent of source registration and file location.
#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub library: String,
    pub kind: Kind,
    pub id: String,
    pub revision: u32,
}

impl Key {
    /// Name this revision in a status, for example `Symbol parts-demo/resistor r1`.
    fn describe(&self) -> String {
        format!("{:?} {}/{} r{}", self.kind, self.library, self.id, self.revision)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Definition {
    Symbol(Arc<SymbolDefinition>),
    Footprint(Arc<FootprintDefinition>),
    Category(Arc<Category>),
    Part(Arc<PartDefinition>),
    ManufacturerPart(Arc<ManufacturerPart>),
    Model(Arc<ModelRecord>),
}

/// A validated catalog item with portable provenance and its source-relative diagnostic path.
#[derive(Clone, Debug)]
pub struct Item {
    pub key: Key,
    pub name: String,
    pub license: String,
    pub file: String,
    definition: Definition,
    canonical: OnceLock<Value>,
    digest: OnceLock<sha2::digest::Output<Sha256>>,
    digest_hex: OnceLock<String>,
    release: Option<(super::revision_change::Change, sha2::digest::Output<Sha256>)>,
    /// A project's own copy of a pinned revision. It never carries a publisher note, so it
    /// states nothing about one and is compared with source items by content alone.
    project_copy: bool,
}
impl Item {
    /// Cache the canonical fingerprint as the item is parsed so catalog refreshes can compare
    /// revisions without reserializing geometry.
    fn new(key: Key, name: String, license: String, file: String, definition: Definition, canonical: Value) -> Self {
        let digest = Sha256::digest(canonical.to_string().as_bytes());
        Self {
            key,
            name,
            license,
            file,
            definition,
            canonical: OnceLock::from(canonical),
            digest: OnceLock::from(digest),
            digest_hex: OnceLock::new(),
            release: None,
            project_copy: false,
        }
    }
    /// Construct a project-inventory item whose canonical JSON and digest are computed on demand.
    fn lazy(key: Key, name: String, license: String, definition: Definition) -> Self {
        Self {
            key,
            name,
            license,
            file: String::new(),
            definition,
            canonical: OnceLock::new(),
            digest: OnceLock::new(),
            digest_hex: OnceLock::new(),
            release: None,
            project_copy: true,
        }
    }
    /// Canonical JSON representation, computed once on demand for inspection and source conflict checks.
    pub(super) fn canonical(&self) -> &Value {
        self.canonical.get_or_init(|| definition_canonical(&self.definition))
    }
    /// Immutable SHA-256 content digest bytes, computed once per loaded item and reused across queries.
    pub(super) fn digest_bytes(&self) -> &sha2::digest::Output<Sha256> {
        self.digest.get_or_init(|| Sha256::digest(self.canonical().to_string().as_bytes()))
    }
    /// Immutable SHA-256 content digest hex string, computed once per loaded item and reused across queries.
    pub(super) fn digest(&self) -> &str {
        self.digest_hex.get_or_init(|| format!("{:x}", self.digest_bytes()))
    }
    /// Estimated work units to obtain [`Self::digest`]; cached digests cost one unit.
    pub(super) fn digest_work_units(&self) -> usize {
        if self.digest.get().is_some() {
            return 1;
        }
        match &self.definition {
            Definition::Symbol(s) => 1 + s.pins.len() + s.units.iter().map(|u| u.drawing.len() + u.pins.len()).sum::<usize>(),
            Definition::Footprint(f) => 1 + f.pads.len() + f.non_plated_holes.len() + f.graphics.len() + f.artwork.len() + f.silkscreen.len(),
            Definition::Part(p) => 1 + p.packages.values().map(|pkg| 1 + pkg.mapping.len() + pkg.unconnected_pads.len()).sum::<usize>(),
            Definition::Category(c) => 1 + c.fields.len(),
            Definition::ManufacturerPart(m) => 1 + m.specifications.len(),
            Definition::Model(_) => 1,
        }
    }
    /// Author-supplied metadata, not checker evidence.
    pub fn change(&self) -> Option<&super::revision_change::Change> {
        self.release.as_ref().map(|(change, _)| change)
    }
    /// Compare immutable source records without changing the native digest used for placement.
    fn source_digest(&self) -> &sha2::digest::Output<Sha256> {
        self.release.as_ref().map_or_else(|| self.digest_bytes(), |(_, digest)| digest)
    }
    /// Hex form of [`Self::source_digest`] for persisted Git revision history.
    fn source_digest_hex(&self) -> String {
        self.release.as_ref().map_or_else(|| self.digest().to_owned(), |(_, digest)| format!("{digest:x}"))
    }
    /// Inspect explicit identities and provenance without embedding large geometry in search results.
    pub fn inspect(&self) -> Value {
        let mut value = json!({"key":self.key,"name":self.name,"license":self.license,"file":self.file,
            "digest":self.digest(),
            "format":self.canonical()["format"]});
        if let Some(change) = self.change() {
            value["change"] = json!(change);
        }
        if let Definition::Symbol(symbol) = &self.definition {
            value["units"] = json!(symbol.units.iter().map(|unit| unit.unit_id()).collect::<Vec<_>>());
            if let Some(origin) = symbol.provenance.as_ref().and_then(|provenance| provenance.origin.as_ref()) {
                value["origin"] = json!(origin);
            }
        }
        if let Some(record) = self.manufacturer_part() {
            value["manufacturer_part"] = json!(record.as_ref());
        }
        value
    }
    /// Return symbol geometry for preview or validated placement; footprints return None.
    pub fn symbol(&self) -> Option<Arc<SymbolDefinition>> {
        match &self.definition {
            Definition::Symbol(symbol) => Some(symbol.clone()),
            _ => None,
        }
    }
    /// Return validated footprint geometry for inspection; assignment remains a separate workflow.
    pub fn footprint(&self) -> Option<Arc<FootprintDefinition>> {
        match &self.definition {
            Definition::Footprint(footprint) => Some(footprint.clone()),
            _ => None,
        }
    }
    /// Whether this is a symbol with the content a project pins, judged as [`inventory::Inventory::status`]
    /// does: missing legacy attribution in `pinned` is accepted when everything else is equal.
    pub fn matches_symbol(&self, pinned: &SymbolDefinition) -> bool {
        self.symbol().is_some_and(|source| matches_pinned(pinned, &source))
    }
    /// Whether this is a footprint whose saved form equals the one a project pins.
    pub fn matches_footprint(&self, pinned: &FootprintDefinition) -> bool {
        self.footprint().is_some_and(|source| *source == *pinned || serde_json::to_value(pinned).is_ok_and(|value| &value == self.canonical()))
    }
    /// Inspect a parsed generic part without assuming that its dependencies are available.
    pub fn part(&self) -> Option<Arc<PartDefinition>> {
        match &self.definition {
            Definition::Part(part) => Some(part.clone()),
            _ => None,
        }
    }
    /// Exact manufacturer metadata remains a library record, independent of supplier integrations.
    pub fn manufacturer_part(&self) -> Option<Arc<ManufacturerPart>> {
        match &self.definition {
            Definition::ManufacturerPart(record) => Some(record.clone()),
            _ => None,
        }
    }
    /// A 3D model record; its geometry bytes are neither loaded nor verified by the catalog.
    pub fn model(&self) -> Option<Arc<ModelRecord>> {
        match &self.definition {
            Definition::Model(record) => Some(record.clone()),
            _ => None,
        }
    }
    /// Inspect a parsed typed category without changing source or project state.
    pub fn category(&self) -> Option<Arc<Category>> {
        match &self.definition {
            Definition::Category(category) => Some(category.clone()),
            _ => None,
        }
    }
    /// Search stable identity, display name, symbol prefix and a part's authored description and
    /// keywords, without interpreting names as IDs. Link labels and URLs are not searchable.
    fn matches(&self, query: &str) -> bool {
        self.name.to_lowercase().contains(query)
            || self.key.id.contains(query)
            || self.key.library.contains(query)
            || self.part().is_some_and(|part| part.search_text().contains(query))
            || self
                .manufacturer_part()
                .is_some_and(|part| part.manufacturer.to_lowercase().contains(query) || part.mpn.to_lowercase().contains(query))
            || self.symbol().is_some_and(|symbol| symbol.reference_prefix().eq_ignore_ascii_case(query))
    }
}

/// Immutable parsed source. Invalid files are diagnosed individually; an invalid manifest fails the load.
#[derive(Clone, Debug)]
pub struct NativeSource {
    library: String,
    name: String,
    license: String,
    items: Vec<Item>,
    assertions: Vec<(String, Arc<lifecycle::Assertion>)>,
    problems: Vec<String>,
    /// Identities declared by item files that failed validation, with their file diagnostic,
    /// so exact resolution can say why a revision is unavailable instead of only that it is.
    rejected: Vec<(Key, String)>,
    /// The original text, kept so the whole library can be exported unchanged.
    documents: Documents,
    reference_images: BTreeMap<String, Arc<[u8]>>,
    /// Where Embed reads this library's model bytes; none for sources loaded from documents.
    model_reader: Option<model_assets::ModelReader>,
    git: Option<GitOrigin>,
    git_history: GitHistory,
}

/// Immutable addresses retained even after a record leaves this registration's tree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GitHistory {
    items: Vec<(Key, String)>,
    assertions: Vec<(Reference, String)>,
}

impl GitHistory {
    /// Name the first record that `other` remembers with a different fingerprint, if any.
    fn conflict(&self, other: &Self) -> Option<String> {
        fn differs<'a, K: Ord>(left: &'a [(K, String)], right: &[(K, String)]) -> Option<&'a K> {
            left.iter().find(|(key, digest)| right.binary_search_by(|(k, _)| k.cmp(key)).is_ok_and(|i| right[i].1 != *digest)).map(|(key, _)| key)
        }
        if let Some(key) = differs(&self.items, &other.items) {
            return Some(key.describe());
        }
        differs(&self.assertions, &other.assertions).map(|a| format!("lifecycle assertion {}/{} r{}", a.library, a.id, a.revision))
    }
}

/// Why an offline restore could not stage a cached Git library.
enum Refusal {
    /// The catalog refused the snapshot itself, for example for its size or its history.
    Install(String),
    /// Staging it breaks a part, symbol category or manufacturer record that resolves live.
    Breaks(String),
}

impl Refusal {
    fn message(self) -> String {
        match self {
            Self::Install(message) | Self::Breaks(message) => message,
        }
    }
}

/// Rounds of one joint try in an offline restore: the libraries together, then once more without
/// the ones that failed beside them.
const GIT_RESTORE_ROUNDS: usize = 2;

/// I7 Bounded. With D libraries deferred at the start of an offline restore, the restore runs at
/// most D passes. One pass stages at most `GIT_RESTORE_CHECKS * D` libraries and makes at most
/// `GIT_RESTORE_CHECKS * D` `validate_git` calls: each library is staged and validated at most
/// [`GIT_RESTORE_ROUNDS`] times in the batch of step 1, once alone in step 2, and at most
/// [`GIT_RESTORE_ROUNDS`] times each for the step 2 picks and the two step 3 priority orders.
const GIT_RESTORE_CHECKS: usize = 4 * GIT_RESTORE_ROUNDS + 1;

/// The work of one offline restore pass, counted against [`GIT_RESTORE_CHECKS`].
#[derive(Clone, Copy, Debug, Default)]
struct RestoreWork {
    /// Libraries staged on a candidate catalog, each with its check of live consumers.
    stagings: usize,
    /// `validate_git` calls.
    validations: usize,
}

impl RestoreWork {
    /// Validate `source` on the candidate catalog it is staged in, and count the validation.
    fn validate(&mut self, candidate: &Catalog, source: &NativeSource) -> Result<(), CommandError> {
        self.validations += 1;
        candidate.validate_git(source)
    }
}

/// The suffix that names the registration holding the other side of a conflict, when known.
fn in_source(holder: Option<&String>) -> String {
    holder.map(|id| format!(" in library source {id}")).unwrap_or_default()
}

/// Portable repository coordinates. Transport state stays in the personal registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitOrigin {
    /// Credential-free repository address.
    pub origin: String,
    /// Exact peeled commit.
    pub commit: String,
    /// Library root within that commit.
    pub folder: String,
    /// SHA-256 over the ordered native document map.
    pub snapshot_sha256: String,
}

impl GitOrigin {
    /// Retain only bounded coordinates that can also be saved as a project pin.
    fn valid(&self) -> bool {
        let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
        Self::valid_location(&self.origin, &self.folder)
            && matches!(self.commit.len(), 40 | 64)
            && hex(&self.commit)
            && self.snapshot_sha256.len() == 64
            && hex(&self.snapshot_sha256)
    }

    /// Validate portable coordinates both when connecting and when reading project pins.
    pub fn valid_location(origin: &str, folder: &str) -> bool {
        let safe = |path: &str| {
            path.split('/').all(|p| !p.is_empty() && p != "." && p != ".." && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
        };
        let https = origin
            .strip_prefix("https://")
            .and_then(|url| url.split_once('/'))
            .is_some_and(|(host, path)| !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)) && safe(path));
        let local = origin.starts_with('/') && !origin.starts_with("//")
            || (origin.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && matches!(origin.as_bytes().get(1..3), Some(b":\\" | b":/")));
        origin.len() <= 1024
            && !origin.contains(['@', '?', '#'])
            && !origin.chars().any(char::is_control)
            && (https || local)
            && folder.len() <= 512
            && (folder.is_empty() || safe(folder))
    }
}

impl NativeSource {
    /// Name the first record on which `other` disputes this snapshot: the same record with
    /// different content, a different field meaning, a different lifecycle assertion or a
    /// conflicting revision history of the same library. This snapshot is indexed once, so one
    /// closure can compare it with many others. Field identities are shared across libraries.
    fn git_dispute(&self) -> impl Fn(&Self) -> Option<String> + '_ {
        let keys: BTreeMap<_, _> = self.items.iter().map(|item| (&item.key, item.source_digest())).collect();
        let assertions: BTreeMap<_, _> = self.assertions.iter().map(|(_, a)| (&a.address, a)).collect();
        let mut fields = BTreeMap::new();
        for category in self.items.iter().filter_map(Item::category) {
            for (id, field) in &category.fields {
                fields.insert(id.clone(), field.value_type.clone());
            }
        }
        move |other| {
            if self.library == other.library
                && let Some(record) = self.git_history.conflict(&other.git_history)
            {
                return Some(format!("revision history of {record}"));
            }
            if let Some((_, a)) = other.assertions.iter().find(|(_, a)| assertions.get(&a.address).is_some_and(|previous| *previous != a)) {
                return Some(format!("lifecycle assertion {}/{} r{}", a.address.library, a.address.id, a.address.revision));
            }
            other.items.iter().find_map(|item| {
                if keys.get(&item.key).is_some_and(|digest| *digest != item.source_digest()) {
                    return Some(item.key.describe());
                }
                let category = item.category()?;
                let (id, _) = category.fields.iter().find(|(id, field)| fields.get(*id).is_some_and(|ty| !ty.same_meaning(&field.value_type)))?;
                Some(format!("category field {id}"))
            })
        }
    }

    /// Whether `other` disputes this snapshot at all (see [`Self::git_dispute`]).
    #[cfg(test)]
    fn git_rivals(&self) -> impl Fn(&Self) -> bool + '_ {
        let dispute = self.git_dispute();
        move |other| dispute(other).is_some()
    }

    /// Attach verified acquisition coordinates without changing definition equality.
    pub fn set_git_origin(&mut self, git: GitOrigin) {
        self.git = Some(git);
    }

    /// Attach the same verified, sorted history to live and offline catalog candidates.
    pub fn extend_git_history(&mut self, previous: GitHistory) -> Result<&GitHistory, String> {
        let items = self.git_item_history(previous.items)?;
        let assertions = self.git_assertion_history(previous.assertions)?;
        self.git_history = GitHistory { items, assertions };
        Ok(&self.git_history)
    }

    /// Merge previously recorded item digests with this snapshot's release-aware source digests,
    /// refusing foreign libraries, malformed or duplicate history entries, content/note conflicts
    /// at an existing address, and histories exceeding [`MAX_FILES`].
    fn git_item_history(&self, previous: Vec<(Key, String)>) -> Result<Vec<(Key, String)>, String> {
        if previous.len() > MAX_FILES {
            return Err("Git revision history limit reached".into());
        }
        let mut history = BTreeMap::new();
        for (key, digest) in previous {
            if key.library != self.library
                || digest.len() != 64
                || !digest.bytes().all(|b| b.is_ascii_hexdigit())
                || history.insert(key, digest).is_some()
            {
                return Err("Invalid Git revision history".into());
            }
        }
        for item in &self.items {
            let digest = item.source_digest_hex();
            if history.entry(item.key.clone()).or_insert_with(|| digest.clone()) != &digest {
                return Err("Conflicting Git revision; publish a new revision".into());
            }
            if history.len() > MAX_FILES {
                return Err("Git revision history limit reached".into());
            }
        }
        Ok(history.into_iter().collect())
    }

    /// Lifecycle addresses have their own namespace, independent of definition keys.
    fn git_assertion_history(&self, previous: Vec<(Reference, String)>) -> Result<Vec<(Reference, String)>, String> {
        if previous.len() > MAX_FILES {
            return Err("Git assertion history limit reached".into());
        }
        let mut history = BTreeMap::new();
        for (address, digest) in previous {
            address.validate()?;
            if address.library != self.library
                || digest.len() != 64
                || !digest.bytes().all(|b| b.is_ascii_hexdigit())
                || history.insert(address, digest).is_some()
            {
                return Err("Invalid Git assertion history".into());
            }
        }
        for (_, assertion) in &self.assertions {
            let digest = assertion.digest()?;
            if history.entry(assertion.address.clone()).or_insert_with(|| digest.clone()) != &digest {
                return Err("Conflicting Git lifecycle assertion; publish a new revision".into());
            }
            if history.len() > MAX_FILES {
                return Err("Git assertion history limit reached".into());
            }
        }
        Ok(history.into_iter().collect())
    }

    /// Stable manifest identity, including for sources with no valid item documents.
    pub fn library(&self) -> &str {
        &self.library
    }
    /// Manifest display name, as `library.list_sources` reports it once installed.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Validated native items, retaining exact revisions and source-relative diagnostic paths.
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    /// Charge retained Git addresses and hashes even when the current documents are tiny.
    pub fn bytes(&self) -> usize {
        let history = &self.git_history;
        self.documents.values().map(String::len).sum::<usize>()
            + std::mem::size_of_val(history.items.as_slice())
            + std::mem::size_of_val(history.assertions.as_slice())
            + history.items.iter().map(|(k, hash)| k.library.len() + k.id.len() + hash.len()).sum::<usize>()
            + history.assertions.iter().map(|(a, hash)| a.library.len() + a.id.len() + hash.len()).sum::<usize>()
    }
    /// Per-file schema and adapter diagnostics; catalog conflicts are added during inspection.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }
    /// Add bounded read/encoding diagnostics from an adapter without changing any parsed item.
    pub fn add_adapter_problems(&mut self, problems: impl IntoIterator<Item = String>) {
        let available = MAX_FILES.saturating_sub(self.problems.len());
        self.problems.extend(problems.into_iter().take(available));
    }
    /// Validate all bounds before parsing. Unknown paths are refused rather than silently omitted.
    /// Duplicate identities remain available to the catalog for conflict detection and quarantine.
    pub fn load(documents: &Documents) -> Result<Self, String> {
        check_documents(documents)?;
        let manifest =
            parse_manifest(documents.get("library.json").ok_or("library.json: missing manifest")?).map_err(|e| format!("library.json: {e}"))?;
        if manifest.id.starts_with("project-") {
            return Err("library.json: project- library IDs are reserved for pinned project records".into());
        }
        let mut source = Self {
            library: manifest.id,
            name: manifest.name,
            license: manifest.license,
            items: Vec::new(),
            assertions: Vec::new(),
            problems: Vec::new(),
            rejected: Vec::new(),
            documents: documents.clone(),
            reference_images: BTreeMap::new(),
            model_reader: None,
            git: None,
            git_history: GitHistory::default(),
        };
        for (path, text) in documents.iter().filter(|(path, _)| path.as_str() != "library.json") {
            if path.starts_with("lifecycle-assertions/") {
                match lifecycle::Assertion::read(text) {
                    Ok(assertion) if assertion.address.library == source.library => source.assertions.push((path.clone(), Arc::new(assertion))),
                    Ok(_) => source.problems.push(format!("{path}: lifecycle assertion library does not match library.json")),
                    Err(error) => source.problems.push(format!("{path}: {error}")),
                }
                continue;
            }
            match source.parse_item(path, text) {
                Ok(item) => source.items.push(item),
                Err(error) => {
                    let problem = format!("{path}: {error}");
                    if let Some(key) = source.declared_key(path, text) {
                        source.rejected.push((key, problem.clone()));
                    }
                    source.problems.push(problem);
                }
            }
        }
        Ok(source)
    }

    /// Read the unambiguous identity a refused item file declares, without validating anything else.
    /// Returns `None` when the directory is not an item kind, the JSON lacks a string `id` and
    /// 32-bit `revision`, or any identity field is duplicated. The manifest library is used, as for
    /// accepted items; a file naming another library or non-string `library` is never keyed under it.
    fn declared_key(&self, path: &str, text: &str) -> Option<Key> {
        let kind = match path.split_once('/')?.0 {
            "symbols" => Kind::Symbol,
            "footprints" => Kind::Footprint,
            "categories" => Kind::Category,
            "parts" => Kind::Part,
            "manufacturer-parts" => Kind::ManufacturerPart,
            "models" => Kind::Model,
            _ => return None,
        };
        let identity = super::revision_change::rejected_identity(path, text)?;
        if identity.library.as_deref().is_some_and(|library| library != self.library) {
            return None;
        }
        Some(Key { library: self.library.clone(), kind, id: identity.id, revision: identity.revision })
    }

    /// The file diagnostic of a refused item file that declared exactly `key`, if any.
    pub fn rejection(&self, key: &Key) -> Option<&str> {
        self.rejected.iter().find(|(rejected, _)| rejected == key).map(|(_, problem)| problem.as_str())
    }

    /// Read a browser-uploadable bundle using the same bounded document loader as desktop folders.
    pub fn from_bundle(bytes: &[u8]) -> Result<Self, String> {
        Self::load(&Self::bundle_documents(bytes)?)
    }

    /// Validate the transport and path/size limits while retaining original native text for installation.
    pub fn bundle_documents(bytes: &[u8]) -> Result<Documents, String> {
        // JSON string escaping can expand source text; bound the transport separately too.
        if bytes.len() > MAX_SOURCE_BYTES * 2 {
            return Err(format!("Library bundle exceeds {} MiB", MAX_SOURCE_BYTES * 2 / (1 << 20)));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Bundle {
            format: String,
            #[serde(deserialize_with = "bounded_documents")]
            documents: Documents,
        }
        let bundle: Bundle = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if bundle.format != "pcbcraft-library-bundle/1" {
            return Err("Unsupported library bundle format".into());
        }
        check_documents(&bundle.documents)?;
        Self::load(&bundle.documents)?;
        Ok(bundle.documents)
    }

    /// Parse an individual native item and bind its identity to the manifest, never its filename.
    fn parse_item(&self, file: &str, text: &str) -> Result<Item, String> {
        let decoded = super::revision_change::decode_source_record(file, text)?;
        let text = decoded.as_ref().map_or(text, |(_, native)| native.as_str());
        let (definition, key, name, license, canonical) = if file.starts_with("symbols/") {
            let mut symbol = parse_symbol(text)?;
            symbol.library = self.library.clone();
            symbol.provenance = Some(Provenance { library_name: self.name.clone(), license: self.license.clone(), origin: None });
            let canonical = serde_json::to_value(saved_copy(&symbol)).map_err(|e| e.to_string())?;
            let key = Key { library: self.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() };
            let name = symbol.name.clone();
            (Definition::Symbol(Arc::new(symbol)), key, name, self.license.clone(), canonical)
        } else if file.starts_with("footprints/") {
            let footprint = crate::board::definition::read_saved(text.as_bytes())?;
            if footprint.library != self.library {
                return Err("Footprint library does not match library.json".into());
            }
            let key = Key { library: self.library.clone(), kind: Kind::Footprint, id: footprint.id.clone(), revision: footprint.revision };
            let canonical = serde_json::to_value(footprint.as_ref()).map_err(|e| e.to_string())?;
            (Definition::Footprint(footprint.clone()), key, footprint.name.clone(), footprint.license.clone(), canonical)
        } else if file.starts_with("parts/") {
            let part = Arc::new(PartDefinition::read(text)?);
            if part.library != self.library {
                return Err("Part library does not match library.json".into());
            }
            let key = Key { library: part.library.clone(), kind: Kind::Part, id: part.id.clone(), revision: part.revision };
            let canonical = serde_json::to_value(part.as_ref()).map_err(|e| e.to_string())?;
            (Definition::Part(part.clone()), key, part.name.clone(), part.license.clone(), canonical)
        } else if file.starts_with("manufacturer-parts/") {
            let record = Arc::new(ManufacturerPart::read(text)?);
            if record.library != self.library {
                return Err("Manufacturer-part library does not match library.json".into());
            }
            let key = Key { library: record.library.clone(), kind: Kind::ManufacturerPart, id: record.id.clone(), revision: record.revision };
            let canonical = serde_json::to_value(record.as_ref()).map_err(|error| error.to_string())?;
            (Definition::ManufacturerPart(record.clone()), key, record.name.clone(), record.license.clone(), canonical)
        } else if file.starts_with("models/") {
            let record = Arc::new(ModelRecord::read(text)?);
            if record.library != self.library {
                return Err("Model library does not match library.json".into());
            }
            let key = Key { library: record.library.clone(), kind: Kind::Model, id: record.id.clone(), revision: record.revision };
            let canonical = serde_json::to_value(record.as_ref()).map_err(|error| error.to_string())?;
            (Definition::Model(record.clone()), key, record.name.clone(), record.license.clone(), canonical)
        } else {
            let category = Arc::new(Category::read(text)?);
            if category.library != self.library {
                return Err("Category library does not match library.json".into());
            }
            let key = Key { library: category.library.clone(), kind: Kind::Category, id: category.id.clone(), revision: category.revision };
            let canonical = serde_json::to_value(category.as_ref()).map_err(|e| e.to_string())?;
            (Definition::Category(category.clone()), key, category.name.clone(), category.license.clone(), canonical)
        };
        let mut item = Item::new(key, name, license, file.into(), definition, canonical);
        if let Some((change, _)) = decoded {
            let mut hash = Sha256::new();
            hash.update(b"library-release\0");
            hash.update(item.digest_bytes());
            hash.update(serde_json::to_vec(&change).map_err(|e| e.to_string())?);
            item.release = Some((change, hash.finalize()));
        }
        Ok(item)
    }
}

/// Bound the map during deserialization rather than allocating an entire oversized index first.
/// Duplicate paths are rejected instead of silently choosing the last supplied file.
fn bounded_documents<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Documents, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = Documents;
        /// Describe the source map expected by the bundle decoder.
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("bounded native library documents")
        }
        /// Reject count/path collisions before reading another value; bound text before retaining it.
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Documents, M::Error> {
            let mut documents = Documents::new();
            let mut total = 0;
            while let Some(path) = map.next_key::<String>()? {
                if documents.len() >= MAX_FILES || !is_document_path(&path) || documents.contains_key(&path) {
                    return Err(serde::de::Error::custom("Too many, duplicate or unsupported library paths"));
                }
                let text = map.next_value::<String>()?;
                total += text.len();
                if text.len() > MAX_FILE_BYTES || total > MAX_SOURCE_BYTES {
                    return Err(serde::de::Error::custom("Library content exceeds its per-file or aggregate bounds"));
                }
                documents.insert(path, text);
            }
            Ok(documents)
        }
    }
    deserializer.deserialize_map(Visitor)
}

/// Validate transported document bounds before cloning JSON values for native parsing.
pub(crate) fn valid_documents_value(value: &Value) -> bool {
    value.as_object().is_some_and(|files| {
        if files.len() > MAX_FILES {
            return false;
        }
        let mut remaining = MAX_SOURCE_BYTES;
        files.iter().all(|(path, text)| {
            let Some(text) = text.as_str() else { return false };
            if !is_document_path(path) || text.len() > MAX_FILE_BYTES || text.len() > remaining {
                return false;
            }
            remaining -= text.len();
            true
        })
    })
}

/// Only flat JSON item directories are supported; no traversal, nested trees or arbitrary files.
pub fn is_document_path(path: &str) -> bool {
    if path == "library.json" {
        return true;
    }
    let Some((directory, name)) = path.split_once('/') else { return false };
    matches!(directory, "symbols" | "footprints" | "categories" | "parts" | "manufacturer-parts" | "models" | lifecycle::DIRECTORY)
        && name.ends_with(".json")
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

/// Bound the complete source before allocating parsed definitions, on GUI and MCP paths alike.
pub fn check_documents(documents: &Documents) -> Result<(), String> {
    if documents.len() > MAX_FILES {
        return Err(format!("A library source has at most {MAX_FILES} files"));
    }
    let mut total = 0;
    for (path, text) in documents {
        if !is_document_path(path) {
            return Err(format!("Unsupported library path {path:?}"));
        }
        if text.len() > MAX_FILE_BYTES {
            return Err(format!("{path}: exceeds 1 MiB"));
        }
        total += text.len();
        if total > MAX_SOURCE_BYTES {
            return Err("Library source exceeds 32 MiB".into());
        }
    }
    Ok(())
}

#[cfg(test)]
thread_local! { static REFRESH_KEY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// The canonical fingerprint first seen at an address, or `None` once it has conflicted.
type RevisionHistory = BTreeMap<Key, Option<sha2::digest::Output<Sha256>>>;

/// A session-local index. Refresh/removal cannot edit a project or its undo/redo snapshots.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    generation: u64,
    sources: BTreeMap<String, Arc<NativeSource>>,
    /// Catalog generation at the last successful install of each external source.
    installed_at: BTreeMap<String, u64>,
    /// Trusted delivery origin, assigned only by the embedded-source adapter.
    builtin: BTreeSet<String>,
    unavailable: BTreeSet<String>,
    /// Keep observed revisions and quarantine state until their registration is removed.
    observed: BTreeMap<String, Arc<RevisionHistory>>,
    conflicts: BTreeSet<Key>,
    assertion_conflicts: BTreeSet<Reference>,
    changed_assertions: BTreeMap<String, BTreeSet<Reference>>,
    /// Retain prior assertions seen for each registration across refreshes that omit a revision,
    /// until the registration is explicitly removed.
    seen_assertions: BTreeMap<String, BTreeMap<Reference, Arc<lifecycle::Assertion>>>,
    assertions: BTreeMap<Reference, Arc<lifecycle::Assertion>>,
    /// Exact available definitions are indexed once per source generation.
    index: BTreeMap<Key, (String, usize)>,
    /// Before a project overlay adds dependency pins, retain the actual registrations
    /// for update discovery. Synthetic records may resolve dependencies only.
    registered_index: Option<BTreeMap<Key, (String, usize)>>,
    field_conflicts: BTreeSet<String>,
    /// Read-only resolution is cached by exact identity and invalidated on every catalog mutation.
    resolved_parts: BTreeMap<Key, OnceLock<Result<ResolvedPart, String>>>,
    /// Parts accepted via explicit Git fetch with the exact reviewed dependency closure
    /// (winning source ID, Git provenance, file path, and item digest for every record).
    fetched_parts: BTreeMap<Key, Arc<ReviewedPart>>,
    #[cfg(test)]
    review_record_limit: Option<usize>,
    disabled_builtin: BTreeSet<String>,
    manufacturer_index: BTreeMap<Reference, Vec<Reference>>,
    inspection: OnceLock<Value>,
    cache_identity: Arc<()>,
    /// Test-only override of [`MAX_CATALOG_BYTES`], so budget tests need not load a GiB.
    #[cfg(any(test, feature = "test-budget"))]
    budget: Option<usize>,
}

/// Structural results live for one Git integrity pass on one immutable catalog. In particular,
/// they must neither consult nor populate the placement cache, which enforces reviewed provenance.
struct GitParts<'a> {
    catalog: &'a Catalog,
    parts: BTreeMap<Reference, Result<ResolvedPart, String>>,
}

impl<'a> GitParts<'a> {
    fn new(catalog: &'a Catalog) -> Self {
        Self { catalog, parts: BTreeMap::new() }
    }

    /// Share successes and failures across the generic record and its orderable variants.
    fn part(&mut self, reference: &Reference) -> Result<&ResolvedPart, String> {
        self.parts.entry(reference.clone()).or_insert_with(|| self.catalog.resolve_part_structural(reference)).as_ref().map_err(Clone::clone)
    }

    /// Check each manufacturer's own package and specifications against the shared resolution.
    fn manufacturer(&mut self, reference: &Reference) -> Result<(), String> {
        let item = self.catalog.exact(reference, Kind::ManufacturerPart)?;
        let record = item.manufacturer_part().ok_or("Expected a manufacturer-part record.")?;
        record.validate_part(self.part(&record.part)?)
    }
}

/// One validated library snapshot of a part and all definitions it requires; no project mutation.
#[derive(Clone, Debug)]
pub struct ResolvedPart {
    pub definition: Arc<PartDefinition>,
    pub symbol: Option<Arc<SymbolDefinition>>,
    pub category: Option<Arc<Category>>,
    pub footprints: BTreeMap<String, Arc<FootprintDefinition>>,
    /// The model records the packages bind, when loaded. A binding without one stays as authored.
    pub models: BTreeMap<Reference, Arc<ModelRecord>>,
    /// Fingerprint of the complete reviewed Git closure when resolved from an accepted part fetch.
    pub(crate) reviewed_digest: Option<String>,
}
impl PartialEq for ResolvedPart {
    /// Compare definitions, not transient review digests that disappear on project reopen.
    fn eq(&self, other: &Self) -> bool {
        self.definition == other.definition
            && self.symbol == other.symbol
            && self.category == other.category
            && self.footprints == other.footprints
            && self.models == other.models
    }
}
impl Eq for ResolvedPart {}
impl ResolvedPart {
    /// Schematic placement and pinned electrical instances require an explicitly declared symbol.
    pub fn schematic_symbol(&self) -> Result<&Arc<SymbolDefinition>, String> {
        self.symbol.as_ref().ok_or_else(|| "This part has no symbol and cannot be placed in a schematic.".into())
    }
    /// Return the validated map of the named package, never substituting another package or revision.
    pub fn pin_map(&self, id: &str) -> Result<super::parts::PinMap, String> {
        let package = self.definition.packages.get(id).ok_or_else(|| format!("Unknown package {id}."))?;
        let footprint = self.footprints.get(id).ok_or_else(|| format!("Unavailable footprint for package {id}."))?;
        package.pin_map(self.schematic_symbol()?, footprint)
    }
    /// Expose exact native documents for shared GUI/MCP inspection without fetching or changing them.
    fn snapshot(&self) -> Value {
        let footprints: BTreeMap<_, _> = self.footprints.iter().map(|(id, definition)| (id, definition.as_ref())).collect();
        let mut value = json!({"part":self.definition.as_ref(),"symbol":self.symbol.as_ref().map(|symbol| saved_copy(symbol)),"category":self.category.as_deref(),"footprints":footprints});
        // Omitted when empty, so digests of parts without a pinned model stay unchanged.
        if !self.models.is_empty() {
            value["models"] = json!(self.models.values().map(Arc::as_ref).collect::<Vec<_>>());
        }
        value
    }
    /// Return immutable native documents and a digest covering the complete dependency closure.
    pub fn inspect(&self) -> Value {
        let mut value = self.snapshot();
        value["digest"] = json!(part_digest(self));
        value
    }
}
/// Bind pending placement to exact dependency content and, for a fetched part, its reviewed Git provenance.
pub fn part_digest(part: &ResolvedPart) -> String {
    let mut hasher = Sha256::new();
    hasher.update(part.snapshot().to_string().as_bytes());
    if let Some(reviewed) = &part.reviewed_digest {
        hasher.update(b"\0reviewed:");
        hasher.update(reviewed.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}
/// Manufacturer selections pin supplied specification content in addition to the generic-part closure.
pub fn manufacturer_digest(part: &ManufacturerPart) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_value(part).unwrap_or(Value::Null).to_string().as_bytes()))
}
impl Catalog {
    /// Keep allocation above all observed revisions, including omitted or quarantined copies.
    pub fn highest_revision(&self, library: &str, kind: Kind, id: &str) -> u32 {
        let first = Key { library: library.into(), kind, id: id.into(), revision: 0 };
        let last = Key { revision: u32::MAX, ..first.clone() };
        let range = (std::ops::Bound::Included(&first), std::ops::Bound::Included(&last));
        let external = self.observed.values().filter_map(|history| history.range::<Key, _>(range).next_back().map(|(key, _)| key));
        let bundled = self.builtin.iter().filter_map(|id| self.sources.get(id)).flat_map(|source| source.items.iter().map(|item| &item.key));
        external.chain(bundled.filter(|key| key.library == library && key.kind == kind && key.id == id)).map(|key| key.revision).max().unwrap_or(0)
    }
    /// The highest observed revision of every item of `kind` in `library`, by ID, as
    /// [`Self::highest_revision`] gives it for one ID: omitted and quarantined copies count. An
    /// ID the catalog has never seen is absent.
    pub fn highest_revisions(&self, library: &str, kind: Kind) -> BTreeMap<String, u32> {
        let external = self.observed.values().flat_map(|history| history.keys());
        let bundled = self.builtin.iter().filter_map(|id| self.sources.get(id)).flat_map(|source| source.items.iter().map(|item| &item.key));
        let mut highest = BTreeMap::new();
        for key in external.chain(bundled).filter(|key| key.library == library && key.kind == kind) {
            let revision: &mut u32 = highest.entry(key.id.clone()).or_default();
            *revision = (*revision).max(key.revision);
        }
        highest
    }
    /// Resolve an exact item, refusing missing, conflicting and unavailable definitions without fallback.
    fn exact(&self, reference: &Reference, kind: Kind) -> Result<&Item, String> {
        reference.validate()?;
        let key = Key { library: reference.library.clone(), kind, id: reference.id.clone(), revision: reference.revision };
        if self.conflicts.contains(&key) {
            return Err(format!("Conflicting {kind:?} {}/{} r{}.", reference.library, reference.id, reference.revision));
        }
        self.index
            .get(&key)
            .and_then(|(source, index)| self.sources.get(source).and_then(|source| source.items.get(*index)))
            .ok_or_else(|| self.unavailable_reason(&key))
    }

    /// Explain why an exact revision is not in the index. When an enabled, available source
    /// holds a file that declared this identity but failed validation, the message carries that
    /// file's diagnostic (for example a non-canonical quantity); otherwise it only names the
    /// missing revision.
    fn unavailable_reason(&self, key: &Key) -> String {
        let missing = format!("Unavailable {:?} {}/{} r{}", key.kind, key.library, key.id, key.revision);
        let reason = self
            .sources
            .iter()
            .filter(|(id, _)| !self.unavailable.contains(*id) && !self.disabled_builtin.contains(*id))
            .find_map(|(_, source)| source.rejection(key));
        match reason {
            Some(reason) => format!("{missing}: {reason}"),
            None => format!("{missing}."),
        }
    }

    /// Resolve a category and reject conflicting meanings for shared namespaced field identities.
    pub fn category(&self, reference: &Reference) -> Result<Arc<Category>, String> {
        let category = self.exact(reference, Kind::Category)?.category().ok_or("Expected a category record.")?;
        if let Some(id) = category.fields.keys().find(|id| self.field_conflicts.contains(*id)) {
            return Err(format!("Conflicting type definitions for category field {id}."));
        }
        Ok(category)
    }

    /// Resolve an exact unambiguous footprint for native assignment without substituting a newer revision.
    pub fn footprint(&self, library: &str, id: &str, revision: u32) -> Option<Arc<FootprintDefinition>> {
        self.exact(&Reference { library: library.into(), id: id.into(), revision }, Kind::Footprint).ok()?.footprint()
    }
    /// Resolve native manufacturer metadata and its exact part/package/category dependencies.
    pub fn manufacturer_part(&self, reference: &Reference) -> Result<Arc<ManufacturerPart>, String> {
        let record = self.exact(reference, Kind::ManufacturerPart)?.manufacturer_part().ok_or("Expected a manufacturer-part record.")?;
        record.validate_part(self.resolve_part(&record.part)?)?;
        Ok(record)
    }
    /// List resolvable manufacturer records belonging to one exact reusable part revision.
    pub fn manufacturers_for(&self, part: &Reference) -> Vec<Arc<ManufacturerPart>> {
        self.manufacturer_index.get(part).into_iter().flatten().filter_map(|reference| self.manufacturer_part(reference).ok()).collect()
    }
    /// Validate a part against exact currently available dependencies, including every package option.
    /// The operation is read-only, performs no network I/O, and never substitutes a newer revision.
    pub fn resolve_part(&self, reference: &Reference) -> Result<&ResolvedPart, String> {
        reference.validate()?;
        let key = Key { library: reference.library.clone(), kind: Kind::Part, id: reference.id.clone(), revision: reference.revision };
        let cache = self.resolved_parts.get(&key).ok_or_else(|| self.unavailable_reason(&key))?;
        cache.get_or_init(|| self.resolve_part_uncached(reference)).as_ref().map_err(Clone::clone)
    }

    /// Cooperative equivalent of [`Self::resolve_part`]: hits the shared cache in O(1), otherwise
    /// validates dependencies and packages in bounded chunks and writes the cache only on completion.
    pub(crate) async fn resolve_part_cooperative(&self, reference: &Reference, meter: &WorkMeter) -> Result<&ResolvedPart, String> {
        reference.validate()?;
        let key = Key { library: reference.library.clone(), kind: Kind::Part, id: reference.id.clone(), revision: reference.revision };
        let cache = self.resolved_parts.get(&key).ok_or_else(|| self.unavailable_reason(&key))?;
        if let Some(cached) = cache.get() {
            meter.charge(1).await;
            return cached.as_ref().map_err(Clone::clone);
        }
        let result = self.resolve_part_uncached_cooperative(reference, meter).await;
        cache.get_or_init(|| result).as_ref().map_err(Clone::clone)
    }

    #[cfg(test)]
    pub(crate) fn part_is_cached(&self, reference: &Reference) -> bool {
        let key = Key { library: reference.library.clone(), kind: Kind::Part, id: reference.id.clone(), revision: reference.revision };
        self.resolved_parts.get(&key).is_some_and(|cell| cell.get().is_some())
    }

    /// Structural part validation for Git source integrity checks, independent of reviewed-fetch provenance.
    fn resolve_part_structural(&self, reference: &Reference) -> Result<ResolvedPart, String> {
        #[cfg(test)]
        tests::STRUCTURAL_EVALUATIONS.set(tests::STRUCTURAL_EVALUATIONS.get() + 1);
        let part = self.exact(reference, Kind::Part)?.part().ok_or("Expected a part record.")?;
        self.validate_part(part)
    }

    /// Reject a missing or conflicting dependency, or a winner whose provider, Git
    /// origin, path or content digest differs from the accepted review.
    fn check_reviewed_record(&self, dep_key: &Key, expected: &fetch_part::ReviewedRecord) -> Result<(), String> {
        if self.conflicts.contains(dep_key) {
            return Err(format!("Conflicting {}.", dep_key.describe()));
        }
        let Some((source_id, index)) = self.index.get(dep_key) else {
            return Err(self.unavailable_reason(dep_key));
        };
        let source = &self.sources[source_id];
        let item = &source.items[*index];
        if source_id != &expected.source_id
            || source.git.as_ref() != Some(&expected.git)
            || item.file != expected.file
            || *item.digest_bytes() != expected.digest
        {
            return Err(format!(
                "Fetched dependency {} changed or no longer comes from reviewed Git source {}; fetch the part again.",
                dep_key.describe(),
                expected.source_id
            ));
        }
        Ok(())
    }

    /// Resolve direct dependencies without recursively initializing the part cache.
    /// For reviewed parts, also require the symbol category, bound models and recorded
    /// Git provenance to match before attaching the review digest.
    fn resolve_part_uncached(&self, reference: &Reference) -> Result<ResolvedPart, String> {
        let key = Key { library: reference.library.clone(), kind: Kind::Part, id: reference.id.clone(), revision: reference.revision };
        let mut resolved = self.resolve_part_structural(reference)?;
        // A review binds the key, even if an identical folder copy now wins the index.
        // Project draft catalogs explicitly discard live reviews before rebuilding their index.
        if let Some(reviewed) = self.fetched_parts.get(&key) {
            if let Some(binding) = resolved.symbol.as_ref().and_then(|symbol| symbol.category.as_ref()) {
                let category = self.category(&binding.definition)?;
                binding.validate_category(&category)?;
            }
            for package in resolved.definition.packages.values() {
                if let Some(model) = package.model.as_ref().and_then(|m| m.definition()) {
                    self.exact(model, Kind::Model)?.model().ok_or("Expected a model record.")?;
                }
            }
            for (dep_key, expected) in reviewed.iter() {
                self.check_reviewed_record(dep_key, expected)?;
            }
            resolved.reviewed_digest = Some(fetch_part::closure_digest(reviewed));
        }
        Ok(resolved)
    }

    /// Charge for category and model lookups, record digests and the closure digest.
    /// A structurally valid part still fails if a reviewed source, Git revision, path
    /// or digest changed, just as in synchronous resolution.
    async fn resolve_part_uncached_cooperative(&self, reference: &Reference, meter: &WorkMeter) -> Result<ResolvedPart, String> {
        let key = Key { library: reference.library.clone(), kind: Kind::Part, id: reference.id.clone(), revision: reference.revision };
        let part = self.exact(reference, Kind::Part)?.part().ok_or("Expected a part record.")?;
        let mut resolved = self.validate_part_cooperative(part, meter).await?;
        // A review binds the key, even if an identical folder copy now wins the index.
        // Project draft catalogs explicitly discard live reviews before rebuilding their index.
        if let Some(reviewed) = self.fetched_parts.get(&key) {
            if let Some(binding) = resolved.symbol.as_ref().and_then(|symbol| symbol.category.as_ref()) {
                meter.charge(1).await;
                let category = self.category(&binding.definition)?;
                binding.validate_category(&category)?;
            }
            for package in resolved.definition.packages.values() {
                if let Some(model) = package.model.as_ref().and_then(|m| m.definition()) {
                    meter.charge(1).await;
                    self.exact(model, Kind::Model)?.model().ok_or("Expected a model record.")?;
                }
            }
            for (dep_key, expected) in reviewed.iter() {
                if let Some((source_id, index)) = self.index.get(dep_key) {
                    meter.charge(self.sources[source_id].items[*index].digest_work_units()).await;
                } else {
                    meter.charge(1).await;
                }
                self.check_reviewed_record(dep_key, expected)?;
            }
            meter.charge(reviewed.len().max(1)).await;
            resolved.reviewed_digest = Some(fetch_part::closure_digest(reviewed));
        }
        Ok(resolved)
    }
    /// Validate an unpublished native part against loaded exact dependencies without
    /// installing it, choosing revisions or changing any project or catalog state.
    pub fn validate_part(&self, part: Arc<PartDefinition>) -> Result<ResolvedPart, String> {
        let symbol = part
            .symbol
            .as_ref()
            .map(|reference| self.exact(reference, Kind::Symbol)?.symbol().ok_or_else(|| "Expected a symbol record.".to_owned()))
            .transpose()?;
        let category = part.category.as_ref().map(|binding| self.category(&binding.definition)).transpose()?;
        part.validate_category(category.as_deref())?;
        part.validate_rating_terminals(symbol.as_deref())?;
        let terminals: Option<BTreeSet<&str>> = symbol.as_ref().map(|symbol| symbol.pins.iter().map(|pin| pin.number.as_str()).collect());
        let mut footprints = BTreeMap::new();
        for (id, package) in &part.packages {
            let footprint = self.exact(&package.footprint, Kind::Footprint)?.footprint().ok_or("Expected a footprint record.")?;
            if let Some(terminals) = &terminals {
                package.validate_with_terminals(terminals, &footprint).map_err(|error| format!("Package {id}: {error}"))?;
            }
            footprints.insert(id.clone(), footprint);
        }
        // A missing or conflicting record is not an error: the binding stays and pins nothing.
        let models = part
            .packages
            .values()
            .filter_map(|package| package.model.as_ref()?.definition())
            .filter_map(|reference| Some((reference.clone(), self.exact(reference, Kind::Model).ok()?.model()?)))
            .collect();
        super::compatibility::migration::resolved_part(
            ResolvedPart { definition: part, symbol, category, footprints, models, reviewed_digest: None },
            self,
        )
    }

    /// Work-metered part validation: builds the symbol terminal set once and validates each package
    /// in bounded chunks so cancellation aborts before finishing remaining packages.
    async fn validate_part_cooperative(&self, part: Arc<PartDefinition>, meter: &WorkMeter) -> Result<ResolvedPart, String> {
        meter.charge(1).await;
        let symbol = part
            .symbol
            .as_ref()
            .map(|reference| self.exact(reference, Kind::Symbol)?.symbol().ok_or_else(|| "Expected a symbol record.".to_owned()))
            .transpose()?;
        let category = part.category.as_ref().map(|binding| self.category(&binding.definition)).transpose()?;
        part.validate_category_cooperative(category.as_deref(), meter).await?;
        part.validate_rating_terminals(symbol.as_deref())?;
        let terminals = if let Some(symbol) = &symbol {
            let mut set = BTreeSet::new();
            let mut pending = 0usize;
            for pin in &symbol.pins {
                set.insert(pin.number.as_str());
                pending += 1;
                if pending >= 32 {
                    meter.charge(pending).await;
                    pending = 0;
                }
            }
            if pending > 0 {
                meter.charge(pending).await;
            }
            Some(set)
        } else {
            None
        };
        let mut footprints = BTreeMap::new();
        for (id, package) in &part.packages {
            meter.charge(1).await;
            let footprint = self.exact(&package.footprint, Kind::Footprint)?.footprint().ok_or("Expected a footprint record.")?;
            if let Some(terminals) = &terminals {
                package.validate_definitions_cooperative(terminals, &footprint, meter).await.map_err(|error| format!("Package {id}: {error}"))?;
            }
            footprints.insert(id.clone(), footprint);
        }
        drop(terminals);
        // A missing or conflicting record is not an error: the binding stays and pins nothing.
        let models = part
            .packages
            .values()
            .filter_map(|package| package.model.as_ref()?.definition())
            .filter_map(|reference| Some((reference.clone(), self.exact(reference, Kind::Model).ok()?.model()?)))
            .collect();
        super::compatibility::migration::resolved_part(
            ResolvedPart { definition: part, symbol, category, footprints, models, reviewed_digest: None },
            self,
        )
    }

    /// Review package terminal-to-pad maps for a part and return naturally sorted pad/terminal
    /// inventories alongside one bounded list of findings per package.
    ///
    /// The part may hold at most [`super::check::MAX_PACKAGES`] packages, the draft limit, and the
    /// selected packages together may cost at most [`super::parts::MAX_MAP_REVIEW_INVENTORY_ENTRIES`]
    /// inventory entries (footprint pads, symbol terminals and assigned pad entries), and every
    /// terminal and pad ID of a selected package's map is at most
    /// [`super::parts::MAX_MAP_REVIEW_ID_BYTES`] bytes, so the entries and findings built from
    /// those IDs are bounded in size as well as in number. These limits are checked before any
    /// review or inventory is built; an all-packages request over the budget is refused and names
    /// the `package` selector, under which one valid 1,024-pad package fits. When a draft package
    /// key is not a portable ID, which `package` cannot name, that refusal asks for the rename
    /// first. A `mapping` row costs at least one entry even with an empty pad list.
    ///
    /// The package footprint is resolved exactly: an unavailable revision is an
    /// [`CommandError::InvalidParams`] error, never a substituted revision, so the
    /// `FootprintMismatch` finding of [`super::parts::Package::review_definitions`] does not
    /// arise on this path.
    pub fn review_part_packages(&self, part: &PartDefinition, package_filter: Option<&str>) -> Result<Value, CommandError> {
        use super::{
            check::MAX_PACKAGES,
            parts::{MAX_MAP_REVIEW_ID_BYTES, MAX_MAP_REVIEW_INVENTORY_ENTRIES},
        };
        if part.packages.len() > MAX_PACKAGES {
            return Err(CommandError::InvalidParams(format!(
                "A part supports at most {MAX_PACKAGES} packages, not {}; review a smaller draft.",
                part.packages.len()
            )));
        }
        let symbol = part
            .symbol
            .as_ref()
            .map(|reference| self.exact(reference, Kind::Symbol).and_then(|item| item.symbol().ok_or_else(|| "Expected a symbol record.".to_owned())))
            .transpose()
            .map_err(CommandError::InvalidParams)?;
        let selected: Vec<(&String, &super::parts::Package)> = if let Some(pkg_id) = package_filter {
            let (id, package) = part.packages.get_key_value(pkg_id).ok_or_else(|| CommandError::NotFound(format!("Unknown package {pkg_id}.")))?;
            vec![(id, package)]
        } else {
            part.packages.iter().collect()
        };
        let mut resolved = Vec::with_capacity(selected.len());
        let terminal_count = symbol.as_ref().map_or(0, |symbol| symbol.pins.len());
        let mut cost = 0usize;
        for (pkg_id, package) in selected {
            let longest = package
                .mapping
                .iter()
                .flat_map(|(terminal, pads)| std::iter::once(terminal).chain(pads))
                .chain(&package.unconnected_pads)
                .map(String::len)
                .max()
                .unwrap_or(0);
            if longest > MAX_MAP_REVIEW_ID_BYTES {
                return Err(CommandError::InvalidParams(format!(
                    "Package {pkg_id} has a terminal or pad ID of {longest} bytes; review IDs of at most {MAX_MAP_REVIEW_ID_BYTES} bytes (pin numbers are 1 to 8 characters)."
                )));
            }
            let footprint = self
                .exact(&package.footprint, Kind::Footprint)
                .and_then(|item| item.footprint().ok_or_else(|| "Expected a footprint record.".to_owned()))
                .map_err(CommandError::InvalidParams)?;
            // Every mapping row costs at least one entry: review reports each row (an empty pad
            // list or a terminal missing from the symbol) even when it lists no pad.
            let assigned = package.mapping.values().map(|pads| pads.len().max(1)).fold(package.unconnected_pads.len(), usize::saturating_add);
            cost = cost.saturating_add(footprint.pads.len()).saturating_add(terminal_count).saturating_add(assigned);
            resolved.push((pkg_id, package, footprint));
        }
        if cost > MAX_MAP_REVIEW_INVENTORY_ENTRIES {
            // `package` takes a portable package ID; a draft key that is not one cannot be named,
            // so the refusal asks for a rename (as save requires) instead of an impossible retry.
            let unselectable = part.packages.keys().filter(|id| !crate::board::definition::valid_id(id)).count();
            let message = match package_filter {
                Some(pkg_id) => format!(
                    "Package {pkg_id} needs {cost} review inventory entries (footprint pads, symbol terminals and assigned pads); the limit is {MAX_MAP_REVIEW_INVENTORY_ENTRIES}."
                ),
                None if unselectable > 0 => format!(
                    "Reviewing all {} packages needs {cost} inventory entries (footprint pads, symbol terminals and assigned pads); the limit is {MAX_MAP_REVIEW_INVENTORY_ENTRIES}. {unselectable} package key(s) are not portable package IDs (1 to 64 lowercase letters, digits and inner hyphens) and cannot be named with `package`; rename them as save requires, then name one `package` to review it alone.",
                    resolved.len()
                ),
                None => format!(
                    "Reviewing all {} packages needs {cost} inventory entries (footprint pads, symbol terminals and assigned pads); the limit is {MAX_MAP_REVIEW_INVENTORY_ENTRIES}. Name one `package` to review it alone.",
                    resolved.len()
                ),
            };
            return Err(CommandError::InvalidParams(message));
        }
        let mut reviewed = Vec::with_capacity(resolved.len());
        for (pkg_id, package, footprint) in resolved {
            let review = if let Some(symbol) = &symbol { package.review_definitions(symbol, &footprint) } else { package.review_without_symbol() };
            let mut pad_claims: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            let mut raw_claim_counts: BTreeMap<&str, usize> = BTreeMap::new();
            for (terminal, pad_list) in &package.mapping {
                for pad in pad_list {
                    pad_claims.entry(pad.as_str()).or_default().push(terminal.as_str());
                    *raw_claim_counts.entry(pad.as_str()).or_default() += 1;
                }
            }
            for claiming in pad_claims.values_mut() {
                claiming.sort_by(|a, b| crate::authoring::natural_cmp(a, b));
                claiming.dedup();
            }
            let mut unconnected_counts: BTreeMap<&str, usize> = BTreeMap::new();
            for pad in &package.unconnected_pads {
                *unconnected_counts.entry(pad.as_str()).or_default() += 1;
            }
            let mut pad_numbers: Vec<&str> = footprint.pads.iter().map(|pad| pad.number.as_str()).collect();
            pad_numbers.sort_by(|a, b| crate::authoring::natural_cmp(a, b));
            let pads: Vec<Value> = pad_numbers
                .into_iter()
                .map(|pad| {
                    let claiming = pad_claims.get(pad).cloned().unwrap_or_default();
                    let raw_claims = raw_claim_counts.get(pad).copied().unwrap_or(0);
                    let unconnected_count = unconnected_counts.get(pad).copied().unwrap_or(0);
                    let status = if raw_claims > 1 || unconnected_count > 1 || (raw_claims > 0 && unconnected_count > 0) {
                        "duplicate"
                    } else if raw_claims == 1 {
                        "mapped"
                    } else if unconnected_count == 1 {
                        "unconnected"
                    } else {
                        "unmapped"
                    };
                    json!({"pad": pad, "status": status, "terminals": claiming})
                })
                .collect();
            let terminals: Vec<Value> = if let Some(symbol) = &symbol {
                let mut term_numbers: Vec<&str> = symbol.pins.iter().map(|pin| pin.number.as_str()).collect();
                term_numbers.sort_by(|a, b| crate::authoring::natural_cmp(a, b));
                term_numbers
                    .into_iter()
                    .map(|terminal| {
                        let mut mapped_pads: Vec<&str> =
                            package.mapping.get(terminal).map(|list| list.iter().map(String::as_str).collect()).unwrap_or_default();
                        mapped_pads.sort_by(|a, b| crate::authoring::natural_cmp(a, b));
                        let status = if mapped_pads.is_empty() { "unmapped" } else { "mapped" };
                        json!({"terminal": terminal, "status": status, "pads": mapped_pads})
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let review_json = serde_json::to_value(&review).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
            reviewed.push(json!({
                "package": pkg_id,
                "name": package.name,
                "footprint": package.footprint,
                "pad_count": pads.len(),
                "terminal_count": terminals.len(),
                "pads": pads,
                "terminals": terminals,
                "review": review_json,
            }));
        }
        Ok(json!({
            "part": part.reference(),
            "symbol": part.symbol,
            "packages": reviewed,
        }))
    }

    /// Install read-only embedded registrations through the ordinary validator and conflict index.
    /// Broken bundled manifests remain visible as unavailable registrations rather than hiding
    /// another library. This adapter has no project or history ownership.
    pub fn bundled() -> Self {
        let mut catalog = Self::default();
        for (id, documents) in super::bundled_documents() {
            let source = NativeSource::load(&documents).unwrap_or_else(|error| NativeSource {
                library: id.into(),
                name: id.into(),
                license: String::new(),
                items: Vec::new(),
                assertions: Vec::new(),
                problems: vec![error],
                rejected: Vec::new(),
                documents: Documents::new(),
                reference_images: BTreeMap::new(),
                model_reader: None,
                git: None,
                git_history: GitHistory::default(),
            });
            let source = if super::bundled_files::MODELS.iter().any(|(library, _, _)| *library == id) {
                source.with_model_reader(move |record| {
                    super::bundled_model_bytes(record)
                        .filter(|_| record.library == id)
                        .map(|bytes| bytes.to_vec())
                        .ok_or_else(|| "Model is not bundled with this library.".to_owned())
                })
            } else {
                source
            };
            // Embedded registrations are bounded by this repository's delivery adapter.
            let source_id = format!("bundled-{id}");
            catalog.builtin.insert(source_id.clone());
            catalog.sources.insert(source_id, Arc::new(source));
        }
        catalog.builtin.insert(super::compatibility::SOURCE.into());
        if let Ok(legacy) = NativeSource::load(&super::compatibility::documents()) {
            catalog.sources.insert(super::compatibility::SOURCE.into(), Arc::new(legacy));
        }
        catalog.rebuild_conflicts();
        catalog.generation = 0;
        catalog
    }
    /// Enable or exclude one embedded collection without removing its immutable source data.
    /// Exclusion affects search and exact resolution for new selections, not project-pinned
    /// records. The compatibility registration follows Basic components to avoid a bypass.
    pub fn set_builtin_enabled(&mut self, library: &str, enabled: bool) -> Result<(), String> {
        let id = format!("bundled-{library}");
        if !self.builtin.contains(&id) || id == super::compatibility::SOURCE {
            return Err("Unknown built-in library.".into());
        }
        let mut changed = if enabled { self.disabled_builtin.remove(&id) } else { self.disabled_builtin.insert(id) };
        if library == "basic-components" {
            changed |= if enabled {
                self.disabled_builtin.remove(super::compatibility::SOURCE)
            } else {
                self.disabled_builtin.insert(super::compatibility::SOURCE.into())
            };
        }
        if changed {
            self.rebuild_conflicts();
            self.generation = self.generation.wrapping_add(1);
        }
        Ok(())
    }
    /// The same effective availability governs indexing, exact resolution and discovery.
    fn source_available(&self, id: &str) -> bool {
        !self.unavailable.contains(id) && !self.disabled_builtin.contains(id)
    }
    /// Whether `id` is currently loaded and available in the catalog.
    pub fn has_available_source(&self, id: &str) -> bool {
        self.sources.contains_key(id) && self.source_available(id)
    }
    /// Generation that installed this available external entry. Reloading even identical
    /// documents replaces it, while changes to other sources leave it unchanged.
    pub fn source_generation(&self, id: &str) -> Option<u64> {
        self.installed_at.get(id).copied().filter(|_| self.source_available(id))
    }
    /// Resolve the latest unambiguous native symbol through the same index as an exact revision.
    pub fn latest_symbol(&self, library: &str, id: &str) -> Option<Arc<SymbolDefinition>> {
        self.sources
            .iter()
            .filter(|(source, _)| self.source_available(source))
            .flat_map(|(_, source)| &source.items)
            .filter(|item| item.key.kind == Kind::Symbol && item.key.library == library && item.key.id == id)
            .max_by_key(|item| item.key.revision)
            .filter(|item| !self.conflicts.contains(&item.key))
            .and_then(Item::symbol)
    }
    /// Whether an embedded collection participates in new source discovery and resolution.
    pub fn builtin_enabled(&self, library: &str) -> bool {
        self.builtin.contains(&format!("bundled-{library}")) && !self.disabled_builtin.contains(&format!("bundled-{library}"))
    }
    /// Opaque identity for disposable result caches. Cloned snapshots share it until a source
    /// mutation, while unrelated catalogs with equal numeric generations remain distinct.
    pub fn cache_identity(&self) -> Arc<()> {
        self.cache_identity.clone()
    }
    /// A session-local load/removal generation for rejecting delayed background source results.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// Refuse mutations to registrations owned by embedded delivery before changing catalog state.
    fn check_writable(&self, id: &str) -> Result<(), String> {
        if self.builtin.contains(id) { Err("Built-in library sources are read-only".into()) } else { Ok(()) }
    }
    /// Atomically replace a source snapshot, refused when all sources would retain more than
    /// [`MAX_CATALOG_BYTES`] of native documents. Reusing an immutable revision with changed content
    /// quarantines it even after an intervening snapshot omitted it. Exceeding the per-registration
    /// history limit leaves the current snapshot intact. Bundled registrations are read-only.
    pub fn install(&mut self, id: &str, source: Arc<NativeSource>) -> Result<(), CommandError> {
        if source.git.is_some() {
            let mut candidate = self.clone();
            candidate.install_inner(id, source.clone())?;
            candidate.validate_git(&source)?;
            self.check_git_consumers(id, &candidate)?;
            *self = candidate;
            return Ok(());
        }
        self.install_inner(id, source)
    }

    /// A valid provider can still drop a definition needed by another registration.
    /// Compare individual consumers so a pre-existing broken reference cannot block repairs.
    fn check_git_consumers(&self, replaced: &str, candidate: &Self) -> Result<(), CommandError> {
        let mut live = GitParts::new(self);
        let mut staged = GitParts::new(candidate);
        for (id, peer) in &self.sources {
            if !self.source_available(id) {
                continue;
            }
            for item in &peer.items {
                // A symbol may arrive before its category in a split library. Protect only
                // bindings that already resolve, including symbols retained by this refresh.
                if let Some(symbol) = item.symbol()
                    && let Some(binding) = &symbol.category
                    && self.item(&item.key).is_ok()
                    && (id != replaced || candidate.item(&item.key).is_ok())
                    && self.category(&binding.definition).and_then(|category| binding.validate_category(&category)).is_ok()
                {
                    candidate
                        .category(&binding.definition)
                        .and_then(|category| binding.validate_category(&category))
                        .map_err(CommandError::InvalidParams)?;
                }
                if id == replaced {
                    continue;
                }
                if let Some(part) = item.part()
                    && live.part(&part.reference()).is_ok()
                {
                    staged.part(&part.reference()).map_err(CommandError::InvalidParams)?;
                }
                if let Some(record) = item.manufacturer_part()
                    && live.manufacturer(&record.reference()).is_ok()
                {
                    staged.manufacturer(&record.reference()).map_err(CommandError::InvalidParams)?;
                }
            }
        }
        Ok(())
    }

    /// Validate a staged Git source against peer registrations before accepting it: reject
    /// conflicting Git revision histories, item content or release-metadata conflicts across
    /// non-project sources, conflicting category field types, unresolvable parts or manufacturer
    /// records, and conflicting lifecycle assertions.
    /// Share structural checks across this source's generic parts and orderable variants.
    fn validate_git(&self, source: &NativeSource) -> Result<(), CommandError> {
        let mut parts = GitParts::new(self);
        // A revision can move between folders after the first folder has already dropped it.
        for (peer_id, peer) in &self.sources {
            if !std::ptr::eq(source, peer.as_ref())
                && peer.library == source.library
                && let Some(record) = source.git_history.conflict(&peer.git_history)
            {
                return Err(CommandError::InvalidParams(format!(
                    "Conflicting Git revision history across sources: {record} in library source {peer_id}"
                )));
            }
        }
        for item in &source.items {
            if self.conflicting(&item.key) {
                let holder = self.git_holder(source, |peer| {
                    peer.items.iter().any(|other| {
                        other.key == item.key
                            && (other.digest_bytes() != item.digest_bytes()
                                || (!other.project_copy && !item.project_copy && other.source_digest() != item.source_digest()))
                    })
                });
                let holder =
                    holder.or_else(|| self.observed.iter().find(|(_, history)| matches!(history.get(&item.key), Some(None))).map(|(id, _)| id));
                return Err(CommandError::InvalidParams(format!("Conflicting Git revision {}{}", item.key.describe(), in_source(holder))));
            }
            if let Some(category) = item.category()
                && let Some((id, field)) = category.fields.iter().find(|(id, _)| self.field_conflicts.contains(*id))
            {
                let holder = self.git_holder(source, |peer| {
                    peer.items
                        .iter()
                        .filter_map(Item::category)
                        .any(|other| other.fields.get(id).is_some_and(|f| !f.value_type.same_meaning(&field.value_type)))
                });
                return Err(CommandError::InvalidParams(format!("Conflicting type definitions for category field {id}{}.", in_source(holder))));
            }
            if let Some(part) = item.part() {
                parts.part(&part.reference()).map_err(CommandError::InvalidParams)?;
            }
            if let Some(record) = item.manufacturer_part() {
                parts.manufacturer(&record.reference()).map_err(CommandError::InvalidParams)?;
            }
        }
        if let Some((_, a)) = source.assertions.iter().find(|(_, a)| self.assertion_conflicts.contains(&a.address)) {
            let holder = self.git_holder(source, |peer| peer.assertions.iter().any(|(_, b)| b.address == a.address && b != a));
            let holder =
                holder.or_else(|| self.seen_assertions.iter().find(|(_, seen)| seen.get(&a.address).is_some_and(|b| b != a)).map(|(id, _)| id));
            let address = &a.address;
            return Err(CommandError::InvalidParams(format!(
                "Conflicting Git lifecycle assertion {}/{} r{}{}",
                address.library,
                address.id,
                address.revision,
                in_source(holder)
            )));
        }
        Ok(())
    }

    /// The first other registration for which `holds` is true, to name it in a conflict.
    fn git_holder(&self, source: &NativeSource, holds: impl Fn(&NativeSource) -> bool) -> Option<&String> {
        self.sources.iter().find(|(_, peer)| !std::ptr::eq(source, peer.as_ref()) && holds(peer)).map(|(id, _)| id)
    }

    /// Validate the writable ID, byte budget and Git and session histories before installation.
    /// Compare release-aware digests, retain revision history and quarantined conflicts, then
    /// mark the source available and record its installation generation for refresh checks.
    fn install_inner(&mut self, id: &str, source: Arc<NativeSource>) -> Result<(), CommandError> {
        self.check_writable(id).map_err(CommandError::InvalidParams)?;
        if !crate::board::definition::valid_id(id) {
            return Err(CommandError::InvalidParams("Invalid or reserved source ID".into()));
        }
        self.check_budget(id, source.bytes())?;
        let mut observed = self.observed.get(id).map(|history| (**history).clone()).unwrap_or_default();
        if let Some(previous) = self.sources.get(id)
            && previous.library == source.library
            && let Some(record) = source.git_history.conflict(&previous.git_history)
        {
            return Err(CommandError::InvalidParams(format!("Conflicting Git revision history: {record} in library source {id}")));
        }
        for (key, hex) in &source.git_history.items {
            if hex.len() != 64 {
                return Err(CommandError::InvalidParams("Invalid Git history digest".into()));
            }
            let mut digest = sha2::digest::Output::<Sha256>::default();
            for (byte, pair) in digest.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
                *byte = std::str::from_utf8(pair)
                    .ok()
                    .and_then(|s| u8::from_str_radix(s, 16).ok())
                    .ok_or_else(|| CommandError::InvalidParams("Invalid Git history digest".into()))?;
            }
            if let Some(previous) = observed.get(key) {
                if *previous != Some(digest) {
                    return Err(CommandError::InvalidParams(format!("Conflicting Git revision history: {} in library source {id}", key.describe())));
                }
            } else {
                observed.insert(key.clone(), Some(digest));
            }
            if observed.len() > MAX_FILES {
                return Err(CommandError::CapExceeded(format!(
                    "Source update refused. A registration can remember at most {MAX_FILES} distinct revisions. Remove and re-add the source to reset its history."
                )));
            }
        }
        for item in &source.items {
            let item_digest = *item.source_digest();
            #[cfg(test)]
            REFRESH_KEY_VISITS.with(|visits| visits.set(visits.get() + 1));
            observed
                .entry(item.key.clone())
                .and_modify(|digest| {
                    if *digest != Some(item_digest) {
                        *digest = None;
                    }
                })
                .or_insert(Some(item_digest));
            if observed.len() > MAX_FILES {
                return Err(CommandError::CapExceeded(format!(
                    "Source update refused. A registration can remember at most {MAX_FILES} distinct revisions. Remove and re-add the source to reset its history."
                )));
            }
        }
        let mut seen_assertions = self.seen_assertions.get(id).cloned().unwrap_or_default();
        let mut changed_assertions = self.changed_assertions.get(id).cloned().unwrap_or_default();
        for (address, hex) in &source.git_history.assertions {
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(CommandError::InvalidParams("Invalid Git assertion history digest".into()));
            }
            if changed_assertions.contains(address)
                || seen_assertions.get(address).is_some_and(|previous| previous.digest().ok().as_deref() != Some(hex.as_str()))
            {
                return Err(CommandError::InvalidParams(format!(
                    "Conflicting Git lifecycle assertion {}/{} r{} in library source {id}",
                    address.library, address.id, address.revision
                )));
            }
        }
        for (_, assertion) in &source.assertions {
            if let Some(previous) = seen_assertions.get(&assertion.address) {
                if previous != assertion {
                    changed_assertions.insert(assertion.address.clone());
                }
            } else {
                seen_assertions.insert(assertion.address.clone(), assertion.clone());
            }
        }
        if changed_assertions.len() > MAX_FILES {
            return Err(CommandError::CapExceeded("Too many conflicting lifecycle assertions in this source registration".into()));
        }
        if seen_assertions.len() > MAX_FILES {
            return Err(CommandError::CapExceeded(
                "Too many lifecycle assertions tracked for this source registration; remove and re-add the source".into(),
            ));
        }
        self.observed.insert(id.into(), Arc::new(observed));
        self.changed_assertions.insert(id.into(), changed_assertions);
        self.seen_assertions.insert(id.into(), seen_assertions);
        self.sources.insert(id.into(), source);
        self.unavailable.remove(id);
        self.rebuild_conflicts();
        self.generation = self.generation.wrapping_add(1);
        self.installed_at.insert(id.into(), self.generation);
        Ok(())
    }
    /// Whether installing `bytes` of native documents as source `id` stays within
    /// [`MAX_CATALOG_BYTES`], the check `install` makes. A refresh counts in place of the snapshot
    /// it replaces, so a host can refuse before writing a new source to disk.
    pub fn check_budget(&self, id: &str, bytes: usize) -> Result<(), CommandError> {
        let retained: usize = self.sources.iter().filter(|(other, _)| other.as_str() != id).map(|(_, kept)| kept.bytes()).sum();
        if retained + bytes > self.budget() {
            return Err(CommandError::CapExceeded(format!(
                "Source refused. Loaded library sources may retain at most {} MiB of total library data. Remove a source and try again.",
                self.budget() >> 20
            )));
        }
        Ok(())
    }
    /// The total retained-data budget: [`MAX_CATALOG_BYTES`], overridable in tests only.
    fn budget(&self) -> usize {
        #[cfg(any(test, feature = "test-budget"))]
        {
            self.budget.unwrap_or(MAX_CATALOG_BYTES)
        }
        #[cfg(not(any(test, feature = "test-budget")))]
        MAX_CATALOG_BYTES
    }
    /// Remove external disposable source state, refusing unknown and read-only bundled IDs.
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.check_writable(id)?;
        if self.sources.remove(id).is_none() {
            return Err("Unknown native source ID".into());
        }
        self.installed_at.remove(id);
        self.observed.remove(id);
        self.changed_assertions.remove(id);
        self.seen_assertions.remove(id);
        self.unavailable.remove(id);
        self.rebuild_conflicts();
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }
    /// Stop offering a failed external source while retaining its prior revision identities for
    /// conflict checks. Bundled registrations cannot be disabled by a failed external refresh.
    pub fn mark_unavailable(&mut self, id: &str) {
        if !self.builtin.contains(id) && self.sources.contains_key(id) && self.unavailable.insert(id.into()) {
            self.rebuild_conflicts();
            self.generation = self.generation.wrapping_add(1);
        }
    }
    /// Rebuild immutable-revision conflicts, exact addresses and shared field meanings after a
    /// source change. Drop all cached dependency outcomes so missing/conflicting peers can recover.
    fn rebuild_conflicts(&mut self) {
        self.rebuild_assertions();
        // Content must agree everywhere. Publisher notes must agree only between real source
        // records: a project copy carries no note, so it matches any note on identical content.
        let mut content = BTreeMap::new();
        let mut published = BTreeMap::new();
        let mut conflicts: BTreeSet<_> =
            self.observed.values().flat_map(|history| history.iter()).filter(|(_, digest)| digest.is_none()).map(|(key, _)| key.clone()).collect();
        for item in self.sources.iter().filter(|(id, _)| !self.disabled_builtin.contains(*id)).flat_map(|(_, source)| &source.items) {
            let differs = content.insert(&item.key, item.digest_bytes()).is_some_and(|previous| previous != item.digest_bytes())
                || (!item.project_copy && published.insert(&item.key, item.source_digest()).is_some_and(|previous| previous != item.source_digest()));
            if differs {
                conflicts.insert(item.key.clone());
            }
        }
        self.conflicts = conflicts;
        self.index.clear();
        self.field_conflicts.clear();
        let mut fields: BTreeMap<String, super::parts::FieldType> = BTreeMap::new();
        for (source_id, source) in self.sources.iter().filter(|(id, _)| !self.unavailable.contains(*id) && !self.disabled_builtin.contains(*id)) {
            for (index, item) in source.items.iter().enumerate() {
                self.index.entry(item.key.clone()).or_insert_with(|| (source_id.clone(), index));
                if self.conflicts.contains(&item.key) {
                    continue;
                }
                if let Some(category) = item.category() {
                    for (id, field) in &category.fields {
                        if let Some(previous) = fields.get(id) {
                            if !previous.same_meaning(&field.value_type) {
                                self.field_conflicts.insert(id.clone());
                            }
                        } else {
                            fields.insert(id.clone(), field.value_type.clone());
                        }
                    }
                }
            }
        }
        self.resolved_parts = self.index.keys().filter(|key| key.kind == Kind::Part).map(|key| (key.clone(), OnceLock::new())).collect();
        self.inspection = OnceLock::new();
        self.cache_identity = Arc::new(());
        self.manufacturer_index.clear();
        let records: Vec<_> = self.search("", Some(Kind::ManufacturerPart)).into_iter().filter_map(|(_, item)| item.manufacturer_part()).collect();
        for record in records {
            self.manufacturer_index.entry(record.part.clone()).or_default().push(record.reference());
        }
    }
    /// Compare retained and current assertion content across registrations, but only offer
    /// assertions present in a current, available source.
    fn rebuild_assertions(&mut self) {
        let mut known = BTreeMap::new();
        let mut conflicts: BTreeSet<_> = self.changed_assertions.values().flatten().cloned().collect();
        for (address, assertion) in self.seen_assertions.values().flatten() {
            if known.insert(address, assertion).is_some_and(|old| old != assertion) {
                conflicts.insert(address.clone());
            }
        }
        let mut available = BTreeMap::new();
        for (id, source) in self.sources.iter().filter(|(id, _)| !self.disabled_builtin.contains(*id)) {
            for (_, assertion) in &source.assertions {
                if known.insert(&assertion.address, assertion).is_some_and(|old| old != assertion) {
                    conflicts.insert(assertion.address.clone());
                }
                if self.source_available(id) {
                    available.insert(assertion.address.clone(), assertion.clone());
                }
            }
        }
        available.retain(|address, _| !conflicts.contains(address));
        self.assertions = available;
        self.assertion_conflicts = conflicts;
    }

    /// Read an exact unambiguous assertion without selecting a newer revision or mutating a project.
    pub fn lifecycle_assertion(&self, address: &Reference) -> Result<&Arc<lifecycle::Assertion>, String> {
        address.validate()?;
        if self.assertion_conflicts.contains(address) {
            return Err("Conflicting content at this immutable lifecycle assertion address".into());
        }
        self.assertions.get(address).ok_or_else(|| "Lifecycle assertion revision is unavailable".into())
    }

    /// Search the latest revision of each native identity, omitting all copies of conflicting keys.
    /// Identical copies appear once; their source registrations remain separately inspectable.
    pub fn search(&self, query: &str, kind: Option<Kind>) -> Vec<(&str, &Item)> {
        let query = query.trim().to_lowercase();
        let conflicts = &self.conflicts;
        let mut latest: BTreeMap<(&str, Kind, &str), (&str, &Item)> = BTreeMap::new();
        for (source, item) in self
            .sources
            .iter()
            .filter(|(id, _)| self.source_available(id) && id.as_str() != super::compatibility::SOURCE)
            .flat_map(|(id, source)| source.items.iter().map(move |item| (id.as_str(), item)))
        {
            if kind.is_some_and(|kind| kind != item.key.kind) {
                continue;
            }
            let key = (item.key.library.as_str(), item.key.kind, item.key.id.as_str());
            if latest.get(&key).is_none_or(|(_, old)| item.key.revision > old.key.revision) {
                latest.insert(key, (source, item));
            }
        }
        latest.into_values().filter(|(_, item)| !conflicts.contains(&item.key) && item.matches(&query)).collect()
    }
    /// Search all available exact revisions with the same matching/conflict policy as the
    /// latest-only catalog. Identical copies appear once and unavailable registrations stay out.
    pub fn search_revisions(&self, query: &str, kind: Option<Kind>) -> Vec<(&str, &Item)> {
        let query = query.trim().to_lowercase();
        self.index
            .iter()
            .filter(|(key, _)| kind.is_none_or(|kind| key.kind == kind) && !self.conflicts.contains(key))
            .filter_map(|(_, (source, index))| {
                if source == super::compatibility::SOURCE {
                    return None;
                }
                let item = self.sources.get(source)?.items.get(*index)?;
                item.matches(&query).then_some((source.as_str(), item))
            })
            .collect()
    }

    /// Read one exact available, unambiguous catalog record without enumerating its source.
    pub fn item(&self, key: &Key) -> Result<&Item, String> {
        self.exact(&Reference { library: key.library.clone(), id: key.id.clone(), revision: key.revision }, key.kind)
    }

    /// Read the publisher's note from the registered record at an exact, unambiguous address.
    /// A project overlay also indexes the project's own copies, which carry no note; whichever
    /// source id sorts first, such a copy never stands in for the registration's note.
    fn publisher_change(&self, key: &Key) -> Option<&super::revision_change::Change> {
        if self.conflicts.contains(key) {
            return None;
        }
        let (source, index) = self.registered_index.as_ref().unwrap_or(&self.index).get(key)?;
        self.sources.get(source)?.items.get(*index)?.change()
    }

    /// Resolve an exact unambiguous symbol for placement; a stale catalog selection fails explicitly.
    pub fn symbol(&self, library: &str, id: &str, revision: u32) -> Option<Arc<SymbolDefinition>> {
        let conflicts = &self.conflicts;
        self.sources
            .iter()
            .filter(|(id, _)| self.source_available(id))
            .flat_map(|(_, source)| &source.items)
            .find(|item| {
                item.key.library == library
                    && item.key.id == id
                    && item.key.revision == revision
                    && item.key.kind == Kind::Symbol
                    && !conflicts.contains(&item.key)
            })
            .and_then(Item::symbol)
    }
    /// Exact symbol lookup for the checker, without rescanning the catalog for each part.
    pub(super) fn indexed_symbol(&self, reference: &Reference) -> Option<Arc<SymbolDefinition>> {
        self.exact(reference, Kind::Symbol).ok()?.symbol()
    }

    /// Inspect every revision from one available registration, including quarantined items.
    /// Browsing does not select placement candidates or silently substitute another source.
    pub fn source_items(&self, source: &str) -> &[Item] {
        if !self.source_available(source) {
            return &[];
        }
        self.sources.get(source).map_or(&[], |source| source.items.as_slice())
    }

    /// Explain whether an exact item is quarantined; previews may show it but cannot place it.
    pub fn conflicting(&self, key: &Key) -> bool {
        self.conflicts.contains(key)
    }

    /// Refuse a redundant installation only when every revision already has identical content
    /// in available registrations. Conflicting or empty collections are never called redundant.
    pub fn contains_source(&self, source: &NativeSource) -> bool {
        (!source.items.is_empty() || !source.assertions.is_empty())
            && source.assertions.iter().all(|(_, assertion)| self.lifecycle_assertion(&assertion.address).is_ok_and(|existing| existing == assertion))
            && source.items.iter().all(|item| {
                !self.conflicts.contains(&item.key)
                    && self.sources.iter().filter(|(id, _)| self.source_available(id)).any(|(_, existing)| {
                        existing.items.iter().any(|other| other.key == item.key && other.source_digest() == item.source_digest())
                    })
            })
    }

    /// List sources with trusted built-in status and validation/conflict messages by filename.
    pub fn inspect(&self) -> Value {
        self.inspection.get_or_init(|| self.inspect_sources()).clone()
    }
    /// Resolve source diagnostics once per catalog generation, not once per painted frame.
    fn inspect_sources(&self) -> Value {
        let conflicts = &self.conflicts;
        let mut sources = Vec::new();
        sources.extend(self.sources.iter().filter(|(id, _)| id.as_str() != super::compatibility::SOURCE && !self.disabled_builtin.contains(*id)).map(|(id,source)| {
            let mut problems = source.problems.clone();
            for (file, assertion) in &source.assertions {
                if self.assertion_conflicts.contains(&assertion.address) {
                    problems.push(format!("{file}: conflicting lifecycle assertion; use a new revision"));
                }
            }
            for item in &source.items {
                if conflicts.contains(&item.key) { problems.push(format!("{}: conflicting {:?} {}/{} revision {}; use a new revision",item.file,item.key.kind,item.key.library,item.key.id,item.key.revision)); }
                if let Some(part) = item.part()
                    && let Err(error) = self.resolve_part(&part.reference())
                {
                    problems.push(format!("{}: {error}",item.file));
                }
                if let Some(record) = item.manufacturer_part() && let Err(error) = self.manufacturer_part(&record.reference()) {
                    problems.push(format!("{}: {error}",item.file));
                }
                if let Some(problem) = item.footprint().and_then(|footprint| footprint.missing_courtyard()) {
                    problems.push(format!("{}: {problem}",item.file));
                }
                if let Some(symbol) = item.symbol()
                    && let Some(binding) = &symbol.category
                    && let Err(error) = self.category(&binding.definition).and_then(|category| binding.validate_category(&category))
                {
                    problems.push(format!("{}: {error}",item.file));
                }
            }
            let mut row = json!({"source":id,"builtin":self.builtin.contains(id),"library":source.library,"name":source.name,"license":source.license,"available":self.source_available(id),"enabled":!self.disabled_builtin.contains(id),"problems":problems,
                "symbols":source.items.iter().filter(|i|i.key.kind==Kind::Symbol).count(),"footprints":source.items.iter().filter(|i|i.key.kind==Kind::Footprint).count(),
                "manufacturer_parts":source.items.iter().filter(|i|i.key.kind==Kind::ManufacturerPart).count(),"models":source.items.iter().filter(|i|i.key.kind==Kind::Model).count(),
                "parts":source.items.iter().filter(|i|i.key.kind==Kind::Part).count(),"categories":source.items.iter().filter(|i|i.key.kind==Kind::Category).count()});
            if let Some(git) = &source.git {row["git"] = json!(git);}
            row
        }));
        json!(sources)
    }
}

impl Session {
    /// Share the disposable library catalog with presentation, independently of the open project.
    pub fn libraries(&self) -> &Catalog {
        &self.libraries
    }

    /// Capture the current catalog for a read-only library check without copying its index or project history.
    pub fn library_check_job(&self) -> super::check::Job {
        super::check::Job::new(Arc::clone(&self.libraries))
    }

    /// Adopt a source parsed by a background filesystem worker through the same catalog transaction
    /// as library.load_source. This never changes project revision, dirty state or undo history.
    pub fn install_library_source(&mut self, id: &str, source: Arc<NativeSource>) -> Result<(), CommandError> {
        Arc::make_mut(&mut self.libraries).install(id, source)
    }

    /// Restore cached Git libraries that did not load on their own. Prefer uncontested progress:
    ///
    /// 1. All of them are tried together as one batch on the live catalog. A library that breaks a
    ///    part, symbol category or manufacturer record that already resolves is taken out. When
    ///    members fail to validate on the batch, all of them are taken out at once, together with
    ///    every member that disputes one of them, and the rest is tried once more together. The
    ///    batch is installed as a whole when every member validates on it. Of two members that
    ///    dispute each other, either both stay or both leave, so the batch never chooses one of them.
    /// 2. Each library still left is tried alone on the resulting catalog. It is installed when it
    ///    validates alone and no other library that validates alone in the same pass disputes it.
    /// 3. If neither step installed anything, greedily keep non-disputing libraries in ascending
    ///    source ID order and try that batch. If nothing installs, try descending order instead.
    ///    This is not a maximum-set search. Both orders use the same validation as step 1.
    /// 4. Passes repeat while one installs anything, so a provider restored in one pass lets its
    ///    dependents restore in the next pass of the same call.
    ///
    /// Every library that is not installed stays in `deferred`, and the result says why. Only fully
    /// validated catalogs are published. The project, its pins, the cached snapshots and any
    /// checkout are never touched, and nothing is read from disk or the network. [`GIT_RESTORE_CHECKS`]
    /// bounds the work of one pass.
    pub fn restore_git_sources(&mut self, deferred: &mut BTreeMap<String, Arc<NativeSource>>) -> BTreeMap<String, String> {
        self.restore_git_passes(deferred).0
    }

    /// The restore, the number of passes it ran and the most work one pass did. A pass that does
    /// not end the restore installs at least one library, so `deferred.len()` passes always
    /// suffice; that is the cap on passes.
    fn restore_git_passes(&mut self, deferred: &mut BTreeMap<String, Arc<NativeSource>>) -> (BTreeMap<String, String>, usize, RestoreWork) {
        // Never overwrite a live source already loaded under the same ID (e.g. via library.load_source).
        // Park occupied entries aside for this call so they neither participate in validation nor are
        // permanently lost if the live occupant is later removed.
        let mut occupied = BTreeMap::new();
        let occupied_ids: Vec<_> = deferred.keys().filter(|id| self.libraries.has_available_source(id)).cloned().collect();
        for id in occupied_ids {
            if let Some(source) = deferred.remove(&id) {
                occupied.insert(id, source);
            }
        }
        let mut errors = BTreeMap::new();
        let mut passes = 0;
        let mut busiest = RestoreWork::default();
        let libraries = deferred.len();
        for _ in 0..libraries {
            passes += 1;
            let mut work = RestoreWork::default();
            let mut batch_errors = BTreeMap::new();
            let mut alone_errors = BTreeMap::new();
            let batch = self.restore_git_batch(deferred, &mut batch_errors, &mut work);
            let alone = self.restore_git_alone(deferred, &mut alone_errors, &mut work);
            let progress = batch || alone || self.restore_git_rivals(deferred, &mut work);
            debug_assert!(work.stagings.max(work.validations) <= GIT_RESTORE_CHECKS * libraries, "{work:?}");
            busiest.stagings = busiest.stagings.max(work.stagings);
            busiest.validations = busiest.validations.max(work.validations);
            if !progress || deferred.is_empty() {
                for id in deferred.keys() {
                    let message = match (batch_errors.remove(id), alone_errors.remove(id)) {
                        (Some(joint), Some(alone)) if joint.starts_with("Conflicting") && !alone.starts_with("Conflicting") => {
                            format!("{}; alone: {alone}", joint.trim_end_matches('.'))
                        }
                        (_, Some(alone)) => alone,
                        (Some(joint), None) => joint,
                        (None, None) => continue,
                    };
                    errors.insert(id.clone(), message);
                }
                break;
            }
        }
        errors.retain(|id, _| deferred.contains_key(id));
        deferred.extend(occupied);
        (errors, passes, busiest)
    }

    /// Stage one deferred library on `base`. The catalog can refuse the snapshot itself, or staging
    /// it can break a consumer that resolves in the live catalog. `base` itself is never changed.
    fn git_stage(&self, base: &Catalog, id: &str, source: &Arc<NativeSource>, work: &mut RestoreWork) -> Result<Catalog, Refusal> {
        work.stagings += 1;
        if source.git.is_none() {
            return Err(Refusal::Install("Not a Git snapshot".into()));
        }
        let mut staged = base.clone();
        staged.install_inner(id, source.clone()).map_err(|error| Refusal::Install(error.to_string()))?;
        self.libraries.check_git_consumers("", &staged).map_err(|error| Refusal::Breaks(error.to_string()))?;
        Ok(staged)
    }

    /// Stage `ids` one after another on the live catalog and publish the result once every staged
    /// library validates on it. A library that cannot be staged is left out. When staged libraries
    /// fail to validate, all of them are taken out at once. So is every staged library that disputes,
    /// in either direction, a library taken out this way or refused by the catalog itself (for example
    /// for its size), repeated until no staged library disputes one that left. Validation can miss a
    /// dispute (a field meaning is not compared on a category whose key already conflicts), so this
    /// keeps the batch from choosing between two disputing libraries whatever validation notices. A
    /// library that breaks a live record is not counted: it never validates alone, so it cannot be
    /// chosen. The rest is staged and validated once more and published if every one of them
    /// validates. Otherwise the call publishes nothing, and the libraries that validated in that
    /// second round stay deferred with the name of one that failed beside them.
    ///
    /// The cap is [`GIT_RESTORE_ROUNDS`] rounds. A round stages and validates each id at most once,
    /// puts each id on the dispute worklist at most once and compares it with at most `ids.len()`
    /// staged libraries.
    fn restore_git_together(
        &mut self,
        mut ids: Vec<String>,
        deferred: &mut BTreeMap<String, Arc<NativeSource>>,
        errors: &mut BTreeMap<String, String>,
        work: &mut RestoreWork,
    ) -> bool {
        let mut beside = String::new();
        for _ in 0..GIT_RESTORE_ROUNDS {
            let mut candidate = (*self.libraries).clone();
            let mut staged = Vec::new();
            let mut refused = Vec::new();
            for id in ids {
                match self.git_stage(&candidate, &id, &deferred[&id], work) {
                    Ok(next) => {
                        candidate = next;
                        staged.push(id);
                    }
                    Err(Refusal::Install(error)) => {
                        errors.insert(id.clone(), error);
                        refused.push(id);
                    }
                    Err(Refusal::Breaks(error)) => {
                        errors.insert(id, error);
                    }
                }
            }
            if staged.is_empty() {
                return false;
            }
            let mut failed = BTreeSet::new();
            for id in &staged {
                if let Err(error) = work.validate(&candidate, &deferred[id]) {
                    errors.insert(id.clone(), error.to_string());
                    failed.insert(id.clone());
                }
            }
            // Every library that left this round takes out the staged ones that dispute it.
            let mut left: Vec<String> = failed.iter().chain(&refused).cloned().collect();
            while let Some(id) = left.pop() {
                let dispute = deferred[&id].git_dispute();
                for peer in &staged {
                    if failed.contains(peer) {
                        continue;
                    }
                    if let Some(record) = dispute(&deferred[peer]).or_else(|| deferred[peer].git_dispute()(&deferred[&id])) {
                        errors.insert(peer.clone(), format!("Conflicting {record} in cached library {id}. Refresh or remove one of them."));
                        failed.insert(peer.clone());
                        left.push(peer.clone());
                    }
                }
            }
            if failed.is_empty() {
                self.libraries = Arc::new(candidate);
                deferred.retain(|id, _| !staged.contains(id));
                return true;
            }
            beside = failed.first().cloned().unwrap_or_default();
            staged.retain(|id| !failed.contains(id));
            ids = staged;
        }
        // The second round failed too: the libraries that validated in it stay deferred.
        for id in ids {
            errors.insert(id, format!("Not restored: cached library {beside} failed beside it. Refresh or remove one of them."));
        }
        false
    }

    /// Only break ties after ordinary restore stalls. Each order visits each pair at most once,
    /// checking both directions. Keep the original diagnostics on failure; after publication the
    /// next pass explains exclusions against the actual winners, not a hypothetical subset.
    fn restore_git_rivals(&mut self, deferred: &mut BTreeMap<String, Arc<NativeSource>>, work: &mut RestoreWork) -> bool {
        let mut order: Vec<_> = deferred.keys().cloned().collect();
        for _ in 0..2 {
            let mut picks: Vec<String> = Vec::new();
            for id in &order {
                let source = &deferred[id];
                let dispute = source.git_dispute();
                if !picks.iter().any(|peer| dispute(&deferred[peer]).is_some() || deferred[peer].git_dispute()(source).is_some()) {
                    picks.push(id.clone());
                }
            }
            if picks.len() == order.len() {
                return false; // No disputes: step 1 already tried this set.
            }
            if self.restore_git_together(picks, deferred, &mut BTreeMap::new(), work) {
                return true;
            }
            order.reverse();
        }
        false
    }

    /// Step 1: one batch of every deferred library, without the ones that break a live consumer
    /// and, for a second round, without the ones that fail to validate on the batch.
    fn restore_git_batch(
        &mut self,
        deferred: &mut BTreeMap<String, Arc<NativeSource>>,
        errors: &mut BTreeMap<String, String>,
        work: &mut RestoreWork,
    ) -> bool {
        let ids: Vec<_> = deferred.keys().cloned().collect();
        self.restore_git_together(ids, deferred, errors, work)
    }

    /// Step 2: each deferred library alone on the live catalog. Installs, together, the ones that
    /// validate alone and that no other alone-valid library of this pass disputes.
    fn restore_git_alone(
        &mut self,
        deferred: &mut BTreeMap<String, Arc<NativeSource>>,
        errors: &mut BTreeMap<String, String>,
        work: &mut RestoreWork,
    ) -> bool {
        let mut alone = Vec::new();
        for (id, source) in deferred.iter() {
            let staged = self.git_stage(&self.libraries, id, source, work).map_err(Refusal::message);
            match staged.and_then(|staged| work.validate(&staged, source).map_err(|error| error.to_string())) {
                Ok(()) => alone.push(id.clone()),
                Err(error) => {
                    errors.insert(id.clone(), error);
                }
            }
        }
        let mut picks = Vec::new();
        for id in &alone {
            let dispute = deferred[id].git_dispute();
            if let Some((peer, record)) =
                alone.iter().filter(|peer| *peer != id).find_map(|peer| dispute(&deferred[peer]).map(|record| (peer, record)))
            {
                errors.insert(id.clone(), format!("Conflicting {record} in cached library {peer}. Refresh or remove one of them."));
            } else {
                picks.push(id.clone());
            }
        }
        // Libraries that do not dispute each other validate together; publication checks that anyway.
        !picks.is_empty() && self.restore_git_together(picks, deferred, errors, work)
    }

    /// Override the catalog's total-data budget, so host tests can reach it without loading a GiB.
    #[cfg(feature = "test-budget")]
    pub fn set_library_budget_for_tests(&mut self, bytes: usize) {
        Arc::make_mut(&mut self.libraries).budget = Some(bytes);
    }

    /// Apply an application preference to the disposable catalog, leaving authored history intact.
    pub fn set_builtin_library_enabled(&mut self, library: &str, enabled: bool) -> Result<(), CommandError> {
        Arc::make_mut(&mut self.libraries).set_builtin_enabled(library, enabled).map_err(CommandError::InvalidParams)
    }
    /// Mark a filesystem source unavailable after a failed refresh, preserving pinned projects and
    /// cached revision identity checks while removing that source's items from search/placement.
    pub fn mark_library_unavailable(&mut self, id: &str) {
        Arc::make_mut(&mut self.libraries).mark_unavailable(id);
    }

    /// Execute validated library commands. Adoption, local saves and [`APPLY_LOCAL_FOOTPRINT`]
    /// can edit the project and history; previews do not commit changes.
    /// Revision discovery treats the saved dependency closure as input, so inconsistent pins
    /// are InvalidParams even when the command has no parameter fields.
    pub(crate) fn library_command(&mut self, id: &str, params: &Value) -> Result<Value, CommandError> {
        if matches!(id, AVAILABLE_REVISIONS | PREVIEW_ADOPTION | APPLY_ADOPTION) {
            return updates::adopt::run(self, id, params);
        }
        let command = crate::command(id).ok_or_else(|| CommandError::Unknown(id.into()))?;
        crate::check_params(command, params)?;
        match id {
            PREVIEW_PIN_TABLE => crate::authoring::pin_table::preview_from_params(params).map_err(CommandError::InvalidParams),
            GENERATE_SYMBOL_FROM_PIN_TABLE => crate::authoring::pin_table::generate_from_params(params).map_err(CommandError::InvalidParams),
            PREVIEW_BSDL => crate::authoring::pin_table::bsdl::preview_from_params(params, &self.libraries).map_err(CommandError::InvalidParams),
            CHECK_LAND_PATTERN_DEVIATION => {
                crate::board::land_pattern::deviation::check_from_params(params, &self.libraries).map_err(CommandError::InvalidParams)
            }
            GENERATE_LAND_PATTERN_FOOTPRINT => {
                crate::board::land_pattern::generate::generate_from_params(params).map_err(CommandError::InvalidParams)
            }
            LAND_PATTERN_PRESETS => crate::board::land_pattern::presets::list().map_err(CommandError::InvalidParams),
            PREVIEW_PIN_REMAP => {
                let fail = CommandError::InvalidParams;
                let item = crate::authoring::Item::decode(&serde_json::to_vec(&params["item"]).map_err(|e| fail(e.to_string()))?).map_err(fail)?;
                let pins = crate::authoring::remap::decode(&params["pins"]).map_err(fail)?;
                let source_revision = params
                    .get("base_revision")
                    .map(|value| {
                        crate::authoring::remap::Scalar::BaseRevision
                            .parse(value)
                            .and_then(|revision| u32::try_from(revision).map_err(|error| error.to_string()))
                    })
                    .transpose()
                    .map_err(fail)?;
                crate::authoring::remap::preview(&item, &pins, source_revision, self.project(), Some(self.libraries())).map_err(fail)
            }
            PREPARE_PART_PUBLICATION => {
                let fail = CommandError::InvalidParams;
                let record: crate::part_authoring::Record = serde_json::from_value(params["record"].clone()).map_err(|e| fail(e.to_string()))?;
                let documents: Documents = serde_json::from_value(params["documents"].clone()).map_err(|e| fail(e.to_string()))?;
                let destination = NativeSource::load(&documents).map_err(fail)?;
                if !destination.problems().is_empty() {
                    return Err(fail(destination.problems().join("\n")));
                }
                let reference = record.reference();
                let latest = destination
                    .items()
                    .iter()
                    .filter(|item| item.key.kind == record.kind() && item.key.id == reference.id)
                    .map(|item| item.key.revision)
                    .max()
                    .unwrap_or(0)
                    .max(self.libraries.highest_revision(destination.library(), record.kind(), &reference.id));
                crate::part_authoring::prepare_record(
                    &record,
                    &self.libraries,
                    documents.get("library.json").ok_or_else(|| fail("Missing library manifest".into()))?,
                    latest,
                    params["base_revision"].as_u64().map(|n| n as u32),
                    params["allow_older"] == true,
                    params["copy"] == true,
                )
                .and_then(|prepared| prepared.in_library(&destination).map(|prepared| prepared.inspect()))
                .map_err(fail)
            }
            PREPARE_CATEGORY_PUBLICATION => {
                let fail = CommandError::InvalidParams;
                let category: super::parts::Category = serde_json::from_value(params["category"].clone()).map_err(|e| fail(e.to_string()))?;
                let documents: Documents = serde_json::from_value(params["documents"].clone()).map_err(|e| fail(e.to_string()))?;
                let base = params
                    .get("base_revision")
                    .and_then(Value::as_u64)
                    .map(|revision| u32::try_from(revision).map_err(|e| fail(e.to_string())))
                    .transpose()?;
                super::category_publication::prepare(&category, &documents, &self.libraries, base).map(|prepared| prepared.inspect()).map_err(fail)
            }
            PREPARE_MODEL_IMPORT => super::model_import::execute(params, &self.libraries).map_err(CommandError::InvalidParams),
            PREPARE_PUBLICATION => {
                let fail = CommandError::InvalidParams;
                let item = crate::authoring::Item::decode(&serde_json::to_vec(&params["item"]).map_err(|e| fail(e.to_string()))?).map_err(fail)?;
                let documents: Documents = serde_json::from_value(params["documents"].clone()).map_err(|e| fail(e.to_string()))?;
                let destination = NativeSource::load(&documents).map_err(fail)?;
                let kind = if item.kind == crate::authoring::Kind::Symbol { Kind::Symbol } else { Kind::Footprint };
                let latest = destination
                    .items()
                    .iter()
                    .filter(|record| record.key.kind == kind && record.key.id == item.id)
                    .map(|record| record.key.revision)
                    .max()
                    .unwrap_or(0)
                    .max(self.libraries.highest_revision(destination.library(), kind, &item.id));
                if params["copy"] == true {
                    return crate::authoring::publishing::prepare_copy(
                        Arc::new(item),
                        documents.get("library.json").ok_or_else(|| fail("Missing library manifest".into()))?,
                    )
                    .and_then(|prepared| prepared.in_library(&destination).map(|prepared| prepared.inspect()))
                    .map_err(fail);
                }
                crate::authoring::publishing::prepare(
                    Arc::new(item),
                    documents.get("library.json").ok_or_else(|| fail("Missing library manifest".into()))?,
                    latest,
                    params["base_revision"].as_u64().map(|n| n as u32),
                    params["allow_older"] == true,
                )
                .and_then(|prepared| prepared.in_library(&destination).map(|prepared| prepared.inspect()))
                .map_err(fail)
            }
            LOAD => {
                let documents: Documents =
                    serde_json::from_value(params["documents"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                let source = NativeSource::load(&documents).map_err(CommandError::InvalidParams)?;
                self.install_library_source(params["source"].as_str().unwrap_or_default(), Arc::new(source))?;
                Ok(self.libraries.inspect())
            }
            REMOVE => {
                Arc::make_mut(&mut self.libraries).remove(params["source"].as_str().unwrap_or_default()).map_err(CommandError::InvalidParams)?;
                Ok(self.libraries.inspect())
            }
            LIST => Ok(self.libraries.inspect()),
            lifecycle::LOOKUP => self.lookup_lifecycle(params),
            SAVE_PROJECT_ITEM => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Draft {
                    owner: uuid::Uuid,
                    base: Option<Key>,
                    kind: Kind,
                    body: Value,
                }
                self.check_revision(params)?;
                let draft: Draft = serde_json::from_value(params["draft"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                let key = self.commit_import_item(draft.owner, draft.base.as_ref(), draft.kind, draft.body).map_err(CommandError::InvalidParams)?;
                Ok(json!({"revision":self.revision(),"key":key}))
            }
            WHERE_USED => {
                let kind = serde_json::from_value(params["kind"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
                let key = Key {
                    library: params["library"].as_str().unwrap_or_default().into(),
                    kind,
                    id: params["definition"].as_str().unwrap_or_default().into(),
                    revision: params["definition_revision"].as_u64().and_then(|revision| u32::try_from(revision).ok()).unwrap_or_default(),
                };
                serde_json::to_value(self.library_where_used(&key)?).map_err(|error| CommandError::InvalidParams(error.to_string()))
            }
            PREVIEW_FOOTPRINT_REVISION => {
                let project = self.project.as_ref().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
                updates::preview_footprint(project, &self.libraries, self.revision(), params)
            }
            PREVIEW_LOCAL_FOOTPRINT | APPLY_LOCAL_FOOTPRINT => local_footprint::run(self, params, id == APPLY_LOCAL_FOOTPRINT),
            PREVIEW_LOCAL_SYMBOL | APPLY_LOCAL_SYMBOL => local_symbol::run(self, params, id == APPLY_LOCAL_SYMBOL),
            PARSE_QUANTITY => {
                let quantity: super::parts::Quantity =
                    serde_json::from_value(params["quantity"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
                let value = quantity
                    .parse(params["value"].as_str().unwrap_or_default())
                    .map(super::parts::Value::from)
                    .map_err(CommandError::InvalidParams)?;
                serde_json::to_value(value).map_err(|error| CommandError::InvalidParams(error.to_string()))
            }
            RESOLVE_PART | PART_PIN_MAP => {
                let reference = Reference {
                    library: params["library"].as_str().unwrap_or_default().into(),
                    id: params["definition"].as_str().unwrap_or_default().into(),
                    revision: params["definition_revision"]
                        .as_u64()
                        .and_then(|revision| u32::try_from(revision).ok())
                        .ok_or_else(|| CommandError::InvalidParams("Invalid part revision.".into()))?,
                };
                let part = self.libraries.resolve_part(&reference).map_err(CommandError::InvalidParams)?;
                if id == PART_PIN_MAP {
                    let package = params.get("package").and_then(Value::as_str).unwrap_or_default();
                    let map = part.pin_map(package).map_err(CommandError::InvalidParams)?;
                    serde_json::to_value(map).map_err(|error| CommandError::InvalidParams(error.to_string()))
                } else {
                    Ok(part.inspect())
                }
            }
            REVIEW_PACKAGE_MAP => {
                let has_record = params.get("record").is_some();
                let has_ref_any =
                    params.get("library").is_some() || params.get("definition").is_some() || params.get("definition_revision").is_some();
                if has_record == has_ref_any {
                    return Err(CommandError::InvalidParams("Provide either `record` or `library` + `definition` + `definition_revision`.".into()));
                }
                let package_filter = params.get("package").and_then(Value::as_str);
                let part = if let Some(record_value) = params.get("record") {
                    let record: crate::part_authoring::Record =
                        serde_json::from_value(record_value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
                    match record {
                        crate::part_authoring::Record::Part(part) => Arc::new(part),
                        crate::part_authoring::Record::Orderable(_) => {
                            return Err(CommandError::InvalidParams("Expected a generic part record, not an orderable manufacturer part.".into()));
                        }
                    }
                } else {
                    let library =
                        params.get("library").and_then(Value::as_str).ok_or_else(|| CommandError::InvalidParams("Missing `library`.".into()))?;
                    let definition = params
                        .get("definition")
                        .and_then(Value::as_str)
                        .ok_or_else(|| CommandError::InvalidParams("Missing `definition`.".into()))?;
                    let revision = params
                        .get("definition_revision")
                        .and_then(Value::as_u64)
                        .and_then(|revision| u32::try_from(revision).ok())
                        .ok_or_else(|| CommandError::InvalidParams("Missing or invalid `definition_revision`.".into()))?;
                    let reference = Reference { library: library.into(), id: definition.into(), revision };
                    self.libraries
                        .exact(&reference, Kind::Part)
                        .and_then(|item| item.part().ok_or_else(|| "Expected a part record.".to_owned()))
                        .map_err(CommandError::InvalidParams)?
                };
                self.libraries.review_part_packages(&part, package_filter)
            }
            READ_SYMBOL => self.read_symbol(params),
            COMPARE_PARTS => {
                let invalid = |error: serde_json::Error| CommandError::InvalidParams(error.to_string());
                let keys: Vec<Key> = serde_json::from_value(params["candidates"].clone()).map_err(invalid)?;
                let requirements = match params.get("requirements") {
                    Some(requirements) => serde_json::from_value(requirements.clone()).map_err(invalid)?,
                    None => BTreeMap::new(),
                };
                let present = match params.get("present") {
                    Some(present) => serde_json::from_value(present.clone()).map_err(invalid)?,
                    None => BTreeSet::new(),
                };
                compare::compare(&self.libraries, &keys, &requirements, &present).map_err(CommandError::InvalidParams)
            }
            SEARCH => {
                let query = params["query"].as_str().unwrap_or_default().trim().to_lowercase();
                let kind = params
                    .get("kind")
                    .map(|kind| serde_json::from_value::<Kind>(kind.clone()))
                    .transpose()
                    .map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                let matches =
                    if params["include_older"] == true { self.libraries.search_revisions(&query, kind) } else { self.libraries.search(&query, kind) };
                let items: Vec<_> = matches
                    .into_iter()
                    .map(|(source, item)| {
                        let mut value = item.inspect();
                        value["source"] = json!(source);
                        if let Some(part) = item.part()
                            && let Ok(resolved) = self.libraries.resolve_part(&part.reference())
                        {
                            value["digest"] = json!(part_digest(resolved));
                        }
                        if let Some(part) = item.part() {
                            value["resolution"] = match self.libraries.resolve_part(&part.reference()) {
                                Ok(_) => json!({"status":"resolved"}),
                                Err(error) => json!({"status":"unresolved","reason":error}),
                            };
                        }
                        value
                    })
                    .collect();
                Ok(json!(items))
            }
            super::check::CHECK => super::check::execute(params, &self.libraries, None),
            _ => Err(CommandError::Unknown(id.into())),
        }
    }
}

#[cfg(test)]
mod tests;
