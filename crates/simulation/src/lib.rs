//! First circuit simulation slice for a PCBcraft schematic netlist.
pub mod expression;
pub mod spectrum;
pub mod spice;
pub mod subcircuit;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use dune_core::{Data, Session, Solution};
pub use num_complex::Complex64;
use pcbcraft_engine::library::{SimulationModel, validate_simulation_parameters};
use pcbcraft_engine::netlist::{Basis, ComponentKind, Netlist, TerminalRef};

/// A device model with its logical pins in SPICE order.
pub struct Model {
    pub pins: Vec<String>,
    pub element: Element,
}

/// Device values and parameters. The containing Model supplies its terminals in SPICE order.
pub enum Element {
    Resistor { ohms: f64 },
    Capacitor { farads: f64 },
    Semiconductor { model: SimulationModel, parameters: BTreeMap<String, String> },
}

/// Apply a voltage step between existing schematic terminals. The negative
/// terminal identifies the reference net. The source is simulation setup.
#[derive(Debug)]
pub struct Step {
    /// Existing schematic component representing this source, if present.
    pub source_component: Option<String>,
    pub positive: TerminalRef,
    pub negative: TerminalRef,
    pub volts: f64,
    pub switch_on_s: f64,
    pub rise_s: f64,
    /// Optional point at which the voltage returns to zero over the same ramp duration.
    pub release_s: Option<f64>,
    pub stop_s: f64,
    pub max_step_s: f64,
}

#[derive(Debug)]
/// Real-valued transient data on one shared time axis.
pub struct Transient {
    pub seconds: Vec<f64>,
    /// Original logical netlist order, including nets without persistent IDs.
    pub net_volts: Vec<Option<Vec<f64>>>,
    /// A bare pin can become a simulation node without adding a schematic wire.
    pub bare_pin_volts: BTreeMap<TerminalRef, Vec<f64>>,
    /// Currents in amperes from each model's first terminal to its second.
    pub component_amps: BTreeMap<String, Vec<f64>>,
}

/// Analyses on a single independent voltage source and mapped schematic devices.
#[derive(Clone, Copy, Debug)]
pub enum Analysis<'a> {
    Configured { source: spice::VoltageSource, directive: spice::Directive },
    Transient(&'a Step),
    Dc { volts: f64 },
    DcSweep { start: f64, stop: f64, step: f64 },
    Ac { volts: f64, bias: f64, start_hz: f64, stop_hz: f64, points_per_decade: u16 },
}

#[derive(Debug)]
/// Analysis readings aligned by sample index with the shared axis.
pub struct Samples<T> {
    /// Seconds, source volts or amperes, hertz, or one zero for an operating point.
    pub axis: Vec<f64>,
    pub net_volts: Vec<Option<Vec<T>>>,
    pub bare_pin_volts: BTreeMap<TerminalRef, Vec<T>>,
    pub component_amps: BTreeMap<String, Vec<T>>,
    /// Signed current into each modeled terminal, including base current on a BJT.
    pub terminal_amps: BTreeMap<TerminalRef, Vec<T>>,
}

impl Samples<Complex64> {
    /// Remove the compatibility sample from every saved series so indices still align.
    fn drop_ac_midpoint(&mut self) -> Result<(), String> {
        if self.axis.len() != 3 {
            return Err("Dune did not return both endpoints for the linear AC sweep.".into());
        }
        self.axis.remove(1);
        for samples in self.series_mut() {
            samples.remove(1);
        }
        Ok(())
    }

    /// Iterate all readings on the shared sample axis.
    fn series_mut(&mut self) -> impl Iterator<Item = &mut Vec<Complex64>> {
        self.net_volts
            .iter_mut()
            .flatten()
            .chain(self.bare_pin_volts.values_mut())
            .chain(self.component_amps.values_mut())
            .chain(self.terminal_amps.values_mut())
    }

    /// Discard extra points admitted by the backend's sweep tolerance.
    fn trim_ac_stop(&mut self, stop: f64) {
        let tolerance = stop * (4.0 * f64::EPSILON * self.axis.len() as f64);
        let keep = self.axis.partition_point(|&frequency| frequency <= stop || frequency - stop <= tolerance);
        self.axis.truncate(keep);
        if let Some(last) = self.axis.last_mut()
            && (*last - stop).abs() <= tolerance
        {
            *last = stop;
        }
        for samples in self.series_mut() {
            samples.truncate(keep);
        }
    }
}

/// Retain the real-valued transient interface for existing consumers.
pub fn simulate_step(netlist: &Netlist, models: &BTreeMap<String, Model>, step: &Step) -> Result<Transient, String> {
    let samples = analyze(netlist, models, step.source_component.as_deref(), &step.positive, &step.negative, Analysis::Transient(step))?;
    let real = |values: Vec<Complex64>| values.into_iter().map(|value| value.re).collect();
    Ok(Transient {
        seconds: samples.axis,
        net_volts: samples.net_volts.into_iter().map(|values| values.map(real)).collect(),
        bare_pin_volts: samples.bare_pin_volts.into_iter().map(|(pin, values)| (pin, real(values))).collect(),
        component_amps: samples.component_amps.into_iter().map(|(part, values)| (part, real(values))).collect(),
    })
}

/// The quantity supplied by an independent SPICE source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Voltage,
    Current,
}

/// An independent source bound to an existing schematic component's terminals.
pub struct Drive {
    pub kind: SourceKind,
    pub positive: TerminalRef,
    pub negative: TerminalRef,
    pub settings: spice::VoltageSource,
}

struct DeckDrive<'a> {
    kind: SourceKind,
    component: Option<&'a str>,
    positive: &'a TerminalRef,
    negative: &'a TerminalRef,
    clause: String,
}

/// Analyze independent sources relative to an explicit reference terminal. DC sweeps
/// name the sweep source by its component ID; other sources retain their configured values.
pub fn analyze_sources(
    netlist: &Netlist,
    models: &BTreeMap<String, Model>,
    sources: &[Drive],
    reference: &TerminalRef,
    directive: spice::Directive,
    sweep_source: Option<&str>,
) -> Result<Samples<Complex64>, String> {
    directive.validate()?;
    if sources.is_empty() {
        return Err("Place a simulation source.".into());
    }
    if matches!(directive, spice::Directive::Ac { .. }) && !sources.iter().any(|drive| drive.settings.ac > 0.0) {
        return Err("Set a positive AC magnitude on at least one source.".into());
    }
    let source_name = if matches!(directive, spice::Directive::Dc { .. }) {
        let index = sources.iter().position(|drive| Some(drive.positive.part.as_str()) == sweep_source).ok_or("Choose a source for the DC sweep.")?;
        drive_name(sources[index].kind, index)
    } else {
        String::new()
    };
    let drives = sources
        .iter()
        .map(|drive| {
            Ok(DeckDrive {
                kind: drive.kind,
                component: Some(&drive.positive.part),
                positive: &drive.positive,
                negative: &drive.negative,
                clause: drive.settings.clause()?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    run_directive(netlist, models, &drives, reference, directive, &source_name)
}

/// Analyze a single source, using its negative terminal as the reference node.
pub fn analyze(
    netlist: &Netlist,
    models: &BTreeMap<String, Model>,
    source_component: Option<&str>,
    positive: &TerminalRef,
    negative: &TerminalRef,
    analysis: Analysis<'_>,
) -> Result<Samples<Complex64>, String> {
    let (clause, command, axis) = deck_analysis(analysis)?;
    let drive = [DeckDrive { kind: SourceKind::Voltage, component: source_component, positive, negative, clause }];
    match analysis {
        Analysis::Configured { directive, .. } => run_directive(netlist, models, &drive, negative, directive, "Vdrive"),
        Analysis::DcSweep { start, stop, step } => {
            run_directive(netlist, models, &drive, negative, spice::Directive::Dc { start, stop, step }, "Vdrive")
        }
        Analysis::Ac { stop_hz, .. } => {
            let mut samples = run_deck(netlist, models, &drive, negative, &command, axis, None)?;
            samples.trim_ac_stop(stop_hz);
            Ok(samples)
        }
        _ => run_deck(netlist, models, &drive, negative, &command, axis, None),
    }
}

/// Run a validated directive and normalize backend-specific two-point AC results.
fn run_directive(
    netlist: &Netlist,
    models: &BTreeMap<String, Model>,
    drives: &[DeckDrive<'_>],
    reference: &TerminalRef,
    directive: spice::Directive,
    source: &str,
) -> Result<Samples<Complex64>, String> {
    if let spice::Directive::Ac { scale: spice::Scale::Linear, points: 2, start, stop } = directive
        && start != stop
    {
        let expanded = spice::Directive::Ac { scale: spice::Scale::Linear, points: 3, start, stop };
        let mut samples = run_deck(netlist, models, drives, reference, &expanded.line(source), expanded.axis(), None)?;
        samples.drop_ac_midpoint()?;
        return Ok(samples);
    }
    if let spice::Directive::Dc { start, stop, step } = directive {
        let grid = spice::dc_grid(start, stop, step)?;
        return run_deck(netlist, models, drives, reference, ".op", None, Some((source, grid)));
    }
    let mut samples = run_deck(netlist, models, drives, reference, &directive.line(source), directive.axis(), None)?;
    if let spice::Directive::Ac { stop, .. } = directive {
        samples.trim_ac_stop(stop);
    }
    Ok(samples)
}
/// Keep the single-voltage analysis name and give every other drive a generated identifier.
fn drive_name(kind: SourceKind, index: usize) -> String {
    match (kind, index) {
        (SourceKind::Voltage, 0) => "Vdrive".into(),
        (SourceKind::Voltage, _) => format!("Vdrive{index}"),
        (SourceKind::Current, _) => format!("Idrive{index}"),
    }
}

/// Build the deck from stable schematic terminals and map results back to their original IDs.
fn run_deck(
    netlist: &Netlist,
    models: &BTreeMap<String, Model>,
    drives: &[DeckDrive<'_>],
    reference: &TerminalRef,
    command: &str,
    axis: Option<&str>,
    sweep: Option<(&str, Vec<f64>)>,
) -> Result<Samples<Complex64>, String> {
    if netlist.basis != Basis::Schematic {
        return Err("Simulation requires the live schematic netlist.".into());
    }
    let mut nets_by_terminal = BTreeMap::new();
    for (index, net) in netlist.nets.iter().enumerate() {
        for terminal in &net.terminals {
            if nets_by_terminal.insert(terminal, index).is_some() {
                return Err(format!("{} terminal {} belongs to more than one net.", terminal.part, terminal.terminal));
            }
        }
    }
    for (index, terminal) in netlist.unconnected.iter().enumerate() {
        if nets_by_terminal.insert(terminal, netlist.nets.len() + index).is_some() {
            return Err(format!("{} terminal {} was listed more than once.", terminal.part, terminal.terminal));
        }
    }
    let find_net = |terminal: &TerminalRef| {
        nets_by_terminal.get(terminal).copied().ok_or_else(|| format!("{} terminal {} has no electrical net.", terminal.part, terminal.terminal))
    };
    let ground = find_net(reference)?;
    let node = |index| if index == ground { "0".into() } else { format!("n{index}") };

    // All names and numeric tokens are generated here. Schematic text never enters the deck.
    let mut deck = String::from("PCBcraft analysis\n");
    let mut active_nets = BTreeSet::new();
    let mut probes = BTreeMap::new();
    let mut terminal_probes = BTreeMap::new();
    let mut semiconductor_names = BTreeMap::new();
    let mut driven = BTreeSet::new();
    for (index, drive) in drives.iter().enumerate() {
        let name = drive_name(drive.kind, index);
        let positive = find_net(drive.positive)?;
        let negative = find_net(drive.negative)?;
        if positive == negative {
            return Err("The source terminals must be on different nets.".into());
        }
        if let Some(id) = drive.component {
            let part = netlist.components.iter().find(|component| component.id == id).ok_or("The source component is missing from the schematic.")?;
            if part.kind != ComponentKind::Part || part.terminals.len() != 2 || drive.positive.part != id || drive.negative.part != id {
                return Err(format!("{} must map to both pins of its schematic component.", part.reference));
            }
            if !driven.insert(id) {
                return Err(format!("{} has more than one source model.", part.reference));
            }
            let sensor = match drive.kind {
                SourceKind::Voltage => name.to_ascii_lowercase(),
                SourceKind::Current => format!("vdriveprobe{index}"),
            };
            probes.insert(id.to_owned(), format!("i({sensor})"));
            terminal_probes.insert(drive.positive.clone(), (format!("i({sensor})"), 1.0));
            terminal_probes.insert(drive.negative.clone(), (format!("i({sensor})"), -1.0));
        }
        active_nets.extend([positive, negative]);
        let (positive, negative) = (node(positive), node(negative));
        match drive.kind {
            SourceKind::Voltage => writeln!(deck, "{name} {positive} {negative} {}", drive.clause),
            SourceKind::Current => {
                writeln!(deck, "{name} {positive} drivepin{index} {}\nVdriveprobe{index} drivepin{index} {negative} 0", drive.clause)
            }
        }
        .map_err(|error| error.to_string())?;
    }
    let mut mapped = 0;
    for (index, component) in netlist.components.iter().enumerate() {
        if component.kind == ComponentKind::Power || driven.contains(component.id.as_str()) {
            continue;
        }
        let model = models.get(&component.id).ok_or_else(|| format!("{} needs a simulation model.", component.reference))?;
        let semiconductor = match &model.element {
            Element::Semiconductor { model, parameters } => {
                let (prefix, kind) = model.semiconductor().ok_or("Expected a semiconductor model.")?;
                validate_simulation_parameters(parameters)?;
                Some((prefix, kind, parameters))
            }
            _ => None,
        };
        let count = match &model.element {
            Element::Semiconductor { model, .. } => model.terminal_count(),
            _ => 2,
        };
        if model.pins.len() != count
            || model.pins.iter().collect::<BTreeSet<_>>().len() != count
            || component.terminals.len() != count
            || !model.pins.iter().all(|pin| component.terminals.iter().any(|terminal| terminal.terminal == *pin))
        {
            return Err(format!("{} needs a valid {count}-terminal mapping.", component.reference));
        }
        let terminals: Vec<_> = model.pins.iter().map(|pin| TerminalRef { part: component.id.clone(), terminal: pin.clone() }).collect();
        let nets = terminals.iter().map(find_net).collect::<Result<Vec<_>, _>>()?;
        active_nets.extend(nets.iter().copied());
        if let Some((prefix, kind, parameters)) = semiconductor {
            semiconductor_names.insert(format!("`model{index}`"), component.reference.as_str());
            write!(deck, "{prefix}{index}").map_err(|error| error.to_string())?;
            for pin in 0..count {
                write!(deck, " device{index}pin{pin}").map_err(|error| error.to_string())?;
            }
            writeln!(deck, " model{index}").map_err(|error| error.to_string())?;
            write!(deck, ".model model{index} {kind}(").map_err(|error| error.to_string())?;
            for (name, value) in parameters {
                let value = pcbcraft_engine::schematic::source::scalar(value)?;
                write!(deck, " {name}={value:.16e}").map_err(|error| error.to_string())?;
            }
            writeln!(deck, " )").map_err(|error| error.to_string())?;
            for (pin, (terminal, net)) in terminals.into_iter().zip(nets).enumerate() {
                let sensor = format!("devicesense{index}pin{pin}");
                writeln!(deck, "V{sensor} {} device{index}pin{pin} 0", node(net)).map_err(|error| error.to_string())?;
                terminal_probes.insert(terminal, (format!("i(v{sensor})"), 1.0));
            }
            probes.insert(component.id.clone(), format!("i(vdevicesense{index}pin0)"));
            mapped += 1;
            continue;
        }
        let (from, to) = (node(nets[0]), node(nets[1]));
        let (kind, value) = match &model.element {
            Element::Resistor { ohms } => ('R', *ohms),
            Element::Capacitor { farads } => ('C', *farads),
            Element::Semiconductor { .. } => return Err("Semiconductor model could not be written to the simulation deck.".into()),
        };
        if !value.is_finite() || value <= 0.0 {
            return Err(format!("{} needs a positive, finite model value.", component.reference));
        }
        writeln!(deck, "{kind}{index} {from} p{index} {value:.16e}\nVsense{index} p{index} {to} 0").map_err(|error| error.to_string())?;
        probes.insert(component.id.clone(), format!("i(vsense{index})"));
        for (terminal, polarity) in terminals.into_iter().zip([1.0, -1.0]) {
            terminal_probes.insert(terminal, (format!("i(vsense{index})"), polarity));
        }
        mapped += 1;
    }
    if mapped != models.len() {
        return Err("A simulation model refers to an unknown component or a power marker.".into());
    }
    writeln!(deck, "{command}\n.end").map_err(|error| error.to_string())?;

    let parsed = dune_netlist::parse_str("pcbcraft-generated.cir", &deck);
    if !parsed.is_clean() {
        return Err(format!("Could not parse the generated simulation input. {:?}", parsed.diags));
    }
    let (mut session, diagnostics) = Session::from_netlist(&parsed.netlist).map_err(|error| error.to_string())?;
    for message in diagnostics {
        if let Some((model, reference)) = semiconductor_names.iter().find(|(model, _)| message.contains(model.as_str())) {
            return Err(message.replace(model, reference));
        }
    }
    let (plot, dc_axis) = if let Some((source, grid)) = sweep {
        (dc_grid(&mut session, source, &grid)?, Some(grid))
    } else {
        let (plots, _) = session.run().map_err(|error| error.to_string())?;
        (plots.into_iter().next().filter(|plot| plot.num_points() > 0).ok_or("Dune returned no analysis samples.")?, None)
    };
    let read_column = |name: &str| {
        plot.column_complex(name)
            .map(<[Complex64]>::to_vec)
            .or_else(|| plot.column(name).map(|values| values.iter().map(|&value| Complex64::new(value, 0.0)).collect()))
            .ok_or_else(|| format!("Dune returned no samples for {name}."))
    };
    let axis = match (dc_axis, axis) {
        (Some(grid), _) => grid,
        (_, Some(name)) => read_column(name)?.into_iter().map(|value| value.re).collect(),
        _ => vec![0.0; plot.num_points()],
    };
    let voltage = |index| {
        if index == ground { Ok(vec![Complex64::ZERO; axis.len()]) } else { read_column(&format!("v({})", node(index))) }
    };
    let net_volts =
        (0..netlist.nets.len()).map(|index| active_nets.contains(&index).then(|| voltage(index)).transpose()).collect::<Result<_, _>>()?;
    let bare_pin_volts = netlist
        .unconnected
        .iter()
        .enumerate()
        .filter(|(index, _)| active_nets.contains(&(index + netlist.nets.len())))
        .map(|(index, terminal)| voltage(index + netlist.nets.len()).map(|samples| (terminal.clone(), samples)))
        .collect::<Result<_, _>>()?;
    let component_amps = probes.into_iter().map(|(id, probe)| Ok((id, read_column(&probe)?))).collect::<Result<_, String>>()?;
    let terminal_amps = terminal_probes
        .into_iter()
        .map(|(terminal, (probe, polarity))| {
            let values = read_column(&probe)?.into_iter().map(|value| value * polarity).collect();
            Ok((terminal, values))
        })
        .collect::<Result<_, String>>()?;
    Ok(Samples { axis, net_volts, bare_pin_volts, component_amps, terminal_amps })
}

/// Solve each explicit grid point on the same Dune circuit, keeping warm starts.
fn dc_grid(session: &mut Session, source: &str, grid: &[f64]) -> Result<Solution, String> {
    session.set_warm_start(true);
    let mut result: Option<Solution> = None;
    for &value in grid {
        session.alter(source, "dc", value).map_err(|error| error.to_string())?;
        let (plots, _) = session.run().map_err(|error| error.to_string())?;
        let mut plot = plots.into_iter().next().filter(|plot| plot.num_points() == 1).ok_or("Dune returned no DC sample.")?;
        if let Some(result) = &mut result {
            let (Data::Real(columns), Data::Real(point)) = (&mut result.data, &mut plot.data) else {
                return Err("Dune returned complex samples for a DC sweep.".into());
            };
            for (column, point) in columns.iter_mut().zip(point) {
                column.append(point);
            }
        } else {
            // Protect the accumulated results with the same total-value limit as the Dune sweep.
            if plot.variables.len().saturating_mul(grid.len()) > 50_000_000 {
                return Err("The DC sweep produces too many samples.".into());
            }
            result = Some(plot);
        }
    }
    result.ok_or_else(|| "The DC sweep has no sample positions.".into())
}

/// Translate a single-source analysis and reject invalid ranges or settings.
fn deck_analysis(analysis: Analysis<'_>) -> Result<(String, String, Option<&'static str>), String> {
    match analysis {
        Analysis::Configured { source, directive } => {
            directive.validate()?;
            if matches!(directive, spice::Directive::Ac { .. }) && source.ac <= 0.0 {
                return Err("Set a positive AC magnitude on the voltage source.".into());
            }
            Ok((source.clause()?, directive.line("Vdrive"), directive.axis()))
        }
        Analysis::Dc { volts } if volts.is_finite() => Ok((format!("DC {volts:.16e}"), ".op".into(), None)),
        Analysis::DcSweep { start, stop, step } => {
            let directive = spice::Directive::Dc { start, stop, step };
            directive.validate()?;
            Ok(("DC 0".into(), directive.line("Vdrive"), directive.axis()))
        }
        Analysis::Ac { volts, bias, start_hz, stop_hz, points_per_decade }
            if bias.is_finite()
                && (1..=240).contains(&points_per_decade)
                && volts.is_finite()
                && volts > 0.0
                && start_hz.is_finite()
                && stop_hz.is_finite()
                && start_hz > 0.0
                && stop_hz >= start_hz =>
        {
            // Use a logarithmic sweep with a bounded sample count. The probe reads a selected sample.
            let command = if start_hz == stop_hz {
                format!(".ac lin 1 {start_hz:.16e} {stop_hz:.16e}")
            } else {
                if (stop_hz / start_hz).log10() > 12.0 {
                    return Err("The AC sweep must span at most twelve decades.".into());
                }
                format!(".ac dec {points_per_decade} {start_hz:.16e} {stop_hz:.16e}")
            };
            Ok((format!("DC {bias:.16e} AC {volts:.16e}"), command, Some("frequency")))
        }
        Analysis::Transient(step) => {
            let rise_end = step.switch_on_s + step.rise_s;
            let times = [step.switch_on_s, rise_end, step.stop_s, step.max_step_s];
            if !step.volts.is_finite()
                || times.iter().any(|value| !value.is_finite())
                || step.switch_on_s < 0.0
                || rise_end <= step.switch_on_s
                || rise_end >= step.stop_s
                || step.max_step_s <= 0.0
                || step.stop_s / step.max_step_s > 250_000.0
                || step.release_s.is_some_and(|release| {
                    let fall_end = release + step.rise_s;
                    !fall_end.is_finite() || release <= rise_end || fall_end <= release || fall_end >= step.stop_s
                })
            {
                return Err("Invalid transient voltage or timing settings.".into());
            }
            let hold = if step.switch_on_s > 0.0 { format!(" {:.16e} 0", step.switch_on_s) } else { String::new() };
            let release =
                step.release_s.map_or_else(String::new, |release| format!(" {release:.16e} {:.16e} {:.16e} 0", step.volts, release + step.rise_s));
            Ok((
                format!("PWL(0 0{hold} {rise_end:.16e} {:.16e}{release})", step.volts),
                format!(".tran {:.16e} {:.16e} 0 {:.16e}", step.max_step_s, step.stop_s, step.max_step_s),
                Some("time"),
            ))
        }
        _ => Err("Invalid DC source or AC sweep settings.".into()),
    }
}
