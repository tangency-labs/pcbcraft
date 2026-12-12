//! Portable, sheet-scoped Simulation settings, independent of solver results.
use std::collections::BTreeMap;

use crate::{
    CommandError, Project, Session, SheetTarget,
    schematic::{Point, source::VoltageSource},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// Linear samples or logarithmic samples grouped by decade or octave.
pub enum Scale {
    Linear,
    Decade,
    Octave,
}

impl Scale {
    /// Return the corresponding SPICE analysis-card token.
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Linear => "lin",
            Self::Decade => "dec",
            Self::Octave => "oct",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
/// The selected analysis family in Simulation.
pub enum Mode {
    Dc,
    DcSweep,
    Ac,
    Transient,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
/// Authored analysis fields in the Simulation form's units.
pub struct Setup {
    pub mode: Mode,
    pub dc_start: f64,
    pub dc_stop: f64,
    pub dc_step: f64,
    pub ac_start: f64,
    pub ac_stop: f64,
    pub ac_points: u16,
    pub ac_scale: Scale,
    pub stop_ms: f64,
    pub start_ms: f64,
    pub print_us: f64,
    pub step_us: f64,
    pub sheet_directives: bool,
    pub source: VoltageSource,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, VoltageSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sweep_source: Option<String>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            mode: Mode::Transient,
            dc_start: 0.0,
            dc_stop: 5.0,
            dc_step: 0.1,
            ac_start: 10.0,
            ac_stop: 100_000.0,
            ac_points: 24,
            ac_scale: Scale::Decade,
            stop_ms: 4.0,
            start_ms: 0.0,
            print_us: 5.0,
            step_us: 5.0,
            sheet_directives: false,
            source: VoltageSource::default(),
            sources: BTreeMap::new(),
            sweep_source: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// A logical pin at a particular symbol placement.
pub struct Pin {
    pub symbol: String,
    pub number: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// A wire and the schematic point chosen for the probe.
pub struct WirePoint {
    pub id: String,
    pub at: Point,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// Electrical target for one side of a voltage measurement.
pub enum VoltagePoint {
    Pin(Pin),
    Wire(WirePoint),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// A schematic target or free point for the probe's leader.
pub enum Anchor {
    Wire(String),
    Symbol(String),
    Pin(Pin),
    WirePoint(WirePoint),
    Point(Point),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// A saved probe and its optional dragged readout position.
pub struct Probe {
    pub anchor: Anchor,
    pub reading: Reading,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_at: Option<Point>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// A simulation measurement or user-authored expression.
pub enum Reading {
    Voltage(String),
    Current(String),
    PinCurrent(Pin),
    Expression(String),
    VoltageAt(VoltagePoint),
    Differential(VoltagePoint, VoltagePoint),
    WireCurrent(String),
}

/// The user-authored analysis and probes for one schematic sheet.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Configuration {
    pub setup: Setup,
    pub probes: Vec<Probe>,
    pub playback_speed: f64,
}

impl Default for Configuration {
    fn default() -> Self {
        Self { setup: Setup::default(), probes: Vec::new(), playback_speed: 1.0 }
    }
}

const MAX_SETUP_BYTES: usize = 64 * 1024;

impl Configuration {
    /// Keep authored values finite and each sheet configuration within the interchange limit.
    pub(crate) fn validate(&self) -> Result<(), String> {
        let s = &self.setup;
        if ![s.dc_start, s.dc_stop, s.dc_step, s.ac_start, s.ac_stop, s.stop_ms, s.start_ms, s.print_us, s.step_us, self.playback_speed]
            .into_iter()
            .all(f64::is_finite)
            || !(0.01..=8.0).contains(&self.playback_speed)
        {
            return Err("Simulation settings are outside the supported range.".into());
        }
        for source in std::iter::once(&s.source).chain(s.sources.values()) {
            source.clause()?;
        }
        if serde_json::to_vec(self).map_err(|error| error.to_string())?.len() > MAX_SETUP_BYTES {
            return Err("The sheet's simulation setup exceeds 64 KiB.".into());
        }
        Ok(())
    }
}

pub(crate) type Configurations = BTreeMap<Uuid, Configuration>;

impl Project {
    /// Return the stored configuration for this sheet projection, if one was authored.
    pub fn simulation_setup(&self) -> Option<&Configuration> {
        self.simulation_setups.get(&self.sheet_target().sheet)
    }

    /// Check stored configuration ownership and bounds before opening a project.
    pub(crate) fn validate_simulation_setups(&self) -> Result<(), String> {
        for (sheet, setup) in self.simulation_setups.iter() {
            if !self.sheets.iter().any(|candidate| &candidate.sheet_id == sheet) || setup == &Configuration::default() {
                return Err("Simulation setup must belong to an existing sheet and contain authored settings.".into());
            }
            setup.validate()?;
        }
        Ok(())
    }
}

impl Session {
    /// Commit one sheet's settings without revalidating unchanged circuit or board topology.
    /// The same history and revision own the change as for other project edits.
    pub fn set_simulation_setup(&mut self, revision: u64, target: SheetTarget, setup: Configuration) -> Result<(), CommandError> {
        const EDIT: &str = "simulation.set_setup";
        if !self.scope().admits(EDIT) {
            return Err(CommandError::OutOfScope { command: EDIT });
        }
        if self.revision() != revision {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        let current = self.project().ok_or_else(|| CommandError::NotFound("No project open.".into()))?;
        if target.project != current.id() || !current.sheets.iter().any(|sheet| sheet.sheet_id == target.sheet) {
            return Err(CommandError::NotFound("Unknown simulation sheet.".into()));
        }
        let stored = (setup != Configuration::default()).then_some(setup);
        if stored.as_ref() == current.simulation_setups.get(&target.sheet) {
            return Ok(());
        }
        let mut next = current.clone();
        let setups = std::sync::Arc::make_mut(&mut next.simulation_setups);
        if let Some(config) = stored {
            config.validate().map_err(CommandError::InvalidParams)?;
            setups.insert(target.sheet, config);
        } else {
            setups.remove(&target.sheet);
        }
        self.publish_prepared_change(next, 0);
        self.report_committed(EDIT, &serde_json::json!({ "sheet": target.sheet }));
        Ok(())
    }
}
