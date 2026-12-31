//! Named assembly variants of the project: which parts each build fits, which fields it lists
//! differently and which parts it substitutes. Variants belong to the project, not to a board, so
//! they work on a schematic with no board yet; every BOM of the project and the board's assembly
//! export read the same variants.
//!
//! A variant stores sparse fitted / not-fitted choices, field overrides and substitutions keyed by
//! the stable component identity (`component-N`), so each follows the part through reference
//! renames and covers every unit of a multi-unit part. A part without a choice follows its Base
//! do-not-populate attribute, and a variant never edits that attribute, the part's Base fields, the
//! board geometry or connectivity. An entry whose part was deleted is kept and reported as stale:
//! inspection lists it, the variant's export is refused until it is cleared, and Undo of the
//! deletion makes it current again.
//!
//! A field override replaces `value` or a component field (a standard one or one of the part's
//! custom fields) in a cell of this build's BOM, and a `value` override also replaces the value
//! in its placement file; `value` goes through the same typed check as a Base edit. References
//! and footprint assignments stay those of Base. A substitution
//! lists another orderable part: a manufacturer alternative of the same library part or another
//! pinned library part, accepted only when its package, its terminal functions (each terminal's
//! name and electrical type, and any alternate function selected on the Base part) and its
//! terminal-to-pad map equal those of the Base part and its accepted package. That is a mapping
//! check only: whether the substitute is electrically suitable is not verified, and inspection and
//! the BOM say so separately. A substituted part lists the substitute's manufacturer and MPN.
//! Explicit overrides take precedence over a substitute's own fields.
use crate::{
    CommandError, Project, Session,
    board::assignment::Assignment,
    part_instances::{Record, Selection, fields::typed_override, library_fields},
    schematic::{
        ElectricalType, PartInstance, PinDefinition,
        fields::{Field, STANDARD},
    },
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Create a named variant of a board with no choices yet.
pub const CREATE_VARIANT: &str = "project.create_variant";
/// Rename a variant.
pub const RENAME_VARIANT: &str = "project.rename_variant";
/// Set, change or clear the fitted choice of one or more parts in a variant.
pub const SET_VARIANT_POPULATION: &str = "project.set_variant_population";
/// Set, change or clear field overrides of one or more parts in a variant.
pub const SET_VARIANT_OVERRIDES: &str = "project.set_variant_overrides";
/// Set or clear the substituted part of one part in a variant.
pub const SET_VARIANT_SUBSTITUTION: &str = "project.set_variant_substitution";
/// Delete a variant.
pub const DELETE_VARIANT: &str = "project.delete_variant";
/// List the project's variants with their choices and stale references.
pub const INSPECT_VARIANTS: &str = "project.inspect_variants";
/// The most variants one project keeps.
pub const MAX_VARIANTS: usize = 128;
/// The longest variant name, in characters.
pub const MAX_NAME: usize = 80;
/// The most fields one part overrides in one variant: `value` and its 64 component fields.
pub const MAX_OVERRIDES: usize = 65;
/// What a substitution's mapping check establishes, in inspection and the BOM.
pub const MAPPING_COMPATIBLE: &str = "mapping-compatible";
/// A substitution's electrical suitability, which no check here establishes.
pub const NOT_VERIFIED: &str = "not verified";
/// The BOM columns a variant with substituted parts adds after the field columns.
pub(crate) const SUBSTITUTION_COLUMNS: [&str; 2] = ["Substitution", "Electrical suitability"];
/// Component fields a variant may never override.
const BASE_ONLY: [&str; 2] = ["reference", "footprint"];
/// The native document format of a variant with fitted choices only.
pub(crate) const FORMAT: &str = "pcbcraft-variant/1";
/// The native document format of a variant that also holds field overrides or substitutions,
/// the newest this version reads.
pub(crate) const ENTRIES_FORMAT: &str = "pcbcraft-variant/2";

/// One named variant of the project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Variant {
    /// Stable identity, independent of the name and the storage path.
    pub id: Uuid,
    pub name: String,
    /// Fitted (`true`) or not fitted (`false`) by component ordinal; absent follows Base.
    pub population: BTreeMap<u64, bool>,
    /// Overridden `value` and component field values (by field ID) by component ordinal. Each
    /// part's map is shared, so an edit copies only the maps of the parts it changes and the undo
    /// history keeps one copy of every unchanged part's overrides.
    pub overrides: BTreeMap<u64, Arc<BTreeMap<String, String>>>,
    /// The substituted orderable part by component ordinal, checked against Base's package.
    pub substitutions: BTreeMap<u64, Selection>,
}

impl Variant {
    /// This build's own choice for `part`, or None when it follows Base.
    pub fn choice(&self, part: &PartInstance) -> Option<bool> {
        self.population.get(&part.ordinal).copied()
    }

    /// Whether this build fits `part`: its own choice, else the part's Base attribute.
    pub fn fitted(&self, part: &PartInstance) -> bool {
        self.choice(part).unwrap_or(!part.metadata.attributes.do_not_populate)
    }

    /// Whether `part` is fitted in `variant`, or in Base when no variant is given.
    pub(crate) fn fits(variant: Option<&Self>, part: &PartInstance) -> bool {
        variant.map_or(!part.metadata.attributes.do_not_populate, |build| build.fitted(part))
    }

    /// Component IDs of choices, overrides and substitutions whose part no longer exists in
    /// `project`, in ordinal order.
    pub fn stale(&self, project: &Project) -> Vec<String> {
        let ordinals: BTreeSet<u64> = self.population.keys().chain(self.overrides.keys()).chain(self.substitutions.keys()).copied().collect();
        stale_ids(ordinals, project)
    }

    /// Component IDs of fitted choices whose part no longer exists in `project`, in ordinal
    /// order: what [`SET_VARIANT_POPULATION`] with null clears.
    pub fn stale_choices(&self, project: &Project) -> Vec<String> {
        stale_ids(self.population.keys().copied().collect(), project)
    }

    /// Component IDs of field overrides and substitutions whose part no longer exists in
    /// `project`, in ordinal order: what [`SET_VARIANT_OVERRIDES`] and
    /// [`SET_VARIANT_SUBSTITUTION`] with null clear.
    pub fn stale_entries(&self, project: &Project) -> Vec<String> {
        stale_ids(self.overrides.keys().chain(self.substitutions.keys()).copied().collect(), project)
    }

    /// The highest component ordinal any entry names, so a stale one keeps its ID reserved.
    pub(crate) fn highest_component(&self) -> u64 {
        [self.population.keys().next_back(), self.overrides.keys().next_back(), self.substitutions.keys().next_back()]
            .into_iter()
            .flatten()
            .copied()
            .max()
            .unwrap_or(0)
    }

    /// Whether the variant holds overrides or substitutions, which its native document stores
    /// in [`ENTRIES_FORMAT`].
    fn has_entries(&self) -> bool {
        !self.overrides.is_empty() || !self.substitutions.is_empty()
    }

    /// The part as this build lists it: Base, then the substitute's library fields and primary
    /// value, then the explicit overrides, which take precedence. Reference, attributes and
    /// footprint assignment stay those of Base. A part with neither is borrowed unchanged.
    ///
    /// :raises: when the part cannot hold one of the substitute's library fields, which the
    /// build would otherwise list without it.
    pub(crate) fn effective<'p>(&self, part: &'p PartInstance) -> Result<Cow<'p, PartInstance>, String> {
        let overrides = self.overrides.get(&part.ordinal);
        let substitute = self.substitutions.get(&part.ordinal);
        if overrides.is_none() && substitute.is_none() {
            return Ok(Cow::Borrowed(part));
        }
        let mut effective = part.clone();
        if let Some(substitute) = substitute {
            substitute_into(&mut effective, substitute)?;
        }
        for (key, value) in overrides.into_iter().flat_map(|fields| fields.iter()) {
            override_into(&mut effective, part, key, value);
        }
        Ok(Cow::Owned(effective))
    }

    /// A stored value override of `part` as this build's BOM shows it: a quantity of the listed
    /// selection (the substitute, else Base's) in its display form, any other text as stored.
    /// Reads the selection only, so a table can call it for every cell it draws.
    pub(crate) fn shown_value<'v>(&self, part: &PartInstance, value: &'v str) -> Cow<'v, str> {
        let selection = self.substitutions.get(&part.ordinal).or(part.part.as_ref());
        selection.and_then(|selection| selection.display_primary_input(value)).map_or(Cow::Borrowed(value), Cow::Owned)
    }

    /// `project` with every part as this build lists it ([`Self::effective`]), so that text which
    /// refers to a part, such as `${VALUE}` or `${R1:VALUE}`, resolves to this build's values.
    /// Only the part table differs; the authored project is not changed. The copy shares the
    /// project's derived caches, which is sound because a build keeps every reference, terminal
    /// and pad of Base; use it to resolve text, not to edit. A variant without overrides or
    /// substitutions returns a plain copy.
    ///
    /// :raises: as [`Self::effective`], for the first part that cannot be listed.
    pub(crate) fn applied(&self, project: &Project) -> Result<Project, String> {
        if self.overrides.is_empty() && self.substitutions.is_empty() {
            return Ok(project.clone());
        }
        let components =
            project.components.iter().map(|(id, part)| Ok((*id, self.effective(part)?.into_owned()))).collect::<Result<BTreeMap<_, _>, String>>()?;
        Ok(Project { components: Arc::new(components), ..project.clone() })
    }

    /// The native document: the header, then one choice per line in component order, so a
    /// changed choice changes one line. A variant with overrides or substitutions is written in
    /// [`ENTRIES_FORMAT`], which adds one line per part's overrides and one per substitution (the
    /// substitute's part record: its pinned library part, package, manufacturer record and
    /// requirements; the records themselves are stored under `library/` by the project writer).
    /// A variant with neither keeps [`FORMAT`] and its bytes.
    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        let text = |value: &str| serde_json::to_string(value).map_err(|error| error.to_string());
        let format = if self.has_entries() { ENTRIES_FORMAT } else { FORMAT };
        let mut bytes =
            format!("{{\n  \"format\": \"{format}\",\n  \"id\": \"{}\",\n  \"name\": {},\n  \"population\": [", self.id, text(&self.name)?);
        let lines = |bytes: &mut String, lines: Vec<String>| {
            for (index, line) in lines.iter().enumerate() {
                bytes.push_str(if index == 0 { "\n    " } else { ",\n    " });
                bytes.push_str(line);
            }
            bytes.push_str(if lines.is_empty() { "]" } else { "\n  ]" });
        };
        let choices = self
            .population
            .iter()
            .map(|(ordinal, fitted)| format!("{{\"component\": \"{}\", \"fitted\": {fitted}}}", component_id(*ordinal)))
            .collect();
        lines(&mut bytes, choices);
        if self.has_entries() {
            let overrides = self
                .overrides
                .iter()
                .map(|(ordinal, fields)| {
                    let fields = serde_json::to_string(fields.as_ref()).map_err(|error| error.to_string())?;
                    Ok(format!("{{\"component\": \"{}\", \"fields\": {fields}}}", component_id(*ordinal)))
                })
                .collect::<Result<_, String>>()?;
            bytes.push_str(",\n  \"overrides\": [");
            lines(&mut bytes, overrides);
            let substitutions = self
                .substitutions
                .iter()
                .map(|(ordinal, substitute)| {
                    let part = serde_json::to_string(&substitute.record()).map_err(|error| error.to_string())?;
                    Ok(format!("{{\"component\": \"{}\", \"part\": {part}}}", component_id(*ordinal)))
                })
                .collect::<Result<_, String>>()?;
            bytes.push_str(",\n  \"substitutions\": [");
            lines(&mut bytes, substitutions);
        }
        bytes.push_str("\n}\n");
        Ok(bytes.into_bytes())
    }

    /// Read a native document, checking its tag, name, choices and overrides; identity checks
    /// are the caller's. Substitutions are returned as part records by component ordinal, for
    /// the caller to resolve against the project's pinned library records.
    pub(crate) fn decode(bytes: &[u8]) -> Result<(Self, Vec<(u64, Record)>), String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Choice {
            component: String,
            fitted: bool,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Overrides {
            component: String,
            #[serde(deserialize_with = "crate::library::parts::unique_map")]
            fields: BTreeMap<String, String>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Substitution {
            component: String,
            part: Record,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Document {
            format: String,
            id: Uuid,
            name: String,
            population: Vec<Choice>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            overrides: Option<Vec<Overrides>>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            substitutions: Option<Vec<Substitution>>,
        }
        let document: Document = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let (overrides, substitutions) = match (document.format.as_str(), document.overrides, document.substitutions) {
            (FORMAT, None, None) => (Vec::new(), Vec::new()),
            (FORMAT, ..) => return Err(format!("overrides and substitutions require {ENTRIES_FORMAT}")),
            (ENTRIES_FORMAT, Some(overrides), Some(substitutions)) if !overrides.is_empty() || !substitutions.is_empty() => {
                (overrides, substitutions)
            }
            (ENTRIES_FORMAT, ..) => {
                return Err(format!("{ENTRIES_FORMAT} requires overrides and substitutions, at least one of them nonempty"));
            }
            (format, ..) => return Err(format!("unsupported variant format {format}; this version reads {FORMAT} and {ENTRIES_FORMAT}")),
        };
        if document.id.is_nil() {
            return Err("a variant needs a non-nil id".into());
        }
        check_name(&document.name)?;
        let component = |id: &str| ordinal(id).ok_or_else(|| format!("{id}: not a component ID"));
        let mut population = BTreeMap::new();
        for choice in document.population {
            if population.insert(component(&choice.component)?, choice.fitted).is_some() {
                return Err(format!("{}: listed twice", choice.component));
            }
        }
        let mut variant = Self { id: document.id, name: document.name, population, ..Self::default() };
        for entry in overrides {
            let ordinal = component(&entry.component)?;
            if entry.fields.is_empty() || entry.fields.len() > MAX_OVERRIDES {
                return Err(format!("{}: overrides 1 to {MAX_OVERRIDES} fields", entry.component));
            }
            if let Some(key) = entry.fields.keys().find(|key| key.is_empty() || BASE_ONLY.contains(&key.as_str())) {
                return Err(format!("{}: `{key}` cannot be overridden in a variant", entry.component));
            }
            if variant.overrides.insert(ordinal, Arc::new(entry.fields)).is_some() {
                return Err(format!("{}: overrides listed twice", entry.component));
            }
        }
        let mut records = Vec::with_capacity(substitutions.len());
        for entry in substitutions {
            let ordinal = component(&entry.component)?;
            if records.last().is_some_and(|(last, _)| *last >= ordinal) {
                return Err(format!("{}: substitutions are listed once each, in component order", entry.component));
            }
            records.push((ordinal, entry.part));
        }
        Ok((variant, records))
    }
}

/// Replace Base's library data with the substitute's: fields still holding what Base's
/// selection supplied (or empty) take the substitute's values, typed text stays, and a primary
/// quantity of the substitute becomes the value. The manufacturer and MPN are always the
/// substitute's (absent when it names no manufacturer record), even where Base's text was
/// edited, so the row never orders the Base part. New custom fields get fixed identities that
/// skip every identity the part already holds, so the same variant always lists the same cells
/// and never replaces a Base field. Base's alternate parts are approved for the Base part, not
/// the substitute, so the substituted part lists none.
///
/// The manufacturer and MPN fields the substitute does not list are removed before its library
/// fields are added, so they make room under the 64-field limit for those fields.
///
/// :raises: when one of the substitute's library fields cannot be stored on the part (for
/// example a new custom field past the 64-field limit once the removed fields are gone, or a
/// value field validation refuses), so the substitution is refused rather than listed without
/// that field.
pub(crate) fn substitute_into(part: &mut PartInstance, substitute: &Selection) -> Result<(), String> {
    part.alternates.clear();
    let record = substitute.manufacturer.as_ref();
    let ordering = [("manufacturer", record.map(|record| &record.manufacturer)), ("manufacturer_part_number", record.map(|record| &record.mpn))];
    for (id, value) in ordering {
        if value.is_none_or(|value| value.is_empty()) {
            part.metadata.fields.remove(id);
        }
    }
    let previous = part.part.take();
    let taken: BTreeSet<String> = part.metadata.fields.keys().cloned().collect();
    let mut next = 0u128;
    let mut new_id = || -> Result<String, String> {
        loop {
            next += 1;
            let id = Uuid::from_u128(0x5b5b_0000_0000_4000_8000_0000_0000_0000 | next).to_string();
            if !taken.contains(&id) {
                return Ok(id);
            }
        }
    };
    let filled = library_fields::fill_with(&mut part.metadata, previous.as_ref(), Some(substitute), &mut new_id)?;
    if let Some((name, error)) = filled.skipped.first() {
        return Err(format!("the part cannot also hold the substitute's library field {name}: {error}"));
    }
    for (id, value) in ordering {
        match value.filter(|value| !value.is_empty()) {
            Some(value) => {
                let standard = STANDARD.iter().find(|(key, _)| *key == id).map_or(id, |(_, name)| *name);
                let name = part.metadata.fields.get(id).map_or_else(|| standard.to_owned(), |field| field.name.clone());
                part.metadata.fields.insert(id.to_owned(), Field { name, value: value.clone() });
            }
            None => {
                part.metadata.fields.remove(id);
            }
        }
    }
    if let Some(value) = substitute.primary_value() {
        part.value = value;
    }
    part.part = Some(substitute.clone());
    Ok(())
}

/// Check a stored value override of `part` against the part this variant lists before its
/// overrides (Base, or `substitute` applied to it) with the typed check of a Base edit.
fn value_fits(part: &PartInstance, substitute: Option<&Selection>, value: &str) -> Result<(), String> {
    let mut listed = part.clone();
    if let Some(substitute) = substitute {
        substitute_into(&mut listed, substitute)?;
    }
    typed_override(&mut listed, value)
}

/// Check the part a variant lists (Base, its substitute, then its overrides) against the field
/// rules of a Base edit, so its BOM row never holds more than 64 component fields or two fields
/// with one name.
fn effective_fits(variant: &Variant, part: &PartInstance) -> Result<(), String> {
    variant.effective(part)?.metadata.validate()
}

/// The override keys of `part` that name neither `value`, a standard field nor a field the Base
/// part still has: their field was removed from Base after the override was set.
fn missing_fields<'v>(fields: &'v BTreeMap<String, String>, part: &PartInstance) -> Vec<&'v str> {
    fields
        .keys()
        .filter(|key| {
            key.as_str() != "value" && !part.metadata.fields.contains_key(key.as_str()) && !STANDARD.iter().any(|(id, _)| *id == key.as_str())
        })
        .map(String::as_str)
        .collect()
}

/// Apply one stored override. A value the selection cannot take as its primary quantity (only
/// possible when Base's library part changed after the override was checked; the export refuses
/// such a variant before listing it) is listed as typed. A custom
/// field of `base` that the substitute's library data removed comes back with Base's name, so
/// an explicit override always wins over the substitute.
fn override_into(part: &mut PartInstance, base: &PartInstance, key: &str, value: &str) {
    if key == "value" {
        let mut typed = part.clone();
        if typed_override(&mut typed, value).is_ok() {
            part.value = typed.value;
            part.part = typed.part;
        } else {
            part.value = value.to_owned();
            part.part = None;
        }
    } else if let Some(field) = part.metadata.fields.get_mut(key) {
        value.clone_into(&mut field.value);
    } else if let Some(field) = base.metadata.fields.get(key) {
        part.metadata.fields.insert(key.to_owned(), Field { name: field.name.clone(), value: value.to_owned() });
    } else if let Some((id, name)) = STANDARD.iter().find(|(id, _)| *id == key) {
        part.metadata.fields.insert((*id).to_owned(), Field { name: (*name).to_owned(), value: value.to_owned() });
    }
}

/// The package a substitute of `part` is checked against, given the project's effective package
/// choices `assignments`. On a board with an accepted update baseline, a board-eligible part the
/// baseline holds is checked against the package Update PCB accepted for it (the placed one),
/// never a pending choice; while its package choice differs from the accepted one, no package is
/// returned, so a verdict on the accepted package is never listed beside another, pending
/// footprint. Without a baseline, or for a part the baseline does not hold (one added after it,
/// before Update PCB adds it to the board), it is the part's effective package choice.
///
/// :raises: a `package:` mismatch when there is no such package or a package change is pending.
fn base_package(project: &Project, assignments: &BTreeMap<u64, Assignment>, part: &PartInstance) -> Result<Assignment, String> {
    let none = || format!("package: {} has no accepted package in Base to compare the substitute with", part.reference());
    let chosen = assignments.get(&part.ordinal);
    let baseline = project.board.baseline.as_ref().filter(|_| project.component_is_board_eligible(part.ordinal));
    let Some(state) = baseline.and_then(|baseline| baseline.components.get(&part.ordinal)) else {
        return chosen.cloned().ok_or_else(none);
    };
    let accepted = state.package.as_ref().ok_or_else(none)?;
    if chosen.map(crate::board::update::Package::from_assignment).as_ref() != Some(accepted) {
        return Err(format!(
            "package: {} has a package change that Update PCB has not accepted yet; a substitute is checked against the accepted package, so apply or undo the change first",
            part.reference()
        ));
    }
    let library = accepted.library.clone().ok_or_else(none)?;
    Ok(Assignment {
        component: part.ordinal,
        library,
        definition: accepted.definition.clone(),
        definition_revision: accepted.revision,
        mapping: accepted.mapping.clone(),
        unconnected_pads: accepted.unconnected_pads.clone(),
    })
}

/// The first way `substitute`'s symbol terminals differ from `part`'s live terminals: each
/// terminal's name and electrical type, and any alternate function selected on `part`, which the
/// substitute must declare with the same electrical type.
pub(crate) fn terminal_mismatch(project: &Project, part: &PartInstance, substitute: &Selection) -> Option<String> {
    let choices = project.pin_functions.owner(part.ordinal);
    let symbol = match substitute.resolved.schematic_symbol() {
        Ok(symbol) => symbol,
        Err(error) => return Some(format!("terminal function: {error}")),
    };
    let theirs: BTreeMap<&str, &PinDefinition> = symbol.pins.iter().map(|pin| (pin.number.as_str(), pin)).collect();
    let function = |name: Option<&str>, kind: ElectricalType| match name {
        Some(name) => format!("{name} ({})", kind.as_str()),
        None => format!("unnamed ({})", kind.as_str()),
    };
    for pin in &part.definition.pins {
        let Some(other) = theirs.get(pin.number.as_str()) else {
            return Some(format!(
                "terminal function: terminal {} {} is missing on the substitute",
                pin.number,
                function(pin.name.as_deref(), pin.electrical_type)
            ));
        };
        if (pin.name.as_deref(), pin.electrical_type) != (other.name.as_deref(), other.electrical_type) {
            return Some(format!(
                "terminal function: terminal {} is {} in Base but {} on the substitute",
                pin.number,
                function(pin.name.as_deref(), pin.electrical_type),
                function(other.name.as_deref(), other.electrical_type)
            ));
        }
        // An alternate function selected on the Base part must exist, with the same
        // electrical type, on the substitute's terminal.
        let selected = choices.and_then(|choices| choices.get(&pin.number));
        if let Some((selected, kind)) = selected.and_then(|name| pin.alternate(name)).map(|base| (base.name.as_str(), base.electrical_type)) {
            match other.alternate(selected).map(|alternate| alternate.electrical_type) {
                None => {
                    return Some(format!(
                        "terminal function: terminal {} uses the selected function {} in Base, which the substitute does not declare",
                        pin.number,
                        function(Some(selected), kind)
                    ));
                }
                Some(other_kind) if other_kind != kind => {
                    return Some(format!(
                        "terminal function: terminal {} uses the selected function {} in Base but the substitute declares it as {}",
                        pin.number,
                        function(Some(selected), kind),
                        function(Some(selected), other_kind)
                    ));
                }
                Some(_) => {}
            }
        }
    }
    if let Some(extra) = symbol.pins.iter().find(|pin| !part.definition.pins.iter().any(|base| base.number == pin.number)) {
        return Some(format!("terminal function: the substitute adds terminal {} ({})", extra.number, extra.electrical_type.as_str()));
    }
    None
}

/// The first way `substitute` differs from the Base part's accepted package (see
/// [`base_package`]; `assignments` are the project's effective package choices), checked in
/// order: the package (its footprint key, then its footprint content, which must equal the
/// footprint pinned in the project), the terminal functions (each terminal's name and electrical
/// type, and the alternate function selected on the Base part, which the substitute must declare
/// with the same type), then the terminal-to-pad map and unconnected pads. None means
/// mapping-compatible; electrical suitability is not checked.
pub(crate) fn mismatch(project: &Project, assignments: &BTreeMap<u64, Assignment>, part: &PartInstance, substitute: &Selection) -> Option<String> {
    let accepted = match base_package(project, assignments, part) {
        Ok(accepted) => accepted,
        Err(reason) => return Some(reason),
    };
    let Some(id) = &substitute.package else { return Some("package: the substitute names no package".into()) };
    let Some(package) = substitute.resolved.definition.packages.get(id) else {
        return Some(format!("package: the substitute has no package {id}"));
    };
    let footprint = &package.footprint;
    if (footprint.library.as_str(), footprint.id.as_str(), footprint.revision)
        != (accepted.library.as_str(), accepted.definition.as_str(), accepted.definition_revision)
    {
        return Some(format!(
            "package: the substitute's package {id} uses footprint {}/{} revision {}, Base uses {}/{} revision {}",
            footprint.library, footprint.id, footprint.revision, accepted.library, accepted.definition, accepted.definition_revision
        ));
    }
    // The same key can resolve to other content (a library source removed and added again), so
    // the substitute's footprint must equal the one the project pinned and the board uses.
    let pinned = project.assignment_definition(&accepted.key());
    if pinned.is_none() || substitute.resolved.footprints.get(id) != pinned {
        return Some(format!(
            "package: the substitute's footprint {}/{} revision {} differs in content from the footprint pinned in this project",
            footprint.library, footprint.id, footprint.revision
        ));
    }
    if let Some(reason) = terminal_mismatch(project, part, substitute) {
        return Some(reason);
    }
    let terminals: BTreeSet<&str> = accepted.mapping.keys().chain(package.mapping.keys()).map(String::as_str).collect();
    for terminal in terminals {
        let base = accepted.mapping.get(terminal).map(|ids| pads(ids.pads())).unwrap_or_default();
        let other = package.mapping.get(terminal).map(|ids| pads(ids)).unwrap_or_default();
        if base != other {
            let list = |set: &BTreeSet<&str>| if set.is_empty() { "no pad".to_owned() } else { set.iter().copied().collect::<Vec<_>>().join(", ") };
            return Some(format!("pad: terminal {terminal} lands on {} in Base but on {} on the substitute", list(&base), list(&other)));
        }
    }
    if pads(&accepted.unconnected_pads) != pads(&package.unconnected_pads) {
        return Some("pad: the substitute leaves other pads unconnected than Base".into());
    }
    None
}

/// Whether `substitute` orders the same thing as the Base selection: the same library part
/// revision and the same manufacturer record, or none on both.
fn same_orderable(base: &Selection, substitute: &Selection) -> bool {
    base.resolved.definition.reference() == substitute.resolved.definition.reference()
        && base.manufacturer.as_ref().map(|record| record.reference()) == substitute.manufacturer.as_ref().map(|record| record.reference())
}

/// A pad list as a set, so order and repeats do not count.
fn pads(pads: &[String]) -> BTreeSet<&str> {
    pads.iter().map(String::as_str).collect()
}

/// The component IDs of `ordinals` whose part no longer exists in `project`, in ordinal order.
fn stale_ids(ordinals: BTreeSet<u64>, project: &Project) -> Vec<String> {
    ordinals.into_iter().filter(|ordinal| !project.components.contains_key(ordinal)).map(component_id).collect()
}

/// The public ID of a component ordinal.
fn component_id(ordinal: u64) -> String {
    format!("component-{ordinal}")
}

/// The ordinal of a `component-N` ID.
fn ordinal(id: &str) -> Option<u64> {
    crate::schematic::wiring::parse_id(id, "component-")
}

/// A name is trimmed, nonempty text of at most [`MAX_NAME`] characters without control
/// characters. `Base` names the design itself, so no variant may take it.
fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.trim() != name || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(format!("A variant name is 1 to {MAX_NAME} characters, without leading or trailing spaces or control characters."));
    }
    if name.eq_ignore_ascii_case("base") {
        return Err("Base is the design itself; choose another variant name.".into());
    }
    Ok(())
}

/// Check a native variant set: bounded, sorted distinct IDs and distinct names.
pub(crate) fn validate(variants: &[Variant]) -> Result<(), String> {
    if variants.len() > MAX_VARIANTS {
        return Err(format!("A project keeps at most {MAX_VARIANTS} assembly variants."));
    }
    let mut names = std::collections::BTreeSet::new();
    for (index, variant) in variants.iter().enumerate() {
        if index > 0 && variants[index - 1].id >= variant.id {
            return Err("Assembly variants need distinct IDs.".into());
        }
        if !names.insert(variant.name.to_lowercase()) {
            return Err(format!("Two assembly variants are named {}.", variant.name));
        }
    }
    Ok(())
}

impl Project {
    /// Authored assembly variants, sorted by stable variant ID.
    pub fn assembly_variants(&self) -> &[Variant] {
        &self.assembly_variants
    }

    /// Resolve a build for export by exact name or stable ID, applying the same stale-entry
    /// and package compatibility checks as the assembly files.
    ///
    /// # Errors
    /// Returns [`CommandError::InvalidParams`] for an unknown selector and
    /// [`CommandError::Unavailable`] for a stale or incompatible build.
    pub fn export_variant(&self, selector: &str) -> Result<&Variant, CommandError> {
        let unknown = || CommandError::InvalidParams(format!("Unknown assembly variant: {selector:?}"));
        let variant = self
            .assembly_variants()
            .iter()
            .find(|variant| variant.name == selector)
            .or_else(|| self.assembly_variants().iter().find(|variant| variant.id.to_string() == selector))
            .ok_or_else(unknown)?;
        self.usable_variant(variant.id)
    }

    /// The variant `params["variant"]` selects: none for an absent or null value (Base), else
    /// the one [`Self::usable_variant`] returns.
    pub(crate) fn selected_variant(&self, params: &Value) -> Result<Option<&Variant>, CommandError> {
        let Some(value) = params.get("variant").filter(|value| !value.is_null()) else { return Ok(None) };
        self.usable_variant(variant_id(value)?).map(Some)
    }

    /// The variant `id` when its build can be listed and drawn. An unknown variant, one with
    /// stale entries, or one whose substitute no longer matches its Base part's accepted package
    /// is refused.
    pub fn usable_variant(&self, id: Uuid) -> Result<&Variant, CommandError> {
        let variant = self.assembly_variants.iter().find(|variant| variant.id == id).ok_or_else(|| missing(id))?;
        let stale = variant.stale(self);
        if !stale.is_empty() {
            return Err(CommandError::Unavailable(format!(
                "Variant {} has choices, overrides or substitutions for parts that no longer exist: {}. Clear them with {SET_VARIANT_POPULATION}, {SET_VARIANT_OVERRIDES} or {SET_VARIANT_SUBSTITUTION} (null), then export again.",
                variant.name,
                stale.join(", ")
            )));
        }
        if !variant.substitutions.is_empty() {
            let assignments = self.effective_package_assignments();
            for (ordinal, substitute) in &variant.substitutions {
                let part = &self.components[ordinal];
                if let Some(reason) = mismatch(self, &assignments, part, substitute) {
                    return Err(CommandError::Unavailable(format!(
                        "Variant {} substitutes {} ({}), which no longer matches its Base part: {reason}. Clear it with {SET_VARIANT_SUBSTITUTION} (null), then export again.",
                        variant.name,
                        part.reference(),
                        component_id(*ordinal)
                    )));
                }
                if let Err(message) = substitute_into(&mut part.clone(), substitute) {
                    return Err(CommandError::Unavailable(format!(
                        "Variant {} substitutes {} ({}), which the part can no longer list in full: {message}. Clear it with {SET_VARIANT_SUBSTITUTION} (null) or remove Base fields, then export again.",
                        variant.name,
                        part.reference(),
                        component_id(*ordinal)
                    )));
                }
            }
        }
        for (ordinal, fields) in &variant.overrides {
            let (Some(part), Some(value)) = (self.components.get(ordinal), fields.get("value")) else { continue };
            if let Err(message) = value_fits(part, variant.substitutions.get(ordinal), value) {
                return Err(CommandError::Unavailable(format!(
                    "Variant {} overrides the value of {} ({}) with {value:?}, which the part no longer takes: {message}. Change or clear it with {SET_VARIANT_OVERRIDES}, then export again.",
                    variant.name,
                    part.reference(),
                    component_id(*ordinal)
                )));
            }
        }
        for (ordinal, fields) in &variant.overrides {
            let Some(part) = self.components.get(ordinal) else { continue };
            let missing = missing_fields(fields, part);
            if !missing.is_empty() {
                return Err(CommandError::Unavailable(format!(
                    "Variant {} overrides fields of {} ({}) that the part no longer has: {}. Clear them with {SET_VARIANT_OVERRIDES} (null), then export again.",
                    variant.name,
                    part.reference(),
                    component_id(*ordinal),
                    missing.join(", ")
                )));
            }
        }
        let listed: BTreeSet<u64> = variant.overrides.keys().chain(variant.substitutions.keys()).copied().collect();
        for ordinal in listed {
            let part = &self.components[&ordinal];
            if let Err(message) = effective_fits(variant, part) {
                return Err(CommandError::Unavailable(format!(
                    "Variant {} lists {} ({}) with fields a Base edit refuses: {message}. Change or clear its overrides with {SET_VARIANT_OVERRIDES} or its substitution with {SET_VARIANT_SUBSTITUTION}, then export again.",
                    variant.name,
                    part.reference(),
                    component_id(ordinal)
                )));
            }
        }
        Ok(variant)
    }
}

/// Parse a non-nil variant UUID.
fn variant_id(value: &Value) -> Result<Uuid, CommandError> {
    serde_json::from_value::<Uuid>(value.clone())
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("`variant` must be a non-nil UUID.".into()))
}

fn missing(id: Uuid) -> CommandError {
    CommandError::InvalidParams(format!("There is no assembly variant {id} in this project."))
}

impl Session {
    /// Create, rename, repopulate, override, substitute or delete one variant at the supplied
    /// revision, as one undo step. A refusal, a no-op or a dry run publishes nothing. The first
    /// variant adopts the native folder layout and sheet occurrences in the same step, so the
    /// project saves and reopens with it.
    pub(crate) fn edit_variant(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        let Some(prepared) = self.prepare_variant(command, params)? else { return Ok(()) };
        if params["dry_run"].as_bool() == Some(true) {
            return Ok(());
        }
        self.publish(prepared);
        Ok(())
    }

    /// Check an override or substitution edit without publishing it: the revision, `dry_run`
    /// and the variant as inspection would list it after the edit.
    pub(crate) fn preview_variant(&self, command: &str, params: &Value) -> Result<Value, CommandError> {
        let id = variant_id(&params["variant"])?;
        let prepared = self.prepare_variant(command, params)?;
        let project = match &prepared {
            Some(prepared) => prepared.snapshot.as_ref(),
            None => self.open_project()?,
        };
        let variant = project.assembly_variants.iter().find(|variant| variant.id == id).ok_or_else(|| missing(id))?;
        let assignments = project.effective_package_assignments();
        Ok(json!({"revision": self.revision, "dry_run": true, "variant": entry(project, variant, &assignments)}))
    }

    /// Build, prepare and natively validate the project after the edit, or return None when it
    /// changes nothing. Checking native encoding here refuses colliding pinned library records
    /// and document limit violations, and checks packaged artwork on every substitute package
    /// (including unselected footprints) before publishing or approving a dry run.
    fn prepare_variant(&self, command: &str, params: &Value) -> Result<Option<crate::board::relations::Prepared>, CommandError> {
        let Some(candidate) = self.variant_candidate(command, params)? else { return Ok(None) };
        let prepared = self.prepare_change(candidate)?;
        crate::persistence::encode_documents(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
        Ok(Some(prepared))
    }

    /// The project after the edit, or None when it changes nothing.
    fn variant_candidate(&self, command: &str, params: &Value) -> Result<Option<Project>, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let id = variant_id(&params["variant"])?;
        let mut candidate = project.clone();
        let variants = Arc::make_mut(&mut candidate.assembly_variants);
        let found = variants.binary_search_by_key(&id, |variant| variant.id);
        let name = |variants: &[Variant], own: Option<Uuid>| -> Result<String, CommandError> {
            let name = params["name"].as_str().unwrap_or_default();
            check_name(name).map_err(CommandError::InvalidParams)?;
            if variants.iter().any(|other| Some(other.id) != own && other.name.to_lowercase() == name.to_lowercase()) {
                return Err(CommandError::InvalidParams(format!("A variant named {name} already exists in this project.")));
            }
            Ok(name.to_owned())
        };
        match (command, found) {
            (CREATE_VARIANT, Ok(_)) => return Err(CommandError::InvalidParams(format!("An assembly variant {id} already exists."))),
            (CREATE_VARIANT, Err(index)) => {
                if variants.len() >= MAX_VARIANTS {
                    return Err(CommandError::CapExceeded(format!("A project keeps at most {MAX_VARIANTS} assembly variants.")));
                }
                let name = name(variants, None)?;
                variants.insert(index, Variant { id, name, ..Variant::default() });
            }
            (_, Err(_)) => return Err(missing(id)),
            (RENAME_VARIANT, Ok(index)) => {
                let name = name(variants, Some(id))?;
                if variants[index].name == name {
                    return Ok(None);
                }
                variants[index].name = name;
            }
            (SET_VARIANT_POPULATION, Ok(index)) => {
                if !populate(&mut variants[index].population, &params["population"], project)? {
                    return Ok(None);
                }
            }
            (SET_VARIANT_OVERRIDES, Ok(index)) => {
                if !override_fields(&mut variants[index], &params["overrides"], project)? {
                    return Ok(None);
                }
            }
            (SET_VARIANT_SUBSTITUTION, Ok(index)) => {
                if !self.substitute(&mut variants[index], params, project)? {
                    return Ok(None);
                }
            }
            (_, Ok(index)) => {
                variants.remove(index);
            }
        }
        if !candidate.assembly_variants.is_empty() {
            if candidate.layout.is_none() {
                candidate = candidate.with_board_folders(".").map_err(CommandError::InvalidParams)?;
            }
            if !candidate.has_sheet_occurrences() {
                candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
        }
        Ok(Some(candidate))
    }

    /// Set or clear the substitute of `params["component"]`: null clears it (also for a part
    /// that no longer exists); otherwise the exact library part, package and optional
    /// manufacturer record are resolved as for a placement and must match the Base part's
    /// accepted package, terminals and pad map. A refusal names the first mismatch. A stored
    /// value override must still pass the typed value check of the part listed afterwards: the
    /// new substitute, or Base when the substitution is cleared, and that part with the stored
    /// overrides must keep the component field rules. Returns whether anything changed.
    fn substitute(&self, variant: &mut Variant, params: &Value, project: &Project) -> Result<bool, CommandError> {
        let component = params["component"].as_str().unwrap_or_default();
        let ordinal = ordinal(component).ok_or_else(|| CommandError::InvalidParams(format!("{component}: not a component ID")))?;
        let request = &params["substitute"];
        if request.is_null() {
            if let Some(part) = project.components.get(&ordinal)
                && variant.substitutions.contains_key(&ordinal)
                && let Some(fields) = variant.overrides.get(&ordinal)
            {
                if let Some(value) = fields.get("value") {
                    value_fits(part, None, value).map_err(|message| {
                        CommandError::InvalidParams(format!(
                            "{component} ({}): the variant's value override {value:?} does not fit the Base part: {message}. Change or clear it with {SET_VARIANT_OVERRIDES} first. The project is unchanged.",
                            part.reference()
                        ))
                    })?;
                }
                let mut trial = Variant::default();
                trial.overrides.insert(ordinal, fields.clone());
                effective_fits(&trial, part).map_err(|message| {
                    CommandError::InvalidParams(format!(
                        "{component} ({}): with the variant's overrides the Base part breaks the component field rules: {message}. Clear some overrides with {SET_VARIANT_OVERRIDES} first. The project is unchanged.",
                        part.reference()
                    ))
                })?;
            }
            return Ok(variant.substitutions.remove(&ordinal).is_some());
        }
        let part = project.components.get(&ordinal).ok_or_else(|| {
            CommandError::InvalidParams(format!("{component}: no such component; a stale substitution can only be cleared with null."))
        })?;
        let substitute = crate::part_instances::commands::substitute(self, request, part.part.as_ref())
            .map_err(|error| crate::part_instances::fields::row_error(component, error))?;
        if part.part.as_ref().is_some_and(|base| same_orderable(base, &substitute)) {
            return Err(CommandError::InvalidParams(format!(
                "{component} ({}): the substitute is the Base part itself (the same library part and manufacturer record); choose another manufacturer record or library part, or clear the substitution with null. The project is unchanged.",
                part.reference()
            )));
        }
        let assignments = project.effective_package_assignments();
        if let Some(reason) = mismatch(project, &assignments, part, &substitute) {
            return Err(CommandError::InvalidParams(format!(
                "{component} ({}): the substitute is not mapping-compatible with the Base part: {reason}. The project is unchanged.",
                part.reference()
            )));
        }
        substitute_into(&mut part.clone(), &substitute)
            .map_err(|message| CommandError::InvalidParams(format!("{component} ({}): {message}. The project is unchanged.", part.reference())))?;
        if let Some(value) = variant.overrides.get(&ordinal).and_then(|fields| fields.get("value")) {
            value_fits(part, Some(&substitute), value).map_err(|message| {
                CommandError::InvalidParams(format!("{component}: the variant's value override {value:?} does not fit the substitute: {message}"))
            })?;
        }
        let mut trial = Variant::default();
        if let Some(fields) = variant.overrides.get(&ordinal) {
            trial.overrides.insert(ordinal, fields.clone());
        }
        trial.substitutions.insert(ordinal, substitute.clone());
        effective_fits(&trial, part).map_err(|message| {
            CommandError::InvalidParams(format!(
                "{component} ({}): with the variant's overrides the substituted part breaks the component field rules: {message}. Clear some overrides with {SET_VARIANT_OVERRIDES} first. The project is unchanged.",
                part.reference()
            ))
        })?;
        Ok(variant.substitutions.insert(ordinal, substitute.clone()).is_none_or(|before| before != substitute))
    }

    /// List the project's variants: each choice, override and substitution with the part's
    /// current reference (null when stale), and the stale component IDs.
    pub(crate) fn inspect_variants(&self) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let assignments = if project.assembly_variants.iter().any(|variant| !variant.substitutions.is_empty()) {
            project.effective_package_assignments()
        } else {
            BTreeMap::new()
        };
        let variants: Vec<_> = project.assembly_variants.iter().map(|variant| entry(project, variant, &assignments)).collect();
        Ok(json!({"revision": self.revision, "variants": variants}))
    }
}

/// One variant as inspection lists it. An override lists in `missing_fields` the fields its part
/// no longer has, which refuse the variant's export until cleared. A substitution reports its
/// mapping check (`mapping`, with the first `mismatch` when it no longer matches) and,
/// separately, its electrical suitability, which is never verified here.
fn entry(project: &Project, variant: &Variant, assignments: &BTreeMap<u64, Assignment>) -> Value {
    let reference = |ordinal: &u64| project.components.get(ordinal).map(PartInstance::reference);
    let population: Vec<_> = variant
        .population
        .iter()
        .map(|(ordinal, fitted)| json!({"component": component_id(*ordinal), "reference": reference(ordinal), "fitted": fitted}))
        .collect();
    let overrides: Vec<_> = variant
        .overrides
        .iter()
        .map(|(ordinal, fields)| {
            let missing = project.components.get(ordinal).map(|part| missing_fields(fields, part)).unwrap_or_default();
            json!({"component": component_id(*ordinal), "reference": reference(ordinal), "fields": fields, "missing_fields": missing})
        })
        .collect();
    let substitutions: Vec<_> = variant
        .substitutions
        .iter()
        .map(|(ordinal, substitute)| {
            let mapping = match project.components.get(ordinal) {
                None => json!({"mapping": "stale", "mismatch": null}),
                Some(part) => match mismatch(project, assignments, part, substitute) {
                    None => json!({"mapping": MAPPING_COMPATIBLE, "mismatch": null}),
                    Some(reason) => json!({"mapping": "not mapping-compatible", "mismatch": reason}),
                },
            };
            let manufacturer = substitute
                .manufacturer
                .as_ref()
                .map(|record| json!({"manufacturer": record.manufacturer, "manufacturer_part_number": record.mpn, "reference": record.reference()}));
            json!({"component": component_id(*ordinal), "reference": reference(ordinal), "part": substitute.resolved.definition.reference(),
                "package": substitute.package, "manufacturer": manufacturer, "mapping": mapping["mapping"], "mismatch": mapping["mismatch"],
                "electrical_suitability": NOT_VERIFIED})
        })
        .collect();
    json!({"id": variant.id, "name": variant.name, "population": population, "overrides": overrides, "substitutions": substitutions,
        "stale": variant.stale(project)})
}

/// Apply `{component-N: null | {field: text | null}}` to a variant's overrides: null clears a
/// part's overrides or one field's, and is the only value accepted for a part that no longer
/// exists. `value` takes the Base edit's typed check (on the substitute when the variant has one)
/// and is stored canonical; other keys name a standard field or one of the part's custom fields
/// and must pass the Base field check. `reference` and `footprint` are refused. Returns whether
/// anything changed.
fn override_fields(variant: &mut Variant, changes: &Value, project: &Project) -> Result<bool, CommandError> {
    let changes = changes
        .as_object()
        .filter(|changes| !changes.is_empty())
        .ok_or_else(|| CommandError::InvalidParams("`overrides` maps one or more component IDs to an object of fields, or null.".into()))?;
    let before = variant.overrides.clone();
    for (component, fields) in changes {
        let ordinal = ordinal(component).ok_or_else(|| CommandError::InvalidParams(format!("{component}: not a component ID")))?;
        let fail = |message: String| CommandError::InvalidParams(format!("{component}: {message}"));
        let fields = match fields {
            Value::Null => {
                variant.overrides.remove(&ordinal);
                continue;
            }
            Value::Object(fields) => fields,
            _ => return Err(fail("overrides must be an object of fields or null".into())),
        };
        if let Some(key) = fields.keys().find(|key| BASE_ONLY.contains(&key.as_str())) {
            return Err(fail(format!("`{key}` cannot be overridden in a variant; references and footprint assignments stay those of Base.")));
        }
        let Some(part) = project.components.get(&ordinal) else {
            if fields.values().all(Value::is_null) {
                clear_fields(variant, ordinal, fields);
                continue;
            }
            return Err(fail("no such component; a stale override can only be cleared with null.".into()));
        };
        set_part_overrides(variant, part, fields).map_err(fail)?;
    }
    Ok(variant.overrides != before)
}

/// Check and store one part's override edits.
fn set_part_overrides(variant: &mut Variant, part: &PartInstance, fields: &Map<String, Value>) -> Result<(), String> {
    let ordinal = part.ordinal;
    // A patch that only clears overrides needs no check: clearing never adds a field, and the
    // export still refuses the variant while its substitute or other overrides do not fit.
    if fields.values().all(Value::is_null) {
        clear_fields(variant, ordinal, fields);
        return Ok(());
    }
    let mut stored = variant.overrides.get(&ordinal).map(|stored| BTreeMap::clone(stored)).unwrap_or_default();
    // The part this build lists before its own overrides: Base or the substitute.
    let listed = match variant.substitutions.get(&ordinal) {
        Some(substitute) => {
            let mut listed = part.clone();
            substitute_into(&mut listed, substitute)?;
            Cow::Owned(listed)
        }
        None => Cow::Borrowed(part),
    };
    for (key, value) in fields {
        let value = match value {
            Value::Null => {
                stored.remove(key);
                continue;
            }
            Value::String(value) => value,
            _ => return Err(format!("override `{key}` must be text or null")),
        };
        if key == "value" {
            let mut typed = PartInstance::clone(&listed);
            typed_override(&mut typed, value)?;
            stored.insert(key.clone(), typed.value);
            continue;
        }
        let standard = STANDARD.iter().find(|(id, _)| *id == key);
        let name = match (part.metadata.fields.get(key), standard) {
            (Some(field), _) => field.name.clone(),
            (None, Some((_, name))) => (*name).to_owned(),
            (None, None) => {
                return Err(format!(
                    "the part has no field `{key}`; a variant overrides value, the standard fields or the part's existing custom fields"
                ));
            }
        };
        let mut metadata = listed.metadata.clone();
        metadata.fields.insert(key.clone(), Field { name, value: value.clone() });
        metadata.validate()?;
        stored.insert(key.clone(), value.clone());
    }
    if stored.len() > MAX_OVERRIDES {
        return Err(format!("a variant overrides at most {MAX_OVERRIDES} fields of one part"));
    }
    let mut trial = Variant::default();
    let stored = Arc::new(stored);
    trial.overrides.insert(ordinal, Arc::clone(&stored));
    if let Some(substitute) = variant.substitutions.get(&ordinal) {
        trial.substitutions.insert(ordinal, substitute.clone());
    }
    effective_fits(&trial, part)?;
    variant.overrides.insert(ordinal, stored);
    retain_nonempty(variant, ordinal);
    Ok(())
}

/// Clear the overrides `fields` names for the part `ordinal`, copying its map only when one of
/// them is set, and drop the map once it holds nothing.
fn clear_fields(variant: &mut Variant, ordinal: u64, fields: &Map<String, Value>) {
    if let Some(stored) = variant.overrides.get_mut(&ordinal)
        && fields.keys().any(|key| stored.contains_key(key))
    {
        Arc::make_mut(stored).retain(|key, _| !fields.contains_key(key));
    }
    retain_nonempty(variant, ordinal);
}

/// Drop a part's override map once it holds nothing.
fn retain_nonempty(variant: &mut Variant, ordinal: u64) {
    if variant.overrides.get(&ordinal).is_some_and(|fields| fields.is_empty()) {
        variant.overrides.remove(&ordinal);
    }
}

/// Apply `{component-N: true | false | null}` to a variant's choices; null clears a choice and
/// is the only value accepted for a part that no longer exists. Returns whether anything changed.
fn populate(population: &mut BTreeMap<u64, bool>, changes: &Value, project: &Project) -> Result<bool, CommandError> {
    let changes = changes
        .as_object()
        .filter(|changes| !changes.is_empty())
        .ok_or_else(|| CommandError::InvalidParams("`population` maps one or more component IDs to true, false or null.".into()))?;
    let before = population.clone();
    for (component, fitted) in changes {
        let ordinal = ordinal(component).ok_or_else(|| CommandError::InvalidParams(format!("{component}: not a component ID")))?;
        match fitted {
            Value::Null => {
                population.remove(&ordinal);
            }
            Value::Bool(_) if !project.components.contains_key(&ordinal) => {
                return Err(CommandError::InvalidParams(format!("{component}: no such component; a stale choice can only be cleared with null.")));
            }
            Value::Bool(fitted) => {
                population.insert(ordinal, *fitted);
            }
            _ => return Err(CommandError::InvalidParams(format!("{component}: fitted must be true, false or null"))),
        }
    }
    Ok(*population != before)
}

#[cfg(test)]
mod tests;
