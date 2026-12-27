//! Native dependency closure storage is shared by folders, archives and schematic clipboard payloads.
use super::{Record, Selection};
use crate::{
    library::{
        parts::{Category, ManufacturerPart, ModelRecord, PartDefinition, Reference},
        sources::ResolvedPart,
    },
    persistence::Documents,
    schematic::SymbolDefinition,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Bounded immutable decode caches keep repeated instances from reparsing the same library records.
#[derive(Default)]
pub(crate) struct Reader {
    parts: BTreeMap<Reference, Arc<ResolvedPart>>,
    manufacturers: BTreeMap<Reference, Arc<ManufacturerPart>>,
}
/// Stable paths derive only from validated kind and immutable identity, never source file locations.
fn path(kind: &str, reference: &Reference) -> Result<String, String> {
    reference.validate()?;
    Ok(format!("library/{kind}/{}/{}.r{}.json", reference.library, reference.id, reference.revision))
}
/// Reject content collisions before inserting a second dependency under an existing identity.
pub(crate) fn insert(documents: &mut Documents, path: String, bytes: Vec<u8>) -> Result<(), String> {
    if bytes.len() > crate::persistence::MAX_DOCUMENT_BYTES {
        return Err("Pinned dependency exceeds its native document limit.".into());
    }
    match documents.entry(path) {
        std::collections::btree_map::Entry::Occupied(existing) if existing.get() != &bytes => {
            return Err(format!("Conflicting pinned definition {}.", existing.key()));
        }
        std::collections::btree_map::Entry::Occupied(_) => {}
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(bytes);
        }
    }
    Ok(())
}
/// Write a canonical JSON dependency without a specialized native definition codec.
fn write<T: serde::Serialize>(documents: &mut Documents, kind: &str, reference: &Reference, value: &T) -> Result<usize, String> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    let len = bytes.len();
    insert(documents, path(kind, reference)?, bytes)?;
    Ok(len)
}

/// An already validated selection contributes one pinned dependency per step. Preserve
/// the canonical bytes and conflict checks even for different allocations at the same path.
#[derive(Default)]
pub(crate) struct DependencyEncoding {
    phase: u8,
    footprint: Option<String>,
    model: Option<Reference>,
}

impl DependencyEncoding {
    /// Retain at most one dependency, checking packaged assets on each footprint against the
    /// project just as on open. Return bytes processed and completion after the complete closure, including unused packages.
    pub(crate) fn step(
        &mut self,
        selection: &Selection,
        payloads: &crate::persistence::assets::Payloads,
        documents: &mut Documents,
        footprint_steps: &mut BTreeSet<String>,
    ) -> Result<(bool, usize), String> {
        let bytes = match self.phase {
            0 => write(documents, "parts", &selection.resolved.definition.reference(), selection.resolved.definition.as_ref())?,
            1 => match &selection.resolved.category {
                Some(category) => write(documents, "categories", &category.reference(), category.as_ref())?,
                None => 0,
            },
            2 => {
                let choices = &selection.resolved.footprints;
                let next = self.footprint.as_ref().map_or_else(
                    || choices.first_key_value(),
                    |key| choices.range((std::ops::Bound::Excluded(key.clone()), std::ops::Bound::Unbounded)).next(),
                );
                if let Some((key, footprint)) = next {
                    crate::persistence::assets::check_references(footprint, payloads)?;
                    footprint_steps.extend(crate::persistence::assets::footprint_steps(footprint).cloned());
                    let reference = Reference { library: footprint.library.clone(), id: footprint.id.clone(), revision: footprint.revision };
                    let bytes = crate::board::definition::write_saved(footprint)?;
                    let len = bytes.len();
                    insert(documents, path("footprints", &reference)?, bytes)?;
                    self.footprint = Some(key.clone());
                    return Ok((false, len));
                }
                0
            }
            3 => {
                let models = &selection.resolved.models;
                let next = self.model.as_ref().map_or_else(
                    || models.first_key_value(),
                    |key| models.range((std::ops::Bound::Excluded(key.clone()), std::ops::Bound::Unbounded)).next(),
                );
                if let Some((reference, model)) = next {
                    let bytes = model.encode()?.into_bytes();
                    let len = bytes.len();
                    insert(documents, path("models", reference)?, bytes)?;
                    self.model = Some(reference.clone());
                    return Ok((false, len));
                }
                0
            }
            4 => {
                let bytes = match &selection.manufacturer {
                    Some(manufacturer) => write(documents, "manufacturer-parts", &manufacturer.reference(), manufacturer.as_ref())?,
                    None => 0,
                };
                *self = Self::default();
                return Ok((true, bytes));
            }
            _ => return Err("invalid pinned dependency encoding phase".into()),
        };
        self.phase += 1;
        Ok((false, bytes))
    }
}
/// Read one declared dependency, marking it used only after its path and encoding pass validation.
fn text<'a>(documents: &'a Documents, used: &mut BTreeSet<String>, kind: &str, reference: &Reference) -> Result<&'a str, String> {
    let path = path(kind, reference)?;
    let bytes = documents.get(&path).ok_or_else(|| format!("Missing pinned dependency {path}."))?;
    let text = std::str::from_utf8(bytes).map_err(|error| format!("{path}: {error}"))?;
    used.insert(path);
    Ok(text)
}
/// The symbol a stored part record pins, for a record (a variant's substitute) whose symbol no
/// component supplies. The part is read again, with every check, when its selection is resolved.
pub(crate) fn part_symbol(documents: &Documents, reference: &Reference) -> Result<Reference, String> {
    let path = path("parts", reference)?;
    let bytes = documents.get(&path).ok_or_else(|| format!("Missing pinned dependency {path}."))?;
    let part = PartDefinition::read_saved(std::str::from_utf8(bytes).map_err(|error| format!("{path}: {error}"))?)?;
    part.symbol.ok_or_else(|| format!("{path}: the pinned part has no symbol"))
}
/// Read a pinned model record. A missing, unreadable or foreign record is not pinned: it never
/// blocks the open, the binding stays, and the next save that re-encodes leaves the file out.
fn pinned_model(documents: &Documents, used: &mut BTreeSet<String>, reference: &Reference) -> Option<Arc<ModelRecord>> {
    let path = path("models", reference).ok()?;
    let bytes = documents.get(&path)?;
    used.insert(path);
    let record = ModelRecord::read(std::str::from_utf8(bytes).ok()?).ok()?;
    (record.reference() == *reference).then(|| Arc::new(record))
}
impl Reader {
    /// Rebuild exact relationships from native files. Missing, foreign or conflicting records reject the
    /// project, apart from bound model records, which are pinned only when readable.
    pub(crate) fn selection(
        &mut self,
        record: Record,
        symbol: Arc<SymbolDefinition>,
        documents: &Documents,
        used: &mut BTreeSet<String>,
    ) -> Result<Selection, String> {
        let resolved = if let Some(resolved) = self.parts.get(&record.definition) {
            if resolved.symbol.as_ref() != Some(&symbol) {
                return Err("One pinned part refers to inconsistent symbol content.".into());
            }
            resolved.clone()
        } else {
            let part = Arc::new(PartDefinition::read_saved(text(documents, used, "parts", &record.definition)?)?);
            if part.reference() != record.definition {
                return Err("Pinned part identity does not match its file.".into());
            }
            let category = part
                .category
                .as_ref()
                .map(|binding| {
                    let category = Arc::new(Category::read(text(documents, used, "categories", &binding.definition)?)?);
                    binding.validate_category(&category)?;
                    Ok::<_, String>(category)
                })
                .transpose()?;
            let mut footprints = BTreeMap::new();
            for (id, package) in &part.packages {
                let footprint = crate::board::definition::read_saved(text(documents, used, "footprints", &package.footprint)?.as_bytes())?;
                package.validate_definitions(&symbol, &footprint)?;
                footprints.insert(id.clone(), footprint);
            }
            let models = part
                .packages
                .values()
                .filter_map(|package| package.model.as_ref()?.definition())
                .filter_map(|reference| Some((reference.clone(), pinned_model(documents, used, reference)?)))
                .collect();
            let resolved = Arc::new(ResolvedPart { definition: part, symbol: Some(symbol), category, footprints, models, reviewed_digest: None });
            self.parts.insert(record.definition, resolved.clone());
            resolved
        };
        let manufacturer = record
            .manufacturer
            .map(|reference| {
                if let Some(record) = self.manufacturers.get(&reference) {
                    return Ok(record.clone());
                }
                let value = Arc::new(ManufacturerPart::read(text(documents, used, "manufacturer-parts", &reference)?)?);
                if value.reference() != reference {
                    return Err("Pinned manufacturer identity does not match its file.".into());
                }
                value.validate_part(&resolved)?;
                self.manufacturers.insert(reference, value.clone());
                Ok::<_, String>(value)
            })
            .transpose()?;
        let selection = Selection { resolved, package: record.package, manufacturer, requirements: record.requirements };
        selection.validate()?;
        Ok(selection)
    }
}

/// Check project relationships after ordinary decoding or an isolated placement transaction.
/// Supplied package choices must agree with the part's native map and pinned footprint content.
pub(crate) fn validate_project(project: &crate::Project) -> Result<(), String> {
    let mut validation = PartValidation::default();
    for part in project.components.values() {
        validation.row(project, part)?;
    }
    Ok(())
}

/// Keep the meaning of each category field across per-component persistence batches.
#[derive(Default)]
pub(crate) struct PartValidation(BTreeMap<String, crate::library::parts::FieldType>);

impl PartValidation {
    /// Validate one instance and its package choice, checking agreement with earlier rows.
    pub(crate) fn row(&mut self, project: &crate::Project, part: &crate::schematic::PartInstance) -> Result<(), String> {
        let Some(selection) = &part.part else { return Ok(()) };
        selection.validate()?;
        if Some(&part.definition) != selection.resolved.symbol.as_ref() {
            return Err("Part instance and pinned part symbol content differ.".into());
        }
        if let Some(value) = selection.primary_value()
            && part.value != value
        {
            return Err("Visible Value disagrees with the canonical primary requirement.".into());
        }
        if let Some(category) = &selection.resolved.category {
            for (id, field) in &category.fields {
                if let Some(previous) = self.0.insert(id.clone(), field.value_type.clone())
                    && !previous.same_meaning(&field.value_type)
                {
                    return Err(format!("Conflicting pinned meaning for category field {id}."));
                }
            }
        }
        let assigned = project.package_assignments().get(&part.ordinal);
        match &selection.package {
            Some(id) => {
                let package = selection.resolved.definition.packages.get(id).ok_or("Unknown selected package.")?;
                let assignment = assigned.ok_or("Selected part package has no pinned assignment.")?;
                if assignment.key() != (package.footprint.library.clone(), package.footprint.id.clone(), package.footprint.revision)
                    || assignment.mapping.iter().map(|(terminal, pads)| (terminal.clone(), pads.pads().to_vec())).collect::<BTreeMap<_, _>>()
                        != package.mapping
                    || assignment.unconnected_pads != package.unconnected_pads
                {
                    return Err("Part package and assigned terminal mapping disagree.".into());
                }
                let footprint = project.assignment_definition(&assignment.key()).ok_or("Part has no pinned physical definition.")?;
                if selection.resolved.footprints.get(id).is_none_or(|pinned| pinned != footprint) {
                    return Err("Part and assignment footprint content differ.".into());
                }
            }
            None if assigned.is_some() => return Err("Part without a package has an independent physical assignment.".into()),
            None => {}
        }
        Ok(())
    }
}
