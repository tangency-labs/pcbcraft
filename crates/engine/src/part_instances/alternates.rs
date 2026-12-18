//! Ranked alternate manufacturer parts of a component: approved substitutes for its first choice,
//! in order of preference, each with an optional note. The first choice stays the component's
//! Manufacturer and MPN fields, which the symbol, footprint and other outputs use; alternates add
//! BOM columns only. `part.set_fields` edits them, one or several components in one undo step.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The most alternates one component holds.
pub const MAX_ALTERNATES: usize = 16;
/// The longest manufacturer, part number or note, in characters, as for component field values.
const MAX_TEXT: usize = 2048;

/// One alternate manufacturer part, in the shape the edit command, inspection and saves share.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alternate {
    pub manufacturer: String,
    /// The manufacturer part number.
    pub mpn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Alternate {
    /// The edited alternate with its text trimmed; a blank note is no note.
    pub(crate) fn trimmed(&self) -> Self {
        Self {
            manufacturer: self.manufacturer.trim().to_owned(),
            mpn: self.mpn.trim().to_owned(),
            note: self.note.as_deref().map(str::trim).filter(|note| !note.is_empty()).map(str::to_owned),
        }
    }
}

/// Check a stored or edited list: at most [`MAX_ALTERNATES`], every manufacturer, part number and
/// note nonblank single-line text without surrounding spaces, and no manufacturer part listed
/// twice (compared without case).
pub fn validate(alternates: &[Alternate]) -> Result<(), String> {
    if alternates.len() > MAX_ALTERNATES {
        return Err(format!("a component has at most {MAX_ALTERNATES} alternate parts"));
    }
    let mut seen = BTreeSet::new();
    for alternate in alternates {
        text("manufacturer", &alternate.manufacturer)?;
        text("part number", &alternate.mpn)?;
        if let Some(note) = &alternate.note {
            text("note", note)?;
        }
        if !seen.insert((alternate.manufacturer.to_lowercase(), alternate.mpn.to_lowercase())) {
            return Err(format!("alternate part {} {} is listed more than once", alternate.manufacturer, alternate.mpn));
        }
    }
    Ok(())
}

/// Refuse blank or padded text, control characters and text over [`MAX_TEXT`] characters.
fn text(name: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || value.trim() != value {
        return Err(format!("an alternate {name} must be nonblank text without surrounding spaces"));
    }
    if value.chars().count() > MAX_TEXT || value.chars().any(char::is_control) {
        return Err(format!("an alternate {name} must be single-line text of at most {MAX_TEXT} characters"));
    }
    Ok(())
}

/// The command schema of one ranked list; text is trimmed before [`validate`] checks it.
pub(crate) fn schema() -> Value {
    let text = json!({"type":"string","maxLength":MAX_TEXT});
    json!({"type":"array","maxItems":MAX_ALTERNATES,"items":{"type":"object","additionalProperties":false,"required":["manufacturer","mpn"],
        "properties":{"manufacturer":text,"mpn":text,"note":text}}})
}
