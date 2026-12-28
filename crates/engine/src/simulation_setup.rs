//! Portable, sheet-scoped Simulation settings, independent of solver results.
use std::{collections::BTreeMap, sync::Arc};

use crate::{
    CommandError, Project, Session,
    schematic::{Point, Terminal, source::VoltageSource},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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
#[serde(default, deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
/// A logical pin at a particular symbol placement.
pub struct Pin {
    pub symbol: String,
    pub number: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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

/// Replace the authored Simulation settings for one sheet.
pub const SET_SETUP: &str = "simulation.set_setup";
const MAX_SETUP_BYTES: usize = 64 * 1024;

/// Discovery schema for the persisted configuration object. Omitted fields use the same
/// defaults as a newly opened Simulation workspace.
pub(super) fn configuration_schema() -> Value {
    json!({
        "type":"object",
        "additionalProperties":false,
        "properties":{
            "setup":{"type":"object","description":"Analysis and source settings in the saved Simulation setup format"},
            "probes":{"type":"array","items":{"type":"object"},"description":"Saved schematic probe records"},
            "playback_speed":{"type":"number","minimum":0.01,"maximum":8.0,"default":1.0}
        }
    })
}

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

/// Move probes on a renumbered pin with it: the leader and every reading that names a terminal in
/// `terminals` name the terminal it became. Other probes, and setups without one, stay shared.
/// A longer pin number can outgrow the size limit, so the caller validates the setups.
pub(crate) fn follow_terminals(setups: &mut Arc<Configurations>, terminals: &BTreeMap<Terminal, Terminal>) {
    let moved = |pin: &Pin| {
        let from = Terminal::parse(&json!({"symbol": pin.symbol, "terminal": pin.number}))?;
        terminals.get(&from).map(|to| Pin { symbol: pin.symbol.clone(), number: to.number().to_owned() })
    };
    let point = |point: &VoltagePoint| match point {
        VoltagePoint::Pin(pin) => moved(pin).map(VoltagePoint::Pin),
        VoltagePoint::Wire(_) => None,
    };
    let probe = |probe: &Probe| {
        let anchor = match &probe.anchor {
            Anchor::Pin(pin) => moved(pin).map(Anchor::Pin),
            _ => None,
        };
        let reading = match &probe.reading {
            Reading::PinCurrent(pin) => moved(pin).map(Reading::PinCurrent),
            Reading::VoltageAt(at) => point(at).map(Reading::VoltageAt),
            Reading::Differential(a, b) => {
                let (to_a, to_b) = (point(a), point(b));
                (to_a.is_some() || to_b.is_some())
                    .then(|| Reading::Differential(to_a.unwrap_or_else(|| a.clone()), to_b.unwrap_or_else(|| b.clone())))
            }
            _ => None,
        };
        (anchor.is_some() || reading.is_some()).then(|| Probe {
            anchor: anchor.unwrap_or_else(|| probe.anchor.clone()),
            reading: reading.unwrap_or_else(|| probe.reading.clone()),
            label_at: probe.label_at,
        })
    };
    let changes: Vec<_> = setups
        .iter()
        .flat_map(|(sheet, setup)| setup.probes.iter().enumerate().filter_map(|(index, old)| Some((*sheet, index, probe(old)?))))
        .collect();
    if changes.is_empty() {
        return;
    }
    let setups = Arc::make_mut(setups);
    for (sheet, index, probe) in changes {
        if let Some(slot) = setups.get_mut(&sheet).and_then(|setup| setup.probes.get_mut(index)) {
            *slot = probe;
        }
    }
}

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
    /// Replace one sheet's settings through revision-checked command dispatch. Settings are
    /// validated before publication and a default configuration clears the stored record.
    pub(super) fn set_simulation_setup(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let current = self.open_project()?;
        let target = current.resolve_sheet(params["sheet"].as_str())?;
        let setup: Configuration = serde_json::from_value(params["configuration"].clone())
            .map_err(|error| CommandError::InvalidParams(format!("Invalid Simulation configuration: {error}")))?;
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
        Ok(())
    }
}
