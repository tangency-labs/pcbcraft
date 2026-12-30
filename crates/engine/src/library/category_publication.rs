//! Create a category, or prepare a later revision of one, through the ordinary native
//! publication path (#2138).
//!
//! A draft is a complete `pcbcraft-category/1` record. Preparation checks it, gives it the next
//! immutable revision in the destination library and returns one new document with a review:
//! how its fields differ from the base revision and which parts in the destination pin that
//! base. Those parts keep their pin and adopt the new revision through Updates; they are never
//! rewritten here. Nothing is written either: a host publishes the documents through the same
//! storage path as parts, symbols and footprints.
use super::{
    file_names,
    parts::{Category, Field, FieldType, Reference, tolerance},
    sources::{Catalog, Documents, Kind, NativeSource},
};
use crate::authoring::publishing::{self, Publication};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// How one field of the prepared revision differs from its base revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum FieldChange {
    /// A field the base lacks. Adding a field never invalidates an existing part.
    Added { field: String, after: Field },
    /// A base field the prepared revision drops.
    Removed { field: String, before: Field },
    /// A field whose display name, integer bounds or permitted choices change. Its type,
    /// quantity and unit stay, because a field ID keeps one meaning.
    Changed { field: String, before: Field, after: Field },
}

/// A part in the destination that pins the base revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Dependent {
    pub library: String,
    pub id: String,
    pub revision: u32,
    pub name: String,
}
impl Dependent {
    /// Name the part in a refusal, for example `parts-demo/resistor r1`.
    fn describe(&self) -> String {
        format!("{}/{} r{}", self.library, self.id, self.revision)
    }
}

/// A validated category revision ready for a host to publish. The bytes are private so a
/// caller cannot replace them after validation.
#[derive(Clone, Debug)]
pub struct Prepared {
    category: Category,
    base: Option<Reference>,
    changes: Vec<FieldChange>,
    dependents: Vec<Dependent>,
    documents: Documents,
    manifest: String,
    latest: u32,
}
impl Prepared {
    /// The category exactly as it will be published.
    pub fn record(&self) -> &Category {
        &self.category
    }
    /// Field differences from the base revision; every field is `added` for a new category.
    pub fn changes(&self) -> &[FieldChange] {
        &self.changes
    }
    /// Destination parts that pin the base revision, ordered by identity.
    pub fn dependents(&self) -> &[Dependent] {
        &self.dependents
    }
    /// Portable result for MCP and hosts: the record, its new revision, the base it replaces,
    /// the field review, the dependent parts and the document to write. Nothing is saved.
    pub fn inspect(&self) -> Value {
        json!({"record":self.category,"revision":self.category.revision,"base":self.base,"fields":self.changes,
            "dependents":self.dependents,"documents":self.documents,"saved":false})
    }
}
impl Publication for Prepared {
    fn documents(&self) -> &Documents {
        &self.documents
    }
    fn manifest(&self) -> &str {
        &self.manifest
    }
    fn latest(&self) -> u32 {
        self.latest
    }
    fn reference(&self) -> Reference {
        self.category.reference()
    }
    fn kind(&self) -> Kind {
        Kind::Category
    }
}

/// Prepare `draft` as the next revision of its category in the destination whose current native
/// documents, including `library.json`, are `documents`.
///
/// The draft's `library` must be `user` or the destination library; its `revision` is replaced
/// by the next free one. `base` names the revision the draft was edited from. It must be absent
/// for a new category and is required once the category exists, in the destination or among the
/// revisions the catalog has observed. A base other than the latest revision is refused, so a
/// change is never published over a revision its author has not seen.
///
/// Other refusals: an invalid destination or record; `pcbcraft:tolerance` declared as anything
/// but a ratio; a field whose type, quantity or unit differs from the same field ID in a loaded
/// or destination category (the refusal names the dependent parts that use it); a draft equal to
/// its base; and a draft under which a destination part pinning the base, or an orderable of such
/// a part, would no longer validate. That last refusal names each part and its problem.
pub fn prepare(draft: &Category, documents: &Documents, catalog: &Catalog, base: Option<u32>) -> Result<Prepared, String> {
    let manifest = documents.get("library.json").ok_or("Missing library manifest.")?;
    let library = publishing::destination(manifest)?;
    let destination = NativeSource::load(documents)?;
    if !destination.problems().is_empty() {
        return Err(destination.problems().join("\n"));
    }
    let id = &draft.id;
    if draft.library != "user" && draft.library != library {
        return Err(format!("Category {}/{id} belongs to another library; publish it into {library} under a new category ID.", draft.library));
    }
    let latest = destination
        .items()
        .iter()
        .filter(|item| item.key.kind == Kind::Category && item.key.id == *id)
        .map(|item| item.key.revision)
        .max()
        .unwrap_or(0)
        .max(catalog.highest_revision(&library, Kind::Category, id));
    let base = match (latest, base) {
        (0, None) => None,
        (latest, None) => {
            return Err(format!("Category {library}/{id} already exists at revision {latest}; pass base_revision {latest} to revise it."));
        }
        (latest, Some(revision)) if revision > latest => {
            return Err(format!("Category {library}/{id} has no revision {revision}."));
        }
        (latest, Some(revision)) if revision < latest => {
            return Err(format!("Revision {latest} of category {library}/{id} is available; review it and base the change on it."));
        }
        (_, Some(revision)) => Some(base_category(&destination, catalog, &library, id, revision)?),
    };
    let next = latest.checked_add(1).filter(|next| *next < u32::MAX - 1).ok_or("Library revision limit reached.")?;
    let mut category = draft.clone();
    category.library = library;
    category.revision = next;
    category.validate()?;
    check_standard_fields(&category)?;
    if let Some(base) = &base
        && base.name == category.name
        && base.license == category.license
        && base.fields == category.fields
    {
        return Err(format!("Category {}/{id} revision {} already has this content.", category.library, base.revision));
    }
    let dependents = base.as_ref().map(|base| dependents(&destination, &base.reference())).unwrap_or_default();
    check_meanings(&category, &destination, catalog, &dependents)?;
    if let Some(base) = &base {
        check_dependents(&category, base, &destination, &dependents)?;
    }
    let changes = match &base {
        Some(base) => diff(base, &category),
        None => category.fields.iter().map(|(field, after)| FieldChange::Added { field: field.clone(), after: after.clone() }).collect(),
    };
    let path = file_names::path(Some(&destination), Kind::Category, id, &category.name, next)?;
    let text = category.encode()?;
    let mut complete = documents.clone();
    complete.insert(path.clone(), text.clone());
    let loaded = NativeSource::load(&complete)?;
    if !loaded.problems().is_empty() {
        return Err(loaded.problems().join("\n"));
    }
    Ok(Prepared {
        base: base.map(|base| base.reference()),
        category,
        changes,
        dependents,
        documents: Documents::from([(path, text)]),
        manifest: manifest.clone(),
        latest,
    })
}

/// The exact base revision: the destination's copy when it holds one, else the catalog's.
fn base_category(destination: &NativeSource, catalog: &Catalog, library: &str, id: &str, revision: u32) -> Result<Category, String> {
    let held = destination
        .items()
        .iter()
        .find(|item| item.key.kind == Kind::Category && item.key.id == id && item.key.revision == revision)
        .and_then(|item| item.category());
    match held {
        Some(category) => Ok((*category).clone()),
        None => catalog.category(&Reference { library: library.into(), id: id.into(), revision }).map(|category| (*category).clone()),
    }
}

/// Standard field IDs keep their published value type: `pcbcraft:tolerance` is a ratio in `1`.
fn check_standard_fields(category: &Category) -> Result<(), String> {
    match category.fields.get(tolerance::TOLERANCE) {
        Some(field) if !tolerance::is_ratio(field) => {
            Err(format!("{} is the standard tolerance field; declare it as a ratio quantity in unit 1.", tolerance::TOLERANCE))
        }
        _ => Ok(()),
    }
}

/// Destination parts whose category binding pins `base`, ordered by identity.
fn dependents(destination: &NativeSource, base: &Reference) -> Vec<Dependent> {
    let mut dependents: Vec<_> = destination
        .items()
        .iter()
        .filter_map(|item| item.part())
        .filter(|part| part.category.as_ref().is_some_and(|binding| binding.definition == *base))
        .map(|part| Dependent { library: part.library.clone(), id: part.id.clone(), revision: part.revision, name: part.name.clone() })
        .collect();
    dependents.sort_by(|a, b| (&a.library, &a.id, a.revision).cmp(&(&b.library, &b.id, b.revision)));
    dependents
}

/// Refuse a field whose type, quantity or unit differs from the same field ID in any destination
/// or loaded category, including earlier revisions of this one: loading both would make the field
/// ambiguous. The refusal names the first such category and the dependent parts that use the field.
fn check_meanings(category: &Category, destination: &NativeSource, catalog: &Catalog, dependents: &[Dependent]) -> Result<(), String> {
    let loaded = catalog.search_revisions("", Some(Kind::Category));
    let others = destination.items().iter().chain(loaded.into_iter().map(|(_, item)| item)).filter_map(|item| item.category());
    for other in others {
        let conflict =
            category.fields.iter().find(|(id, field)| other.fields.get(*id).is_some_and(|known| !known.value_type.same_meaning(&field.value_type)));
        let Some((id, field)) = conflict else { continue };
        let known = other.fields.get(id).map(|known| describe(&known.value_type)).unwrap_or_default();
        let users = users_of(destination, dependents, id);
        let users = if users.is_empty() { String::new() } else { format!(" Parts that use it: {}.", users.join(", ")) };
        return Err(format!(
            "Field {id} is {known} in category {}/{} r{}, not {}; a field ID keeps one type, quantity and unit, so add a new field ID instead.{users}",
            other.library,
            other.id,
            other.revision,
            describe(&field.value_type)
        ));
    }
    Ok(())
}

/// Readable value type for a refusal, such as `a resistance quantity in Ohm` or `a choice`.
fn describe(value_type: &FieldType) -> String {
    match value_type {
        FieldType::Quantity { quantity, unit } => {
            let quantity = serde_json::to_value(quantity).ok().and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_default();
            format!("a {quantity} quantity in {unit}")
        }
        FieldType::Integer { .. } => "an integer".into(),
        FieldType::Choice { .. } => "a choice".into(),
        FieldType::Text {} => "text".into(),
        FieldType::Boolean {} => "a boolean".into(),
    }
}

/// Dependent parts that fix a value for `field` or use it as their primary value.
fn users_of(destination: &NativeSource, dependents: &[Dependent], field: &str) -> Vec<String> {
    dependents
        .iter()
        .filter(|dependent| {
            destination.items().iter().filter_map(|item| item.part()).any(|part| {
                part.library == dependent.library
                    && part.id == dependent.id
                    && part.revision == dependent.revision
                    && (part.fixed_parameters.contains_key(field)
                        || part.category.as_ref().and_then(|binding| binding.primary_value.as_deref()) == Some(field))
            })
        })
        .map(Dependent::describe)
        .collect()
}

/// Refuse a revision under which a destination part that pins `base`, or an orderable of such a
/// part, would no longer validate once it adopts the new revision: a removed field it fixes or uses
/// as its primary value, or narrowed choices or bounds that exclude its value.
fn check_dependents(category: &Category, base: &Category, destination: &NativeSource, dependents: &[Dependent]) -> Result<(), String> {
    let reference = category.reference();
    let pinned: BTreeSet<Reference> =
        dependents.iter().map(|part| Reference { library: part.library.clone(), id: part.id.clone(), revision: part.revision }).collect();
    let mut broken = Vec::new();
    for item in destination.items() {
        if let Some(part) = item.part()
            && pinned.contains(&part.reference())
            && let Some(binding) = &part.category
        {
            let mut adopted = binding.clone();
            adopted.definition = reference.clone();
            let result = adopted.validate_category(category).and_then(|()| {
                part.fixed_parameters.iter().try_for_each(|(id, value)| {
                    let field = category.fields.get(id).ok_or_else(|| format!("its fixed value {id} would have no field"))?;
                    value.validate_field(field).map_err(|error| format!("{id}: {error}"))
                })
            });
            if let Err(error) = result {
                broken.push(format!("Part {}/{} r{}: {error}", part.library, part.id, part.revision));
            }
        }
        if let Some(orderable) = item.manufacturer_part()
            && pinned.contains(&orderable.part)
        {
            let result = orderable.specifications.iter().try_for_each(|(id, value)| {
                let field = category.fields.get(id).ok_or_else(|| format!("its specification {id} would have no field"))?;
                value.validate_field(field).map_err(|error| format!("{id}: {error}"))
            });
            if let Err(error) = result {
                broken.push(format!("Orderable {}/{} r{}: {error}", orderable.library, orderable.id, orderable.revision));
            }
        }
    }
    if broken.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "This revision would invalidate records that use {}/{} r{}; keep the fields they use:\n{}",
            base.library,
            base.id,
            base.revision,
            broken.join("\n")
        ))
    }
}

/// Field differences between `base` and `category`, ordered by field ID.
fn diff(base: &Category, category: &Category) -> Vec<FieldChange> {
    let ids: BTreeSet<&String> = base.fields.keys().chain(category.fields.keys()).collect();
    ids.into_iter()
        .filter_map(|id| match (base.fields.get(id), category.fields.get(id)) {
            (None, Some(after)) => Some(FieldChange::Added { field: id.clone(), after: after.clone() }),
            (Some(before), None) => Some(FieldChange::Removed { field: id.clone(), before: before.clone() }),
            (Some(before), Some(after)) if before != after => {
                Some(FieldChange::Changed { field: id.clone(), before: before.clone(), after: after.clone() })
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
