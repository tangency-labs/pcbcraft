//! Common import output; descriptions are for people, not machine identifiers.

use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What an import left out or changed, by description, with how often.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    notes: BTreeMap<String, usize>,
}

impl Report {
    /// Count one more of `what`.
    pub(crate) fn note(&mut self, what: &str) {
        self.add(what, 1);
    }

    /// Count `count` more of `what`.
    pub(crate) fn add(&mut self, what: &str, count: usize) {
        if count > 0 {
            let total = self.notes.entry(what.to_owned()).or_default();
            *total = total.saturating_add(count);
        }
    }

    /// Each description with its count, ordered by description.
    pub fn notes(&self) -> impl Iterator<Item = (&str, usize)> {
        self.notes.iter().map(|(what, count)| (what.as_str(), *count))
    }

    /// The report as command output.
    pub fn to_json(&self) -> Value {
        Value::Array(self.notes().map(|(what, count)| json!({"what": what, "count": count})).collect())
    }
}
