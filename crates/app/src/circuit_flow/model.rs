mod wire_flow;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use pcbcraft_engine::{
    Project,
    library::{SimulationBinding, SimulationModel, parts::Quantity, simulation_binding},
    netlist::{ComponentKind, Netlist, TerminalRef},
    schematic::{Wire, WireEndpoint},
    wire::path_contains_point,
};
use pcbcraft_simulation::{
    Complex64, Drive, Element, Model, Samples, SourceKind, analyze_sources,
    expression::Signal,
    spice::{Directive, Scale},
};

use super::{Setup, SetupAnalysis};

/// Signed contributions of solved terminal currents to a wire's current.
type CurrentWeights = Vec<(Arc<TerminalRef>, f64)>;

/// Samples on a shared axis plus the schematic IDs used to display them.
#[derive(Debug)]
pub(super) struct Run {
    pub data: Samples<Complex64>,
    /// The frequency axis uses decade or octave spacing.
    pub log_frequency: bool,
    /// First pulse falling edge, in seconds, across the participating sources.
    pub first_fall: Option<f64>,
    /// The DC axis represents amperes when the selected sweep source supplies current.
    pub sweep_current: bool,
    pub wires: BTreeMap<String, WireResult>,
    /// ASCII-folded references. A present but ambiguous name must not fall back to a dotted pin.
    pub components: BTreeMap<String, Option<String>>,
    net_names: BTreeMap<String, usize>,
    terminals: BTreeMap<TerminalRef, usize>,
}

/// A wire can have solved voltage even when no physical current can be assigned to it.
#[derive(Debug)]
pub(super) struct WireResult {
    pub net: usize,
    // Signed contribution of each terminal current along this wire.
    current_weights: Option<CurrentWeights>,
    estimated: bool,
}

impl WireResult {
    /// True for a drawable loop estimate. False also covers an unavailable current.
    pub fn is_estimated(&self) -> bool {
        self.estimated
    }
}

impl Run {
    /// Return the modeled current for playback, using zero for an unavailable wire.
    pub fn wire_current(&self, wire: &WireResult, sample: usize) -> Complex64 {
        self.probe_wire_current(wire, sample).unwrap_or_default()
    }

    /// Sum the signed nodal currents used by this wire model at the requested sample.
    pub fn probe_wire_current(&self, wire: &WireResult, sample: usize) -> Option<Complex64> {
        Some(
            wire.current_weights
                .as_ref()?
                .iter()
                .filter_map(|(pin, polarity)| self.data.terminal_amps.get(pin.as_ref())?.get(sample).map(|amps| *amps * *polarity))
                .sum(),
        )
    }

    /// Look up a connected or bare logical pin relative to the circuit reference.
    pub fn pin_voltage(&self, pin: &TerminalRef, sample: usize) -> Option<Complex64> {
        if let Some(&index) = self.terminals.get(pin) {
            self.net_voltage(index, sample)
        } else {
            self.data.bare_pin_volts.get(pin)?.get(sample).copied()
        }
    }

    /// Read a solved voltage in the same net order as the input netlist.
    pub fn net_voltage(&self, net: usize, sample: usize) -> Option<Complex64> {
        self.data.net_volts.get(net)?.as_ref()?.get(sample).copied()
    }

    /// Read component branch current in the model’s pin order.
    pub fn component_current(&self, component: &str, sample: usize) -> Option<Complex64> {
        self.data.component_amps.get(component)?.get(sample).copied()
    }

    /// Resolve only unambiguous schematic references or net names. An exact branch name
    /// takes precedence over pin shorthand even when the branch reference is ambiguous.
    pub fn lookup(&self, signal: Signal<'_>, name: &str, sample: usize) -> Option<Complex64> {
        let resolve_pin = |part: &str, terminal: &str| {
            Some(TerminalRef { part: self.components.get(&part.to_ascii_uppercase())?.as_ref()?.clone(), terminal: terminal.into() })
        };
        let pin_current = |part: &str, terminal: &str| {
            let pin = resolve_pin(part, terminal)?;
            self.data.terminal_amps.get(&pin)?.get(sample).copied()
        };
        match signal {
            Signal::PinCurrent(terminal) => pin_current(name, terminal),
            Signal::Current => {
                if let Some(component) = self.components.get(&name.to_ascii_uppercase()) {
                    self.component_current(component.as_deref()?, sample)
                } else {
                    let (part, terminal) = name.split_once('.')?;
                    pin_current(part, terminal)
                }
            }
            Signal::Voltage => {
                if name == "0" {
                    return Some(Complex64::ZERO);
                }
                if let Some(net) = self.net_names.get(name) {
                    return self.net_voltage(*net, sample);
                }
                let (part, terminal) = name.split_once('.')?;
                self.pin_voltage(&resolve_pin(part, terminal)?, sample)
            }
        }
    }
}

fn value(quantity: Quantity, reference: &str, text: &str) -> Result<f64, String> {
    let parsed = quantity.parse(text).map_err(|error| format!("{reference}: {error}"))?;
    parsed.value().parse().map_err(|_| format!("{reference} has an invalid value."))
}

pub(super) struct NamedSource {
    pub id: String,
    pub reference: String,
    pub kind: SourceKind,
    pub can_edit_on_schematic: bool,
    pub authored: Option<pcbcraft_engine::schematic::source::SourceSettings>,
    /// Excluded sources retain editable settings without entering the solver.
    pub enabled: bool,
    /// Order among participating sources when assigning setup-file defaults.
    pub enabled_index: usize,
    pins: [String; 2],
}

/// List sources with stable IDs and the default-setting order for participating sources.
pub(super) fn named_sources(project: &Project) -> Vec<NamedSource> {
    let mut enabled_index = 0;
    project
        .components()
        .filter_map(|part| {
            let SimulationBinding { model, terminals, .. } = simulation_binding(&part.definition)?;
            let kind = match model {
                SimulationModel::VoltageSource => SourceKind::Voltage,
                SimulationModel::CurrentSource => SourceKind::Current,
                _ => return None,
            };
            let enabled = !part.metadata.attributes.exclude_from_simulation;
            let source = NamedSource {
                id: part.id(),
                reference: part.reference().to_owned(),
                kind,
                can_edit_on_schematic: part.definition.simulation.is_some(),
                authored: part.simulation_source,
                enabled,
                enabled_index,
                pins: terminals.try_into().ok()?,
            };
            enabled_index += usize::from(enabled);
            Some(source)
        })
        .collect()
}

/// Choose the labeled reference net. Existing single-source circuits can use the return terminal.
fn reference_terminal(netlist: &Netlist, drives: &[Drive]) -> Result<TerminalRef, String> {
    let connected: BTreeSet<_> = netlist.components.iter().filter(|part| part.kind != ComponentKind::Power).map(|part| &part.id).collect();
    let mut grounds = netlist
        .nets
        .iter()
        .filter(|net| net.names.iter().chain(std::iter::once(&net.name)).any(|name| name.eq_ignore_ascii_case("GND") || name == "0"))
        .filter_map(|net| net.terminals.iter().find(|pin| connected.contains(&pin.part)));
    let reference = grounds.next();
    if grounds.next().is_some() {
        return Err("GND and 0 identify different nets. Use one reference net.".into());
    }
    if let Some(pin) = reference {
        return Ok(pin.clone());
    }
    if let [drive] = drives {
        return Ok(drive.negative.clone());
    }
    Err("Connect a Ground symbol or label a wire GND or 0 to set the reference node.".into())
}

/// Keep schematic connectivity, then omit flagged devices and unused solver nodes.
/// Power symbols still supply net names because they are connectivity markers, not devices.
fn simulation_netlist(project: &Project, excluded: &BTreeSet<String>) -> Result<Netlist, String> {
    let mut netlist = project.netlist()?.netlist;
    netlist.components.retain(|part| !excluded.contains(&part.id));
    netlist.unconnected.retain(|pin| !excluded.contains(&pin.part));
    netlist.nets.retain_mut(|net| {
        net.terminals.retain(|pin| !excluded.contains(&pin.part));
        !net.terminals.is_empty()
    });
    Ok(netlist)
}

/// Each participating component contributes one reference. Keep collisions unresolved
/// for the whole run, including when a third component has the same spelling.
fn component_references<'a>(parts: impl IntoIterator<Item = (&'a str, &'a str)>) -> BTreeMap<String, Option<String>> {
    let mut references = BTreeMap::new();
    for (reference, id) in parts {
        references.entry(reference.to_ascii_uppercase()).and_modify(|known| *known = None).or_insert_with(|| Some(id.to_owned()));
    }
    references
}

/// Resolve the analysis from the project snapshot and return samples mapped to schematic IDs.
/// Duplicate references prevent name lookup, not solving or probing the individual components.
pub(super) fn solve(project: &Project, setup: &Setup) -> Result<Run, String> {
    let excluded: BTreeSet<_> = project
        .components()
        .filter(|part| part.metadata.attributes.exclude_from_simulation && part.definition.power_terminal().is_none())
        .map(|part| part.id())
        .collect();
    let netlist = simulation_netlist(project, &excluded)?;
    let components = component_references(netlist.components.iter().map(|part| (part.reference.as_str(), part.id.as_str())));
    let terminals: BTreeMap<_, _> =
        netlist.nets.iter().enumerate().flat_map(|(net, data)| data.terminals.iter().cloned().map(move |terminal| (terminal, net))).collect();
    let mut names = BTreeMap::new();
    for (index, net) in netlist.nets.iter().enumerate() {
        for name in net.names.iter().chain(std::iter::once(&net.name)) {
            names
                .entry(name.clone())
                .and_modify(|known| {
                    if *known != Some(index) {
                        *known = None;
                    }
                })
                .or_insert(Some(index));
        }
    }
    let net_names = names.into_iter().filter_map(|(name, index)| Some((name, index?))).collect();
    let sources: Vec<_> = named_sources(project).into_iter().filter(|source| source.enabled).collect();
    if sources.is_empty() {
        return Err("Place a simulation source or include an existing source in simulation.".into());
    }
    let (directive, sweep_source) = setup.resolve_directive(project, &sources)?;
    let drives: Vec<_> = sources
        .iter()
        .map(|source| Drive {
            kind: source.kind,
            positive: TerminalRef { part: source.id.clone(), terminal: source.pins[0].clone() },
            negative: TerminalRef { part: source.id.clone(), terminal: source.pins[1].clone() },
            settings: setup.source_settings(source),
        })
        .collect();
    let reference = reference_terminal(&netlist, &drives)?;
    let source_ids: BTreeSet<_> = sources.iter().map(|source| source.id.as_str()).collect();
    let mut models = BTreeMap::new();
    for part in project.components().filter(|part| {
        let id = part.id();
        part.definition.power_terminal().is_none() && !source_ids.contains(id.as_str()) && !excluded.contains(&id)
    }) {
        let missing = || format!("{} needs a simulation model.", part.reference());
        let binding = simulation_binding(&part.definition).ok_or_else(missing)?;
        let element = match binding.model {
            SimulationModel::Resistor => Element::Resistor { ohms: value(Quantity::Resistance, part.reference(), part.value())? },
            SimulationModel::Capacitor => Element::Capacitor { farads: value(Quantity::Capacitance, part.reference(), part.value())? },
            SimulationModel::Diode | SimulationModel::Npn | SimulationModel::Pnp => {
                Element::Semiconductor { model: binding.model, parameters: binding.parameters }
            }
            _ => return Err(missing()),
        };
        models.insert(part.id(), Model { pins: binding.terminals, element });
    }

    let log_frequency = matches!(directive, Directive::Ac { scale: Scale::Decade | Scale::Octave, .. });
    let data = analyze_sources(&netlist, &models, &drives, &reference, directive, sweep_source)?;
    let first_fall = drives.iter().filter_map(|drive| drive.settings.wave.first_fall()).min_by(f64::total_cmp);

    // A cut gives an exact current on a bridge. A drawn loop instead gets a
    // preview estimate when all terminals of the net are present in the graph.
    let mut neighbours = BTreeMap::<WireEndpoint, Vec<(WireEndpoint, u64)>>::new();
    for wire in project.wires() {
        let [a, b] = wire.endpoints();
        neighbours.entry(a).or_default().push((b, wire.ordinal()));
        neighbours.entry(b).or_default().push((a, wire.ordinal()));
    }
    let terminal = |endpoint| {
        let WireEndpoint::Terminal(pin) = endpoint else { return None };
        project.terminal_symbol(pin).map(|symbol| TerminalRef { part: symbol.component_id(), terminal: pin.number().into() })
    };
    let modeled_pins: BTreeMap<_, _> = data.terminal_amps.keys().map(|pin| (pin, Arc::new(pin.clone()))).collect();
    let modeled_terminal = |endpoint| Some((modeled_pins.get(&terminal(endpoint)?)?.clone(), -1.0));
    // Named contacts can join distant wire islands with no pin in the local drawing.
    let mut pin_nets = BTreeMap::new();
    for sheet in project.sheets() {
        if let Some(sheet) = project.for_sheet(sheet.target) {
            for symbol in sheet.symbols() {
                let part = symbol.component_id();
                for pin in symbol.terminals() {
                    let address = TerminalRef { part: part.clone(), terminal: pin.number().into() };
                    if let Some(&net) = terminals.get(&address) {
                        pin_nets.insert(pin, net);
                    }
                }
            }
        }
    }
    let connectivity = project.borrowed_electrical_connectivity();
    let wire_nets: BTreeMap<_, _> = connectivity
        .nets
        .iter()
        .enumerate()
        .flat_map(|(group, pins)| {
            let net = pins.iter().find_map(|pin| pin_nets.get(pin)).copied();
            connectivity.endpoints(group).filter_map(move |endpoint| Some((endpoint, net?)))
        })
        .collect();
    let mut contacts = None;
    // Bound the total optional preview table across this analysis.
    let mut loop_budget = 131_072usize;
    let mut approximated = BTreeSet::new();
    let mut estimates = BTreeMap::new();
    let wires = project
        .wires()
        .iter()
        .filter_map(|wire| {
            let [start, end] = wire.endpoints();
            let net = *wire_nets.get(&start).or_else(|| wire_nets.get(&end))?;
            let from = connected(&neighbours, start, wire.ordinal());
            let cycle = from.contains(&end);
            let to = if cycle { BTreeSet::new() } else { connected(&neighbours, end, wire.ordinal()) };
            let local_terminals: BTreeSet<_> = from.iter().chain(&to).copied().filter_map(terminal).collect();
            let whole_net = netlist.nets[net].terminals.iter().all(|terminal| local_terminals.contains(terminal));
            let current_weights = if !whole_net {
                // A net can span wire islands. Apply Kirchhoff's current law on the
                // side of a cut with no connection to another island.
                let (outlets, tapped_wires) = contacts.get_or_insert_with(|| wire_outlets(project));
                if cycle || tapped_wires.contains(&wire.ordinal()) {
                    None
                } else {
                    let isolated = match (from.is_disjoint(outlets), to.is_disjoint(outlets)) {
                        (true, false) => Some((from, 1.0)),
                        (false, true) => Some((to, -1.0)),
                        _ => None,
                    };
                    isolated.and_then(|(side, direction)| {
                        let weights: CurrentWeights =
                            side.into_iter().filter_map(modeled_terminal).map(|(pin, polarity)| (pin, direction * polarity)).collect();
                        (!weights.is_empty()).then_some(weights)
                    })
                }
            } else if cycle {
                if approximated.insert(net)
                    && let Some(values) = estimate_loop(project, &from, modeled_terminal, &mut loop_budget)
                {
                    estimates.extend(values);
                }
                estimates.remove(&wire.ordinal())
            } else {
                Some(from.into_iter().filter_map(modeled_terminal).collect())
            };
            let estimated = cycle && current_weights.is_some();
            Some((wire.id(), WireResult { net, current_weights, estimated }))
        })
        .collect();
    let sweep_current = sources.iter().any(|source| Some(source.id.as_str()) == sweep_source && source.kind == SourceKind::Current);
    Ok(Run { data, log_frequency, first_fall, sweep_current, wires, components, net_names, terminals })
}

/// Identify the places a drawn wire island can carry current to another island.
/// A marker inside a wire can inject current along its length, so there is no
/// single current for that wire. Treat both ends as potential outlets for other cuts.
fn wire_outlets(project: &Project) -> (BTreeSet<WireEndpoint>, BTreeSet<u64>) {
    let mut outlets: BTreeSet<_> = project.hierarchy_endpoints().map(|(end, _)| end).collect();
    let mut points: Vec<_> = project.net_labels().iter().filter(|label| label.style.contact()).map(|label| label.at).collect();
    for (end, _, point) in project.power_terminals() {
        outlets.insert(end);
        points.push(point);
    }
    // These pin contacts can also join islands without a drawn wire. Treat
    // shared appearances conservatively when calculating an exact cut current.
    for symbol in project.symbols() {
        let mut pins = BTreeMap::new();
        for (pin, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
            let end = WireEndpoint::Terminal(pin);
            if symbol.definition.units().len() > 1 {
                outlets.insert(end);
            }
            if let Some(previous) = pins.insert((at.x_nm, at.y_nm), end) {
                outlets.extend([previous, end]);
            }
        }
    }
    let mut tapped = BTreeSet::new();
    if !points.is_empty() {
        for wire in project.wires() {
            let path = project.wire_path(wire);
            let [from, to] = wire.endpoints();
            for &point in &points {
                if path.first() == Some(&point) {
                    outlets.insert(from);
                }
                if path.last() == Some(&point) {
                    outlets.insert(to);
                }
                if path.first() != Some(&point) && path.last() != Some(&point) && path_contains_point(&path, point) {
                    outlets.extend([from, to]);
                    tapped.insert(wire.ordinal());
                }
            }
        }
    }
    (outlets, tapped)
}

/// Approximate loop currents from terminal injections and the drawn lengths.
/// Each weight multiplies a solved SPICE terminal current, independently of sample or analysis.
fn estimate_loop(
    project: &Project,
    endpoints: &BTreeSet<WireEndpoint>,
    terminal: impl Fn(WireEndpoint) -> Option<(Arc<TerminalRef>, f64)>,
    budget: &mut usize,
) -> Option<BTreeMap<u64, CurrentWeights>> {
    let nodes: BTreeMap<_, _> = endpoints.iter().copied().enumerate().map(|(index, endpoint)| (endpoint, index)).collect();
    let inputs: Vec<_> = nodes.iter().filter_map(|(&endpoint, &node)| Some((node, terminal(endpoint)?))).collect();
    let (ordinals, edges): (Vec<_>, Vec<_>) = project
        .wires()
        .iter()
        .filter_map(|wire| {
            let [start, end] = wire.endpoints();
            let edge = wire_flow::Edge { start: *nodes.get(&start)?, end: *nodes.get(&end)?, length: wire_length(project, wire) };
            Some((wire.ordinal(), edge))
        })
        .unzip();
    let weights = edges.len().checked_mul(inputs.len())?;
    if inputs.is_empty() || weights > *budget {
        return None;
    }
    let coefficients = wire_flow::coefficients(nodes.len(), &edges, inputs.iter().map(|(node, _)| *node))?;
    *budget -= weights;
    Some(
        ordinals
            .into_iter()
            .enumerate()
            .map(|(edge, ordinal)| {
                let weights = inputs.iter().zip(&coefficients).map(|((_, (id, sign)), values)| (id.clone(), sign * values[edge])).collect();
                (ordinal, weights)
            })
            .collect(),
    )
}

/// Use a small positive length for a coincident pin or junction connection.
fn wire_length(project: &Project, wire: &Wire) -> f64 {
    project
        .wire_path(wire)
        .windows(2)
        .map(|points| (points[1].x_nm as f64 - points[0].x_nm as f64).hypot(points[1].y_nm as f64 - points[0].y_nm as f64))
        .sum::<f64>()
        .max(1_000.0)
}

/// Find endpoints reachable with one wire removed, to test whether the cut separates the net.
fn connected(neighbours: &BTreeMap<WireEndpoint, Vec<(WireEndpoint, u64)>>, start: WireEndpoint, skip: u64) -> BTreeSet<WireEndpoint> {
    let mut found = BTreeSet::from([start]);
    let mut pending = vec![start];
    while let Some(endpoint) = pending.pop() {
        for &(next, wire) in neighbours.get(&endpoint).into_iter().flatten() {
            if wire != skip && found.insert(next) {
                pending.push(next);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::circuit_flow::{Mode, VoltageSource, Wave};
    use pcbcraft_engine::{
        CONNECT_PINS, PLACE_SYMBOL, Session,
        library::{SWAP_GROUP_FORMAT, SYMBOL_FORMAT_V11, sources::symbol_digest},
    };
    use serde_json::json;

    /// Ambiguous expressions must not borrow one claimant's samples or suppress ID-based probes.
    #[test]
    fn duplicate_references_leave_expression_targets_unresolved() {
        let parts = [("R1", "a"), ("r1", "b"), ("R1", "c"), ("R2", "d"), ("R2.1", "e"), ("r2.1", "f")];
        let pin = |id: &str| TerminalRef { part: id.into(), terminal: "1".into() };
        let value = Complex64::new(0.005, 0.0);
        let run = Run {
            data: Samples {
                axis: vec![0.0],
                net_volts: vec![],
                bare_pin_volts: parts.map(|(_, id)| (pin(id), vec![value])).into(),
                component_amps: parts.map(|(_, id)| (id.to_owned(), vec![value])).into(),
                terminal_amps: parts.map(|(_, id)| (pin(id), vec![value])).into(),
            },
            log_frequency: false,
            first_fall: None,
            sweep_current: false,
            wires: BTreeMap::new(),
            components: component_references(parts),
            net_names: BTreeMap::new(),
            terminals: BTreeMap::new(),
        };
        let evaluate = |text| pcbcraft_simulation::expression::evaluate(text, |signal, name| run.lookup(signal, name, 0));
        for text in ["I(R1)", "I(r1,1)", "I(R1.1)", "V(r1.1)", "I(R2.1)"] {
            assert!(evaluate(text).is_err(), "{text} must not resolve");
        }
        for text in ["I(r2)", "I(R2,1)", "V(R2.1)"] {
            assert_eq!(evaluate(text), Ok(value), "{text}");
        }
        for (_, id) in parts {
            assert_eq!(run.component_current(id, 0), Some(value));
            assert_eq!(run.pin_voltage(&pin(id), 0), Some(value));
        }
    }

    /// Build a 5 V voltage source feeding a 1 kΩ resistor through the global `SUPPLY` net, with
    /// both tied to `GND`. Returns the session and the placed symbol IDs in order:
    /// `[voltage_source, resistor, source_gnd, resistor_gnd]`.
    fn grounded_resistor() -> (Session, Vec<String>) {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let mut symbols = Vec::new();
        for (library, definition, x, y, value) in [
            ("simulation", "voltage-source", 0, 0, "Voltage source"),
            ("basic-components", "resistor", 50_800_000, 0, "1k"),
            ("power", "gnd", 0, 25_400_000, "GND"),
            ("power", "gnd", 50_800_000, 25_400_000, "GND"),
        ] {
            let symbol = session.libraries().latest_symbol(library, definition).unwrap();
            session
                .apply(
                    PLACE_SYMBOL,
                    &json!({
                        "library":library,"definition":definition,"definition_revision":symbol.revision(),
                        "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":x,"y_nm":y,"value":value,
                        "expected_revision":session.revision()
                    }),
                )
                .unwrap();
            symbols.push(session.project().unwrap().symbols().last().unwrap().id());
        }
        let mut labels = Vec::new();
        for x in [0, 50_800_000] {
            session
                .apply(
                    pcbcraft_engine::net_labels::ADD,
                    &json!({"name":"SUPPLY","style":"global","x_nm":x,"y_nm":-25_400_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            labels.push(session.project().unwrap().net_labels().last().unwrap().object_id());
        }
        let pin = |index: usize, terminal: &str| json!({"symbol":symbols[index],"terminal":terminal});
        let label = |index: usize| json!({"net_label":labels[index]});
        for (from, to) in [(pin(0, "1"), label(0)), (label(1), pin(1, "1")), (pin(1, "2"), pin(3, "1")), (pin(2, "1"), pin(0, "2"))] {
            let project = session.project().unwrap();
            let ends = [&from, &to].map(|end| project.endpoint_position(WireEndpoint::parse(end).unwrap()).unwrap());
            let path = pcbcraft_engine::schematic::orthogonal_path(ends, true);
            session
                .apply(
                    pcbcraft_engine::DRAW_WIRE,
                    &json!({"from":from,"to":to,"bends":path[1..path.len()-1],"auto_heal":false,"expected_revision":session.revision()}),
                )
                .unwrap();
        }

        (session, symbols)
    }

    /// Two sequential Project-only symbol edits on a legacy resistor without an explicit
    /// simulation binding preserve the inferred resistor model after stripping ancestor library
    /// documents and reopening offline.
    #[test]
    fn local_symbol_keeps_legacy_resistor_model_after_two_edits_and_offline_reopen() {
        use pcbcraft_engine::{
            authoring::Item,
            library::sources::APPLY_LOCAL_SYMBOL,
            persistence::{decode_documents, encode_documents},
        };

        let (mut session, _) = grounded_resistor();
        let mut ancestors = Vec::new();
        for name in ["First drawing", "Second drawing"] {
            let part = session.project().unwrap().components().find(|part| part.reference() == "R1").unwrap();
            if ancestors.is_empty() {
                assert!(part.definition.simulation.is_none());
            }
            ancestors.push(format!("library/symbols/{}/{}.r{}.json", part.definition.library, part.definition.id, part.definition.revision()));
            let mut item = Item::from_symbol(&part.definition).unwrap();
            item.name = name.into();
            let params = json!({"instances":[part.id()],"item":item,"expected_revision":session.revision()});
            session.execute(APPLY_LOCAL_SYMBOL, &params).unwrap();
        }
        let documents = encode_documents(session.snapshot().unwrap()).unwrap();
        assert!(ancestors.iter().all(|path| !documents.contains_key(path)));
        let reopened = decode_documents(&documents).unwrap();
        let run = solve(&reopened, &Setup { mode: Mode::Dc, ..Setup::default() }).unwrap();
        assert!((run.lookup(Signal::Current, "R1", 0).unwrap().re.abs() - 0.005).abs() < 1e-9);
    }

    /// Power symbols and named wires carry DC through separate drawn islands in either direction.
    #[test]
    fn wire_current_follows_ground_symbols_and_named_supply() {
        let (mut session, symbols) = grounded_resistor();
        let pin = |index: usize, terminal: &str| json!({"symbol":symbols[index],"terminal":terminal});
        let project = session.project().unwrap();
        let run = solve(project, &Setup { mode: Mode::Dc, ..Setup::default() }).unwrap();
        assert_eq!(run.lookup(Signal::Voltage, "GND", 0), Some(Complex64::ZERO));
        assert_eq!(project.wires().len(), 4);
        for wire in project.wires() {
            let reading = &run.wires[&wire.id()];
            let current = run.probe_wire_current(reading, 0).unwrap();
            assert!((current.re - 0.005).abs() < 1e-9, "{}: {current}", wire.id());
            assert!(!reading.is_estimated());
        }

        let source_pin = WireEndpoint::parse(&pin(0, "1")).unwrap();
        let at = project.endpoint_position(source_pin).unwrap();
        let supply_wire = project.wires().iter().find(|wire| wire.endpoints().contains(&source_pin)).unwrap().id();
        session
            .apply(
                pcbcraft_engine::net_labels::ADD,
                &json!({"name":"SUPPLY","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}),
            )
            .unwrap();
        // This second attachment bypasses the source's drawn supply wire.
        let run = solve(session.project().unwrap(), &Setup { mode: Mode::Dc, ..Setup::default() }).unwrap();
        assert_eq!(run.probe_wire_current(&run.wires[&supply_wire], 0), None);
    }

    #[test]
    fn independent_sources_support_ground_dc_sweeps_and_ac() {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let mut custom: serde_json::Value =
            serde_json::from_str(include_str!("../../../../libraries/simulation/symbols/voltage-source.json")).unwrap();
        custom["id"] = json!("lab-drive");
        custom["revision"] = json!(1);
        for (index, id) in ["HI", "LO"].into_iter().enumerate() {
            custom["terminals"][index]["id"] = json!(id);
            custom["units"][0]["pins"][index]["terminal"] = json!(id);
        }
        custom["simulation"]["terminals"] = json!(["HI", "LO"]);
        let mut invalid = custom.clone();
        invalid["simulation"]["terminals"] = json!(["HI", "missing"]);
        assert!(pcbcraft_engine::library::parse_symbol(&invalid.to_string()).is_err());
        session
            .execute(
                pcbcraft_engine::library::sources::LOAD,
                &json!({
                    "source":"lab",
                    "documents":{
                        "library.json":json!({"format":"pcbcraft-library/1","id":"lab","name":"Lab","license":"MIT OR Apache-2.0"}).to_string(),
                        "symbols/lab-drive.json":custom.to_string()
                    }
                }),
            )
            .unwrap();
        let pinned = session.libraries().latest_symbol("lab", "lab-drive").unwrap();
        let draft = pcbcraft_engine::authoring::Item::from_symbol(&pinned).unwrap();
        assert_eq!(draft.native().unwrap()["simulation"], custom["simulation"]);

        let mut symbols = Vec::new();
        for (library, definition, x, y, value) in [
            ("lab", "lab-drive", 0, -10_160_000, "Voltage source"),
            ("simulation", "voltage-source", 0, 10_160_000, "Voltage source"),
            ("basic-components", "resistor", 20_320_000, -10_160_000, "1k"),
            ("basic-components", "resistor", 20_320_000, 10_160_000, "1k"),
            ("power", "gnd", 0, 25_400_000, "GND"),
        ] {
            let symbol = session.libraries().latest_symbol(library, definition).unwrap();
            session
                .apply(
                    PLACE_SYMBOL,
                    &json!({
                        "library":library, "definition":definition, "definition_revision":symbol.revision(),
                        "definition_digest":symbol_digest(&symbol).unwrap(), "value":value, "x_nm":x, "y_nm":y,
                        "expected_revision":session.revision()
                    }),
                )
                .unwrap();
            symbols.push(session.project().unwrap().symbols().last().unwrap().id());
        }
        let connect = |session: &mut Session, a: usize, from: &str, b: usize, to: &str| {
            session
                .apply(
                    CONNECT_PINS,
                    &json!({
                        "from":{"symbol":symbols[a],"terminal":from},
                        "to":{"symbol":symbols[b],"terminal":to},
                        "expected_revision":session.revision()
                    }),
                )
                .unwrap();
        };
        for (a, from, b, to) in [(0, "HI", 2, "1"), (0, "LO", 1, "1"), (1, "1", 2, "2"), (1, "1", 3, "1"), (1, "2", 3, "2")] {
            connect(&mut session, a, from, b, to);
        }
        let netlist = simulation_netlist(session.project().unwrap(), &BTreeSet::new()).unwrap();
        let single_drive = Drive {
            kind: SourceKind::Voltage,
            positive: TerminalRef { part: "source".into(), terminal: "1".into() },
            negative: TerminalRef { part: "source".into(), terminal: "2".into() },
            settings: VoltageSource::default(),
        };
        assert_eq!(reference_terminal(&netlist, std::slice::from_ref(&single_drive)), Ok(single_drive.negative.clone()));
        let sources = named_sources(session.project().unwrap());
        let drive = |dc, ac, phase_deg| VoltageSource { dc, ac, phase_deg, wave: Wave::Constant };
        let mut setup = Setup {
            mode: Mode::Dc,
            sources: BTreeMap::from([(sources[0].id.clone(), drive(5.0, 1.0, 0.0)), (sources[1].id.clone(), drive(3.0, 2.0, 90.0))]),
            ..Setup::default()
        };
        assert!(solve(session.project().unwrap(), &setup).unwrap_err().contains("reference"));
        connect(&mut session, 1, "2", 4, "1");
        let project = session.project().unwrap();
        let dc = solve(project, &setup).unwrap();
        let voltage = |run: &Run, terminal, sample| run.lookup(Signal::Voltage, terminal, sample).unwrap();
        let near = |actual: Complex64, expected: Complex64| assert!((actual - expected).norm() < 1e-8, "{actual} != {expected}");
        near(voltage(&dc, "V1.HI", 0), Complex64::new(8.0, 0.0));
        near(voltage(&dc, "V2.1", 0), Complex64::new(3.0, 0.0));
        near(voltage(&dc, "V2.2", 0), Complex64::ZERO);
        near(dc.lookup(Signal::Current, "V1", 0).unwrap(), Complex64::new(-0.005, 0.0));
        near(dc.lookup(Signal::Current, "V2", 0).unwrap(), Complex64::new(-0.003, 0.0));

        setup.mode = Mode::DcSweep;
        setup.dc_start = 1.0;
        setup.dc_stop = 3.0;
        setup.dc_step = 1.0;
        setup.sweep_source = Some(sources[1].id.clone());
        let sweep = solve(project, &setup).unwrap();
        assert_eq!(sweep.data.axis, [1.0, 2.0, 3.0]);
        near(voltage(&sweep, "V1.HI", 1), Complex64::new(7.0, 0.0));

        setup.mode = Mode::Ac;
        let ac = solve(project, &setup).unwrap();
        near(voltage(&ac, "V1.HI", 0), Complex64::new(1.0, 2.0));
        near(voltage(&ac, "V2.1", 0), Complex64::new(0.0, 2.0));

        let definition = session.libraries().latest_symbol("simulation", "current-source").unwrap();
        session
            .apply(
                PLACE_SYMBOL,
                &json!({
                    "library":"simulation", "definition":"current-source", "definition_revision":definition.revision(),
                    "definition_digest":symbol_digest(&definition).unwrap(), "x_nm":40_640_000, "y_nm":10_160_000,
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
        let current = session.project().unwrap().symbols().last().unwrap();
        let current_id = current.component_id();
        let symbol_id = current.id();
        for terminal in ["1", "2"] {
            session
                .apply(
                    CONNECT_PINS,
                    &json!({
                        "from":{"symbol":symbol_id,"terminal":terminal},
                        "to":{"symbol":symbols[1],"terminal":terminal},
                        "expected_revision":session.revision()
                    }),
                )
                .unwrap();
        }
        let project = session.project().unwrap();
        setup.sources.insert(current_id.clone(), drive(0.0015, 0.0, 0.0));
        setup.mode = Mode::Dc;
        let dc = solve(project, &setup).unwrap();
        near(dc.lookup(Signal::Current, "I1", 0).unwrap(), Complex64::new(0.0015, 0.0));
        near(dc.lookup(Signal::Current, "V2", 0).unwrap(), Complex64::new(-0.0045, 0.0));

        setup.mode = Mode::DcSweep;
        setup.sweep_source = Some(current_id);
        let sweep = solve(project, &setup).unwrap();
        assert!(sweep.sweep_current);
        assert_eq!(sweep.data.axis.len(), 3);
        near(sweep.lookup(Signal::Current, "I1", 1).unwrap(), Complex64::new(0.002, 0.0));
        near(sweep.lookup(Signal::Current, "V2", 1).unwrap(), Complex64::new(-0.005, 0.0));
        let symbol = project.symbol(&symbols[0]).unwrap();
        let contact = symbol.terminals().into_iter().find(|pin| pin.number() == "HI").unwrap();
        let driven = project.terminal_position(contact).unwrap();
        let island = pcbcraft_engine::schematic::Point { x_nm: 50_800_000, y_nm: -50_800_000 };
        for at in [driven, island] {
            session
                .apply(
                    pcbcraft_engine::net_labels::ADD,
                    &json!({
                        "name":"OUT","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()
                    }),
                )
                .unwrap();
        }
        session
            .apply(
                pcbcraft_engine::DRAW_WIRE,
                &json!({
                    "from":island,"to":{"x_nm":island.x_nm + 5_080_000,"y_nm":island.y_nm},
                    "bends":[],"expected_revision":session.revision()
                }),
            )
            .unwrap();
        let project = session.project().unwrap();
        let id = project.wires().last().unwrap().id();
        setup.mode = Mode::Dc;
        let mut result = solve(project, &setup).unwrap();
        let island_wire = &result.wires[&id];
        near(result.net_voltage(island_wire.net, 0).unwrap(), Complex64::new(8.0, 0.0));
        assert_eq!(result.probe_wire_current(island_wire, 0), None);

        let branch = result.lookup(Signal::Current, "R2", 0).unwrap();
        let pin_current = result.lookup(Signal::Current, "R1.2", 0).unwrap();
        result.components.insert("R1.2".into(), result.components["R2"].clone());
        assert_eq!(result.lookup(Signal::Current, "R1.2", 0), Some(branch));
        assert_eq!(result.lookup(Signal::PinCurrent("2"), "R1", 0), Some(pin_current));

        let mut sources = named_sources(project);
        assert_eq!(Setup::parse_directive(".dc v1 0 1 1", &sources).unwrap().1.unwrap().id, sources[0].id);
        sources[1].reference = "v1".into();
        assert!(matches!(Setup::parse_directive(".dc V1 0 1 1", &sources), Err(message) if message.contains("ambiguous")));
    }

    #[test]
    fn source_properties_override_setup_and_survive_undo_and_save() {
        use pcbcraft_engine::persistence::{ENTRY_POINT, SIMULATION_PROJECT_FORMAT, decode_documents, encode_documents};

        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let source = session.libraries().latest_symbol("simulation", "voltage-source").unwrap();
        session
            .apply(
                PLACE_SYMBOL,
                &json!({
                    "library":"simulation", "definition":"voltage-source", "definition_revision":source.revision(),
                    "definition_digest":symbol_digest(&source).unwrap(), "x_nm":0,"y_nm":0,"expected_revision":session.revision()
                }),
            )
            .unwrap();
        let symbol = &session.project().unwrap().symbols()[0];
        let id = symbol.id();
        let part = symbol.component_id();
        let setup_source = VoltageSource { dc: 4.0, wave: Wave::Constant, ..VoltageSource::default() };
        let setup = Setup { mode: Mode::Dc, sources: BTreeMap::from([(part.clone(), setup_source)]), ..Default::default() };
        let flow = super::super::Flow { setup: setup.clone(), ..Default::default() };
        let label = |project: &Project| super::super::source_labels(project, Some(&flow))[&part].clone();
        let supply = |project: &Project| solve(project, &setup).unwrap().lookup(Signal::Voltage, "V1.1", 0).unwrap().re;
        assert!((supply(session.project().unwrap()) - 4.0).abs() < 1e-9);
        let before = session.snapshot().unwrap();
        assert_eq!(super::super::source_labels(&before, None)[&part], "Pulse 0–5 V");
        assert_eq!(label(&before), "DC 4 V");
        let current = VoltageSource { dc: 0.002, ..setup_source };
        assert_eq!(super::super::source_label(SourceKind::Current, current), "DC 2 mA");
        let settings = VoltageSource { dc: 7.0, ac: 2.0, phase_deg: 30.0, wave: Wave::sine() };
        session
            .apply(
                pcbcraft_engine::SET_SYMBOL_FIELDS,
                &json!({
                    "symbol":id,"simulation_source":settings,"expected_revision":session.revision()
                }),
            )
            .unwrap();
        let updated = session.snapshot().unwrap();
        assert!((supply(&updated) - 7.0).abs() < 1e-9);
        assert_eq!(label(&updated), "Sine 1 V @ 1 kHz");

        let documents = encode_documents(updated.clone()).unwrap();
        let header: serde_json::Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
        assert_eq!(header["format"], SIMULATION_PROJECT_FORMAT);
        let reopened = decode_documents(&documents).unwrap();
        assert!((supply(&reopened) - 7.0).abs() < 1e-9);
        assert_eq!(label(&reopened), label(&updated));
        assert_eq!(reopened.components().next().unwrap().simulation_source.map(VoltageSource::from), Some(settings));
        assert_eq!(documents, encode_documents(reopened).unwrap());

        session.apply("edit.undo", &serde_json::Value::Null).unwrap();
        assert!(std::sync::Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert!((supply(session.project().unwrap()) - 4.0).abs() < 1e-9);
        assert_eq!(label(session.project().unwrap()), "DC 4 V");
        session.apply("edit.redo", &serde_json::Value::Null).unwrap();
        assert!(std::sync::Arc::ptr_eq(&updated, &session.snapshot().unwrap()));
        session
            .apply(
                pcbcraft_engine::SET_SYMBOL_FIELDS,
                &json!({
                    "symbol":id,"simulation_source":null,"expected_revision":session.revision()
                }),
            )
            .unwrap();
        assert!((supply(session.project().unwrap()) - 4.0).abs() < 1e-9);
    }

    /// Build a grounded circuit with independently identifiable 5 V supply and 1 V bias sources.
    fn semiconductor_circuit() -> (Session, Vec<String>) {
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let mut symbols = Vec::new();
        for (library, definition, x, y, value) in [
            ("simulation", "voltage-source", 0, 0, "Supply"),
            ("simulation", "voltage-source", 0, 25_400_000, "Bias"),
            ("basic-components", "resistor", 25_400_000, -12_700_000, "1k"),
            ("basic-components", "resistor", 25_400_000, 25_400_000, "10k"),
            ("simulation", "npn", 50_800_000, 0, "NPN"),
            ("power", "gnd", 50_800_000, 25_400_000, "GND"),
            ("basic-components", "resistor", 76_200_000, -12_700_000, "1k"),
            ("simulation", "diode", 76_200_000, 0, "D"),
        ] {
            let symbol = session.libraries().latest_symbol(library, definition).unwrap();
            session
                .apply(
                    PLACE_SYMBOL,
                    &json!({
                        "library":library,"definition":definition,"definition_revision":symbol.revision(),
                        "definition_digest":symbol_digest(&symbol).unwrap(),"x_nm":x,"y_nm":y,"value":value,
                        "expected_revision":session.revision()
                    }),
                )
                .unwrap();
            symbols.push(session.project().unwrap().symbols().last().unwrap().id());
        }
        for (source, volts) in [(0, 5.0), (1, 1.0)] {
            session
                .apply(
                    pcbcraft_engine::SET_SYMBOL_FIELDS,
                    &json!({"symbol":symbols[source],"simulation_source":VoltageSource{dc:volts,ac:1.0,phase_deg:0.0,wave:Wave::Constant},
                        "expected_revision":session.revision()}),
                )
                .unwrap();
        }
        for (from, a, to, b) in [
            (0, "1", 2, "1"),
            (2, "2", 4, "C"),
            (1, "1", 3, "1"),
            (3, "2", 4, "B"),
            (4, "E", 5, "1"),
            (0, "2", 5, "1"),
            (1, "2", 5, "1"),
            (0, "1", 6, "1"),
            (6, "2", 7, "A"),
            (7, "K", 5, "1"),
        ] {
            session
                .apply(
                    CONNECT_PINS,
                    &json!({"from":{"symbol":symbols[from],"terminal":a},"to":{"symbol":symbols[to],"terminal":b},"expected_revision":session.revision()}),
                )
                .unwrap();
        }

        (session, symbols)
    }

    /// Re-solving after duplicate-only annotation must bind each name to the original source's samples.
    #[test]
    fn duplicate_annotation_repair_restores_simulation_expressions_and_sweeps() {
        use pcbcraft_engine::{
            annotation::{APPLY, PREVIEW},
            persistence::{ENTRY_POINT, decode_documents, encode_documents},
        };

        let (mut session, symbols) = semiconductor_circuit();
        let ids = [0, 1].map(|index| session.project().unwrap().symbol(&symbols[index]).unwrap().component_id());
        // Model a merge that renamed only the displayed bias reference, not either source ID.
        let mut documents = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut entry: serde_json::Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
        let bias = entry["components"].as_array_mut().unwrap().iter_mut().find(|part| part["reference"] == "V2").unwrap();
        bias["reference"] = json!("V1");
        documents.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        session.open_snapshot(decode_documents(&documents).unwrap());

        let setup = Setup { mode: Mode::Dc, ..Default::default() };
        let evaluate = |run: &Run, text: &str| pcbcraft_simulation::expression::evaluate(text, |signal, name| run.lookup(signal, name, 0));
        let project = session.project().unwrap();
        let before = solve(project, &setup).unwrap();
        assert!(evaluate(&before, "I(V1)").is_err());
        assert!(evaluate(&before, "V(V1.1)").is_err());
        assert!(matches!(Setup::parse_directive(".dc V1 0 1 1", &named_sources(project)), Err(message) if message.contains("ambiguous")));

        let preview = session.execute(PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
        assert_eq!(preview["annotation_preview"]["errors"], json!([]));
        session.apply(APPLY, &json!({"token":preview["token"]})).unwrap();
        let repaired = session.project().unwrap();
        assert!(repaired.duplicate_references().is_empty());
        let after = solve(repaired, &setup).unwrap();
        let sources = named_sources(repaired);
        for (id, reference, volts) in [(&ids[0], "V1", 5.0), (&ids[1], "V2", 1.0)] {
            let pin = TerminalRef { part: id.clone(), terminal: "1".into() };
            let voltage = before.pin_voltage(&pin, 0).unwrap();
            let current = before.component_current(id, 0).unwrap();
            assert!((voltage.re - volts).abs() < 1e-8);
            assert!((after.pin_voltage(&pin, 0).unwrap() - voltage).norm() < 1e-8);
            assert!((after.component_current(id, 0).unwrap() - current).norm() < 1e-8);
            assert!((evaluate(&after, &format!("V({reference}.1)")).unwrap() - voltage).norm() < 1e-8);
            assert!((evaluate(&after, &format!("I({reference})")).unwrap() - current).norm() < 1e-8);
            let (_, source) = Setup::parse_directive(&format!(".dc {reference} 0 1 1"), &sources).unwrap();
            assert_eq!(source.unwrap().id, *id);
        }
    }

    #[test]
    fn swap_groups_preserve_authored_simulation_bindings() {
        let mut custom: serde_json::Value = serde_json::from_str(include_str!("../../../../libraries/simulation/symbols/npn.json")).unwrap();
        custom["format"] = json!(SWAP_GROUP_FORMAT);
        custom["swap_groups"] = json!({"pins":[["C","E"]]});
        custom["simulation"]["parameters"]["BF"] = json!("125");
        let definition = pcbcraft_engine::library::parse_symbol(&custom.to_string()).unwrap();
        let authored = simulation_binding(&definition).unwrap();
        assert_eq!(authored.terminals, ["C", "B", "E"]);
        assert_eq!(authored.parameters["BF"], "125");
    }

    #[test]
    fn semiconductor_models_solve_and_report_each_terminal_current() {
        use pcbcraft_engine::persistence::{decode_documents, encode_documents};

        let (mut session, symbols) = semiconductor_circuit();
        let draft = pcbcraft_engine::authoring::Item::from_symbol(&session.libraries().latest_symbol("simulation", "npn").unwrap()).unwrap();
        let native = draft.native().unwrap();
        assert_eq!(native["format"], SYMBOL_FORMAT_V11);
        assert_eq!(native["simulation"]["terminals"], json!(["C", "B", "E"]));
        assert_eq!(native["simulation"]["parameters"]["BF"], "100");
        let documents = encode_documents(session.snapshot().unwrap()).unwrap();
        let reopened = decode_documents(&documents).unwrap();

        let setup = Setup { mode: Mode::Dc, ..Default::default() };
        let dc = solve(&reopened, &setup).unwrap();
        let current = |pin| dc.lookup(Signal::Current, pin, 0).unwrap().re;
        let (collector, base, emitter) = (current("Q1.C"), current("Q1.B"), current("Q1.E"));
        assert!(collector > 1e-3 && base > 1e-6 && emitter < 0.0, "{collector} {base} {emitter}");
        assert!((collector + base + emitter).abs() < 1e-10);
        assert_eq!(current("Q1"), collector);
        assert!(current("D1.A") > 4e-3);
        assert!((current("D1.A") + current("D1.K")).abs() < 1e-10);
        assert!(dc.wires.values().any(|wire| dc.probe_wire_current(wire, 0).is_some_and(|amps| (amps.re.abs() - base).abs() < 1e-10)));

        let ac = solve(&reopened, &Setup { mode: Mode::Ac, ..setup.clone() }).unwrap();
        assert!(ac.lookup(Signal::Current, "Q1.B", 0).unwrap().norm() > 0.0);

        // The skipped diode is an open circuit, and the enabled transistor keeps its bias.
        let exclude = |session: &mut Session, slot: usize| {
            let project = session.project().unwrap();
            let mut metadata = project.component(project.symbol(&symbols[slot]).unwrap()).unwrap().metadata.clone();
            metadata.attributes.exclude_from_simulation = true;
            session
                .apply(
                    pcbcraft_engine::SET_SYMBOL_FIELDS,
                    &json!({"symbol":symbols[slot],"metadata":metadata,"expected_revision":session.revision()}),
                )
                .unwrap();
        };
        exclude(&mut session, 7);
        let without_diode = solve(session.project().unwrap(), &setup).unwrap();
        assert!(without_diode.lookup(Signal::Current, "D1.A", 0).is_none());
        assert!((without_diode.lookup(Signal::Current, "Q1.B", 0).unwrap().re - base).abs() < 1e-10);

        exclude(&mut session, 1);
        let without_bias = solve(session.project().unwrap(), &setup).unwrap();
        assert!(without_bias.lookup(Signal::Current, "V2", 0).is_none());
        assert!(without_bias.lookup(Signal::Current, "Q1.B", 0).unwrap().norm() < 1e-8);
        exclude(&mut session, 0);
        assert!(solve(session.project().unwrap(), &setup).unwrap_err().contains("include an existing source"));
    }
}
