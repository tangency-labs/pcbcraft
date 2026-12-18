//! BOM-only parts attached to a component: mechanical or auxiliary items such as screws, standoffs
//! and heatsinks that belong in the bill of materials with a quantity, disappear when their parent
//! component is deleted, and never enter the schematic netlist, board or placement file.
//! `part.set_fields` edits them, one or several components in one undo step.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The most BOM-only parts one component holds.
pub const MAX_BOM_PARTS: usize = 32;
/// The largest quantity one BOM-only entry holds per parent component.
pub const MAX_QUANTITY: u32 = 10_000;
/// The longest text field in characters, matching component field values.
const MAX_TEXT: usize = 2048;
/// The longest custom field name in characters, matching component field names.
const MAX_FIELD_NAME: usize = 64;
/// The most custom fields one BOM-only part holds, matching component metadata.
const MAX_FIELDS: usize = 64;

/// One BOM-only part attached to a component, in the shape the edit command, inspection and saves share.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BomPart {
    pub value: String,
    pub quantity: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    /// The manufacturer part number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasheet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "crate::library::parts::unique_map")]
    pub fields: BTreeMap<String, String>,
}

/// Trim text fields, drop blank optional text, and validate the whole list before storing it.
pub(crate) fn normalize(parts: &[BomPart]) -> Result<Vec<BomPart>, String> {
    if parts.len() > MAX_BOM_PARTS {
        return Err(format!("a component has at most {MAX_BOM_PARTS} BOM-only parts"));
    }
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let mut fields = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for (name, value) in &part.fields {
            let trimmed_name = name.trim();
            if trimmed_name.is_empty() {
                return Err("BOM-only part field names must be unique, nonempty single-line text of at most 64 characters".into());
            }
            if !seen.insert(trimmed_name.to_lowercase()) {
                return Err("BOM-only part field names must be unique, nonempty single-line text of at most 64 characters".into());
            }
            fields.insert(trimmed_name.to_owned(), value.trim().to_owned());
        }
        let clean = |text: &Option<String>| text.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        out.push(BomPart {
            value: part.value.trim().to_owned(),
            quantity: part.quantity,
            manufacturer: clean(&part.manufacturer),
            mpn: clean(&part.mpn),
            datasheet: clean(&part.datasheet),
            description: clean(&part.description),
            fields,
        });
    }
    validate(&out)?;
    Ok(out)
}

/// Check a stored or normalized list: at most [`MAX_BOM_PARTS`], every quantity in
/// `1..=MAX_QUANTITY`, every text value nonblank single-line without surrounding spaces, bounded
/// custom fields with unique non-reserved names, and no identical BOM-only part listed twice on
/// the same component.
pub fn validate(parts: &[BomPart]) -> Result<(), String> {
    if parts.len() > MAX_BOM_PARTS {
        return Err(format!("a component has at most {MAX_BOM_PARTS} BOM-only parts"));
    }
    let mut seen = BTreeSet::new();
    for part in parts {
        if part.quantity == 0 || part.quantity > MAX_QUANTITY {
            return Err(format!("a BOM-only part quantity must be between 1 and {MAX_QUANTITY}"));
        }
        text("value", &part.value)?;
        if let Some(manufacturer) = &part.manufacturer {
            text("manufacturer", manufacturer)?;
        }
        if let Some(mpn) = &part.mpn {
            text("part number", mpn)?;
        }
        if let Some(datasheet) = &part.datasheet {
            text("datasheet", datasheet)?;
        }
        if let Some(description) = &part.description {
            text("description", description)?;
        }
        validate_fields(&part.fields)?;
        // Missing and empty custom fields produce the same cell in a grouped BOM.
        let fields = part.fields.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.to_lowercase(), v)).collect::<BTreeMap<_, _>>();
        let identity = (
            part.value.to_lowercase(),
            part.manufacturer.as_deref().unwrap_or("").to_lowercase(),
            part.mpn.as_deref().unwrap_or("").to_lowercase(),
            part.datasheet.as_deref().unwrap_or("").to_owned(),
            part.description.as_deref().unwrap_or("").to_owned(),
            fields,
        );
        if !seen.insert(identity) {
            return Err(format!("BOM-only part {} is listed more than once on this component; increase its quantity instead", part.value));
        }
    }
    Ok(())
}

/// Check custom fields on a BOM-only part against the same bounds as component metadata fields.
fn validate_fields(fields: &BTreeMap<String, String>) -> Result<(), String> {
    if fields.len() > MAX_FIELDS {
        return Err(format!("a BOM-only part supports at most {MAX_FIELDS} custom fields"));
    }
    let mut names = BTreeSet::from(["reference".to_owned(), "value".into(), "footprint".into()]);
    for (name, value) in fields {
        if name.is_empty()
            || name.trim() != name
            || name.chars().count() > MAX_FIELD_NAME
            || name.chars().any(char::is_control)
            || !names.insert(name.to_lowercase())
        {
            return Err(format!("BOM-only part field names must be unique, nonempty single-line text of at most {MAX_FIELD_NAME} characters"));
        }
        if value.chars().count() > MAX_TEXT || value.chars().any(char::is_control) {
            return Err(format!("BOM-only part field values must be single-line text of at most {MAX_TEXT} characters"));
        }
    }
    Ok(())
}

/// Refuse blank or padded text, control characters and text over [`MAX_TEXT`] characters.
fn text(name: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || value.trim() != value {
        return Err(format!("a BOM-only part {name} must be nonblank text without surrounding spaces"));
    }
    if value.chars().count() > MAX_TEXT || value.chars().any(char::is_control) {
        return Err(format!("a BOM-only part {name} must be single-line text of at most {MAX_TEXT} characters"));
    }
    Ok(())
}

/// The command schema of one component's BOM-only part list; text is trimmed before [`validate`] checks it.
pub(crate) fn schema() -> Value {
    let text = json!({"type":"string","maxLength":MAX_TEXT});
    let fields = json!({"type":"object","maxProperties":MAX_FIELDS,"additionalProperties":text});
    json!({"type":"array","maxItems":MAX_BOM_PARTS,"items":{"type":"object","additionalProperties":false,"required":["value","quantity"],
        "properties":{"value":text,"quantity":{"type":"integer","minimum":1,"maximum":MAX_QUANTITY},
            "manufacturer":text,"mpn":text,"datasheet":text,"description":text,"fields":fields}}})
}
