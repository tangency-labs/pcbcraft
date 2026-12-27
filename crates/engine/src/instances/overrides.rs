//! Sparse choices on a channel binding, not edits to the shared drawing or accepted board.

use super::{ComponentInstance, Instances};
use crate::{
    Project,
    part_instances::{Record, Selection, fields::typed_override},
    schematic::{PartInstance, check_value},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Explicit choices survive even when equal to today's defaults. Clear a field to inherit it again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceOverrides {
    /// Applied last, against the chosen part's quantity and fixed parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    part: Option<Record>,
}

impl InstanceOverrides {
    /// Pin a selection from the project's pinned library closure (components and assembly
    /// variants), or reset to the shared part. Its package key, requirements and manufacturer
    /// travel with the pinned part revision.
    pub fn set_part(&mut self, selection: Option<&Selection>) {
        self.part = selection.map(Selection::record);
    }

    /// Whether the resolved selection comes from this use rather than the shared definition.
    pub fn has_part(&self) -> bool {
        self.part.is_some()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.value.is_none() && self.part.is_none()
    }
}

/// Inspection of one binding. A selected part's primary quantity supplies its value unless
/// explicitly overridden; otherwise the value follows the shared drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceProperties {
    pub default: PartInstance,
    pub overrides: InstanceOverrides,
    pub resolved: PartInstance,
}

impl Project {
    /// Inspect by use and definition, independent of designator changes and row order.
    pub fn instance_properties(&self, records: &Instances, circuit_use: Uuid, definition: u64) -> Result<InstanceProperties, String> {
        self.validate_channels(records)?;
        let row =
            records.component_instances.iter().find(|p| p.circuit_use == circuit_use && p.definition == definition).ok_or("Unknown instance.")?;
        Ok(InstanceProperties {
            default: self.components[&definition].clone(),
            overrides: row.overrides.clone(),
            resolved: self.resolve_instance(row)?,
        })
    }

    /// Preview a replacement of one binding's explicit fields. Pass the inspected choices with
    /// one field changed to preserve the rest, or `Default::default()` to reset both. Validate
    /// the channel structure and only this binding's new choices so simultaneously stale
    /// bindings can still be reset one at a time.
    pub fn with_instance_overrides(
        &self,
        records: &Instances,
        circuit_use: Uuid,
        definition: u64,
        overrides: InstanceOverrides,
    ) -> Result<Instances, String> {
        let mut next = records.clone();
        let index =
            next.component_instances.iter().position(|p| p.circuit_use == circuit_use && p.definition == definition).ok_or("Unknown instance.")?;
        next.component_instances[index].overrides = overrides;
        self.validate_channels(&next)?;
        if !next.component_instances[index].overrides.is_empty() {
            self.resolve_instance(&next.component_instances[index])?;
        }
        Ok(next)
    }

    /// Called only after channel binding validation. Resolve against current pinned dependencies,
    /// not another component's mutable requirements or an external library source.
    pub(super) fn resolve_instance(&self, row: &ComponentInstance) -> Result<PartInstance, String> {
        let mut part = self.components[&row.definition].clone();
        part.ordinal = row.id;
        part.reference_number = row.reference_number;
        part.reference.clone_from(&row.reference);
        let apply = || -> Result<PartInstance, String> {
            if !row.overrides.is_empty() && part.definition.power_terminal().is_some() {
                return Err("Power symbols define electrical net connectivity and cannot be overridden per instance.".into());
            }
            if let Some(record) = &row.overrides.part {
                let selection = self.instance_selection(record)?;
                if selection.resolved.schematic_symbol()? != &part.definition {
                    return Err("The override must retain the complete pinned symbol and unit contract.".into());
                }
                if let Some(key) = &selection.package {
                    let footprint = selection.resolved.footprints.get(key).ok_or("Missing pinned package footprint.")?;
                    selection.resolved.definition.packages[key].validate_definitions(&part.definition, footprint)?;
                }
                crate::board::assembly::variants::substitute_into(&mut part, &selection)?;
            }
            if let Some(value) = &row.overrides.value {
                check_value(value)?;
                typed_override(&mut part, value)?;
            }
            Ok(part)
        };
        apply().map_err(|error| format!("{} (component-{}): {error}", row.reference, row.id))
    }

    /// Resolve a stored part record against the project's pinned selections (components and
    /// assembly-variant substitutions). Rejects any part or manufacturer absent from that
    /// closure (`Missing pinned instance part.` / `Missing pinned instance manufacturer.`) or
    /// failing [`Selection::validate`].
    fn instance_selection(&self, record: &Record) -> Result<Selection, String> {
        let pinned = || {
            let parts = self.components.values().filter_map(|part| part.part.as_ref());
            let substitutes = self.assembly_variants.iter().flat_map(|variant| variant.substitutions.values());
            parts.chain(substitutes)
        };
        let source = pinned().find(|s| s.resolved.definition.reference() == record.definition).ok_or("Missing pinned instance part.")?;
        let manufacturer = match &record.manufacturer {
            Some(key) => Some(
                pinned()
                    .filter_map(|s| s.manufacturer.as_ref())
                    .find(|m| &m.reference() == key)
                    .ok_or("Missing pinned instance manufacturer.")?
                    .clone(),
            ),
            None => None,
        };
        let selection =
            Selection { resolved: source.resolved.clone(), package: record.package.clone(), manufacturer, requirements: record.requirements.clone() };
        selection.validate()?;
        Ok(selection)
    }
}
