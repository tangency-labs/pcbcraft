//! Authored intent belongs to logical part terminals or wire ends; visible marks follow their owners.

use crate::{
    CommandError, Project, Session, SheetTarget,
    erc::waivers::{self, Screen},
    library::MAX_TERMINALS,
    schematic::{ElectricalType, Point, Terminal, wiring::PinNumber},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Set or remove intentional no-connect state on one or many logical terminals or wire ends.
pub const SET: &str = "schematic.set_no_connect";
/// Inspect no-connect intent and its focused unconnected-pin, dangling-end and conflict diagnostics.
pub const CHECK: &str = "schematic.check_no_connects";
/// New wires and attachment edits require explicit removal of authored termination intent.
pub const WIRE_BLOCKED: &str = "Remove the no-connect marker before connecting a wire.";
/// Bound persisted intent and detailed query allocation independently of total pin count.
pub const MAX_MARKERS: usize = 4096;
pub(crate) const MAX_FINDINGS: usize = 256;
mod wire_ends;
pub use wire_ends::{Attachment, WireAppearance, WireAttachments, WireFinding, WireMarker, WireTarget};

/// A stable logical terminal address, independent of unit geometry and reference text.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub part: String,
    pub terminal: String,
}

impl Target {
    /// Decode a canonical part identity and exact native terminal token, rejecting extra fields.
    pub fn parse(value: &Value) -> Option<Self> {
        let target: Self = serde_json::from_value(value.clone()).ok()?;
        target.ordinal()?;
        PinNumber::new(&target.terminal)?;
        Some(target)
    }

    /// Resolve the compatibility component ID spelling to its stable numeric identity.
    fn ordinal(&self) -> Option<u64> {
        crate::schematic::wiring::parse_id(&self.part, "component-")
    }
}

/// Saved evidence of the terminal meaning accepted when a marker was authored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intent {
    pub terminal: String,
    pub electrical_type: ElectricalType,
}

/// Validate bounded sparse intent without silently retargeting missing/incompatible terminals.
pub(crate) fn read_intents(records: Vec<Intent>) -> Result<BTreeMap<String, ElectricalType>, String> {
    if records.is_empty() || records.len() > MAX_TERMINALS {
        return Err(format!("No-connect intent must be a nonempty list of at most {MAX_TERMINALS} terminals."));
    }
    let mut intents = BTreeMap::new();
    for record in records {
        if PinNumber::new(&record.terminal).is_none() || intents.insert(record.terminal, record.electrical_type).is_some() {
            return Err("Invalid or duplicate no-connect terminal.".into());
        }
    }
    Ok(intents)
}

/// Encode only authored records, in exact terminal-token order.
pub(crate) fn write_intents(intents: &BTreeMap<String, ElectricalType>) -> Option<Vec<Intent>> {
    (!intents.is_empty()).then(|| intents.iter().map(|(terminal, &electrical_type)| Intent { terminal: terminal.clone(), electrical_type }).collect())
}

/// One current drawing of a logical terminal, suitable for navigation and marker painting.
#[derive(Clone, Debug, Serialize)]
pub struct Appearance {
    pub sheet: SheetTarget,
    pub symbol: String,
    pub at: Point,
}

/// A focused intent finding. Keys use rule and logical identity, never report ordering.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    pub target: Target,
    pub appearances: Vec<Appearance>,
}

/// Authored intent remains visible even when it cannot resolve to a compatible placed terminal.
#[derive(Clone, Debug, Serialize)]
pub struct Marker {
    pub target: Target,
    pub electrical_type: ElectricalType,
    pub appearances: Vec<Appearance>,
    pub issues: Vec<&'static str>,
}

/// Snapshot-qualified results; full type-conflict and power-driver ERC remain separate rules.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub markers: Vec<Marker>,
    pub total_markers: usize,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    /// How many of `total_findings` are errors, counted past the detailed list. Not serialized.
    #[serde(skip)]
    pub total_errors: usize,
    pub truncated: bool,
    pub wire_markers: Vec<WireMarker>,
    pub wire_findings: Vec<WireFinding>,
}

impl Report {
    /// Count every finding while retaining a bounded detailed prefix for UI/MCP consumers.
    fn finding(&mut self, rule: &'static str, target: &Target, appearances: Vec<Appearance>) {
        self.total_findings += 1;
        self.total_errors += usize::from(severity(rule) == "error");
        if self.findings.len() < MAX_FINDINGS {
            self.findings.push(finding(rule, target, appearances));
        }
        self.truncated = self.total_findings > self.findings.len();
    }
}

/// An open pin is a warning; a marker that conflicts with the circuit is an error.
fn severity(rule: &str) -> &'static str {
    if rule == "unconnected_pin" { "warning" } else { "error" }
}

/// The stable key of one rule's finding on one terminal.
fn finding_key(rule: &str, target: &Target) -> String {
    format!("{rule}/{}/{}", target.part, target.terminal)
}

/// Describe one rule's finding on one terminal.
fn finding(rule: &'static str, target: &Target, appearances: Vec<Appearance>) -> Finding {
    Finding { key: finding_key(rule, target), rule, severity: severity(rule), target: target.clone(), appearances }
}

/// The identical terminal-intent rule used by transactions and the folder writer.
pub(crate) fn valid_terminal_markers(part: &crate::schematic::PartInstance) -> bool {
    part.no_connects.len() <= MAX_TERMINALS && part.no_connects.keys().all(|token| PinNumber::new(token).is_some())
}

/// Indexed placed appearances and electrical status for one logical `(component, pin)` terminal.
struct PinEntry {
    /// First placed appearance: `(symbol_ordinal, pin_index_in_unit)`.
    first: (u64, usize),
    /// Additional placed appearances when the same pin appears on multiple units.
    extra: Vec<(u64, usize)>,
    /// Connected to any net (wire, stub, label or direct pin contact).
    connected_any: bool,
    /// Connected to a net carrying at least one wire or non-empty net name.
    connected_wire_or_named: bool,
}

/// Snapshot-wide symbol locations and single-pass pin connectivity shared by ERC rules.
#[derive(Default)]
pub(crate) struct PinConnectivity {
    locations: BTreeMap<u64, (usize, usize)>,
    wired_nets: BTreeSet<usize>,
    pins: BTreeMap<(u64, PinNumber), PinEntry>,
}

impl PinConnectivity {
    /// Prepare sheet/symbol lookup and wired-net membership without indexing unit pins yet.
    pub(crate) fn prepare(project: &Project) -> Self {
        let graph = project.borrowed_electrical_connectivity();
        let wired_nets = project
            .sheets
            .iter()
            .flat_map(|sheet| sheet.wires.iter())
            .flat_map(|wire| wire.terminals())
            .filter_map(|terminal| graph.net_index_for(terminal))
            .collect();
        let mut locations = BTreeMap::new();
        for (sheet_idx, sheet) in project.sheets.iter().enumerate() {
            for (symbol_idx, symbol) in sheet.symbols.iter().enumerate() {
                locations.insert(symbol.ordinal, (sheet_idx, symbol_idx));
            }
        }
        Self { locations, wired_nets, pins: BTreeMap::new() }
    }

    /// Index one placed unit's pins in a single linear pass, returning the pins visited.
    /// Callers enumerate `project.units` in stable `(component, unit_id)` order so multi-unit
    /// appearances stay deterministic without rescanning unit definitions per pin.
    pub(crate) fn index_unit(&mut self, project: &Project, component: u64, unit_id: &str, symbol_ordinal: u64) -> usize {
        let Some(part) = project.components.get(&component) else { return 0 };
        let Some(unit_def) = part.definition.unit(unit_id) else { return 0 };
        let graph = project.borrowed_electrical_connectivity();
        let mut visited = 0;
        for (pin_idx, pin) in unit_def.pins().iter().enumerate() {
            visited += 1;
            let Some(number) = PinNumber::new(&pin.number) else { continue };
            let terminal = Terminal::from_pin_number(symbol_ordinal, number);
            let net = graph.net_index_for(terminal);
            let connected_any = net.is_some();
            let connected_wire_or_named = net.is_some_and(|n| self.wired_nets.contains(&n) || !graph.net_names(n).is_empty());
            self.locate_pin(component, number, symbol_ordinal, pin_idx, connected_any, connected_wire_or_named);
        }
        visited
    }

    pub(crate) fn locate(&mut self, symbol: u64, sheet: usize, index: usize) {
        self.locations.insert(symbol, (sheet, index));
    }

    pub(crate) fn locate_pin(&mut self, component: u64, number: PinNumber, symbol: u64, index: usize, any: bool, wired: bool) {
        match self.pins.entry((component, number)) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(PinEntry { first: (symbol, index), extra: Vec::new(), connected_any: any, connected_wire_or_named: wired });
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                let entry = slot.get_mut();
                if entry.first.0 != symbol && entry.extra.last().is_none_or(|&(s, _)| s != symbol) {
                    entry.extra.push((symbol, index));
                }
                entry.connected_any |= any;
                entry.connected_wire_or_named |= wired;
            }
        }
    }

    /// Collect placed symbol locations and wired groups in a single pass over placed units.
    pub(crate) fn collect(project: &Project) -> Self {
        let mut connectivity = Self::prepare(project);
        for ((component, unit_id), &symbol_ordinal) in project.units.iter() {
            connectivity.index_unit(project, *component, unit_id, symbol_ordinal);
        }
        connectivity
    }

    /// Release one placement or pin entry after the last resumable rule has consumed it.
    pub(crate) fn retire_one(&mut self) -> bool {
        self.pins.pop_first().is_some() || self.locations.pop_first().is_some()
    }

    /// Resolve a placed symbol without searching its sheet.
    pub(crate) fn location(&self, symbol: u64) -> Option<(usize, usize)> {
        self.locations.get(&symbol).copied()
    }

    /// Whether this logical part terminal has at least one placed appearance in the schematic.
    pub(crate) fn placed(&self, component: u64, token: &str) -> bool {
        PinNumber::new(token).is_some_and(|number| self.pins.contains_key(&(component, number)))
    }

    /// Resolve every placed appearance of one logical part terminal in stable unit-ID order.
    pub(crate) fn appearances(&self, project: &Project, component: u64, token: &str) -> Vec<Appearance> {
        let Some(number) = PinNumber::new(token) else { return Vec::new() };
        let Some(entry) = self.pins.get(&(component, number)) else { return Vec::new() };
        std::iter::once(entry.first)
            .chain(entry.extra.iter().copied())
            .filter_map(|(symbol_ordinal, pin_idx)| {
                let &(sheet_idx, symbol_idx) = self.locations.get(&symbol_ordinal)?;
                let sheet = project.sheets.get(sheet_idx)?;
                let symbol = sheet.symbols.get(symbol_idx)?;
                let pin = symbol.unit_definition().pins().get(pin_idx)?;
                let (x, y) = crate::schematic::place(pin.offset.x_nm, pin.offset.y_nm, symbol.turns(), symbol.is_mirrored());
                let at = Point { x_nm: symbol.position.x_nm + x, y_nm: symbol.position.y_nm + y };
                Some(Appearance { sheet: SheetTarget { project: project.id(), sheet: sheet.sheet_id }, symbol: symbol.id(), at })
            })
            .collect()
    }

    /// Keep the focused check's wire-or-named-contact semantics. The connected-pin rule
    /// additionally counts contact with a different logical terminal, not another bare
    /// appearance of this terminal on a different unit.
    pub(crate) fn connected(&self, component: u64, token: &str, include_pin_contact: bool) -> bool {
        PinNumber::new(token)
            .and_then(|number| self.pins.get(&(component, number)))
            .is_some_and(|entry| if include_pin_contact { entry.connected_any } else { entry.connected_wire_or_named })
    }
}

impl Project {
    /// Validate marker ownership and adopt the metadata required to encode authored intent.
    /// Marker-free legacy projects retain their representation. Call this on a disposable
    /// candidate before codec validation or publication; errors leave the source snapshot intact.
    pub(crate) fn prepare_no_connect_metadata(&mut self) -> Result<(), String> {
        self.validate_no_connects()?;
        if self.no_connect_count() == 0 {
            return Ok(());
        }
        if self.layout.is_none() {
            *self = self.with_board_folders(".")?;
        }
        if !self.has_sheet_occurrences() {
            *self = self.with_sheet_occurrences()?;
        }
        self.numeric_id_high_water = Some(self.allocation_high_water());
        Ok(())
    }

    /// Enforce intent budgets at every publication/encoding boundary, including compound pastes.
    pub(crate) fn validate_no_connects(&self) -> Result<(), String> {
        if !self.components.values().all(valid_terminal_markers)
            || self.no_connect_count() > MAX_MARKERS
            || self.sheets.iter().any(|sheet| sheet.no_connect_ends.iter().any(|id| !sheet.junctions.contains_key(id)))
        {
            return Err("No-connect intent exceeds its terminal or project limits.".into());
        }
        Ok(())
    }

    /// Whether this logical terminal carries explicit no-connect intent, regardless of geometry.
    pub fn has_no_connect(&self, terminal: Terminal) -> bool {
        self.terminal_symbol(terminal).and_then(|symbol| self.component(symbol)).is_some_and(|part| part.no_connects.contains_key(terminal.number()))
    }

    /// Convert a picked appearance to the logical address shared by all units of its part.
    pub fn no_connect_target(&self, terminal: Terminal) -> Option<Target> {
        let symbol = self.terminal_symbol(terminal)?;
        self.terminal_position(terminal)?;
        Some(Target { part: symbol.component_id(), terminal: terminal.number().into() })
    }

    /// The nets of `graph`, this project's whole graph, that a wire attaches to on any sheet.
    pub(crate) fn wired_nets(&self, graph: &crate::schematic::Connectivity) -> BTreeSet<usize> {
        let wires = self.sheets.iter().flat_map(|sheet| sheet.wires.iter());
        wires.flat_map(|wire| wire.terminals()).filter_map(|terminal| graph.net_index_for(terminal)).collect()
    }

    /// Create an empty focused report stamped with this project and revision.
    pub(crate) fn empty_no_connect_report(&self, revision: u64) -> Report {
        Report {
            project: self.id(),
            revision,
            markers: Vec::new(),
            total_markers: 0,
            findings: Vec::new(),
            total_findings: 0,
            total_errors: 0,
            truncated: false,
            wire_markers: Vec::new(),
            wire_findings: Vec::new(),
        }
    }

    pub(crate) fn check_marker(
        &self,
        part: &crate::PartInstance,
        connectivity: &PinConnectivity,
        report: &mut Report,
        token: &str,
        expected: ElectricalType,
        pin: Option<&crate::schematic::PinDefinition>,
    ) {
        let target = Target { part: part.id(), terminal: token.to_owned() };
        let positions = connectivity.appearances(self, part.ordinal, token);
        let pin_choices = self.pin_functions.owner(part.ordinal);
        let mut issues = Vec::new();
        if pin.is_none() || positions.is_empty() {
            issues.push("no_connect_missing_target");
        }
        if pin.is_some_and(|pin| crate::pin_functions::effective(pin_choices, pin).1 != expected) {
            issues.push("no_connect_incompatible_terminal");
        }
        if connectivity.connected(part.ordinal, token, false) {
            issues.push("no_connect_connected");
        }
        for &rule in &issues {
            report.finding(rule, &target, positions.clone());
        }
        report.total_markers += 1;
        if report.markers.len() < MAX_FINDINGS {
            report.markers.push(Marker { target, electrical_type: expected, appearances: positions, issues });
        }
    }

    pub(crate) fn check_unmarked_pin(
        &self,
        part: &crate::PartInstance,
        connectivity: &PinConnectivity,
        report: &mut Report,
        pin: &crate::schematic::PinDefinition,
    ) {
        if !part.no_connects.contains_key(&pin.number)
            && self.effective_pin(part, pin).1 != ElectricalType::NoConnect
            && connectivity.placed(part.ordinal, &pin.number)
            && !connectivity.connected(part.ordinal, &pin.number, false)
        {
            if report.findings.len() < MAX_FINDINGS {
                let target = Target { part: part.id(), terminal: pin.number.clone() };
                report.finding("unconnected_pin", &target, connectivity.appearances(self, part.ordinal, &pin.number));
            } else {
                report.total_findings += 1;
            }
        }
    }

    /// Check current connectivity without modifying graph caches' semantic contents or authored
    /// state. A wire stub or named contact counts as a connection; repeated bare appearances
    /// alone do not. Missing/type-changed records produce findings instead of suppressing others.
    pub fn check_no_connects(&self, revision: u64) -> Report {
        self.screen_no_connects(revision, &mut Screen::default())
    }

    /// The same check, leaving out the findings `screen` covers. Marker records keep their issues.
    pub(crate) fn screen_no_connects(&self, revision: u64, screen: &mut Screen) -> Report {
        let mut locations = BTreeMap::new();
        let graph = self.borrowed_electrical_connectivity();
        // A shared symbol contact is a net even when it has no external connection.
        let wired_nets = self.wired_nets(graph);
        for sheet in self.sheets.iter() {
            let target = SheetTarget { project: self.id(), sheet: sheet.sheet_id };
            for symbol in sheet.symbols.iter() {
                locations.insert(symbol.ordinal, (target, symbol));
            }
        }
        let appearances = |component, token: &str| {
            self.component_terminals(component, token)
                .filter_map(|terminal| {
                    let (sheet, symbol) = locations.get(&terminal.symbol)?;
                    let pin = symbol.unit_definition().pin_index(token)?;
                    Some(Appearance { sheet: *sheet, symbol: symbol.id(), at: *symbol.pins().get(pin)? })
                })
                .collect::<Vec<_>>()
        };
        let connected = |component, token: &str| {
            self.component_terminals(component, token)
                .filter_map(|terminal| graph.net_index_for(terminal))
                .any(|net| wired_nets.contains(&net) || !graph.net_names(net).is_empty())
        };
        // Every net a terminal reaches, with its pins.
        let reached = |component, token: &str| {
            let nets: BTreeSet<usize> = self.component_terminals(component, token).filter_map(|terminal| graph.net_index_for(terminal)).collect();
            nets.into_iter().flat_map(|net| waivers::pins_on_net(self, graph, net)).collect::<Vec<_>>()
        };
        let mut report = Report {
            project: self.id(),
            revision,
            markers: Vec::new(),
            total_markers: 0,
            findings: Vec::new(),
            total_findings: 0,
            total_errors: 0,
            truncated: false,
            wire_markers: Vec::new(),
            wire_findings: Vec::new(),
        };
        for part in self.components.values() {
            for (token, &expected) in &part.no_connects {
                let target = Target { part: part.id(), terminal: token.clone() };
                let positions = appearances(part.ordinal, token);
                let pin = part.definition.pins().iter().find(|pin| pin.number == *token);
                let mut issues = Vec::new();
                if pin.is_none() || positions.is_empty() {
                    issues.push("no_connect_missing_target");
                }
                if pin.is_some_and(|pin| self.effective_pin(part, pin).1 != expected) {
                    issues.push("no_connect_incompatible_terminal");
                }
                if connected(part.ordinal, token) {
                    issues.push("no_connect_connected");
                }
                for &rule in &issues {
                    let circuit = || {
                        let mut circuit = vec![json!(expected).to_string()];
                        circuit.extend(pin.map(|pin| json!(self.effective_pin(part, pin)).to_string()));
                        circuit.extend(reached(part.ordinal, token));
                        circuit
                    };
                    if !screen.covers(&finding_key(rule, &target), None, circuit, || waivers::Finding::Pin(finding(rule, &target, positions.clone())))
                    {
                        report.finding(rule, &target, positions.clone());
                    }
                }
                report.total_markers += 1;
                if report.markers.len() < MAX_FINDINGS {
                    report.markers.push(Marker { target, electrical_type: expected, appearances: positions, issues });
                }
            }
            for pin in part.definition.pins() {
                if !part.no_connects.contains_key(&pin.number) && self.effective_pin(part, pin).1 != ElectricalType::NoConnect {
                    let mut placed = false;
                    let mut pin_connected = false;
                    for terminal in self.component_terminals(part.ordinal, &pin.number) {
                        placed = true;
                        if graph.net_index_for(terminal).is_some_and(|net| wired_nets.contains(&net) || !graph.net_names(net).is_empty()) {
                            pin_connected = true;
                            break;
                        }
                    }
                    if !placed || pin_connected {
                        continue;
                    }
                    let listed = report.findings.len() < MAX_FINDINGS;
                    // Past the list and without a waiver to look for, the pin is only counted.
                    if !listed && !screen.watches() {
                        report.total_findings += 1;
                        continue;
                    }
                    let target = Target { part: part.id(), terminal: pin.number.clone() };
                    let rule = "unconnected_pin";
                    let circuit = || vec![json!(self.effective_pin(part, pin)).to_string()];
                    let waived = || waivers::Finding::Pin(finding(rule, &target, appearances(part.ordinal, &pin.number)));
                    if screen.covers(&finding_key(rule, &target), None, circuit, waived) {
                        continue;
                    }
                    report.finding(rule, &target, if listed { appearances(part.ordinal, &pin.number) } else { Vec::new() });
                }
            }
        }
        self.check_wire_no_connects(&mut report, screen);
        report.truncated = report.total_findings > report.findings.len() + report.wire_findings.len()
            || report.total_markers > report.markers.len() + report.wire_markers.len();
        report
    }
}

/// Prefix a bulk no-connect refusal with the offending target's index and value, keeping the
/// error kind so clients can still tell a missing target from an invalid or over-limit one.
fn name_target(error: CommandError, index: usize, value: &Value) -> CommandError {
    let named = |message: String| format!("targets[{index}] {value}: {message}");
    match error {
        CommandError::InvalidParams(message) => CommandError::InvalidParams(named(message)),
        CommandError::NotFound(message) => CommandError::NotFound(named(message)),
        CommandError::CapExceeded(message) => CommandError::CapExceeded(named(message)),
        other => other,
    }
}

impl Project {
    /// Set or clear one logical terminal's intent in this candidate, capturing the pin's current
    /// effective electrical type when marking. Returns whether the candidate changed. Marking a
    /// terminal that already carries intent leaves it unchanged, even when its placed appearance
    /// is gone or its type has changed since: the record keeps its captured type and the check
    /// keeps reporting the conflict until the mark is removed and authored again. A new mark
    /// needs a placed appearance and room under the per-part and project marker limits;
    /// unmarking refuses only an unknown terminal that carries no retained intent. Errors leave
    /// the candidate unchanged.
    fn mark_terminal(&mut self, target: &Target, marked: bool) -> Result<bool, CommandError> {
        let id = target.ordinal().ok_or_else(|| CommandError::InvalidParams("Invalid part identity.".into()))?;
        let part = self.components.get(&id).ok_or_else(|| CommandError::NotFound("Unknown part instance.".into()))?;
        if marked && part.no_connects.contains_key(&target.terminal) {
            return Ok(false);
        }
        if !marked && !part.no_connects.contains_key(&target.terminal) && !part.definition.pins().iter().any(|pin| pin.number == target.terminal) {
            return Err(CommandError::NotFound("Unknown terminal.".into()));
        }
        let expected = if marked {
            if self.component_terminal(id, &target.terminal).is_none() {
                return Err(CommandError::InvalidParams("No placed appearance of this terminal.".into()));
            }
            Some(
                part.definition
                    .pins()
                    .iter()
                    .find(|pin| pin.number == target.terminal)
                    .map(|pin| self.effective_pin(part, pin).1)
                    .ok_or_else(|| CommandError::NotFound("Unknown terminal.".into()))?,
            )
        } else {
            None
        };
        if part.no_connects.get(&target.terminal).copied() == expected {
            return Ok(false);
        }
        if expected.is_some()
            && !part.no_connects.contains_key(&target.terminal)
            && (part.no_connects.len() >= MAX_TERMINALS || self.no_connect_count() >= MAX_MARKERS)
        {
            return Err(CommandError::CapExceeded("No-connect marker limit reached.".into()));
        }
        let part = Arc::make_mut(&mut self.components).get_mut(&id).ok_or_else(|| CommandError::NotFound("Unknown part instance.".into()))?;
        match expected {
            Some(electrical_type) => part.no_connects.insert(target.terminal.clone(), electrical_type),
            None => part.no_connects.remove(&target.terminal),
        };
        Ok(true)
    }
}

impl Session {
    /// Author or remove validated terminal or wire-end intent at the expected revision, for one
    /// `target` or a `targets` list (exactly one of the two). Every target is checked against the
    /// accumulating candidate before anything is published, so a list is one revision and one
    /// undo step, and any refusal leaves the project and revision unchanged. A list refusal
    /// names the zero-based index and value of the offending target. Targets already in the
    /// requested state, including repeats within the list, are left unchanged; a request that
    /// changes nothing is a no-op. Incompatible retained records can always be explicitly removed.
    pub(crate) fn set_no_connect(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let marked = params["marked"].as_bool().ok_or_else(|| CommandError::InvalidParams("marked must be a boolean.".into()))?;
        let (targets, listed) = match (params.get("target"), params.get("targets")) {
            (Some(target), None) => (std::slice::from_ref(target), false),
            (None, Some(Value::Array(targets))) if !targets.is_empty() && targets.len() <= MAX_MARKERS => (targets.as_slice(), true),
            (None, Some(_)) => return Err(CommandError::InvalidParams(format!("targets must list 1 to {MAX_MARKERS} targets."))),
            _ => return Err(CommandError::InvalidParams("Give exactly one of target or targets.".into())),
        };
        let original = self.open_project()?;
        let mut candidate = original.clone();
        let (mut changed, mut pins_changed) = (false, false);
        for (index, value) in targets.iter().enumerate() {
            let applied = Attachment::parse(value)
                .ok_or_else(|| CommandError::InvalidParams("Expected a part terminal or wire-end target.".into()))
                .and_then(|attachment| match attachment {
                    Attachment::Pin(target) => candidate.mark_terminal(&target, marked).inspect(|&pin| pins_changed |= pin),
                    Attachment::WireEnd(target) => candidate.mark_wire_end(&target, marked),
                });
            changed |= applied.map_err(|error| if listed { name_target(error, index, value) } else { error })?;
        }
        if !changed {
            return Ok(());
        }
        if pins_changed {
            if candidate.layout.is_none() {
                candidate = candidate.with_board_folders(".").map_err(CommandError::InvalidParams)?;
            }
            if !candidate.has_sheet_occurrences() {
                candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
        }
        self.change(candidate)
    }

    /// Return one source-revision-qualified focused check through the shared ERC rule registry.
    /// Only the no-connect rule runs, and the response keeps its original shape and keys.
    pub(crate) fn no_connect_report(&self) -> Result<Value, CommandError> {
        let crate::erc::RuleResult::NoConnectCheck(check) = crate::erc::NO_CONNECT.evaluate(self.open_project()?, self.revision()) else {
            return Err(CommandError::Unavailable("the no-connect rule returned another kind of report".into()));
        };
        Ok(json!({"revision": self.revision(), "no_connect_check": check}))
    }
}

#[cfg(test)]
mod tests;
