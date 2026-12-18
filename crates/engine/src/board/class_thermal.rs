//! Effective zone thermal settings: net-class thermal intent resolved through the shared class
//! resolver and laid over a zone's own settings. Pad and footprint overrides are applied later,
//! per pad, by [`super::pad_process::Process::resolve`], so the order is pad, footprint, class,
//! zone. Clearance to other nets is not part of this module and is never relaxed by it.
#[cfg(test)]
mod tests;

use super::zones::{Connection, Options, Zone};
use crate::{CommandError, Project, net_classes::ThermalResolution};
use serde::Serialize;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Where an effective zone thermal setting comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// No class on the zone's net has an opinion, so the zone's own setting applies.
    Zone,
    /// Every listed class on the zone's net authors this same value.
    Class { classes: Vec<Uuid> },
    /// The listed classes on the zone's net disagree, so the zone's own setting applies.
    ClassConflict { classes: Vec<Uuid> },
}

/// The connection, thermal gap and spoke width a zone gives pads without their own override,
/// with the source of each and the class resolution they came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ZoneThermal {
    pub connection: Connection,
    pub thermal_gap_nm: i64,
    pub spoke_width_nm: i64,
    pub sources: Sources,
    /// The bound classes' thermal resolution; omitted when none of them has thermal settings.
    #[serde(skip_serializing_if = "ThermalResolution::is_empty")]
    pub resolution: ThermalResolution,
}

/// Per-setting provenance of a [`ZoneThermal`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Sources {
    pub connection: Source,
    pub thermal_gap_nm: Source,
    pub spoke_width_nm: Source,
}

impl ZoneThermal {
    /// The zone's options with the effective thermal settings in place of its own. Every other
    /// setting, including clearance and priority, is the zone's.
    pub fn options(&self, zone: &Options) -> Options {
        Options { connection: self.connection, thermal_gap_nm: self.thermal_gap_nm, spoke_width_nm: self.spoke_width_nm, ..zone.clone() }
    }

    /// Whether any setting comes from, or is contested by, a class rather than the zone alone.
    pub fn class_involved(&self) -> bool {
        [&self.sources.connection, &self.sources.thermal_gap_nm, &self.sources.spoke_width_nm].iter().any(|source| **source != Source::Zone)
    }

    /// Only the zone's own settings, for a zone whose net has no class thermal intent.
    fn zone_only(zone: &Zone) -> Self {
        let options = &zone.options;
        Self {
            connection: options.connection,
            thermal_gap_nm: options.thermal_gap_nm,
            spoke_width_nm: options.spoke_width_nm,
            sources: Sources { connection: Source::Zone, thermal_gap_nm: Source::Zone, spoke_width_nm: Source::Zone },
            resolution: ThermalResolution::default(),
        }
    }
}

/// Pick the class value of one setting when the classes agree; otherwise the zone's value with a
/// source naming the classes that author or contest it.
fn pick<T: Copy>(class: Option<T>, zone: T, authors: Vec<Uuid>, conflict: bool) -> (T, Source) {
    match class {
        Some(value) => (value, Source::Class { classes: authors }),
        None if conflict => (zone, Source::ClassConflict { classes: authors }),
        None => (zone, Source::Zone),
    }
}

impl Project {
    /// Resolve the thermal settings a zone gives pads without their own override. Class intent
    /// comes from the class bindings of the zone's saved net identity, so a class edit from the
    /// schematic reaches the board without an Update PCB step. A project whose catalog has no
    /// thermal settings returns the zone's own settings without looking up the net, as do nets
    /// with no record or none of the thermal classes. An unknown bound class is an error rather
    /// than a silent fallback.
    pub fn zone_thermal(&self, zone: &Zone) -> Result<ZoneThermal, CommandError> {
        if !self.net_classes.has_thermal() {
            return Ok(ZoneThermal::zone_only(zone));
        }
        let Some(record) = self.net_registry.record(zone.net) else { return Ok(ZoneThermal::zone_only(zone)) };
        // A merged net can bind one class several times, once per origin.
        let classes: Vec<Uuid> = record.class_bindings.iter().map(|binding| binding.class).collect::<BTreeSet<_>>().into_iter().collect();
        let resolution = self.resolve_class_thermal(&classes)?;
        if resolution.is_empty() {
            return Ok(ZoneThermal::zone_only(zone));
        }
        use crate::net_classes::ThermalSetting as S;
        let authors = |setting| resolution.sources(setting).map(|contribution| contribution.rule).collect::<Vec<_>>();
        let conflict = |setting| resolution.conflicts.contains(&setting);
        let options = &zone.options;
        let (connection, connection_source) = pick(resolution.values.connection, options.connection, authors(S::Connection), conflict(S::Connection));
        let (thermal_gap_nm, gap_source) =
            pick(resolution.values.thermal_gap_nm, options.thermal_gap_nm, authors(S::ThermalGapNm), conflict(S::ThermalGapNm));
        let (spoke_width_nm, spoke_source) =
            pick(resolution.values.spoke_width_nm, options.spoke_width_nm, authors(S::SpokeWidthNm), conflict(S::SpokeWidthNm));
        Ok(ZoneThermal {
            connection,
            thermal_gap_nm,
            spoke_width_nm,
            sources: Sources { connection: connection_source, thermal_gap_nm: gap_source, spoke_width_nm: spoke_source },
            resolution,
        })
    }

    /// The zone's options as fill applies them to pads without their own override.
    pub(crate) fn effective_zone_options(&self, zone: &Zone) -> Result<Options, String> {
        Ok(self.zone_thermal(zone).map_err(|error| error.to_string())?.options(&zone.options))
    }
}
