//! Schematic symbol libraries. A library is a folder with a `library.json` manifest and one
//! versioned JSON file per symbol in `symbols/`; see `docs/libraries/symbol-library.md` for the format.
//! Symbols describe only what the schematic draws and connects. Layout footprints are separate
//! definitions in their own libraries, linked to a symbol by assignment, so nothing here names
//! a footprint or a pad.
//!
//! The starter library in `libraries/basic-components` is embedded at build time, so the desktop and
//! browser builds offer the same parts without reading the file system.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(test)]
use crate::schematic::GRID_NM;
use crate::schematic::{
    ElectricalType, PinDefinition, Point, Shape, SwapGroups, SymbolDefinition, SymbolUnit, TextAlign, check_value, legacy_pin_offset,
};

#[cfg(test)]
mod bundled_tests;
pub mod category_publication;
pub mod check;
#[cfg(test)]
mod compare_tests;
pub(crate) mod compatibility;
pub mod file_names;
pub mod filter;
pub mod model_import;
pub mod parts;
pub mod revision_change;
pub mod sources;
#[cfg(test)]
mod symbol_source_tests;
#[cfg(test)]
use crate::schematic::PIN_OFFSET_NM;

#[cfg(test)]
mod basic_components_files {
    use std::sync::LazyLock;
    pub const MANIFEST: &str = include_str!("../../../libraries/basic-components/library.json");
    pub static SYMBOLS: LazyLock<Vec<(&str, &str)>> = LazyLock::new(|| {
        super::bundled_files::LIBRARIES
            .iter()
            .find(|(id, _)| *id == "basic-components")
            .into_iter()
            .flat_map(|(_, files)| files.iter())
            .filter_map(|(path, text)| path.strip_prefix("symbols/").map(|name| (name, *text)))
            .collect()
    });
}

mod bundled_files {
    include!(concat!(env!("OUT_DIR"), "/bundled_libraries.rs"));
}

/// Only compiled assets whose digest and size match the supplied record.
pub fn bundled_model_bytes(record: &parts::ModelRecord) -> Option<std::sync::Arc<[u8]>> {
    use sha2::{Digest, Sha256};
    use std::sync::{Arc, LazyLock};
    type Assets = std::collections::BTreeMap<(&'static str, &'static str), Arc<[u8]>>;
    static ASSETS: LazyLock<Assets> = LazyLock::new(|| {
        bundled_files::MODELS
            .iter()
            .filter(|(_, hash, bytes)| format!("{:x}", Sha256::digest(bytes)) == *hash)
            .map(|(library, hash, bytes)| ((*library, *hash), Arc::from(*bytes)))
            .collect()
    });
    ASSETS.get(&(record.library.as_str(), record.geometry.sha256.as_str())).filter(|b| b.len() as u64 == record.geometry.size_bytes).cloned()
}

/// Embedded delivery only: each registration uses the same documents as a native folder.
pub fn bundled_documents() -> impl Iterator<Item = (&'static str, sources::Documents)> {
    bundled_files::LIBRARIES.iter().map(|(id, files)| (*id, files.iter().map(|(path, text)| ((*path).into(), (*text).into())).collect()))
}

/// The symbol file format this build reads.
pub const SYMBOL_FORMAT: &str = "pcbcraft-symbol/1";
/// Native definitions carrying explicit electrical semantics or instance defaults.
pub const SYMBOL_FORMAT_V2: &str = "pcbcraft-symbol/2";
/// Native symbols with an explicit default typed category/primary-value binding.
pub const SYMBOL_FORMAT_V3: &str = "pcbcraft-symbol/3";

/// Native symbols with independently placeable units sharing one logical terminal table.
pub const SYMBOL_FORMAT_V4: &str = "pcbcraft-symbol/4";
/// Current native symbol write format, with optional alternate functions on logical terminals.
pub const SYMBOL_FORMAT_V5: &str = "pcbcraft-symbol/5";
/// Native symbols with exact nanometer pin geometry and units that may have no terminals.
pub const SYMBOL_FORMAT_V6: &str = "pcbcraft-symbol/6";
/// Distinct terminals in one unit can share an exact electrical contact.
pub const SYMBOL_FORMAT_V7: &str = "pcbcraft-symbol/7";
/// Pins, lead ends and drawings may sit up to 500 mm from the origin instead of 100 mm.
pub const SYMBOL_FORMAT_V8: &str = "pcbcraft-symbol/8";
/// Format 8 plus an optional per-symbol `source` provenance record, as footprints and parts carry.
pub const SYMBOL_FORMAT_V9: &str = "pcbcraft-symbol/9";
/// Native symbol definitions with an optional explicit simulation model binding.
pub const SYMBOL_FORMAT_V10: &str = "pcbcraft-symbol/10";
/// Native symbol definitions with semiconductor models and ordered terminal mappings.
pub const SYMBOL_FORMAT_V11: &str = "pcbcraft-symbol/11";
/// Format 11 (and optional format 12 swap groups) for a saved Project-only symbol, which also records its exact origin address and revision.
pub const SYMBOL_FORMAT_V13: &str = "pcbcraft-symbol/13";

/// Solver-independent identity of a supported schematic primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimulationModel {
    VoltageSource,
    CurrentSource,
    Resistor,
    Capacitor,
    Diode,
    Npn,
    Pnp,
}

impl SimulationModel {
    /// Whether this primitive has instance-authored independent source settings.
    pub fn is_source(self) -> bool {
        matches!(self, Self::VoltageSource | Self::CurrentSource)
    }

    /// Number of logical terminals in model order.
    pub fn terminal_count(self) -> usize {
        match self {
            Self::Npn | Self::Pnp => 3,
            _ => 2,
        }
    }

    /// The SPICE element prefix and .MODEL type for semiconductor devices.
    pub fn semiconductor(self) -> Option<(char, &'static str)> {
        match self {
            Self::Diode => Some(('D', "D")),
            Self::Npn => Some(('Q', "NPN")),
            Self::Pnp => Some(('Q', "PNP")),
            _ => None,
        }
    }
}

/// Ordered logical terminal IDs and reusable device parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationBinding {
    pub model: SimulationModel,
    pub terminals: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, String>,
}

/// Resolve legacy shipped models before a Project-only fork replaces their identity.
/// From format 10 onward, only an explicit binding selects a model.
pub fn simulation_binding(definition: &SymbolDefinition) -> Option<SimulationBinding> {
    if definition.format_version >= 10 {
        return definition.simulation.clone();
    }
    let model = match (definition.library.as_str(), definition.id.as_str(), definition.revision()) {
        ("simulation", "voltage-source", 1) | ("simulation-demo", "voltage-pulse", 1) => SimulationModel::VoltageSource,
        ("simulation", "current-source", 1) => SimulationModel::CurrentSource,
        ("basic-components", "resistor" | "resistor-iec", _) => SimulationModel::Resistor,
        ("basic-components", "capacitor", _) => SimulationModel::Capacitor,
        _ => return None,
    };
    Some(SimulationBinding { model, terminals: vec!["1".into(), "2".into()], parameters: BTreeMap::new() })
}

pub const MAX_SIMULATION_PARAMETERS: usize = 128;

/// Model parameters admit only names and finite SPICE scalars.
pub fn validate_simulation_parameters(parameters: &BTreeMap<String, String>) -> Result<(), String> {
    let mut names = BTreeSet::new();
    if parameters.len() > MAX_SIMULATION_PARAMETERS {
        return Err(format!("A semiconductor model supports at most {MAX_SIMULATION_PARAMETERS} parameters."));
    }
    for (name, value) in parameters {
        if name.len() > 32
            || !name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || !names.insert(name.to_ascii_lowercase())
        {
            return Err(format!("Invalid or repeated simulation model parameter {name:?}."));
        }
        if value.len() > 64 || crate::schematic::source::scalar(value).is_err() {
            return Err(format!("Simulation model parameter {name} needs a finite SPICE scalar."));
        }
    }
    Ok(())
}

/// Native symbols with explicit groups of interchangeable pins or gates.
pub const SWAP_GROUP_FORMAT: &str = "pcbcraft-symbol/12";
pub(crate) const SWAP_GROUP_FORMAT_VERSION: u8 = 12;

/// Electrical roles survive copying and never follow from an item or library name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Behavior {
    /// Name this terminal globally using the placed component's Value.
    Power { terminal: String },
}

/// Initial fields and appearance for any native symbol; placed instances remain editable.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    pub metadata: crate::schematic::fields::Metadata,
    pub field_layout: crate::schematic::fields::Layouts,
}

/// The library manifest format this build reads.
pub const LIBRARY_FORMAT: &str = "pcbcraft-library/1";

/// Most strokes in one symbol drawing.
pub(crate) const MAX_SHAPES: usize = 256;
/// Most points in one polyline.
const MAX_POINTS: usize = 64;
/// How far pins, lead ends and drawings may reach from the symbol's center on either axis in
/// formats 1–7, in nanometers.
pub(crate) const MAX_DRAWING_NM: i64 = 100_000_000;
/// The same reach in format 8: half the distance from the sheet's center to its edge.
pub(crate) const MAX_WIDE_REACH_NM: i64 = 500_000_000;

/// How far a symbol's pins, lead ends and drawings may sit from its center on either axis, in
/// nanometers: [`MAX_DRAWING_NM`] up to format 7 and [`MAX_WIDE_REACH_NM`] from format 8.
pub(crate) const fn symbol_reach_nm(format_version: u8) -> i64 {
    if format_version >= 8 { MAX_WIDE_REACH_NM } else { MAX_DRAWING_NM }
}
/// Most terminals in one symbol, and so in one part's terminal-to-pad map. Legacy units
/// have only 441 grid positions for pin appearances, while exact units allow more.
pub(crate) const MAX_TERMINALS: usize = 1024;
/// Longest text label in a drawing, in characters.
const MAX_LABEL: usize = 16;

/// A loaded symbol library: its identity and license from the manifest, the symbols that passed
/// every check in file-name order, and a message for each file that didn't.
#[derive(Debug)]
pub struct Library {
    pub id: String,
    pub name: String,
    pub license: String,
    symbols: Vec<Arc<SymbolDefinition>>,
    revisions: Vec<Arc<SymbolDefinition>>,
    problems: Vec<String>,
}

static BASIC_COMPONENTS: LazyLock<Library> = LazyLock::new(|| {
    let files = bundled_files::LIBRARIES.iter().find(|(id, _)| *id == "basic-components").map(|(_, files)| *files).unwrap_or_default();
    let manifest = files.iter().find(|(path, _)| *path == "library.json").map(|(_, text)| *text).unwrap_or_default();
    let symbols: Vec<_> = files.iter().filter_map(|(path, text)| path.strip_prefix("symbols/").map(|path| (path, *text))).collect();
    Library::load(manifest, &symbols)
});

/// The Basic components library shipped with PCBcraft.
pub fn basic_components() -> &'static Library {
    &BASIC_COMPONENTS
}

impl Library {
    /// Read a manifest and its symbol files, given as (file name, contents) pairs. A file that
    /// fails a check, or repeats an earlier symbol's ID and revision, is left out and named in
    /// [`Self::problems`], so one bad file never hides the rest of the library.
    /// The newest revision of each ID is offered for placement; older revisions remain available
    /// for reopening projects without changing their drawings or terminal positions.
    pub fn load(manifest: &str, files: &[(&str, &str)]) -> Self {
        let mut problems = Vec::new();
        let (id, name, license) = match parse_manifest(manifest) {
            Ok(manifest) => (manifest.id, manifest.name, manifest.license),
            Err(error) => {
                problems.push(format!("library.json: {error}"));
                (String::new(), String::new(), String::new())
            }
        };
        let mut ids = BTreeSet::new();
        let mut symbols: Vec<Arc<SymbolDefinition>> = Vec::with_capacity(files.len());
        let mut revisions = Vec::new();
        for (file, text) in files {
            match parse_symbol(text) {
                Ok(mut symbol) if ids.insert((symbol.id.clone(), symbol.revision)) => {
                    symbol.library.clone_from(&id);
                    let mut symbol = Arc::new(symbol);
                    if let Some(current) = symbols.iter_mut().find(|current| current.id == symbol.id) {
                        if symbol.revision > current.revision {
                            std::mem::swap(current, &mut symbol);
                        }
                        revisions.push(symbol);
                    } else {
                        symbols.push(symbol);
                    }
                }
                Ok(symbol) => problems.push(format!("{file}: another symbol already has the ID {} at revision {}", symbol.id, symbol.revision)),
                Err(error) => problems.push(format!("{file}: {error}")),
            }
        }
        Self { id, name, license, symbols, revisions, problems }
    }

    /// The latest revision of each loaded symbol, ordered by the first file for that ID.
    pub fn symbols(&self) -> &[Arc<SymbolDefinition>] {
        &self.symbols
    }

    /// The latest loaded revision of exactly this ID, for new placements.
    pub fn symbol(&self, id: &str) -> Option<&Arc<SymbolDefinition>> {
        self.symbols.iter().find(|symbol| symbol.id == id)
    }

    /// Resolve the exact revision pinned in a project without upgrading its geometry.
    pub fn symbol_revision(&self, id: &str, revision: u32) -> Option<&Arc<SymbolDefinition>> {
        self.symbols.iter().chain(&self.revisions).find(|symbol| symbol.id == id && symbol.revision == revision)
    }

    /// One message per manifest or symbol file that was left out, naming the file and the reason.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ManifestFile {
    #[allow(dead_code, reason = "checked before the rest of the manifest is read")]
    format: String,
    pub(super) id: String,
    pub(super) name: String,
    pub(super) license: String,
}

/// Read a library manifest after checking its format, ID, name and license text.
pub(super) fn parse_manifest(text: &str) -> Result<ManifestFile, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| format!("invalid library JSON: {error}"))?;
    let manifest: ManifestFile = serde_json::from_value(versioned(value, LIBRARY_FORMAT, "library")?).map_err(|error| error.to_string())?;
    check_id(&manifest.id)?;
    check_text("name", &manifest.name, 64)?;
    check_text("license", &manifest.license, 128)?;
    Ok(manifest)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SymbolFile {
    #[allow(dead_code, reason = "checked before the rest of the file is read")]
    format: String,
    id: String,
    revision: u32,
    name: String,
    reference_prefix: String,
    default_value: String,
    #[serde(default)]
    behavior: Option<Behavior>,
    #[serde(default)]
    defaults: Option<Defaults>,
    #[serde(default)]
    category: Option<parts::CategoryBinding>,
    #[serde(default)]
    source: Option<crate::board::definition::Source>,
    #[serde(default, deserialize_with = "crate::persistence::present")]
    simulation: Option<SimulationBinding>,
    #[serde(default)]
    swap_groups: SwapGroups,
    terminals: Vec<TerminalFile>,
    units: Vec<UnitFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminalFile {
    id: String,
    #[serde(default)]
    name: Option<String>,
    electrical_type: ElectricalType,
    #[serde(default, deserialize_with = "alternate_list")]
    alternates: Option<Vec<crate::schematic::AlternatePinFunction>>,
    #[serde(default, deserialize_with = "crate::persistence::present")]
    internal_pull: Option<crate::schematic::InternalPull>,
    #[serde(default, deserialize_with = "crate::persistence::present")]
    pull_resistance_range: Option<crate::schematic::PullResistanceRange>,
}

/// Preserve omission so older symbol envelopes can reject a present list.
fn alternate_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Vec<crate::schematic::AlternatePinFunction>>, D::Error> {
    authored_alternates(d).map(Some)
}

/// A present list must contain one to sixteen unique, bounded names.
pub(crate) fn authored_alternates<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<crate::schematic::AlternatePinFunction>, D::Error> {
    let items = Vec::<crate::schematic::AlternatePinFunction>::deserialize(d)?;
    let mut names = BTreeSet::new();
    if items.is_empty()
        || items.len() > crate::pin_functions::MAX_ALTERNATES
        || items.iter().any(|item| !crate::pin_functions::valid_name(&item.name) || !names.insert(&item.name))
    {
        return Err(serde::de::Error::custom("Expected a nonempty bounded list of uniquely named alternate pin functions."));
    }
    Ok(items)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitFile {
    id: String,
    drawing: Vec<ShapeFile>,
    pins: Vec<PinFile>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ShapeFile {
    Graphic { graphic: crate::library_graphics::Graphic },
    Line { from_nm: [i64; 2], to_nm: [i64; 2] },
    Polyline { points_nm: Vec<[i64; 2]> },
    Rect { min_nm: [i64; 2], max_nm: [i64; 2] },
    Circle { center_nm: [i64; 2], radius_nm: i64 },
    Text { at_nm: [i64; 2], text: String, align: TextAlign },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PinFile {
    terminal: String,
    at_nm: [i64; 2],
    #[serde(default)]
    appearance: Option<crate::schematic::PinAppearance>,
}

/// Parse and check one symbol file.
///
/// The file must use one of formats 1–12 with no unknown fields.
/// Version 2 validates explicit electrical roles and instance defaults; version 3 adds an explicit category binding.
/// A symbol has up to 1,024 logical terminals, each with a unique ID of 1 to 8 letters, digits, `+`, `-` or `_`.
/// Formats 1–3 contain one unit; formats 4–12 support up to 32 units sharing the logical terminal table.
/// Format 5 adds alternate functions. Each unit has at most one appearance per terminal.
/// Formats 1–5 require a nonempty unit and pins on the 1.27 mm grid within 12.7 mm of the origin.
/// Format 6 permits pinless units and exact pin coordinates within 100 mm of the origin.
/// Format 7 allows multiple terminals in one unit to share a position and electrical contact.
/// Format 8 widens the reach of pins, lead ends and drawings from 100 mm to 500 mm.
/// Format 9 keeps format 8 and adds an optional `source` provenance record, validated as a
/// footprint's; earlier formats refuse the field.
/// Format 12 is format 11 plus required authored swap groups, checked against the logical terminals
/// and unit drawings.
/// Drawings have at most 256 strokes within
/// that reach of the center. Errors name the first problem found.
pub fn parse_symbol(text: &str) -> Result<SymbolDefinition, String> {
    let value = parse_symbol_json(text.as_bytes()).map_err(|error| format!("invalid symbol JSON: {error}"))?;
    parse_symbol_mode(value, false, false)
}

/// Parse standalone and pinned symbol JSON without letting map normalization hide duplicate
/// swap declarations. The typed pass leaves unrelated fields for the version-aware reader.
pub(crate) fn parse_symbol_json(bytes: &[u8]) -> Result<Value, String> {
    #[derive(Deserialize)]
    struct Declaration<'a> {
        #[serde(borrow)]
        swap_groups: Option<&'a serde_json::value::RawValue>,
    }
    let declaration: Declaration<'_> = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if let Some(raw) = declaration.swap_groups
        && let Err(error) = serde_json::from_str::<SwapGroups>(raw.get())
    {
        // Keep the specific shape diagnostics, but never accept a failed typed parse.
        let shape = serde_json::from_str(raw.get()).map_err(|error| error.to_string())?;
        validate_swap_groups_json(&shape)?;
        return Err(error.to_string());
    }
    serde_json::from_slice(bytes).map_err(|error| error.to_string())
}

/// Validate raw JSON shape for `swap_groups` so both symbol and editable-item decoders reject
/// empty objects, positional arrays, and explicit empty `pins`/`gates` arrays before typed deserialization.
pub(crate) fn validate_swap_groups_json(swap_groups: &Value) -> Result<(), String> {
    let Some(object) = swap_groups.as_object() else {
        return Err("`swap_groups` must be an object".into());
    };
    if object.is_empty() {
        return Err("the swap-group format requires at least one declared group".into());
    }
    if let Some(pins) = object.get("pins") {
        let Some(groups) = pins.as_array() else {
            return Err("`swap_groups.pins` must be an array".into());
        };
        if groups.is_empty() {
            return Err("`swap_groups.pins` must contain at least one group when present".into());
        }
    }
    if let Some(gates) = object.get("gates") {
        let Some(groups) = gates.as_array() else {
            return Err("`swap_groups.gates` must be an array".into());
        };
        if groups.is_empty() {
            return Err("`swap_groups.gates` must contain at least one group when present".into());
        }
        for group in groups {
            if let Some(members) = group.as_array()
                && members.iter().any(|member| !member.is_object())
            {
                return Err("each gate swap group member must be an object".into());
            }
        }
    }
    Ok(())
}

/// Legacy drafts may temporarily have no pins. Format 6 also allows published pinless units.
/// Format 13 is reserved for a saved Project-only symbol with validated origin provenance.
/// More than [`MAX_TERMINALS`] terminals is refused with the limit and the count.
fn parse_symbol_mode(value: Value, draft: bool, project_origin: bool) -> Result<SymbolDefinition, String> {
    let format_version = match value["format"].as_str() {
        Some(SYMBOL_FORMAT) => 1,
        Some(SYMBOL_FORMAT_V2) => 2,
        Some(SYMBOL_FORMAT_V3) => 3,
        Some(SYMBOL_FORMAT_V4) => 4,
        Some(SYMBOL_FORMAT_V5) => 5,
        Some(SYMBOL_FORMAT_V6) => 6,
        Some(SYMBOL_FORMAT_V7) => 7,
        Some(SYMBOL_FORMAT_V8) => 8,
        Some(SYMBOL_FORMAT_V10) => 10,
        Some(SYMBOL_FORMAT_V11) => 11,
        Some(SYMBOL_FORMAT_V9) => 9,
        Some(SWAP_GROUP_FORMAT) => SWAP_GROUP_FORMAT_VERSION,
        Some(SYMBOL_FORMAT_V13) if project_origin => 13,
        Some(SYMBOL_FORMAT_V13) => return Err("pcbcraft-symbol/13 requires saved Project-only origin provenance".into()),
        _ => return Err("unsupported symbol format".into()),
    };
    if format_version == 1 && (value.get("behavior").is_some() || value.get("defaults").is_some()) {
        return Err("electrical behavior and defaults require pcbcraft-symbol/2".into());
    }
    if format_version < 3 && value.get("category").is_some() {
        return Err("default category bindings require pcbcraft-symbol/3".into());
    }
    if let Some(source) = value.get("source") {
        if format_version < 9 {
            return Err("source provenance requires pcbcraft-symbol/9".into());
        }
        if source.is_null() {
            return Err("Omit source provenance when a symbol has no source.".into());
        }
    }
    if format_version < 10 && value.get("simulation").is_some() {
        return Err("simulation bindings require pcbcraft-symbol/10".into());
    }
    if format_version < 11 && value["simulation"].get("parameters").is_some() {
        return Err("Simulation model parameters require pcbcraft-symbol/11.".into());
    }
    if let Some(swap_groups) = value.get("swap_groups") {
        if format_version < SWAP_GROUP_FORMAT_VERSION {
            return Err(format!("swap groups require {SWAP_GROUP_FORMAT}"));
        }
        validate_swap_groups_json(swap_groups)?;
    }
    // Serde also accepts positional arrays for structs and tagged objects for unit
    // variants. The published terminal format only accepts these named JSON shapes.
    if let Some(terminals) = value["terminals"].as_array() {
        for terminal in terminals {
            if terminal.get("internal_pull").is_some_and(|pull| !pull.is_string()) {
                return Err("internal_pull must be a string".into());
            }
            if terminal.get("pull_resistance_range").is_some_and(|range| !range.is_object()) {
                return Err("pull_resistance_range must be an object".into());
            }
        }
    }
    let file: SymbolFile = serde_json::from_value(value).map_err(|error| error.to_string())?;
    if format_version == SWAP_GROUP_FORMAT_VERSION && file.swap_groups.is_empty() {
        return Err("the swap-group format requires at least one declared group".into());
    }
    if format_version == 3 && file.category.is_none() {
        return Err("pcbcraft-symbol/3 requires an explicit category binding".into());
    }
    if let Some(category) = &file.category {
        category.validate()?;
    }
    if let Some(source) = &file.source {
        source.validate()?;
    }
    if let Some(defaults) = &file.defaults {
        defaults.metadata.validate()?;
        crate::schematic::fields::validate_layouts(&defaults.field_layout, &defaults.metadata)?;
    }
    if let Some(Behavior::Power { terminal }) = &file.behavior
        && !file.terminals.iter().any(|pin| pin.id == *terminal)
    {
        return Err("power behavior must name an existing terminal".into());
    }
    check_id(&file.id)?;
    if file.revision == 0 {
        return Err("`revision` must be 1 or more".to_owned());
    }
    check_text("name", &file.name, 64)?;
    if !(1..=4).contains(&file.reference_prefix.len()) || !file.reference_prefix.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err("`reference_prefix` must be 1 to 4 capital letters".to_owned());
    }
    check_value(&file.default_value).map_err(|error| error.replace("`value`", "`default_value`"))?;
    crate::limits::check("terminals", MAX_TERMINALS, file.terminals.len())?;
    if !draft && format_version < 6 && file.terminals.is_empty() {
        return Err(format!("a symbol has 1 to {MAX_TERMINALS} terminals, not {}", file.terminals.len()));
    }
    if format_version < 5 && file.terminals.iter().any(|terminal| terminal.alternates.is_some()) {
        return Err("Alternate pin functions require pcbcraft-symbol/5 or later.".into());
    }
    if let Some(binding) = &file.simulation {
        let count = binding.model.terminal_count();
        if file.behavior.is_some()
            || file.terminals.len() != count
            || binding.terminals.len() != count
            || binding.terminals.iter().collect::<BTreeSet<_>>().len() != count
            || !binding.terminals.iter().all(|id| file.terminals.iter().any(|pin| &pin.id == id))
        {
            return Err(format!("This simulation model must map {count} distinct logical terminals on an ordinary symbol."));
        }
        if binding.model.semiconductor().is_some() {
            if format_version < 11 {
                return Err("Semiconductor models require pcbcraft-symbol/11.".into());
            }
            validate_simulation_parameters(&binding.parameters)?;
        } else if !binding.parameters.is_empty() {
            return Err("Model parameters are supported on semiconductor bindings.".into());
        }
    }
    let mut numbers = BTreeSet::new();
    for terminal in &file.terminals {
        check_pin_number(&terminal.id)?;
        if !numbers.insert(terminal.id.as_str()) {
            return Err(format!("terminal {} appears twice", terminal.id));
        }
        if let Some(name) = &terminal.name {
            check_text("terminal name", name, 32)?;
            if terminal.alternates.as_ref().is_some_and(|list| list.iter().any(|function| &function.name == name)) {
                return Err(format!("Terminal {} repeats its primary name as an alternate.", terminal.id));
            }
        }
        if let Some(range) = &terminal.pull_resistance_range {
            range.validate(&terminal.id)?;
        }
    }
    if file.units.is_empty() || file.units.len() > 32 || (format_version < 4 && file.units.len() != 1) {
        return Err("formats 1–3 require one unit; formats 4–13 support 1 to 32 units".into());
    }
    let reach_nm = symbol_reach_nm(format_version);
    let mut unit_ids = BTreeSet::new();
    let mut units = Vec::new();
    for unit in file.units {
        check_id(&unit.id).map_err(|error| format!("unit {error}"))?;
        if !unit_ids.insert(unit.id.clone()) {
            return Err("unit identity appears twice".into());
        }
        if let Some(pin) = unit.pins.iter().find(|pin| !numbers.contains(pin.terminal.as_str())) {
            return Err(format!("pin {} names no terminal", pin.terminal));
        }
        // Each pin's terminal and whether the unit repeats it, so large units are read in one pass.
        let mut placed: BTreeMap<&str, (&PinFile, bool)> = BTreeMap::new();
        for pin in &unit.pins {
            placed.entry(pin.terminal.as_str()).and_modify(|(_, repeated)| *repeated = true).or_insert((pin, false));
        }
        let mut positions = BTreeSet::new();
        let mut pins = Vec::new();
        for terminal in &file.terminals {
            let Some(&(pin, repeated)) = placed.get(terminal.id.as_str()) else {
                continue;
            };
            if repeated {
                return Err(format!("terminal {} needs exactly one pin per unit", terminal.id));
            }
            let [x_nm, y_nm] = pin.at_nm;
            if format_version < 6 && !legacy_pin_offset(x_nm, y_nm) {
                return Err(format!("pin {} must sit on the 1.27 mm grid within 12.7 mm of the center", terminal.id));
            }
            if [x_nm, y_nm].into_iter().any(|nm| nm.unsigned_abs() > reach_nm.unsigned_abs()) {
                return Err(format!("pin {} must be within {} mm of the center", terminal.id, reach_nm / 1_000_000));
            }
            if format_version < 7 && !positions.insert((x_nm, y_nm)) {
                return Err(format!("pin {} shares a position with another pin", terminal.id));
            }
            if let Some(appearance) = &pin.appearance {
                appearance.validate(Point { x_nm, y_nm }, reach_nm)?;
            } else if terminal.alternates.is_some() {
                return Err(format!("Terminal {} needs an integrated pin lead on every appearance to define alternate functions.", terminal.id));
            }
            pins.push(PinDefinition {
                appearance: pin.appearance.clone(),
                number: terminal.id.clone(),
                offset: Point { x_nm, y_nm },
                name: terminal.name.clone(),
                electrical_type: terminal.electrical_type,
                alternates: terminal.alternates.clone().unwrap_or_default(),
                internal_pull: terminal.internal_pull,
                pull_resistance_range: terminal.pull_resistance_range,
            });
        }
        if unit.drawing.len() > MAX_SHAPES {
            return Err(format!("a drawing has at most {MAX_SHAPES} strokes"));
        }
        let drawing = unit.drawing.into_iter().map(|file| shape(file, reach_nm)).collect::<Result<Vec<_>, _>>()?;
        if pins.is_empty() && !draft && format_version < 6 {
            return Err("a unit must contain at least one terminal appearance".into());
        }
        units.push(SymbolUnit { unit: unit.id, pins, drawing });
    }
    // The first unit that shows a terminal supplies its pin, as units are listed.
    let mut first: BTreeMap<&str, &PinDefinition> = BTreeMap::new();
    for pin in units.iter().flat_map(|unit| unit.pins.iter()) {
        first.entry(pin.number.as_str()).or_insert(pin);
    }
    let pins = file
        .terminals
        .iter()
        .map(|terminal| {
            first
                .get(terminal.id.as_str())
                .map(|pin| (*pin).clone())
                .ok_or_else(|| format!("terminal {} needs exactly one pin in at least one unit", terminal.id))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !file.swap_groups.is_empty() {
        file.swap_groups.validate(&pins, &units)?;
    }
    Ok(SymbolDefinition {
        format_version,
        behavior: file.behavior,
        defaults: file.defaults,
        category: file.category,
        source: file.source,
        simulation: file.simulation,
        provenance: None,
        library: String::new(),
        id: file.id,
        name: file.name,
        revision: file.revision,
        reference_prefix: file.reference_prefix,
        value: file.default_value,
        pins,
        units,
        swap_groups: file.swap_groups,
    })
}

/// Pin numbers are 1 to 8 ASCII letters, digits, `+`, `-` or `_`, such as `1`, `A3` or `VCC`.
fn check_pin_number(number: &str) -> Result<(), String> {
    match crate::schematic::PinNumber::new(number) {
        Some(_) => Ok(()),
        None => Err(format!("terminal ID {number:?} must be 1 to 8 letters, digits, +, - or _")),
    }
}

/// Read a project's saved copy of a symbol: the symbol file's fields plus the `library` it came
/// from. A copy identical to any retained starter revision shares that definition; any other copy
/// lives only as long as the projects and edits that use it. Fails on any symbol file rule or a
/// bad library ID.
pub(crate) fn read_saved_copy(value: Value) -> Result<Arc<SymbolDefinition>, String> {
    read_saved_mode(value, false)
}

/// Validate an editable draft with the same structural/geometry rules while permitting zero pins.
pub(crate) fn read_saved_draft(value: Value) -> Result<Arc<SymbolDefinition>, String> {
    read_saved_mode(value, true)
}

/// Retain identity/provenance and share known immutable definitions after mode-specific validation.
fn read_saved_mode(value: Value, draft: bool) -> Result<Arc<SymbolDefinition>, String> {
    let Value::Object(mut fields) = value else {
        return Err("a saved symbol definition must be a JSON object".to_owned());
    };
    let library = match fields.remove("library") {
        Some(Value::String(library)) => library,
        _ => return Err("a saved symbol definition needs its `library` ID".to_owned()),
    };
    check_id(&library).map_err(|error| format!("library {error}"))?;
    let provenance = fields.remove("provenance").map(sources::Provenance::from_json).transpose()?;
    let project_origin = provenance.as_ref().is_some_and(|record| record.origin.is_some());
    if project_origin && fields.get("format").and_then(Value::as_str) != Some(SYMBOL_FORMAT_V13) {
        return Err("Project-only origin provenance requires pcbcraft-symbol/13".into());
    }
    let mut definition = parse_symbol_mode(Value::Object(fields), draft, project_origin)?;
    definition.provenance = provenance;
    definition.library = library;
    let basic = if definition.library == "starter" { compatibility::starter() } else { basic_components() };
    Ok(basic.symbols.iter().chain(&basic.revisions).find(|known| ***known == definition).cloned().unwrap_or_else(|| Arc::new(definition)))
}

/// Write a symbol's saved form into a project file, indented as one project record: the header
/// fields on the first line, then one line per terminal, drawing stroke and pin, so editing one
/// stroke or pin changes one line. The JSON is the same as [`saved_copy`] serializes, and the
/// output depends only on the definition, so an unchanged project saves without a diff.
pub(crate) fn write_saved_copy(bytes: &mut Vec<u8>, definition: &SymbolDefinition) -> Result<(), String> {
    let SavedSymbol {
        library,
        format,
        id,
        revision,
        name,
        reference_prefix,
        default_value,
        provenance,
        behavior,
        defaults,
        category,
        source,
        simulation,
        swap_groups,
        terminals,
        units,
    } = saved_copy(definition);
    let header = compact(&SavedHeader {
        library,
        format,
        id,
        revision,
        name,
        reference_prefix,
        default_value,
        provenance,
        behavior,
        defaults,
        category,
        source,
        simulation,
        swap_groups,
    })?;
    // The header object stays open so the lists below continue it.
    let header = header.strip_suffix('}').unwrap_or(&header);
    let list = |bytes: &mut Vec<u8>, indent: &str, items: Vec<String>| {
        for (index, item) in items.iter().enumerate() {
            bytes.extend_from_slice(indent.as_bytes());
            bytes.extend_from_slice(item.as_bytes());
            bytes.extend_from_slice(if index + 1 < items.len() { b",\n" } else { b"\n" });
        }
    };
    bytes.extend_from_slice(b"      ");
    bytes.extend_from_slice(header.as_bytes());
    bytes.extend_from_slice(b",\n        \"terminals\":[\n");
    list(bytes, "          ", terminals.iter().map(compact).collect::<Result<_, _>>()?);
    bytes.extend_from_slice(b"        ],\n        \"units\":[\n");
    for (index, unit) in units.iter().enumerate() {
        bytes.extend_from_slice(format!("          {{\"id\":{},\n            \"drawing\":[\n", compact(&unit.id)?).as_bytes());
        list(bytes, "              ", unit.drawing.iter().map(compact).collect::<Result<_, _>>()?);
        bytes.extend_from_slice(b"            ],\n            \"pins\":[\n");
        list(bytes, "              ", unit.pins.iter().map(compact).collect::<Result<_, _>>()?);
        bytes.extend_from_slice(if index + 1 < units.len() { b"            ]},\n" } else { b"            ]}\n" });
    }
    bytes.extend_from_slice(b"        ]}");
    Ok(())
}

/// Serialize one saved part of a symbol as compact JSON, with its fields in declaration order.
fn compact(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

#[derive(Serialize)]
struct SavedHeader<'a> {
    library: &'a str,
    format: &'static str,
    id: &'a str,
    revision: u32,
    name: &'a str,
    reference_prefix: &'a str,
    default_value: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    provenance: Option<&'a sources::Provenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    behavior: Option<&'a Behavior>,
    #[serde(skip_serializing_if = "Option::is_none")]
    defaults: Option<&'a Defaults>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<&'a parts::CategoryBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a crate::board::definition::Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    simulation: Option<&'a SimulationBinding>,
    #[serde(skip_serializing_if = "SwapGroups::is_empty")]
    swap_groups: &'a SwapGroups,
}

/// The saved form of a symbol in a project: its library ID, then the same fields as its
/// symbol file, so [`read_saved_copy`] reads it back to an equal definition.
pub(crate) fn saved_copy(definition: &SymbolDefinition) -> SavedSymbol<'_> {
    let point = |point: &Point| [point.x_nm, point.y_nm];
    SavedSymbol {
        behavior: definition.behavior.as_ref(),
        defaults: definition.defaults.as_ref(),
        category: definition.category.as_ref(),
        source: definition.source.as_ref(),
        simulation: definition.simulation.as_ref(),
        provenance: definition.provenance.as_ref(),
        library: &definition.library,
        format: definition.format(),
        id: &definition.id,
        revision: definition.revision,
        name: &definition.name,
        reference_prefix: &definition.reference_prefix,
        default_value: &definition.value,
        swap_groups: definition.swap_groups(),
        terminals: definition
            .pins
            .iter()
            .map(|pin| SavedTerminal {
                id: &pin.number,
                name: pin.name.as_deref(),
                electrical_type: pin.electrical_type,
                alternates: &pin.alternates,
                internal_pull: pin.internal_pull,
                pull_resistance_range: pin.pull_resistance_range,
            })
            .collect(),
        units: definition
            .units
            .iter()
            .map(|unit| SavedUnit {
                id: &unit.unit,
                drawing: unit
                    .drawing
                    .iter()
                    .map(|shape| match shape {
                        Shape::Graphic(graphic) => SavedShape::Graphic { graphic: graphic.clone() },
                        Shape::Line(from, to) => SavedShape::Line { from_nm: point(from), to_nm: point(to) },
                        Shape::Polyline(points) => SavedShape::Polyline { points_nm: points.iter().map(point).collect() },
                        Shape::Rect(min, max) => SavedShape::Rect { min_nm: point(min), max_nm: point(max) },
                        Shape::Circle(center, radius) => SavedShape::Circle { center_nm: point(center), radius_nm: *radius },
                        Shape::Text(at, text, align) => SavedShape::Text { at_nm: point(at), text, align: *align },
                    })
                    .collect(),
                pins: unit
                    .pins
                    .iter()
                    .map(|pin| SavedPin { terminal: &pin.number, at_nm: point(&pin.offset), appearance: pin.appearance.as_ref() })
                    .collect(),
            })
            .collect(),
    }
}

#[derive(Serialize)]
pub(crate) struct SavedSymbol<'a> {
    library: &'a str,
    format: &'static str,
    id: &'a str,
    revision: u32,
    name: &'a str,
    reference_prefix: &'a str,
    default_value: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    provenance: Option<&'a sources::Provenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    behavior: Option<&'a Behavior>,
    #[serde(skip_serializing_if = "Option::is_none")]
    defaults: Option<&'a Defaults>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<&'a parts::CategoryBinding>,
    /// Per-symbol provenance; `pcbcraft-symbol/9` and later carry it, so older copies keep their bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a crate::board::definition::Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    simulation: Option<&'a SimulationBinding>,
    #[serde(skip_serializing_if = "SwapGroups::is_empty")]
    swap_groups: &'a SwapGroups,
    terminals: Vec<SavedTerminal<'a>>,
    units: Vec<SavedUnit<'a>>,
}

#[derive(Serialize)]
struct SavedTerminal<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    electrical_type: ElectricalType,
    #[serde(skip_serializing_if = "<[crate::schematic::AlternatePinFunction]>::is_empty")]
    alternates: &'a [crate::schematic::AlternatePinFunction],
    #[serde(skip_serializing_if = "Option::is_none")]
    internal_pull: Option<crate::schematic::InternalPull>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pull_resistance_range: Option<crate::schematic::PullResistanceRange>,
}

#[derive(Serialize)]
struct SavedUnit<'a> {
    id: &'a str,
    drawing: Vec<SavedShape<'a>>,
    pins: Vec<SavedPin<'a>>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SavedShape<'a> {
    Graphic { graphic: crate::library_graphics::Graphic },
    Line { from_nm: [i64; 2], to_nm: [i64; 2] },
    Polyline { points_nm: Vec<[i64; 2]> },
    Rect { min_nm: [i64; 2], max_nm: [i64; 2] },
    Circle { center_nm: [i64; 2], radius_nm: i64 },
    Text { at_nm: [i64; 2], text: &'a str, align: TextAlign },
}

#[derive(Serialize)]
struct SavedPin<'a> {
    terminal: &'a str,
    at_nm: [i64; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    appearance: Option<&'a crate::schematic::PinAppearance>,
}

/// Parse JSON and check its `format` before the strict read, so an older or newer file reports
/// its version instead of a field error.
fn versioned(value: Value, format: &str, what: &str) -> Result<Value, String> {
    match value.get("format").and_then(Value::as_str) {
        Some(found) if found == format => Ok(value),
        Some(found) => Err(format!("unsupported {what} format {found}")),
        None => Err(format!("missing {what} format")),
    }
}

/// Convert one stroke, checking that it stays within `reach_nm` of the center on each axis and
/// that polylines and circles have something to draw. Coordinates outside the inclusive drawing
/// bounds, including integer extremes, return an error without overflowing.
fn shape(file: ShapeFile, reach_nm: i64) -> Result<Shape, String> {
    let point = |[x_nm, y_nm]: [i64; 2]| -> Result<Point, String> {
        if !(-reach_nm..=reach_nm).contains(&x_nm) || !(-reach_nm..=reach_nm).contains(&y_nm) {
            return Err(format!("a drawing must stay within {} mm of the symbol's center", reach_nm / 1_000_000));
        }
        Ok(Point { x_nm, y_nm })
    };
    Ok(match file {
        ShapeFile::Graphic { graphic } => {
            graphic.validate(reach_nm)?;
            Shape::Graphic(graphic)
        }
        ShapeFile::Line { from_nm, to_nm } => Shape::Line(point(from_nm)?, point(to_nm)?),
        ShapeFile::Polyline { points_nm } => {
            if !(2..=MAX_POINTS).contains(&points_nm.len()) {
                return Err(format!("a polyline has 2 to {MAX_POINTS} points"));
            }
            Shape::Polyline(points_nm.into_iter().map(point).collect::<Result<_, _>>()?)
        }
        ShapeFile::Rect { min_nm, max_nm } => Shape::Rect(point(min_nm)?, point(max_nm)?),
        ShapeFile::Circle { center_nm, radius_nm } => {
            if !(1..=reach_nm).contains(&radius_nm) {
                return Err(format!("a circle's radius must be positive and at most {} mm", reach_nm / 1_000_000));
            }
            Shape::Circle(point(center_nm)?, radius_nm)
        }
        ShapeFile::Text { at_nm, text, align } => {
            check_text("text", &text, MAX_LABEL)?;
            Shape::Text(point(at_nm)?, text, align)
        }
    })
}

/// IDs are 1 to 64 lowercase letters, digits and inner hyphens, so they read well in project
/// files and command parameters.
pub(crate) fn check_id(id: &str) -> Result<(), String> {
    let valid = (1..=64).contains(&id.len())
        && id.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-');
    if valid { Ok(()) } else { Err(format!("ID {id:?} must be 1 to 64 lowercase letters, digits and inner hyphens")) }
}

/// Non-empty, trimmed, at most `limit` characters and free of control characters.
fn check_text(field: &str, text: &str, limit: usize) -> Result<(), String> {
    if text.is_empty() || text.trim() != text || text.chars().count() > limit || text.chars().any(char::is_control) {
        return Err(format!("`{field}` must be 1 to {limit} characters on one line"));
    }
    Ok(())
}

/// Check that an HTTP(S) authority has a host and, if supplied, a numeric port in range.
/// A bracketed host must be an IPv6 address, followed only by an optional port.
fn http_authority_is_valid(authority: &str) -> bool {
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let (host, port) = if let Some(after_bracket) = host_port.strip_prefix('[') {
        let Some((address, suffix)) = after_bracket.split_once(']') else { return false };
        if address.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        let port = if suffix.is_empty() {
            ""
        } else if let Some(port) = suffix.strip_prefix(':') {
            port
        } else {
            return false;
        };
        (address, port)
    } else {
        host_port.split_once(':').unwrap_or((host_port, ""))
    };
    !host.is_empty()
        && !host.contains(['[', ']', '\\'])
        && (port.is_empty() || (port.bytes().all(|digit| digit.is_ascii_digit()) && port.parse::<u16>().is_ok()))
}

/// Check a bounded HTTP(S) reference with a host, validated IPv6 literals and port numbers, and
/// no whitespace. Reading a native record never fetches the URL.
pub(crate) fn check_http_url(field: &str, url: &str, limit: usize) -> Result<(), String> {
    check_text(field, url, limit)?;
    let authority = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("");
    if !http_authority_is_valid(authority) || url.chars().any(char::is_whitespace) {
        return Err(format!("{field} must be an HTTP(S) URL; loading performs no fetch."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every starter file loads, in file-name order, with the manifest's identity and license.
    #[test]
    fn the_starter_library_loads_every_file() {
        let library = basic_components();
        assert_eq!(library.problems(), [] as [String; 0]);
        assert_eq!((library.id.as_str(), library.license.as_str()), ("basic-components", "MIT OR Apache-2.0"));
        let ids: Vec<_> = library.symbols().iter().map(|symbol| symbol.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "battery",
                "capacitor-polarized",
                "capacitor",
                "connector",
                "crystal",
                "diode",
                "ferrite-bead",
                "fuse",
                "header-2x3",
                "header-3",
                "header-4",
                "header-6",
                "header-8",
                "inductor",
                "led",
                "nmos",
                "npn",
                "op-amp",
                "photodiode",
                "pmos",
                "pnp",
                "potentiometer",
                "push-button",
                "resistor-iec",
                "resistor",
                "schottky-diode",
                "switch-spdt",
                "switch-spst",
                "test-point",
                "zener-diode",
            ]
        );
        let led = library.symbol("led").unwrap();
        let names: Vec<_> = led.pins().iter().map(|pin| pin.name.as_deref()).collect();
        assert_eq!(names, [Some("Anode"), Some("Cathode")]);
        assert_eq!(led.reference_prefix(), "D");
    }

    /// New placements use the latest revision; older pinned revisions retain their original pins and values.
    #[test]
    fn compact_revisions_preserve_old_projects_and_choose_newest_in_any_order() {
        for symbol in basic_components().symbols().iter().filter(|symbol| ["capacitor", "led", "resistor"].contains(&symbol.id.as_str())) {
            assert_eq!(symbol.revision(), if ["resistor", "capacitor"].contains(&symbol.id.as_str()) { 3 } else { 2 });
            let old = basic_components().symbol_revision(&symbol.id, 1).unwrap();
            for (new, old) in symbol.pins().iter().zip(old.pins()) {
                assert_eq!(old.offset.x_nm.abs(), PIN_OFFSET_NM);
                assert!(new.offset.x_nm.abs() < old.offset.x_nm.abs());
                assert_eq!(new.offset.x_nm % GRID_NM, 0);
            }
        }
        let files = basic_components_files::SYMBOLS.iter().rev().copied().collect::<Vec<_>>();
        let reversed = Library::load(basic_components_files::MANIFEST, &files);
        assert!(reversed.problems().is_empty());
        assert_eq!(reversed.symbol("resistor").unwrap().revision(), 3);
        assert_eq!(reversed.symbol_revision("resistor", 1).unwrap().pins()[1].offset.x_nm, PIN_OFFSET_NM);
        assert!(reversed.symbol_revision("resistor", 4).is_none());
        let old = crate::persistence::decode(include_bytes!("../../app/tests/fixtures/two-resistors.pc")).unwrap();
        assert_eq!(old.symbols()[0].pins()[1].x_nm, PIN_OFFSET_NM);
    }

    fn resistor() -> Value {
        serde_json::from_str(basic_components_files::SYMBOLS.iter().find(|(file, _)| *file == "resistor.json").unwrap().1).unwrap()
    }

    fn error(edit: impl FnOnce(&mut Value)) -> String {
        let mut file = resistor();
        edit(&mut file);
        parse_symbol(&file.to_string()).unwrap_err()
    }

    /// Each rule the format promises refuses a file that breaks it, and says which rule.
    #[test]
    fn symbol_files_that_break_a_rule_are_refused() {
        assert!(parse_symbol(&resistor().to_string()).is_ok());
        assert!(error(|file| file["format"] = json!("pcbcraft-symbol/99")).contains("unsupported symbol format"));
        assert!(error(|file| file["footprint"] = json!("0805")).contains("unknown field"), "symbols carry no footprint");
        assert!(error(|file| file["id"] = json!("Resistor")).contains("lowercase"));
        assert!(error(|file| file["revision"] = json!(0)).contains("revision"));
        assert!(error(|file| file["reference_prefix"] = json!("r")).contains("capital"));
        assert!(error(|file| file["terminals"].as_array_mut().unwrap().truncate(1)).contains("pin 2 names no terminal"));
        assert!(error(|file| file["terminals"] = json!([])).contains("1 to 1024 terminals, not 0"));
        assert!(error(|file| file["terminals"][1]["id"] = json!("1")).contains("terminal 1 appears twice"));
        assert!(error(|file| file["terminals"][1]["id"] = json!("pin two")).contains("1 to 8 letters"));
        assert!(error(|file| file["terminals"][1]["electrical_type"] = json!("magic")).contains("unknown variant"));
        assert!(error(|file| file["units"] = json!([])).contains("one unit"));
        assert!(error(|file| file["units"][0]["pins"][1]["at_nm"] = json!([6_350_001, 0])).contains("grid"));
        assert!(error(|file| file["units"][0]["pins"][1]["at_nm"] = json!([13_970_000, 0])).contains("within 12.7 mm"));
        assert!(error(|file| file["units"][0]["pins"][1]["at_nm"] = json!([i64::MIN, 0])).contains("within 12.7 mm"));
        assert!(error(|file| file["units"][0]["pins"][1]["at_nm"] = json!([-5_080_000, 0])).contains("shares a position"));
        assert!(error(|file| file["units"][0]["pins"][1]["terminal"] = json!("1")).contains("exactly one pin"));
        assert!(error(|file| file["units"][0]["drawing"][0]["to_nm"] = json!([100_000_001, 0])).contains("100 mm"));
        assert!(error(|file| file["units"][0]["drawing"][0]["to_nm"] = json!([i64::MIN, 0])).contains("100 mm"));
        assert!(error(|file| file["units"][0]["drawing"][0]["to_nm"] = json!([0, i64::MIN])).contains("100 mm"));
        assert!(error(|file| file["units"][0]["drawing"][0] = json!({"type": "circle", "center_nm": [0, 0], "radius_nm": 0})).contains("radius"));
        assert!(error(|file| file["units"][0]["drawing"][0] = json!({"type": "arc"})).contains("unknown variant"));
        let label = |text: &str| json!({"type": "text", "at_nm": [0, 0], "text": text, "align": "middle"});
        assert!(error(|file| file["units"][0]["drawing"][0] = label("")).contains("`text`"));
        assert!(error(|file| file["units"][0]["drawing"][0] = label("seventeen letters")).contains("`text`"));
    }

    /// Format 8 holds pins, lead ends and drawings up to 500 mm from the center and refuses
    /// anything beyond; the same content is refused in format 7, which stops at 100 mm.
    #[test]
    fn format_8_widens_the_symbol_reach_to_500_mm() {
        let lead = json!({"orientation": "left", "length_nm": 2_540_000, "style": "line", "show_name": false, "show_number": true,
            "name_height_nm": 1_270_000, "number_height_nm": 1_270_000});
        let wide = |format: &str, pin_nm: i64, corner_nm: i64| {
            json!({
                "format": format, "id": "tall", "revision": 1, "name": "Tall", "reference_prefix": "U", "default_value": "Tall",
                "terminals": [{"id": "1", "electrical_type": "passive"}],
                "units": [{"id": "main",
                    "drawing": [{"type": "rect", "min_nm": [-corner_nm, -corner_nm], "max_nm": [corner_nm, corner_nm]}],
                    "pins": [{"terminal": "1", "at_nm": [pin_nm, 0], "appearance": lead}]}]
            })
            .to_string()
        };
        let edge = MAX_WIDE_REACH_NM;
        let symbol = parse_symbol(&wide(SYMBOL_FORMAT_V8, edge, edge)).unwrap();
        assert_eq!(symbol.format(), SYMBOL_FORMAT_V8);
        assert_eq!(symbol.pins()[0].offset, Point { x_nm: edge, y_nm: 0 });
        assert!(parse_symbol(&wide(SYMBOL_FORMAT_V8, edge + 1, edge)).unwrap_err().contains("pin 1 must be within 500 mm"));
        assert!(parse_symbol(&wide(SYMBOL_FORMAT_V8, edge, edge + 1)).unwrap_err().contains("drawing must stay within 500 mm"));
        // A lead may not end beyond the reach either: this one points outward from the last allowed position.
        let outward = wide(SYMBOL_FORMAT_V8, -edge, edge);
        assert!(parse_symbol(&outward).unwrap_err().contains("lead extent"));
        assert!(parse_symbol(&wide(SYMBOL_FORMAT_V7, MAX_DRAWING_NM, MAX_DRAWING_NM)).is_ok());
        assert!(parse_symbol(&wide(SYMBOL_FORMAT_V7, MAX_DRAWING_NM + 1, MAX_DRAWING_NM)).unwrap_err().contains("pin 1 must be within 100 mm"));
        assert!(parse_symbol(&wide(SYMBOL_FORMAT_V7, MAX_DRAWING_NM, MAX_DRAWING_NM + 1)).unwrap_err().contains("drawing must stay within 100 mm"));
    }

    /// Multi-pin symbols keep their terminals in file order with names, numbers and positions,
    /// and text labels load as upright strokes.
    #[test]
    fn multi_pin_symbols_load_in_terminal_order() {
        let header = basic_components().symbol("header-4").unwrap();
        let pins: Vec<_> = header.pins().iter().map(|pin| (pin.number.as_str(), pin.offset.y_nm, pin.electrical_type)).collect();
        let row = |number, y_nm| (number, y_nm, ElectricalType::Passive);
        assert_eq!(pins, [row("1", -3_810_000), row("2", -1_270_000), row("3", 1_270_000), row("4", 3_810_000)]);
        assert!(header.default_unit().graphics().iter().any(|shape| matches!(shape, Shape::Graphic(graphic) if matches!(&graphic.geometry, crate::library_graphics::Geometry::Text { text, .. } if text == "4"))));
        assert!(!header.fits_two_pad_footprint());
        assert!(basic_components().symbol("resistor").unwrap().fits_two_pad_footprint());
    }

    /// Every starter symbol saves as a copy that reads back to the same shared starter
    /// definition. A copy that differs is its own definition, freed once nothing uses it.
    #[test]
    fn saved_copies_read_back_to_the_same_definition() {
        for symbol in basic_components().symbols() {
            let copy = read_saved_copy(serde_json::to_value(saved_copy(symbol)).unwrap()).unwrap();
            assert!(Arc::ptr_eq(&copy, symbol), "{}", symbol.id);
        }
        let mut changed = serde_json::to_value(saved_copy(basic_components().symbol("led").unwrap())).unwrap();
        changed["name"] = json!("LED, as saved");
        let copy = read_saved_copy(changed).unwrap();
        assert_eq!((copy.library.as_str(), copy.name.as_str()), ("basic-components", "LED, as saved"));
        let weak = Arc::downgrade(&copy);
        drop(copy);
        assert!(weak.upgrade().is_none(), "nothing keeps a copy alive once it is dropped");
    }

    /// HTTP(S) references need a nonempty host in the authority; userinfo, ports, IPv6 literals,
    /// paths, queries and fragments are preserved, while malformed authorities are refused.
    #[test]
    fn http_url_validation_requires_a_nonempty_host() {
        for url in [
            "https://example.com:8443/a?b#c",
            "http://user@example.com/path",
            "http://user:pass@example.com:8443/a?b#c",
            "https://[::1]:8443/a",
            "https://example.com",
        ] {
            assert!(check_http_url("Link URL", url, 2048).is_ok(), "{url}");
        }
        for url in [
            "https://:8080/x",
            "https:///path",
            "https://user@/x",
            "https://[]/x",
            "https://[bogus]/x",
            "https://[::1]suffix/x",
            "https://example.com:abc/x",
            "https://example.com:65536/x",
            "https://example.com/a b",
            "https://exa mple.invalid",
            "file:///tmp/x.pdf",
            "ftp://example.invalid/x",
            "//example.invalid/x",
            "example.invalid/x",
        ] {
            let error = check_http_url("Link URL", url, 2048).unwrap_err();
            assert!(error.contains("HTTP(S) URL"), "{url}: {error}");
        }
    }

    /// Extreme coordinates report a file error without preventing later valid files from loading.
    #[test]
    fn a_drawing_overflow_leaves_the_rest_of_the_library() {
        let mut bad = resistor();
        bad["units"][0]["drawing"][0]["to_nm"] = json!([i64::MIN, 0]);
        let good = resistor().to_string();
        let library = Library::load(basic_components_files::MANIFEST, &[("bad.json", &bad.to_string()), ("good.json", &good)]);
        assert_eq!(library.symbols().len(), 1);
        assert!(library.symbol("resistor").is_some());
        assert_eq!(library.problems(), ["bad.json: a drawing must stay within 100 mm of the symbol's center"]);
    }

    /// A bad or repeated file is left out with a message, and the rest of the library still loads.
    #[test]
    fn a_bad_file_leaves_the_rest_of_the_library() {
        let good = resistor().to_string();
        let library = Library::load(basic_components_files::MANIFEST, &[("a.json", &good), ("b.json", "{"), ("c.json", &good)]);
        assert_eq!(library.symbols().len(), 1);
        assert_eq!(library.problems().len(), 2);
        assert!(library.problems()[0].starts_with("b.json: invalid symbol JSON"));
        assert!(library.problems()[1].contains("already has the ID resistor"));
        let broken = Library::load("{\"format\": \"pcbcraft-library/9\"}", &[("a.json", &good)]);
        assert!(broken.problems()[0].contains("unsupported library format"));
        assert_eq!(broken.symbols().len(), 1);
    }
}
