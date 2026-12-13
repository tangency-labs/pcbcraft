//! Copy a pinned selection's library data into its instance fields, so Properties, the component
//! table and the BOM show it. Only fields still holding what the previous selection supplied, or
//! empty ones, follow a new selection; text a user typed is never replaced or removed.
use super::Selection;
use crate::{
    library::parts::Value,
    schematic::fields::{self, Field, Metadata, STANDARD},
};
use std::collections::BTreeMap;

/// Where a supplied value lands: a standard field ID, or a custom field found by its lowercase name.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    Standard(&'static str),
    Custom(String),
}

/// Field values a selection supplies, keyed by slot, each with its display name.
/// The orderable gives manufacturer, MPN, datasheet and its text/choice specifications; a text
/// specification named "Description" fills the description, else the generic part's does.
fn supplied(selection: Option<&Selection>) -> BTreeMap<Slot, (String, String)> {
    let mut values = BTreeMap::new();
    let Some(selection) = selection else { return values };
    let standard = |id: &'static str| (Slot::Standard(id), STANDARD.iter().find(|(key, _)| *key == id).map_or(id, |(_, name)| *name).to_owned());
    let mut description = selection.resolved.definition.description.clone();
    if let Some(record) = &selection.manufacturer {
        for (id, value) in
            [("manufacturer", Some(&record.manufacturer)), ("manufacturer_part_number", Some(&record.mpn)), ("datasheet", record.datasheet.as_ref())]
        {
            if let Some(value) = value {
                let (slot, name) = standard(id);
                values.insert(slot, (name, value.clone()));
            }
        }
        let category = selection.resolved.category.as_deref();
        let mut described = false;
        for (id, value) in &record.specifications {
            let Some(name) = category.and_then(|category| category.fields.get(id)).map(|field| &field.name) else { continue };
            match value {
                Value::Text { value } if !described && name.eq_ignore_ascii_case("description") => {
                    described = true;
                    description = Some(value.clone());
                }
                Value::Text { value } | Value::Choice { value } => {
                    values.insert(Slot::Custom(name.to_lowercase()), (name.clone(), value.clone()));
                }
                _ => {}
            }
        }
    }
    if let Some(value) = description {
        let (slot, name) = standard("description");
        values.insert(slot, (name, value));
    }
    values
}

/// The field ID currently holding a slot. Custom slots match a non-standard field by name, ignoring case.
fn find(metadata: &Metadata, slot: &Slot) -> Option<String> {
    match slot {
        Slot::Standard(id) => metadata.fields.contains_key(*id).then(|| (*id).to_owned()),
        Slot::Custom(name) => metadata
            .fields
            .iter()
            .find(|(id, field)| !STANDARD.iter().any(|(key, _)| key == id) && field.name.to_lowercase() == *name)
            .map(|(id, _)| id.clone()),
    }
}

/// Move instance fields from what `previous` supplied to what `next` supplies.
///
/// A field is changed only when it is absent, empty or still equal to the previous selection's
/// value; otherwise the user's text stays. A value `next` lacks removes such an untouched field;
/// removals run before additions, so a swap fits the field limit when the net count does.
/// A value that would break field validation (length, control characters, a duplicate name or
/// the 64-field limit) is skipped, and any stale previous value in its slot is removed.
/// New custom fields get fresh UUIDs.
///
/// :return: the IDs of removed fields, whose saved layouts the caller must drop.
/// :raises: only when a new field identity cannot be allocated.
pub(crate) fn fill(metadata: &mut Metadata, previous: Option<&Selection>, next: Option<&Selection>) -> Result<Vec<String>, String> {
    fill_with(metadata, previous, next, &mut fields::new_id).map(|filled| filled.removed)
}

/// What [`fill_with`] did besides the values it stored.
pub(crate) struct Filled {
    /// The IDs of removed fields, whose saved layouts the caller must drop.
    pub(crate) removed: Vec<String>,
    /// Each supplied value that was not stored because it would break field validation, as the
    /// field's name and the validation error, in slot order.
    pub(crate) skipped: Vec<(String, String)>,
}

/// [`fill`] with the caller's identities for new custom fields; a variant's substituted part
/// uses fixed ones, so its listed fields are the same each time. Values skipped by field
/// validation are reported in [`Filled::skipped`], so a caller that must list every supplied
/// field can refuse instead of dropping one.
pub(crate) fn fill_with(
    metadata: &mut Metadata,
    previous: Option<&Selection>,
    next: Option<&Selection>,
    new_id: &mut dyn FnMut() -> Result<String, String>,
) -> Result<Filled, String> {
    let old = supplied(previous);
    let new = supplied(next);
    let mut removed = Vec::new();
    let mut skipped = Vec::new();
    let slots: std::collections::BTreeSet<_> = old.keys().chain(new.keys()).cloned().collect();
    // Removals first, so freed fields make room under the field limit for the additions.
    let (gone, kept): (Vec<_>, Vec<_>) = slots.into_iter().partition(|slot| !new.contains_key(slot));
    for slot in gone.into_iter().chain(kept) {
        let old_value = old.get(&slot).map(|(_, value)| value);
        let id = find(metadata, &slot);
        let current = id.as_ref().and_then(|id| metadata.fields.get(id));
        let stale = current.is_some_and(|field| Some(&field.value) == old_value);
        if current.is_some_and(|field| !field.value.is_empty() && !stale) {
            continue;
        }
        let Some((name, value)) = new.get(&slot) else {
            if let Some(id) = id.filter(|_| stale) {
                metadata.fields.remove(&id);
                removed.push(id);
            }
            continue;
        };
        let id = match (id, &slot) {
            (Some(id), _) => id,
            (None, Slot::Standard(id)) => (*id).to_owned(),
            (None, Slot::Custom(_)) => new_id()?,
        };
        let name = current.map_or_else(|| name.clone(), |field| field.name.clone());
        let before = metadata.fields.insert(id.clone(), Field { name: name.clone(), value: value.clone() });
        if let Err(error) = metadata.validate() {
            skipped.push((name, error));
            match before.filter(|field| Some(&field.value) != old_value) {
                Some(field) => {
                    metadata.fields.insert(id, field);
                }
                None => {
                    metadata.fields.remove(&id);
                    if stale {
                        removed.push(id);
                    }
                }
            }
        }
    }
    Ok(Filled { removed, skipped })
}
