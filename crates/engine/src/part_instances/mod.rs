//! Project-owned part selections reuse immutable library records and share one transaction authority.
pub mod alternates;
pub mod bom_parts;
pub(crate) mod commands;
pub(crate) mod fields;
pub(crate) mod library_fields;
pub mod model_storage;
pub(crate) mod storage;
pub(crate) mod table;
pub(crate) mod units;
use crate::library::{
    parts::{
        ManufacturerPart, Reference, Requirement, SupplyRange, Value,
        tolerance::{self, TOLERANCE},
    },
    sources::ResolvedPart,
};
pub use commands::{PLACE_PART, SET_PART};
pub use fields::SET_FIELDS;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};
pub use table::{ComponentRow, FootprintRow, INSPECT_FIELDS};

/// Project selection pins every required native record; source locations and provider state stay outside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub resolved: Arc<ResolvedPart>,
    pub package: Option<String>,
    pub manufacturer: Option<Arc<ManufacturerPart>>,
    pub requirements: BTreeMap<String, Requirement>,
}
/// Small persisted instance relationship; dependencies are separate deduplicated native documents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub definition: Reference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<Reference>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "crate::library::parts::unique_map")]
    pub requirements: BTreeMap<String, Requirement>,
}
impl Selection {
    /// The record never contains paths, source registration names or mutable catalog snapshots.
    pub(crate) fn record(&self) -> Record {
        Record {
            definition: self.resolved.definition.reference(),
            package: self.package.clone(),
            manufacturer: self.manufacturer.as_ref().map(|m| m.reference()),
            requirements: self.requirements.clone(),
        }
    }
    /// Validate native closure and name any invalid requirement field; an edited MPN may remain incompatible.
    pub fn validate(&self) -> Result<(), String> {
        let part = &self.resolved.definition;
        part.validate_category(self.resolved.category.as_deref())?;
        let symbol = self.resolved.schematic_symbol()?;
        if part.symbol.as_ref() != Some(&Reference { library: symbol.library.clone(), id: symbol.id.clone(), revision: symbol.revision() }) {
            return Err("Pinned part symbol identity mismatch.".into());
        }
        part.validate_rating_terminals(Some(symbol))?;
        if self.package.as_ref().is_some_and(|id| !part.packages.contains_key(id)) {
            return Err("Unavailable part package variant.".into());
        }
        if self.requirements.len() > 64 {
            return Err("A part instance supports at most 64 requirements.".into());
        }
        for (id, requirement) in &self.requirements {
            let field = self
                .resolved
                .category
                .as_ref()
                .and_then(|category| category.fields.get(id))
                .ok_or_else(|| format!("Unknown requirement field {id}."))?;
            requirement.validate(field).map_err(|error| format!("Invalid requirement {id}: {error}"))?;
            if let Some(fixed) = part.fixed_parameters.get(id)
                && requirement != &(Requirement::Exact { value: fixed.clone() })
            {
                return Err(format!("{id} is fixed by the reusable part."));
            }
        }
        if let Some(manufacturer) = &self.manufacturer {
            manufacturer.validate_part(&self.resolved)?;
        }
        Ok(())
    }
    /// Read a terminal's supply range from the pinned reusable device. An orderable or
    /// instance requirement cannot override it, and a missing bound stays unknown.
    pub fn supply_range(&self, terminal: &str) -> Option<&SupplyRange> {
        self.resolved.definition.supply_range(terminal)
    }
    /// Effective requirements include fixed values, even if the instance does not repeat them.
    pub fn effective_requirements(&self) -> BTreeMap<String, Requirement> {
        let mut values = self.requirements.clone();
        values.extend(self.resolved.definition.fixed_parameters.iter().map(|(id, value)| (id.clone(), Requirement::Exact { value: value.clone() })));
        values
    }
    /// Exact primary quantity as `(canonical decimal, base unit)`; a fixed parameter wins over a requirement.
    pub(crate) fn primary_quantity(&self) -> Option<(&str, &str)> {
        let field = self.resolved.definition.category.as_ref()?.primary_value.as_ref()?;
        let value = match self.resolved.definition.fixed_parameters.get(field) {
            Some(fixed) => fixed,
            None => match self.requirements.get(field)? {
                Requirement::Exact { value } => value,
                _ => return None,
            },
        };
        match value {
            Value::Quantity { value, unit } => Some((value, unit)),
            _ => None,
        }
    }
    /// Canonical primary quantity drives the legacy visible Value without changing stored units.
    pub fn primary_value(&self) -> Option<String> {
        self.primary_quantity().map(|(value, unit)| format!("{value} {unit}"))
    }
    /// SI-prefixed primary quantity for presentation only; [`Self::set_primary_value`] parses it back exactly.
    pub fn display_primary_value(&self) -> Option<String> {
        self.primary_quantity().map(|(value, unit)| crate::library::parts::display_quantity(value, unit))
    }
    /// Return a validated preview with the primary quantity normalized using its pinned category.
    pub fn with_primary_value(&self, input: &str) -> Result<Self, String> {
        let mut value = self.clone();
        if let Err(error) = value.set_primary_value(input)
            && (input != self.resolved.schematic_symbol()?.default_value() || self.primary_value().is_some() || self.manufacturer.is_some())
        {
            return Err(error);
        }
        value.validate()?;
        Ok(value)
    }
    /// Selecting a concrete product may supply an otherwise unspecified primary value.
    pub fn manufacturer_primary_default(&mut self) {
        if self.primary_value().is_some() {
            return;
        }
        if let Some(id) = self.resolved.definition.category.as_ref().and_then(|binding| binding.primary_value.as_ref())
            && !self.requirements.contains_key(id)
            && let Some(value) = self.manufacturer.as_ref().and_then(|record| record.specifications.get(id))
        {
            self.requirements.insert(id.clone(), Requirement::Exact { value: value.clone() });
        }
    }
    /// The primary-value field and quantity a visible Value edit gives, or None when the category
    /// has no primary value. Refuses text the quantity doesn't parse and a change of a fixed value.
    fn parse_primary_value(&self, input: &str) -> Result<Option<(String, Value)>, String> {
        let Some(id) = self.resolved.definition.category.as_ref().and_then(|binding| binding.primary_value.clone()) else {
            return Ok(None);
        };
        let field = self.resolved.category.as_ref().and_then(|category| category.fields.get(&id)).ok_or("Missing primary-value category field.")?;
        let crate::library::parts::FieldType::Quantity { quantity, .. } = &field.value_type else {
            return Err("Primary value must be a quantity.".into());
        };
        let value = quantity.parse(input).map(Value::from).map_err(|error| format!("{id}: {error}{}", self.tolerance_hint(input)))?;
        if self.resolved.definition.fixed_parameters.get(&id).is_some_and(|fixed| fixed != &value) {
            return Err(format!("{id} is fixed by the reusable part."));
        }
        Ok(Some((id, value)))
    }
    /// Value text as [`Self::display_primary_value`] would show it once set, without setting it.
    /// None when the selection has no primary value or doesn't take the text.
    pub(crate) fn display_primary_input(&self, input: &str) -> Option<String> {
        match self.parse_primary_value(input).ok()?? {
            (_, Value::Quantity { value, unit }) => Some(crate::library::parts::display_quantity(&value, &unit)),
            _ => None,
        }
    }
    /// Normalize a visible Value edit against its explicit category; fixed values cannot be overridden.
    pub(crate) fn set_primary_value(&mut self, input: &str) -> Result<Option<String>, String> {
        let Some((id, value)) = self.parse_primary_value(input)? else { return Ok(None) };
        if self.resolved.definition.fixed_parameters.contains_key(&id) {
            return Ok(self.primary_value());
        }
        self.requirements.insert(id, Requirement::Exact { value });
        self.validate()?;
        Ok(self.primary_value())
    }
    /// Explain where tolerance goes when refused Value text holds a percent sign, as in `11k 1%`:
    /// the Value takes only the primary quantity. Empty for other input.
    fn tolerance_hint(&self, input: &str) -> String {
        if !input.contains('%') {
            return String::new();
        }
        if self.tolerance_field().is_some() {
            format!(" Enter the tolerance separately as {TOLERANCE}: Design requirements in Properties, or `tolerance` in part.set_fields.")
        } else {
            format!(" The Value holds the quantity only, and this part's category declares no {TOLERANCE} field.")
        }
    }
    /// The pinned category's `pcbcraft:tolerance` field, when it declares one as a ratio.
    fn tolerance_field(&self) -> Option<&crate::library::parts::Field> {
        self.resolved.category.as_ref()?.fields.get(TOLERANCE).filter(|field| tolerance::is_ratio(field))
    }
    /// The part's tolerance as percent text: the effective requirement on `pcbcraft:tolerance`
    /// (an instance requirement or the reusable part's fixed value), else the selected
    /// manufacturer part's specification. None when neither states one.
    pub fn tolerance(&self) -> Option<String> {
        self.required_tolerance().or_else(|| self.specified_tolerance())
    }
    /// The effective `pcbcraft:tolerance` requirement as percent text (an instance requirement
    /// or the reusable part's fixed value), whether or not a selected part meets it.
    pub fn required_tolerance(&self) -> Option<String> {
        self.tolerance_field()?;
        self.effective_requirements().get(TOLERANCE).map(tolerance::requirement_text)
    }
    /// The selected manufacturer part's tolerance specification as percent text: the rating of
    /// the part to order. None without a selected part or when it states no tolerance.
    pub fn specified_tolerance(&self) -> Option<String> {
        self.tolerance_field()?;
        self.manufacturer.as_ref()?.specifications.get(TOLERANCE).map(tolerance::display)
    }
    /// Set or clear the instance's tolerance from percent text, as `part.set_fields` does.
    ///
    /// Text equal to [`Self::tolerance`] keeps the stored data, so a table row submitted
    /// unchanged is a no-op, as is any spelling of a tolerance the reusable part fixes (`±1%` for
    /// a fixed `1%`, `±0%` for a fixed `0%`). Empty text removes the instance requirement (a fixed value or an
    /// MPN's specification still applies). Other text must parse with [`tolerance::parse`] and is
    /// stored as an at-most requirement, so an MPN with a tighter tolerance meets it. Refuses a
    /// category without a ratio `pcbcraft:tolerance` field and a value the reusable part fixes
    /// differently; `self` is unchanged on refusal.
    pub(crate) fn set_tolerance(&mut self, input: &str) -> Result<(), String> {
        let input = input.trim();
        if self.tolerance().as_deref() == Some(input) || (input.is_empty() && !self.requirements.contains_key(TOLERANCE)) {
            return Ok(());
        }
        if self.tolerance_field().is_none() {
            return Err(format!("{TOLERANCE}: this part's category declares no tolerance field."));
        }
        let mut edited = self.clone();
        if input.is_empty() {
            edited.requirements.remove(TOLERANCE);
        } else {
            // Compare with a fixed value before the range check, so any spelling of a fixed
            // tolerance (even one outside the range, such as 0%) stays a no-op.
            let value = tolerance::normalize(input).map_err(|error| format!("{TOLERANCE}: {error}"))?;
            if self.resolved.definition.fixed_parameters.get(TOLERANCE) == Some(&value) {
                return Ok(());
            }
            tolerance::check(&value).map_err(|error| format!("{TOLERANCE}: {error}"))?;
            edited.requirements.insert(TOLERANCE.to_owned(), Requirement::AtMost { value });
        }
        edited.validate()?;
        *self = edited;
        Ok(())
    }
    /// Inspect MPN compatibility without changing it, fetching specifications or selecting a substitute.
    pub fn compatibility(&self) -> Json {
        let Some(manufacturer) = &self.manufacturer else {
            return json!({"status":"unselected","findings":[]});
        };
        let mut findings = Vec::new();
        if self.package.as_deref() != Some(manufacturer.package.as_str()) {
            findings.push(json!({"field":"package","status":"does_not_meet","reason":"Selected package differs from the manufacturer's package."}));
        }
        for (id, requirement) in self.effective_requirements() {
            match manufacturer.specifications.get(&id) {
                None => findings.push(json!({"field":id,"status":"unknown","reason":"Manufacturer specification is unknown."})),
                Some(specification) if !requirement.matches(specification) => {
                    findings.push(json!({"field":id,"status":"does_not_meet","requirement":requirement,"specification":specification}))
                }
                _ => {}
            }
        }
        json!({"status":if findings.is_empty(){"meets_requirements"}else{"does_not_meet_requirements"},"findings":findings})
    }
    /// Public inspection uses pinned identities, effective typed requirements and supplied metadata.
    /// A stated tolerance is added as percent text under `tolerance`; without one the key is absent.
    pub fn inspect(&self) -> Json {
        let mut inspected = json!({"definition":self.resolved.definition.as_ref(),"category":self.resolved.category.as_deref(),"package":self.package,
            "requirements":self.effective_requirements(),"manufacturer":self.manufacturer.as_deref(),"compatibility":self.compatibility()});
        if let Some(tolerance) = self.tolerance() {
            inspected["tolerance"] = json!(tolerance);
        }
        inspected
    }
}

#[cfg(test)]
pub(crate) mod tests;
