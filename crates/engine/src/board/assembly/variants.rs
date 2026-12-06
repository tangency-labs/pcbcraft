//! Named assembly variants of the project: which parts each build fits. Variants belong to the
//! project, not to a board, so they work on a schematic with no board yet; every BOM of the
//! project and the board's assembly export read the same variants.
//!
//! A variant stores sparse fitted / not-fitted choices keyed by the stable component identity
//! (`component-N`), so a choice follows the part through reference renames and covers every unit
//! of a multi-unit part. A part without a choice follows its Base do-not-populate attribute, and
//! a variant never edits that attribute, the board geometry or connectivity. A choice whose part
//! was deleted is kept and reported as stale: inspection lists it, the variant's export is refused
//! until it is cleared, and Undo of the deletion makes it current again.
use crate::{CommandError, Project, Session, schematic::PartInstance};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

/// Create a named variant of a board with no choices yet.
pub const CREATE_VARIANT: &str = "project.create_variant";
/// Rename a variant.
pub const RENAME_VARIANT: &str = "project.rename_variant";
/// Set, change or clear the fitted choice of one or more parts in a variant.
pub const SET_VARIANT_POPULATION: &str = "project.set_variant_population";
/// Delete a variant.
pub const DELETE_VARIANT: &str = "project.delete_variant";
/// List the project's variants with their choices and stale references.
pub const INSPECT_VARIANTS: &str = "project.inspect_variants";
/// The most variants one project keeps.
pub const MAX_VARIANTS: usize = 128;
/// The longest variant name, in characters.
pub const MAX_NAME: usize = 80;
/// The native document format of one variant.
pub(crate) const FORMAT: &str = "pcbcraft-variant/1";

/// One named variant of the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    /// Stable identity, independent of the name and the storage path.
    pub id: Uuid,
    pub name: String,
    /// Fitted (`true`) or not fitted (`false`) by component ordinal; absent follows Base.
    pub population: BTreeMap<u64, bool>,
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

    /// Component IDs of choices whose part no longer exists in `project`, in ordinal order.
    pub fn stale(&self, project: &Project) -> Vec<String> {
        self.population.keys().filter(|ordinal| !project.components.contains_key(ordinal)).map(|ordinal| component_id(*ordinal)).collect()
    }

    /// The native document: the header, then one choice per line in component order, so a
    /// changed choice changes one line.
    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        let text = |value: &str| serde_json::to_string(value).map_err(|error| error.to_string());
        let mut bytes =
            format!("{{\n  \"format\": \"{FORMAT}\",\n  \"id\": \"{}\",\n  \"name\": {},\n  \"population\": [", self.id, text(&self.name)?);
        for (index, (ordinal, fitted)) in self.population.iter().enumerate() {
            let comma = if index == 0 { "" } else { "," };
            bytes.push_str(&format!("{comma}\n    {{\"component\": \"{}\", \"fitted\": {fitted}}}", component_id(*ordinal)));
        }
        bytes.push_str(if self.population.is_empty() { "]\n}\n" } else { "\n  ]\n}\n" });
        Ok(bytes.into_bytes())
    }

    /// Read a native document, checking its tag, name and choices; identity checks are the caller's.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Choice {
            component: String,
            fitted: bool,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Document {
            format: String,
            id: Uuid,
            name: String,
            population: Vec<Choice>,
        }
        let document: Document = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if document.format != FORMAT {
            return Err(format!("unsupported variant format {}; this version reads {FORMAT}", document.format));
        }
        if document.id.is_nil() {
            return Err("a variant needs a non-nil id".into());
        }
        check_name(&document.name)?;
        let mut population = BTreeMap::new();
        for choice in document.population {
            let ordinal = ordinal(&choice.component).ok_or_else(|| format!("{}: not a component ID", choice.component))?;
            if population.insert(ordinal, choice.fitted).is_some() {
                return Err(format!("{}: listed twice", choice.component));
            }
        }
        Ok(Self { id: document.id, name: document.name, population })
    }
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

    /// The variant `params["variant"]` selects: none for an absent or null value (Base). An
    /// unknown variant or one with stale choices is refused.
    pub(crate) fn selected_variant(&self, params: &Value) -> Result<Option<&Variant>, CommandError> {
        let Some(value) = params.get("variant").filter(|value| !value.is_null()) else { return Ok(None) };
        let id = variant_id(value)?;
        let variant = self.assembly_variants.iter().find(|variant| variant.id == id).ok_or_else(|| missing(id))?;
        let stale = variant.stale(self);
        if !stale.is_empty() {
            return Err(CommandError::Unavailable(format!(
                "Variant {} has choices for parts that no longer exist: {}. Clear them with {SET_VARIANT_POPULATION} (null), then export again.",
                variant.name,
                stale.join(", ")
            )));
        }
        Ok(Some(variant))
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
    /// Create, rename, repopulate or delete one variant at the supplied revision, as one undo
    /// step. A refusal or a no-op publishes nothing. The first variant adopts the native folder
    /// layout and sheet occurrences in the same step, so the project saves and reopens with it.
    pub(crate) fn edit_variant(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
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
                variants.insert(index, Variant { id, name, population: BTreeMap::new() });
            }
            (_, Err(_)) => return Err(missing(id)),
            (RENAME_VARIANT, Ok(index)) => {
                let name = name(variants, Some(id))?;
                if variants[index].name == name {
                    return Ok(());
                }
                variants[index].name = name;
            }
            (SET_VARIANT_POPULATION, Ok(index)) => {
                if !populate(&mut variants[index].population, &params["population"], project)? {
                    return Ok(());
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
        self.change(candidate)
    }

    /// List the project's variants: each choice with the part's current reference (null when
    /// stale) and the stale component IDs.
    pub(crate) fn inspect_variants(&self) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let variants: Vec<_> = project
            .assembly_variants
            .iter()
            .map(|variant| {
                let population: Vec<_> = variant
                    .population
                    .iter()
                    .map(|(ordinal, fitted)| {
                        let reference = project.components.get(ordinal).map(PartInstance::reference);
                        json!({"component": component_id(*ordinal), "reference": reference, "fitted": fitted})
                    })
                    .collect();
                json!({"id": variant.id, "name": variant.name, "population": population, "stale": variant.stale(project)})
            })
            .collect();
        Ok(json!({"revision": self.revision, "variants": variants}))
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
