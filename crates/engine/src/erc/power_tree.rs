//! Read-only schematic power tree derived strictly from declared electrical types,
//! authored working-voltage rules and pinned library part supply ranges.
//!
//! No role, rail voltage or ground reference is ever guessed from net or component names.
//! Missing or ambiguous evidence is reported explicitly in [`PowerTree::unresolved`].
//! Budget, input-range, protection, back-feed and electrical stress analyses are separate work.

use crate::{
    CommandError, Project, Session,
    library::parts::{SupplyRange, Value as PartValue},
    nets::intent::{VoltageReference, WorkingVoltageView},
    schematic::ElectricalType,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};
use uuid::Uuid;

/// Read-only command returning the deterministic power tree for the current project revision.
pub const POWER_TREE: &str = "schematic.power_tree";

/// Schema version of the `power_tree` object in command replies.
pub const REPORT_VERSION: u8 = 1;

/// Complete deterministic power tree for one immutable project snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PowerTree {
    pub version: u8,
    pub project: Uuid,
    pub revision: u64,
    pub summary: Summary,
    pub roots: Vec<PowerTreeNode>,
    pub rails: Vec<Rail>,
    pub sources: Vec<SourceEntry>,
    pub converters: Vec<ConverterEntry>,
    pub loads: Vec<LoadEntry>,
    pub reference_nets: Vec<ReferenceNet>,
    pub unresolved: Vec<UnresolvedItem>,
    /// Parts over their voltage rating, exactly as the electrical rules check reports them.
    /// Holds at most 256 entries; [`Summary::voltage_warnings`] is the exact total.
    pub voltage_warnings: Vec<VoltageWarning>,
}

impl PowerTree {
    /// Keys of the rails that only return current: declared as a current 0 V DC working voltage to
    /// Earth, without a populated driver or populated rated input. A consumer's pin on one of them
    /// is its ground, not a second supply. A net without that declaration is never a return,
    /// whatever its name.
    pub(super) fn return_rails(&self) -> BTreeSet<&str> {
        let populated: BTreeSet<&str> = (self.sources.iter().filter(|part| !part.do_not_populate).map(|part| part.component.as_str()))
            .chain(self.converters.iter().filter(|part| !part.do_not_populate).map(|part| part.component.as_str()))
            .collect();
        let rated: BTreeSet<&str> = (self.loads.iter().filter(|part| !part.do_not_populate).flat_map(|part| &part.terminals))
            .chain(self.converters.iter().filter(|part| !part.do_not_populate).flat_map(|part| &part.input_terminals))
            .filter(|pin| pin.supply_range.is_some())
            .map(|pin| pin.rail.as_str())
            .collect();
        self.rails
            .iter()
            .filter(|rail| rail.voltage_status == VoltageStatus::Declared && rail.voltage.as_ref().is_some_and(VoltageInfo::is_current_zero_dc_earth))
            .filter(|rail| !rail.sources.iter().chain(&rail.converters_in).any(|part| populated.contains(part.as_str())))
            .map(|rail| rail.rail.as_str())
            .filter(|rail| !rated.contains(rail))
            .collect()
    }
}

/// Top-level counts matching the flat canonical lists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub rails: usize,
    pub converters: usize,
    pub loads: usize,
    pub sources: usize,
    pub reference_nets: usize,
    pub unresolved: usize,
    pub voltage_warnings: usize,
}

/// One unwaived finding of the existing voltage rating rule, addressed by the tree's component ID.
/// The tree adds no comparison of its own. Voltages are exact decimal volts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VoltageWarning {
    /// The finding's key in the electrical rules check.
    pub key: String,
    /// `error` over the full rating, `warning` over the usable share of it only.
    pub severity: &'static str,
    pub component: String,
    pub reference: String,
    pub rating_volts: String,
    pub limit_volts: String,
    pub applied_volts: String,
    /// The two nets with the highest declared voltage between them.
    pub nets: [String; 2],
    pub message: String,
}

impl From<super::voltage_rating::Finding> for VoltageWarning {
    fn from(finding: super::voltage_rating::Finding) -> Self {
        Self {
            key: finding.key,
            severity: finding.severity,
            component: finding.part,
            reference: finding.reference,
            rating_volts: finding.rating_volts,
            limit_volts: finding.limit_volts,
            applied_volts: finding.applied_volts,
            nets: finding.nets,
            message: finding.message,
        }
    }
}

/// Canonical voltage quantity using exact decimal text and base unit `V`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct VoltageQuantity {
    pub value: String,
    pub unit: String,
}

/// Inclusive supply bounds copied verbatim from a pinned library part's `terminal_ratings`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SupplyRangeInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supply_min: Option<VoltageQuantity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supply_max: Option<VoltageQuantity>,
}

/// Net class identity contributing an authored working voltage.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct NetClassRef {
    pub id: Uuid,
    pub name: String,
}

/// Where a rail's rule voltage was declared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VoltageSource {
    AuthoredOnNet,
    AuthoredOnNetClass { classes: Vec<NetClassRef> },
    AuthoredOnNetAndClasses { classes: Vec<NetClassRef> },
}

/// Reference target of an authored working voltage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VoltageRefInfo {
    Earth,
    Net { net: Uuid, name: Option<String> },
}

/// Resolved rule voltage for a rail or reference net, without verifying it electrically.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VoltageInfo {
    pub magnitude: VoltageQuantity,
    pub basis: &'static str,
    pub reference: VoltageRefInfo,
    pub source: VoltageSource,
    pub review: &'static str,
    pub reasons: Vec<String>,
}

impl VoltageInfo {
    /// A reviewed declaration of 0 V DC to Earth.
    pub(super) fn is_current_zero_dc_earth(&self) -> bool {
        self.review == "current" && self.basis == "dc" && self.magnitude.value == "0" && self.reference == VoltageRefInfo::Earth
    }
}

/// Whether a rail or reference net's rule voltage was resolved cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoltageStatus {
    Declared,
    Missing,
    ConflictingClasses,
}

/// One declared power terminal attached to a component on a single rail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TerminalPin {
    pub terminal: String,
    pub name: Option<String>,
    pub electrical_type: ElectricalType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supply_range: Option<SupplyRangeInfo>,
}

/// One declared power terminal tagged with the rail key it connects to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RailTerminalPin {
    pub rail: String,
    pub terminal: String,
    pub name: Option<String>,
    pub electrical_type: ElectricalType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supply_range: Option<SupplyRangeInfo>,
}

/// A `Behavior::Power` global-naming symbol attached to a rail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PowerSymbolEntry {
    pub component: String,
    pub reference: String,
    pub value: String,
    pub terminal: String,
    pub electrical_type: ElectricalType,
}

/// Flat canonical description of one supply rail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rail {
    pub rail: String,
    pub net_id: Option<Uuid>,
    pub name: String,
    pub names: Vec<String>,
    pub voltage: Option<VoltageInfo>,
    pub voltage_status: VoltageStatus,
    pub driven: bool,
    pub sources: Vec<String>,
    pub power_symbols: Vec<PowerSymbolEntry>,
    pub converters_in: Vec<String>,
    pub converters_out: Vec<String>,
    pub loads: Vec<String>,
}

/// Ordinary component driving one or more rails with no upstream supply input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceEntry {
    pub component: String,
    pub reference: String,
    pub value: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub do_not_populate: bool,
    pub rails: Vec<String>,
    pub terminals: Vec<RailTerminalPin>,
}

/// Ordinary component taking power from upstream rail(s) and driving downstream rail(s).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConverterEntry {
    pub component: String,
    pub reference: String,
    pub value: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub do_not_populate: bool,
    pub input_rails: Vec<String>,
    pub output_rails: Vec<String>,
    pub input_terminals: Vec<RailTerminalPin>,
    pub output_terminals: Vec<RailTerminalPin>,
}

/// Ordinary component consuming power from rail(s) without driving any downstream rail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LoadEntry {
    pub component: String,
    pub reference: String,
    pub value: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub do_not_populate: bool,
    pub rails: Vec<String>,
    pub terminals: Vec<RailTerminalPin>,
}

/// Why a net was classified as a reference/return net from rule voltages (never from its name).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceReason {
    ZeroVoltageRule,
    VoltageReferenceTarget,
    Both,
}

/// A net identified as a voltage reference/return net from explicit working-voltage rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReferenceNet {
    pub rail: String,
    pub net_id: Option<Uuid>,
    pub name: String,
    pub names: Vec<String>,
    pub reason: ReferenceReason,
    pub voltage: Option<VoltageInfo>,
    /// Distinguishes an unstated reference from conflicting declarations when `voltage` is absent.
    pub voltage_status: VoltageStatus,
    pub referenced_by: Vec<String>,
}

/// A source or load entry displayed beneath one rail node in the hierarchical tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NodeComponent {
    pub component: String,
    pub reference: String,
    pub value: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub do_not_populate: bool,
    pub terminals: Vec<TerminalPin>,
}

/// A converter edge beneath its input rail node, expanding its downstream output rail(s).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConverterBranch {
    pub component: String,
    pub reference: String,
    pub value: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub do_not_populate: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cycle: bool,
    /// Later inputs link to the canonical converter by component ID instead of repeating its outputs.
    pub shared_reference: bool,
    pub input_terminals: Vec<TerminalPin>,
    pub output_terminals: Vec<RailTerminalPin>,
    pub outputs: Vec<PowerTreeNode>,
}

/// One rail node in the hierarchical power tree view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PowerTreeNode {
    pub rail: String,
    pub net_id: Option<Uuid>,
    pub name: String,
    pub voltage: Option<VoltageInfo>,
    pub voltage_status: VoltageStatus,
    pub driven: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cycle: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shared_reference: bool,
    pub sources: Vec<NodeComponent>,
    pub power_symbols: Vec<PowerSymbolEntry>,
    pub loads: Vec<NodeComponent>,
    pub converters: Vec<ConverterBranch>,
}

/// Kind of missing, stale or ambiguous evidence surfaced instead of guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnresolvedKind {
    MissingPowerRole,
    DisconnectedPowerTerminal,
    MissingPowerDriver,
    MissingRuleVoltage,
    ConflictingClassRuleVoltages,
    RuleVoltageNeedsReview,
    UnspecifiedPinElectricalType,
    MissingPartSupplyRange,
    SelfLoopConverter,
    PowerCycle,
}

/// One explicit missing-evidence or ambiguity item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnresolvedItem {
    pub kind: UnresolvedKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    pub detail: String,
}

/// Internal resolved rule-voltage state for one connectivity net.
#[derive(Clone, Debug)]
enum NetVoltage {
    Declared { view: WorkingVoltageView, source: VoltageSource },
    Missing,
    ConflictingClasses { classes: Vec<NetClassRef>, direct: bool, self_reference: bool },
}

impl NetVoltage {
    fn status(&self) -> VoltageStatus {
        match self {
            Self::Declared { .. } => VoltageStatus::Declared,
            Self::Missing => VoltageStatus::Missing,
            Self::ConflictingClasses { .. } => VoltageStatus::ConflictingClasses,
        }
    }

    fn is_current(&self) -> bool {
        matches!(self, Self::Declared { view, .. } if view.review == "current")
    }

    fn is_zero_dc_earth(&self) -> bool {
        matches!(
            self,
            Self::Declared { view, .. } if view.magnitude_volts == "0" && view.basis == "dc" && view.reference == VoltageReference::Earth
        )
    }

    fn is_current_zero_dc_earth(&self) -> bool {
        self.is_current() && self.is_zero_dc_earth()
    }

    fn referenced_net(&self) -> Option<Uuid> {
        match self {
            Self::Declared { view, .. } => match view.reference {
                VoltageReference::Net(id) => Some(id),
                VoltageReference::Earth => None,
            },
            Self::Missing | Self::ConflictingClasses { .. } => None,
        }
    }

    fn current_referenced_net(&self) -> Option<Uuid> {
        if self.is_current() { self.referenced_net() } else { None }
    }

    fn to_info(&self, net_names_by_id: &BTreeMap<Uuid, String>) -> Option<VoltageInfo> {
        let Self::Declared { view, source } = self else { return None };
        let reference = match view.reference {
            VoltageReference::Earth => VoltageRefInfo::Earth,
            VoltageReference::Net(net) => VoltageRefInfo::Net { net, name: net_names_by_id.get(&net).cloned() },
        };
        Some(VoltageInfo {
            magnitude: VoltageQuantity { value: view.magnitude_volts.clone(), unit: "V".into() },
            basis: view.basis,
            reference,
            source: source.clone(),
            review: view.review,
            reasons: view.reasons.clone(),
        })
    }
}

/// Logical terminal gathered on one connectivity net.
#[derive(Clone, Debug)]
struct NetPin {
    component_ordinal: u64,
    terminal: String,
    name: Option<String>,
    electrical_type: ElectricalType,
    is_power_symbol: bool,
    supply_range: Option<SupplyRangeInfo>,
}

/// Converter terminal mappings grouped by input and output rails for tree expansion.
struct ConverterEdges {
    in_by_rail: BTreeMap<usize, Vec<TerminalPin>>,
    out_by_rail: BTreeMap<usize, Vec<RailTerminalPin>>,
    out_rails: Vec<usize>,
}

/// Intermediate per-net collected state before classification.
struct NetInfo {
    index: usize,
    wired_or_named: bool,
    net_id: Option<Uuid>,
    rail_key: String,
    name: String,
    names: Vec<String>,
    voltage: NetVoltage,
    pins: Vec<NetPin>,
}

impl Project {
    /// Build the deterministic read-only power tree for this immutable project snapshot.
    ///
    /// Uses only declared pin electrical types (honoring selected alternate pin functions),
    /// explicit `Behavior::Power` symbols, authored working-voltage rules and pinned library
    /// part `terminal_ratings`. Never guesses roles, voltages or ground nets from names.
    pub fn power_tree(&self, revision: u64) -> Result<PowerTree, String> {
        let electrical = self.borrowed_electrical_connectivity();
        // A v7 shared symbol contact is a connectivity group even without any external connection.
        let wired_nets = self.wired_nets(electrical);
        let net_ids = self.persistent_net_ids()?;

        // Map placed symbol ordinals to their owning component ordinal across every sheet.
        let mut owners = BTreeMap::<u64, u64>::new();
        for sheet in self.sheets() {
            let projection = self.for_sheet(sheet.target).ok_or("Unknown sheet while building the power tree.")?;
            for symbol in projection.symbols() {
                owners.insert(symbol.ordinal, symbol.component);
            }
        }

        // Resolve readable names for persistent net IDs so voltage references can show their current name.
        let mut net_names_by_id = BTreeMap::<Uuid, String>::new();
        for (index, maybe_id) in net_ids.iter().enumerate() {
            if let Some(id) = maybe_id {
                net_names_by_id.insert(*id, electrical.net_name(index));
            }
        }

        // Gather every connected net with deduplicated logical terminals and resolved rule voltage.
        // Index each unique symbol definition's terminal numbers once so large power nets stay linear.
        let mut pin_indices_by_def = HashMap::<usize, HashMap<&str, usize>>::new();
        let mut nets = Vec::<NetInfo>::with_capacity(electrical.nets.len());
        let mut used_keys = BTreeSet::<String>::new();
        for (index, group) in electrical.nets.iter().enumerate() {
            let names = electrical.net_names(index).to_vec();
            let wired_or_named = wired_nets.contains(&index) || !names.is_empty();
            if !wired_or_named {
                // Retain original graph indices so downstream rail lookups remain aligned,
                // while excluding bare shared contacts from connected supply pins and rails.
                nets.push(NetInfo {
                    index,
                    wired_or_named: false,
                    net_id: None,
                    rail_key: String::new(),
                    name: String::new(),
                    names,
                    voltage: NetVoltage::Missing,
                    pins: Vec::new(),
                });
                continue;
            }
            let net_id = net_ids.get(index).copied().flatten();
            let name = electrical.net_name(index);
            let voltage = self.resolve_net_voltage(net_id);

            // Collapse multi-unit appearances of the same logical terminal on this net.
            let mut logical = BTreeMap::<(u64, usize, String), NetPin>::new();
            for terminal in group {
                let Some(&component_ordinal) = owners.get(&terminal.symbol) else { continue };
                let Some(part) = self.components.get(&component_ordinal) else { continue };
                let def_key = Arc::as_ptr(&part.definition) as usize;
                let pin_map = pin_indices_by_def
                    .entry(def_key)
                    .or_insert_with(|| part.definition.pins().iter().enumerate().map(|(idx, pin)| (pin.number.as_str(), idx)).collect());
                let Some(&pin_index) = pin_map.get(terminal.number()) else { continue };
                let pin_def = &part.definition.pins()[pin_index];
                let key = (component_ordinal, pin_index, pin_def.number.clone());
                logical.entry(key).or_insert_with(|| {
                    let (pin_name, electrical_type) = self.effective_pin(part, pin_def);
                    let supply_range = if electrical_type == ElectricalType::PowerIn {
                        part.part.as_ref().and_then(|sel| sel.supply_range(&pin_def.number)).and_then(supply_range_info)
                    } else {
                        None
                    };
                    NetPin {
                        component_ordinal,
                        terminal: pin_def.number.clone(),
                        name: pin_name.map(str::to_owned),
                        electrical_type,
                        is_power_symbol: part.definition.power_terminal() == Some(pin_def.number.as_str()),
                        supply_range,
                    }
                });
            }
            let pins: Vec<_> = logical.into_values().collect();
            let rail_key = unique_rail_key(net_id, &pins, &name, &mut used_keys);
            nets.push(NetInfo { index, wired_or_named: true, net_id, rail_key, name, names, voltage, pins });
        }

        // Step 1: Identify declared voltage reference nets strictly from rule voltages, never from names.
        // Preserve stale declarations for display, but track current references separately so
        // needs_review evidence cannot suppress a rail or drop connected loads.
        let mut referenced_by_id = BTreeMap::<Uuid, BTreeSet<String>>::new();
        let mut current_referenced_by_id = BTreeSet::<Uuid>::new();
        for net in nets.iter().filter(|net| net.wired_or_named) {
            if let Some(ref_id) = net.voltage.referenced_net() {
                referenced_by_id.entry(ref_id).or_default().insert(net.rail_key.clone());
            }
            if let Some(ref_id) = net.voltage.current_referenced_net() {
                current_referenced_by_id.insert(ref_id);
            }
        }
        let mut unresolved = Vec::<UnresolvedItem>::new();
        let connected: BTreeSet<_> = nets
            .iter()
            .filter(|net| net.wired_or_named)
            .flat_map(|net| net.pins.iter().map(|p| (p.component_ordinal, p.terminal.as_str())))
            .collect();
        let mut open_inputs = BTreeSet::new();
        let mut open_outputs = BTreeSet::new();
        for ordinal in owners.values().copied().collect::<BTreeSet<_>>() {
            let Some(part) = self.components.get(&ordinal) else { continue };
            for pin in part.definition.pins() {
                if connected.contains(&(ordinal, pin.number.as_str())) || part.definition.power_terminal() == Some(pin.number.as_str()) {
                    continue;
                }
                let (_, kind) = self.effective_pin(part, pin);
                match kind {
                    ElectricalType::PowerIn => open_inputs.insert(ordinal),
                    ElectricalType::PowerOut => open_outputs.insert(ordinal),
                    _ => continue,
                };
                unresolved.push(UnresolvedItem {
                    kind: UnresolvedKind::DisconnectedPowerTerminal,
                    rail: None,
                    rail_name: None,
                    component: Some(part.id()),
                    reference: Some(part.reference().to_owned()),
                    terminal: Some(pin.number.clone()),
                    reasons: vec![],
                    detail: format!("{} terminal {} ({kind:?}) has no connected rail.", part.reference(), pin.number),
                });
            }
        }

        let mut reference_net_indices = BTreeMap::<usize, ReferenceReason>::new();
        for net in nets.iter().filter(|net| net.wired_or_named) {
            let zero_rule = net.voltage.is_zero_dc_earth();
            let is_ref_target = net.net_id.is_some_and(|id| referenced_by_id.contains_key(&id));
            let reason = match (zero_rule, is_ref_target) {
                (true, true) => Some(ReferenceReason::Both),
                (true, false) => Some(ReferenceReason::ZeroVoltageRule),
                (false, true) => Some(ReferenceReason::VoltageReferenceTarget),
                (false, false) => None,
            };
            if let Some(reason) = reason {
                reference_net_indices.insert(net.index, reason);
            }
        }

        // Reference use and supply membership are independent. Only an explicit zero-DC
        // earth return without a driver or rated supply input is reference-only.
        let mut rail_indices = BTreeSet::<usize>::new();
        for net in nets.iter().filter(|net| net.wired_or_named) {
            if let NetVoltage::ConflictingClasses { classes, direct, self_reference } = &net.voltage {
                let mut reasons: Vec<_> = classes.iter().map(|c| c.id.to_string()).collect();
                if *direct {
                    reasons.push(net.rail_key.clone());
                }
                let names: Vec<_> = classes.iter().map(|c| c.name.as_str()).collect();
                let issue = if *self_reference { "self-referenced" } else { "conflicting" };
                let scope = if *direct { "net and classes" } else { "classes" };
                unresolved.push(UnresolvedItem {
                    kind: UnresolvedKind::ConflictingClassRuleVoltages,
                    rail: Some(net.rail_key.clone()),
                    rail_name: Some(net.name.clone()),
                    component: None,
                    reference: None,
                    terminal: None,
                    reasons,
                    detail: format!("{} has {issue} working voltage declarations ({scope}: {}).", net.name, names.join(", ")),
                });
            }
            let current_zero_earth = net.voltage.is_current_zero_dc_earth();
            let current_ref_target = net.net_id.is_some_and(|id| current_referenced_by_id.contains(&id));
            if current_zero_earth
                && current_ref_target
                && !net.pins.iter().any(|p| p.electrical_type == ElectricalType::PowerOut || p.supply_range.is_some())
            {
                continue;
            }
            let has_power_pin =
                net.pins.iter().any(|pin| pin.is_power_symbol || matches!(pin.electrical_type, ElectricalType::PowerIn | ElectricalType::PowerOut));
            if has_power_pin {
                rail_indices.insert(net.index);
            } else if !matches!(net.voltage, NetVoltage::Missing) {
                unresolved.push(UnresolvedItem {
                    kind: UnresolvedKind::MissingPowerRole,
                    rail: Some(net.rail_key.clone()),
                    rail_name: Some(net.name.clone()),
                    component: None,
                    reference: None,
                    terminal: None,
                    reasons: vec![],
                    detail: format!("{} has voltage intent but no declared power terminal; not a supply rail.", net.name),
                });
                if !reference_net_indices.contains_key(&net.index)
                    && let NetVoltage::Declared { view, .. } = &net.voltage
                    && view.review != "current"
                {
                    unresolved.push(UnresolvedItem {
                        kind: UnresolvedKind::RuleVoltageNeedsReview,
                        rail: Some(net.rail_key.clone()),
                        rail_name: Some(net.name.clone()),
                        component: None,
                        reference: None,
                        terminal: None,
                        reasons: view.reasons.clone(),
                        detail: format!("Net {} working voltage rule requires review ({}).", net.name, view.reasons.join(", ")),
                    });
                }
            }
        }

        // Canonical rail ordering: (readable name, net_id, rail_key).
        let mut ordered_rails: Vec<usize> = rail_indices.iter().copied().collect();
        ordered_rails.sort_by(|&a, &b| {
            let (na, nb) = (&nets[a], &nets[b]);
            na.name.cmp(&nb.name).then_with(|| na.net_id.cmp(&nb.net_id)).then_with(|| na.rail_key.cmp(&nb.rail_key))
        });
        let rail_rank: BTreeMap<usize, usize> = ordered_rails.iter().enumerate().map(|(rank, &idx)| (idx, rank)).collect();

        // Step 3: Classify ordinary components strictly by their declared power_in / power_out pins
        // on supply rails, accounting for open power terminals independently.
        struct CompPower {
            in_pins: BTreeMap<usize, Vec<NetPin>>,
            out_pins: BTreeMap<usize, Vec<NetPin>>,
            unspecified_on_rails: BTreeMap<usize, Vec<NetPin>>,
        }
        let mut comp_power = BTreeMap::<u64, CompPower>::new();
        for &rail_idx in &ordered_rails {
            for pin in nets[rail_idx].pins.iter().filter(|pin| !pin.is_power_symbol) {
                match pin.electrical_type {
                    ElectricalType::PowerIn => {
                        comp_power
                            .entry(pin.component_ordinal)
                            .or_insert_with(|| CompPower {
                                in_pins: BTreeMap::new(),
                                out_pins: BTreeMap::new(),
                                unspecified_on_rails: BTreeMap::new(),
                            })
                            .in_pins
                            .entry(rail_idx)
                            .or_default()
                            .push(pin.clone());
                    }
                    ElectricalType::PowerOut => {
                        comp_power
                            .entry(pin.component_ordinal)
                            .or_insert_with(|| CompPower {
                                in_pins: BTreeMap::new(),
                                out_pins: BTreeMap::new(),
                                unspecified_on_rails: BTreeMap::new(),
                            })
                            .out_pins
                            .entry(rail_idx)
                            .or_default()
                            .push(pin.clone());
                    }
                    ElectricalType::Unspecified => {
                        comp_power
                            .entry(pin.component_ordinal)
                            .or_insert_with(|| CompPower {
                                in_pins: BTreeMap::new(),
                                out_pins: BTreeMap::new(),
                                unspecified_on_rails: BTreeMap::new(),
                            })
                            .unspecified_on_rails
                            .entry(rail_idx)
                            .or_default()
                            .push(pin.clone());
                    }
                    _ => {}
                }
            }
        }

        let mut sources = Vec::<(u64, SourceEntry)>::new();
        let mut converters = Vec::<(u64, ConverterEntry)>::new();
        let mut loads = Vec::<(u64, LoadEntry)>::new();

        // Per-rail lookup tables for deterministic tree & flat-rail construction.
        let mut rail_sources = BTreeMap::<usize, Vec<(u64, NodeComponent)>>::new();
        let mut rail_loads = BTreeMap::<usize, Vec<(u64, NodeComponent)>>::new();
        let mut rail_converters_in = BTreeMap::<usize, Vec<u64>>::new();
        let mut rail_converters_out = BTreeMap::<usize, Vec<u64>>::new();
        let mut converter_data = BTreeMap::<u64, ConverterEdges>::new();

        for (ordinal, power) in comp_power {
            let Some(part) = self.components.get(&ordinal) else { continue };
            let comp_id = part.id();
            let reference = part.reference().to_owned();
            let value = part.value().to_owned();
            let dnp = part.metadata.attributes.do_not_populate;

            for (rail_idx, pins) in power.unspecified_on_rails {
                for pin in pins {
                    unresolved.push(UnresolvedItem {
                        kind: UnresolvedKind::UnspecifiedPinElectricalType,
                        rail: Some(nets[rail_idx].rail_key.clone()),
                        rail_name: Some(nets[rail_idx].name.clone()),
                        component: Some(comp_id.clone()),
                        reference: Some(reference.clone()),
                        terminal: Some(pin.terminal.clone()),
                        reasons: Vec::new(),
                        detail: format!(
                            "{reference} terminal {} on rail {} has electrical_type unspecified; power role cannot be inferred from names.",
                            pin.terminal, nets[rail_idx].name
                        ),
                    });
                }
            }
            // Open pins refine a connected component's role, but cannot establish a rail connection.
            if power.in_pins.is_empty() && power.out_pins.is_empty() {
                continue;
            }
            let has_in = !power.in_pins.is_empty() || open_inputs.contains(&ordinal);
            let has_out = !power.out_pins.is_empty() || open_outputs.contains(&ordinal);

            if !has_in && has_out {
                let mut rails_out: Vec<usize> = power.out_pins.keys().copied().collect();
                rails_out.sort_by_key(|idx| rail_rank[idx]);
                let mut all_terminals = Vec::new();
                for &rail_idx in &rails_out {
                    let pins = &power.out_pins[&rail_idx];
                    let node_pins: Vec<_> = pins.iter().map(terminal_pin).collect();
                    for pin in pins {
                        all_terminals.push(rail_terminal_pin(&nets[rail_idx].rail_key, pin));
                    }
                    rail_sources.entry(rail_idx).or_default().push((
                        ordinal,
                        NodeComponent {
                            component: comp_id.clone(),
                            reference: reference.clone(),
                            value: value.clone(),
                            do_not_populate: dnp,
                            terminals: node_pins,
                        },
                    ));
                }
                sources.push((
                    ordinal,
                    SourceEntry {
                        component: comp_id,
                        reference,
                        value,
                        do_not_populate: dnp,
                        rails: rails_out.iter().map(|&idx| nets[idx].rail_key.clone()).collect(),
                        terminals: all_terminals,
                    },
                ));
            } else if has_in && has_out {
                let mut rails_in: Vec<usize> = power.in_pins.keys().copied().collect();
                rails_in.sort_by_key(|idx| rail_rank[idx]);
                let mut rails_out: Vec<usize> = power.out_pins.keys().copied().collect();
                rails_out.sort_by_key(|idx| rail_rank[idx]);

                let mut in_by_rail = BTreeMap::new();
                let mut all_in = Vec::new();
                for &rail_idx in &rails_in {
                    let pins = &power.in_pins[&rail_idx];
                    for pin in pins {
                        if pin.supply_range.is_none() {
                            unresolved.push(UnresolvedItem {
                                kind: UnresolvedKind::MissingPartSupplyRange,
                                rail: Some(nets[rail_idx].rail_key.clone()),
                                rail_name: Some(nets[rail_idx].name.clone()),
                                component: Some(comp_id.clone()),
                                reference: Some(reference.clone()),
                                terminal: Some(pin.terminal.clone()),
                                reasons: Vec::new(),
                                detail: format!(
                                    "{reference} terminal {} (power_in) on rail {} has no pinned library supply range.",
                                    pin.terminal, nets[rail_idx].name
                                ),
                            });
                        }
                        all_in.push(rail_terminal_pin(&nets[rail_idx].rail_key, pin));
                    }
                    in_by_rail.insert(rail_idx, pins.iter().map(terminal_pin).collect());
                    rail_converters_out.entry(rail_idx).or_default().push(ordinal);
                }

                let mut out_by_rail = BTreeMap::new();
                let mut all_out = Vec::new();
                for &rail_idx in &rails_out {
                    if power.in_pins.contains_key(&rail_idx) {
                        unresolved.push(UnresolvedItem {
                            kind: UnresolvedKind::SelfLoopConverter,
                            rail: Some(nets[rail_idx].rail_key.clone()),
                            rail_name: Some(nets[rail_idx].name.clone()),
                            component: Some(comp_id.clone()),
                            reference: Some(reference.clone()),
                            terminal: None,
                            reasons: Vec::new(),
                            detail: format!("{reference} has both power_in and power_out connected to rail {}.", nets[rail_idx].name),
                        });
                    }
                    let pins = &power.out_pins[&rail_idx];
                    let r_pins: Vec<_> = pins.iter().map(|pin| rail_terminal_pin(&nets[rail_idx].rail_key, pin)).collect();
                    all_out.extend(r_pins.clone());
                    out_by_rail.insert(rail_idx, r_pins);
                    rail_converters_in.entry(rail_idx).or_default().push(ordinal);
                }

                converter_data.insert(ordinal, ConverterEdges { in_by_rail, out_by_rail, out_rails: rails_out.clone() });
                converters.push((
                    ordinal,
                    ConverterEntry {
                        component: comp_id,
                        reference,
                        value,
                        do_not_populate: dnp,
                        input_rails: rails_in.iter().map(|&idx| nets[idx].rail_key.clone()).collect(),
                        output_rails: rails_out.iter().map(|&idx| nets[idx].rail_key.clone()).collect(),
                        input_terminals: all_in,
                        output_terminals: all_out,
                    },
                ));
            } else if has_in && !has_out {
                let mut rails_in: Vec<usize> = power.in_pins.keys().copied().collect();
                rails_in.sort_by_key(|idx| rail_rank[idx]);
                let mut all_terminals = Vec::new();
                for &rail_idx in &rails_in {
                    let pins = &power.in_pins[&rail_idx];
                    for pin in pins {
                        if pin.supply_range.is_none() {
                            unresolved.push(UnresolvedItem {
                                kind: UnresolvedKind::MissingPartSupplyRange,
                                rail: Some(nets[rail_idx].rail_key.clone()),
                                rail_name: Some(nets[rail_idx].name.clone()),
                                component: Some(comp_id.clone()),
                                reference: Some(reference.clone()),
                                terminal: Some(pin.terminal.clone()),
                                reasons: Vec::new(),
                                detail: format!(
                                    "{reference} terminal {} (power_in) on rail {} has no pinned library supply range.",
                                    pin.terminal, nets[rail_idx].name
                                ),
                            });
                        }
                        all_terminals.push(rail_terminal_pin(&nets[rail_idx].rail_key, pin));
                    }
                    rail_loads.entry(rail_idx).or_default().push((
                        ordinal,
                        NodeComponent {
                            component: comp_id.clone(),
                            reference: reference.clone(),
                            value: value.clone(),
                            do_not_populate: dnp,
                            terminals: pins.iter().map(terminal_pin).collect(),
                        },
                    ));
                }
                loads.push((
                    ordinal,
                    LoadEntry {
                        component: comp_id,
                        reference,
                        value,
                        do_not_populate: dnp,
                        rails: rails_in.iter().map(|&idx| nets[idx].rail_key.clone()).collect(),
                        terminals: all_terminals,
                    },
                ));
            }
        }

        // Sort flat component collections canonically by (reference, component_ordinal).
        sources.sort_by(|(oa, a), (ob, b)| a.reference.cmp(&b.reference).then_with(|| oa.cmp(ob)));
        converters.sort_by(|(oa, a), (ob, b)| a.reference.cmp(&b.reference).then_with(|| oa.cmp(ob)));
        loads.sort_by(|(oa, a), (ob, b)| a.reference.cmp(&b.reference).then_with(|| oa.cmp(ob)));

        let comp_sort_key = |ordinal: u64| -> (String, u64) {
            let reference = self.components.get(&ordinal).map(|part| part.reference().to_owned()).unwrap_or_default();
            (reference, ordinal)
        };
        for entries in rail_sources.values_mut() {
            entries.sort_by(|(oa, a), (ob, b)| a.reference.cmp(&b.reference).then_with(|| oa.cmp(ob)));
        }
        for entries in rail_loads.values_mut() {
            entries.sort_by(|(oa, a), (ob, b)| a.reference.cmp(&b.reference).then_with(|| oa.cmp(ob)));
        }
        for ordinals in rail_converters_in.values_mut() {
            ordinals.sort_by_key(|&ordinal| comp_sort_key(ordinal));
            ordinals.dedup();
        }
        for ordinals in rail_converters_out.values_mut() {
            ordinals.sort_by_key(|&ordinal| comp_sort_key(ordinal));
            ordinals.dedup();
        }

        // Step 4: Build flat rails and collect rail-level missing/stale voltage & driver evidence.
        let mut power_symbols_by_rail = BTreeMap::<usize, Vec<PowerSymbolEntry>>::new();
        let mut rail_driven = BTreeMap::<usize, bool>::new();
        let mut rails = Vec::<Rail>::with_capacity(ordered_rails.len());

        for &rail_idx in &ordered_rails {
            let net = &nets[rail_idx];
            let mut p_syms: Vec<(u64, PowerSymbolEntry)> = net
                .pins
                .iter()
                .filter(|pin| pin.is_power_symbol)
                .filter_map(|pin| {
                    let part = self.components.get(&pin.component_ordinal)?;
                    Some((
                        pin.component_ordinal,
                        PowerSymbolEntry {
                            component: part.id(),
                            reference: part.reference().to_owned(),
                            value: part.value().to_owned(),
                            terminal: pin.terminal.clone(),
                            electrical_type: pin.electrical_type,
                        },
                    ))
                })
                .collect();
            p_syms.sort_by(|(oa, a), (ob, b)| a.reference.cmp(&b.reference).then_with(|| oa.cmp(ob)).then_with(|| a.terminal.cmp(&b.terminal)));
            let p_syms: Vec<_> = p_syms.into_iter().map(|(_, entry)| entry).collect();

            let has_power_out_symbol = p_syms.iter().any(|sym| sym.electrical_type == ElectricalType::PowerOut);
            let src_list = rail_sources.get(&rail_idx).map(Vec::as_slice).unwrap_or(&[]);
            let conv_in_list = rail_converters_in.get(&rail_idx).map(Vec::as_slice).unwrap_or(&[]);
            let conv_out_list = rail_converters_out.get(&rail_idx).map(Vec::as_slice).unwrap_or(&[]);
            let load_list = rail_loads.get(&rail_idx).map(Vec::as_slice).unwrap_or(&[]);

            let driven = !src_list.is_empty() || !conv_in_list.is_empty() || has_power_out_symbol;
            rail_driven.insert(rail_idx, driven);
            if !driven {
                unresolved.push(UnresolvedItem {
                    kind: UnresolvedKind::MissingPowerDriver,
                    rail: Some(net.rail_key.clone()),
                    rail_name: Some(net.name.clone()),
                    component: None,
                    reference: None,
                    terminal: None,
                    reasons: Vec::new(),
                    detail: format!("Rail {} has no declared power_out driver.", net.name),
                });
            }

            let voltage = net.voltage.to_info(&net_names_by_id);
            match &net.voltage {
                NetVoltage::Missing => {
                    unresolved.push(UnresolvedItem {
                        kind: UnresolvedKind::MissingRuleVoltage,
                        rail: Some(net.rail_key.clone()),
                        rail_name: Some(net.name.clone()),
                        component: None,
                        reference: None,
                        terminal: None,
                        reasons: Vec::new(),
                        detail: format!("Rail {} has no authored working voltage rule; voltage is never inferred from net names.", net.name),
                    });
                }
                NetVoltage::ConflictingClasses { .. } => {} // Reported for all nets, including non-supplies.
                NetVoltage::Declared { view, .. } if view.review != "current" => {
                    unresolved.push(UnresolvedItem {
                        kind: UnresolvedKind::RuleVoltageNeedsReview,
                        rail: Some(net.rail_key.clone()),
                        rail_name: Some(net.name.clone()),
                        component: None,
                        reference: None,
                        terminal: None,
                        reasons: view.reasons.clone(),
                        detail: format!("Rail {} working voltage rule requires review ({}).", net.name, view.reasons.join(", ")),
                    });
                }
                NetVoltage::Declared { .. } => {}
            }

            power_symbols_by_rail.insert(rail_idx, p_syms.clone());
            rails.push(Rail {
                rail: net.rail_key.clone(),
                net_id: net.net_id,
                name: net.name.clone(),
                names: net.names.clone(),
                voltage,
                voltage_status: net.voltage.status(),
                driven,
                sources: src_list.iter().map(|(_, s)| s.component.clone()).collect(),
                power_symbols: p_syms,
                converters_in: conv_in_list.iter().map(|ordinal| format!("component-{ordinal}")).collect(),
                converters_out: conv_out_list.iter().map(|ordinal| format!("component-{ordinal}")).collect(),
                loads: load_list.iter().map(|(_, l)| l.component.clone()).collect(),
            });
        }

        // Step 5: Build reference net entries in deterministic order.
        let mut reference_nets = Vec::<ReferenceNet>::with_capacity(reference_net_indices.len());
        for (&idx, &reason) in &reference_net_indices {
            let net = &nets[idx];
            if !rail_indices.contains(&idx)
                && let NetVoltage::Declared { view, .. } = &net.voltage
                && view.review != "current"
            {
                unresolved.push(UnresolvedItem {
                    kind: UnresolvedKind::RuleVoltageNeedsReview,
                    rail: Some(net.rail_key.clone()),
                    rail_name: Some(net.name.clone()),
                    component: None,
                    reference: None,
                    terminal: None,
                    reasons: view.reasons.clone(),
                    detail: format!("Reference net {} working voltage rule requires review ({}).", net.name, view.reasons.join(", ")),
                });
            }
            let referenced_by = net.net_id.and_then(|id| referenced_by_id.get(&id)).map(|set| set.iter().cloned().collect()).unwrap_or_default();
            reference_nets.push(ReferenceNet {
                rail: net.rail_key.clone(),
                net_id: net.net_id,
                name: net.name.clone(),
                names: net.names.clone(),
                reason,
                voltage: net.voltage.to_info(&net_names_by_id),
                voltage_status: net.voltage.status(),
                referenced_by,
            });
        }
        reference_nets.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.net_id.cmp(&b.net_id)).then_with(|| a.rail.cmp(&b.rail)));

        // Step 6: Build hierarchical tree roots with strict cycle & shared-DAG termination.
        let mut has_upstream_converter = BTreeSet::<usize>::new();
        for &rail_idx in &ordered_rails {
            if let Some(in_convs) = rail_converters_in.get(&rail_idx) {
                for &conv_ord in in_convs {
                    if let Some(edges) = converter_data.get(&conv_ord)
                        && edges.in_by_rail.keys().any(|&upstream| upstream != rail_idx)
                    {
                        has_upstream_converter.insert(rail_idx);
                    }
                }
            }
        }

        let cycles =
            detect_power_cycles(self, &nets, &ordered_rails, &has_upstream_converter, &rail_converters_out, &converter_data, &mut unresolved);

        let mut ctx = TreeBuildContext {
            expanded_converters: BTreeSet::new(),
            cycle_conv_to_rail: &cycles.conv_to_rail,
            cycle_rail_to_conv: &cycles.rail_to_conv,
            project: self,
            nets: &nets,
            net_names_by_id: &net_names_by_id,
            rail_driven: &rail_driven,
            rail_sources: &rail_sources,
            power_symbols_by_rail: &power_symbols_by_rail,
            rail_loads: &rail_loads,
            rail_converters_out: &rail_converters_out,
            converter_data: &converter_data,
        };
        let mut expanded = BTreeSet::<usize>::new();
        let mut ancestors = BTreeSet::<usize>::new();
        let mut roots = Vec::<PowerTreeNode>::new();

        for &rail_idx in &ordered_rails {
            if !has_upstream_converter.contains(&rail_idx) && !expanded.contains(&rail_idx) {
                roots.push(ctx.expand_rail(rail_idx, &mut ancestors, &mut expanded));
            }
        }
        // Include disconnected cycles and continuations beyond the presentation depth limit.
        for &rail_idx in &ordered_rails {
            if !expanded.contains(&rail_idx) {
                roots.push(ctx.expand_rail(rail_idx, &mut ancestors, &mut expanded));
            }
        }

        // Sort unresolved items canonically and deduplicate identical items.
        unresolved.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| a.rail_name.cmp(&b.rail_name))
                .then_with(|| a.rail.cmp(&b.rail))
                .then_with(|| a.reference.cmp(&b.reference))
                .then_with(|| a.component.cmp(&b.component))
                .then_with(|| a.terminal.cmp(&b.terminal))
                .then_with(|| a.detail.cmp(&b.detail))
        });
        unresolved.dedup();

        let sources: Vec<_> = sources.into_iter().map(|(_, entry)| entry).collect();
        let converters: Vec<_> = converters.into_iter().map(|(_, entry)| entry).collect();
        let loads: Vec<_> = loads.into_iter().map(|(_, entry)| entry).collect();

        // The same waiver-screened findings as the electrical rules check, which lists them per part.
        let ratings = super::voltage_rating::screen(self, revision, &mut super::waivers::Screen::new(self.erc_waivers()));

        let summary = Summary {
            rails: rails.len(),
            converters: converters.len(),
            loads: loads.len(),
            sources: sources.len(),
            reference_nets: reference_nets.len(),
            unresolved: unresolved.len(),
            voltage_warnings: ratings.total_findings,
        };

        Ok(PowerTree {
            version: REPORT_VERSION,
            project: self.id(),
            revision,
            summary,
            roots,
            rails,
            sources,
            converters,
            loads,
            reference_nets,
            unresolved,
            voltage_warnings: ratings.findings.into_iter().map(VoltageWarning::from).collect(),
        })
    }

    /// Require agreement across the net and every assigned class, without implicit precedence.
    fn resolve_net_voltage(&self, net_id: Option<Uuid>) -> NetVoltage {
        let Some(id) = net_id else { return NetVoltage::Missing };
        let Some(record) = self.net_registry.record(id) else { return NetVoltage::Missing };
        let direct = record.authored_intent.working_voltage_view(self, Some(id));
        let mut class_ids = BTreeSet::<Uuid>::new();
        for binding in &record.class_bindings {
            class_ids.insert(binding.class);
        }
        let mut class_views = Vec::<(NetClassRef, WorkingVoltageView)>::new();
        for class_id in class_ids {
            let Some(class) = self.net_classes.get(class_id) else { continue };
            if let Some(view) = class.authored_intent.working_voltage_view(self, None) {
                class_views.push((NetClassRef { id: class.id, name: class.name.clone() }, view));
            }
        }
        if class_views.is_empty() {
            return direct.map_or(NetVoltage::Missing, |view| NetVoltage::Declared { view, source: VoltageSource::AuthoredOnNet });
        }
        let first = direct.as_ref().unwrap_or(&class_views[0].1);
        let self_reference = class_views.iter().any(|(_, v)| v.reference == VoltageReference::Net(id));
        let all_agree = class_views
            .iter()
            .all(|(_, view)| view.magnitude_volts == first.magnitude_volts && view.basis == first.basis && view.reference == first.reference);
        if self_reference || !all_agree {
            let mut classes: Vec<_> = class_views.into_iter().map(|(c, _)| c).collect();
            classes.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
            return NetVoltage::ConflictingClasses { classes, direct: direct.is_some(), self_reference };
        }
        let mut merged_reasons = BTreeSet::<String>::from_iter(first.reasons.iter().cloned());
        for (_, view) in &class_views {
            merged_reasons.extend(view.reasons.iter().cloned());
        }
        let reasons: Vec<_> = merged_reasons.into_iter().collect();
        let view = WorkingVoltageView {
            magnitude_volts: first.magnitude_volts.clone(),
            basis: first.basis,
            reference: first.reference,
            review: if reasons.is_empty() { "current" } else { "needs_review" },
            reasons,
        };
        let mut classes: Vec<_> = class_views.into_iter().map(|(c, _)| c).collect();
        classes.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        let source =
            if direct.is_some() { VoltageSource::AuthoredOnNetAndClasses { classes } } else { VoltageSource::AuthoredOnNetClass { classes } };
        NetVoltage::Declared { view, source }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BipartiteVertex {
    Rail(usize),
    Converter(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisitState {
    Active,
    Finished,
}

#[derive(Clone, Copy)]
enum SccRailOutputs {
    One(usize),
    Multiple,
}

struct PowerCycles {
    conv_to_rail: BTreeSet<(u64, usize)>,
    rail_to_conv: BTreeSet<(usize, u64)>,
}

/// Partition the complete rail/converter bipartite graph into strongly connected components
/// (retaining direct self-loop edges) and return each vertex's SCC id plus the set of SCCs
/// containing at least two distinct rails.
fn compute_multi_rail_sccs(
    ordered_rails: &[usize],
    has_upstream_converter: &BTreeSet<usize>,
    rail_converters_out: &BTreeMap<usize, Vec<u64>>,
    converter_data: &BTreeMap<u64, ConverterEdges>,
) -> (BTreeMap<BipartiteVertex, usize>, BTreeSet<usize>) {
    let mut next_index = 0usize;
    let mut index_of = BTreeMap::<BipartiteVertex, usize>::new();
    let mut lowlink = BTreeMap::<BipartiteVertex, usize>::new();
    let mut on_stack = BTreeSet::<BipartiteVertex>::new();
    let mut tarjan_stack = Vec::<BipartiteVertex>::new();
    let mut scc_of = BTreeMap::<BipartiteVertex, usize>::new();
    let mut multi_rail_sccs = BTreeSet::<usize>::new();
    let mut next_scc_id = 0usize;

    let start_order = ordered_rails
        .iter()
        .copied()
        .filter(|r| !has_upstream_converter.contains(r))
        .chain(ordered_rails.iter().copied().filter(|r| has_upstream_converter.contains(r)));

    for start_rail in start_order {
        let root = BipartiteVertex::Rail(start_rail);
        if index_of.contains_key(&root) {
            continue;
        }
        let idx = next_index;
        next_index += 1;
        index_of.insert(root, idx);
        lowlink.insert(root, idx);
        tarjan_stack.push(root);
        on_stack.insert(root);
        let mut call_stack: Vec<(BipartiteVertex, usize)> = vec![(root, 0)];

        while let Some((vertex, next_edge)) = call_stack.last_mut() {
            let vertex = *vertex;
            let edge_idx = *next_edge;
            let next_v = match vertex {
                BipartiteVertex::Rail(rail_idx) => {
                    rail_converters_out.get(&rail_idx).and_then(|v| v.get(edge_idx)).copied().map(BipartiteVertex::Converter)
                }
                BipartiteVertex::Converter(conv_ord) => {
                    converter_data.get(&conv_ord).and_then(|e| e.out_rails.get(edge_idx)).copied().map(BipartiteVertex::Rail)
                }
            };

            if let Some(next_v) = next_v {
                *next_edge += 1;
                match index_of.entry(next_v) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let next_idx = next_index;
                        next_index += 1;
                        entry.insert(next_idx);
                        lowlink.insert(next_v, next_idx);
                        tarjan_stack.push(next_v);
                        on_stack.insert(next_v);
                        call_stack.push((next_v, 0));
                    }
                    std::collections::btree_map::Entry::Occupied(entry) if on_stack.contains(&next_v) => {
                        let next_idx = *entry.get();
                        if let Some(low) = lowlink.get_mut(&vertex) {
                            *low = (*low).min(next_idx);
                        }
                    }
                    std::collections::btree_map::Entry::Occupied(_) => {}
                }
            } else {
                call_stack.pop();
                let v_low = lowlink[&vertex];
                if let Some(&(parent, _)) = call_stack.last()
                    && let Some(p_low) = lowlink.get_mut(&parent)
                {
                    *p_low = (*p_low).min(v_low);
                }
                if v_low == index_of[&vertex] {
                    let scc_id = next_scc_id;
                    next_scc_id += 1;
                    let mut rail_count = 0usize;
                    while let Some(w) = tarjan_stack.pop() {
                        on_stack.remove(&w);
                        scc_of.insert(w, scc_id);
                        if matches!(w, BipartiteVertex::Rail(_)) {
                            rail_count += 1;
                        }
                        if w == vertex {
                            break;
                        }
                    }
                    if rail_count >= 2 {
                        multi_rail_sccs.insert(scc_id);
                    }
                }
            }
        }
    }

    (scc_of, multi_rail_sccs)
}

/// Detect directed multi-rail cycles on the full rail/converter bipartite graph
/// independently of presentation depth truncation, converter ordering, or direct self-loops.
fn detect_power_cycles(
    project: &Project,
    nets: &[NetInfo],
    ordered_rails: &[usize],
    has_upstream_converter: &BTreeSet<usize>,
    rail_converters_out: &BTreeMap<usize, Vec<u64>>,
    converter_data: &BTreeMap<u64, ConverterEdges>,
    unresolved: &mut Vec<UnresolvedItem>,
) -> PowerCycles {
    let mut cycle_conv_to_rail = BTreeSet::<(u64, usize)>::new();
    let mut cycle_rail_to_conv = BTreeSet::<(usize, u64)>::new();

    let (scc_of, multi_rail_sccs) = compute_multi_rail_sccs(ordered_rails, has_upstream_converter, rail_converters_out, converter_data);
    if multi_rail_sccs.is_empty() {
        return PowerCycles { conv_to_rail: cycle_conv_to_rail, rail_to_conv: cycle_rail_to_conv };
    }

    let mut conv_scc_outputs = BTreeMap::<u64, SccRailOutputs>::new();
    for (&conv_ord, edges) in converter_data {
        let Some(&conv_scc) = scc_of.get(&BipartiteVertex::Converter(conv_ord)) else { continue };
        if !multi_rail_sccs.contains(&conv_scc) {
            continue;
        }
        for &out_idx in &edges.out_rails {
            if scc_of.get(&BipartiteVertex::Rail(out_idx)) == Some(&conv_scc) {
                conv_scc_outputs
                    .entry(conv_ord)
                    .and_modify(|existing| {
                        if matches!(*existing, SccRailOutputs::One(first) if first != out_idx) {
                            *existing = SccRailOutputs::Multiple;
                        }
                    })
                    .or_insert(SccRailOutputs::One(out_idx));
            }
        }
    }

    let same_multi_rail_scc = |u: BipartiteVertex, v: BipartiteVertex| -> bool {
        match (scc_of.get(&u), scc_of.get(&v)) {
            (Some(&su), Some(&sv)) => su == sv && multi_rail_sccs.contains(&su),
            _ => false,
        }
    };
    let conv_reaches_other_rail_in_scc = |conv_ord: u64, rail_idx: usize| -> bool {
        match conv_scc_outputs.get(&conv_ord) {
            Some(SccRailOutputs::Multiple) => true,
            Some(SccRailOutputs::One(first)) => *first != rail_idx,
            None => false,
        }
    };

    let mut state = BTreeMap::<BipartiteVertex, VisitState>::new();

    let start_order = ordered_rails
        .iter()
        .copied()
        .filter(|r| !has_upstream_converter.contains(r))
        .chain(ordered_rails.iter().copied().filter(|r| has_upstream_converter.contains(r)));

    for start_rail in start_order {
        let root = BipartiteVertex::Rail(start_rail);
        if state.contains_key(&root) {
            continue;
        }
        state.insert(root, VisitState::Active);
        let mut stack: Vec<(BipartiteVertex, Option<usize>, usize)> = vec![(root, None, 0)];
        while let Some((vertex, parent_rail, next_edge)) = stack.last_mut() {
            let vertex = *vertex;
            let parent_rail = *parent_rail;
            let edge_idx = *next_edge;
            *next_edge += 1;

            match vertex {
                BipartiteVertex::Rail(rail_idx) => {
                    let neighbors = rail_converters_out.get(&rail_idx).map(Vec::as_slice).unwrap_or(&[]);
                    if let Some(&conv_ord) = neighbors.get(edge_idx) {
                        let next_v = BipartiteVertex::Converter(conv_ord);
                        match state.get(&next_v) {
                            Some(VisitState::Active) | Some(VisitState::Finished) => {
                                // Only edges inside a multi-rail SCC whose converter can reach another
                                // rail in that SCC close a multi-rail cycle (not a direct self-loop).
                                if same_multi_rail_scc(vertex, next_v) && conv_reaches_other_rail_in_scc(conv_ord, rail_idx) {
                                    cycle_rail_to_conv.insert((rail_idx, conv_ord));
                                    if let Some(part) = project.components.get(&conv_ord) {
                                        let net = &nets[rail_idx];
                                        unresolved.push(UnresolvedItem {
                                            kind: UnresolvedKind::PowerCycle,
                                            rail: Some(net.rail_key.clone()),
                                            rail_name: Some(net.name.clone()),
                                            component: Some(part.id()),
                                            reference: Some(part.reference().to_owned()),
                                            terminal: None,
                                            reasons: Vec::new(),
                                            detail: format!("Converter {} closes a power cycle through {}.", part.reference(), net.name),
                                        });
                                    }
                                }
                            }
                            None => {
                                state.insert(next_v, VisitState::Active);
                                stack.push((next_v, Some(rail_idx), 0));
                            }
                        }
                    } else {
                        stack.pop();
                        state.insert(vertex, VisitState::Finished);
                    }
                }
                BipartiteVertex::Converter(conv_ord) => {
                    let neighbors = converter_data.get(&conv_ord).map(|e| e.out_rails.as_slice()).unwrap_or(&[]);
                    if let Some(&out_idx) = neighbors.get(edge_idx) {
                        // Direct self-loops (rail -> converter -> same rail) are reported as SelfLoopConverter.
                        if Some(out_idx) == parent_rail {
                            continue;
                        }
                        let next_v = BipartiteVertex::Rail(out_idx);
                        match state.get(&next_v) {
                            Some(VisitState::Active) => {
                                if same_multi_rail_scc(vertex, next_v) {
                                    cycle_conv_to_rail.insert((conv_ord, out_idx));
                                    if let Some(part) = project.components.get(&conv_ord) {
                                        let target = &nets[out_idx];
                                        let from_name = parent_rail.map_or("", |r| nets[r].name.as_str());
                                        unresolved.push(UnresolvedItem {
                                            kind: UnresolvedKind::PowerCycle,
                                            rail: Some(target.rail_key.clone()),
                                            rail_name: Some(target.name.clone()),
                                            component: Some(part.id()),
                                            reference: Some(part.reference().to_owned()),
                                            terminal: None,
                                            reasons: Vec::new(),
                                            detail: format!(
                                                "Converter {} creates a power cycle from {} back to {}.",
                                                part.reference(),
                                                from_name,
                                                target.name
                                            ),
                                        });
                                    }
                                }
                            }
                            Some(VisitState::Finished) => {
                                // A finished output rail is a forward/cross edge to an already-expanded
                                // descendant (not an active ancestor of `parent_rail`); real multi-rail
                                // feedback is recorded on the active back-edge or rail->converter edge.
                            }
                            None => {
                                state.insert(next_v, VisitState::Active);
                                stack.push((next_v, None, 0));
                            }
                        }
                    } else {
                        stack.pop();
                        state.insert(vertex, VisitState::Finished);
                    }
                }
            }
        }
    }

    PowerCycles { conv_to_rail: cycle_conv_to_rail, rail_to_conv: cycle_rail_to_conv }
}

/// Borrowed state for deterministic DFS tree expansion.
struct TreeBuildContext<'a> {
    expanded_converters: BTreeSet<u64>,
    cycle_conv_to_rail: &'a BTreeSet<(u64, usize)>,
    cycle_rail_to_conv: &'a BTreeSet<(usize, u64)>,
    project: &'a Project,
    nets: &'a [NetInfo],
    net_names_by_id: &'a BTreeMap<Uuid, String>,
    rail_driven: &'a BTreeMap<usize, bool>,
    rail_sources: &'a BTreeMap<usize, Vec<(u64, NodeComponent)>>,
    power_symbols_by_rail: &'a BTreeMap<usize, Vec<PowerSymbolEntry>>,
    rail_loads: &'a BTreeMap<usize, Vec<(u64, NodeComponent)>>,
    rail_converters_out: &'a BTreeMap<usize, Vec<u64>>,
    converter_data: &'a BTreeMap<u64, ConverterEdges>,
}

impl TreeBuildContext<'_> {
    fn expand_rail(&mut self, rail_idx: usize, ancestors: &mut BTreeSet<usize>, expanded: &mut BTreeSet<usize>) -> PowerTreeNode {
        let net = &self.nets[rail_idx];
        let voltage = net.voltage.to_info(self.net_names_by_id);
        let driven = self.rail_driven.get(&rail_idx).copied().unwrap_or(false);

        ancestors.insert(rail_idx);
        expanded.insert(rail_idx);

        let sources = self.rail_sources.get(&rail_idx).map(|list| list.iter().map(|(_, s)| s.clone()).collect()).unwrap_or_default();
        let power_symbols = self.power_symbols_by_rail.get(&rail_idx).cloned().unwrap_or_default();
        let loads = self.rail_loads.get(&rail_idx).map(|list| list.iter().map(|(_, l)| l.clone()).collect()).unwrap_or_default();

        let mut converters = Vec::new();
        if let Some(conv_ordinals) = self.rail_converters_out.get(&rail_idx) {
            for &conv_ord in conv_ordinals {
                let Some(part) = self.project.components.get(&conv_ord) else { continue };
                let Some(edges) = self.converter_data.get(&conv_ord) else { continue };
                let input_terminals = edges.in_by_rail.get(&rail_idx).cloned().unwrap_or_default();
                let mut output_terminals = Vec::new();
                let mut outputs = Vec::new();
                let shared_reference = !self.expanded_converters.insert(conv_ord);
                let branch_cycle = self.cycle_rail_to_conv.contains(&(rail_idx, conv_ord));
                let downstream = if shared_reference { &[][..] } else { edges.out_rails.as_slice() };
                for &out_idx in downstream {
                    if let Some(pins) = edges.out_by_rail.get(&out_idx) {
                        output_terminals.extend(pins.iter().cloned());
                    }
                    if out_idx == rail_idx {
                        continue;
                    }
                    if ancestors.contains(&out_idx) || self.cycle_conv_to_rail.contains(&(conv_ord, out_idx)) {
                        outputs.push(self.stub_node(out_idx, true, false));
                    } else if expanded.contains(&out_idx) || ancestors.len() >= 8 {
                        // Four JSON containers per hop. Link by rail key well below the live
                        // decoder's 128-level limit; unvisited targets expand as separate roots.
                        outputs.push(self.stub_node(out_idx, false, true));
                    } else {
                        outputs.push(self.expand_rail(out_idx, ancestors, expanded));
                    }
                }
                converters.push(ConverterBranch {
                    component: part.id(),
                    reference: part.reference().to_owned(),
                    value: part.value().to_owned(),
                    do_not_populate: part.metadata.attributes.do_not_populate,
                    cycle: branch_cycle,
                    shared_reference,
                    input_terminals,
                    output_terminals,
                    outputs,
                });
            }
        }

        ancestors.remove(&rail_idx);

        PowerTreeNode {
            rail: net.rail_key.clone(),
            net_id: net.net_id,
            name: net.name.clone(),
            voltage,
            voltage_status: net.voltage.status(),
            driven,
            cycle: false,
            shared_reference: false,
            sources,
            power_symbols,
            loads,
            converters,
        }
    }

    fn stub_node(&self, rail_idx: usize, cycle: bool, shared_reference: bool) -> PowerTreeNode {
        let net = &self.nets[rail_idx];
        PowerTreeNode {
            rail: net.rail_key.clone(),
            net_id: net.net_id,
            name: net.name.clone(),
            voltage: net.voltage.to_info(self.net_names_by_id),
            voltage_status: net.voltage.status(),
            driven: self.rail_driven.get(&rail_idx).copied().unwrap_or(false),
            cycle,
            shared_reference,
            sources: Vec::new(),
            power_symbols: Vec::new(),
            loads: Vec::new(),
            converters: Vec::new(),
        }
    }
}

/// Convert a pinned library `SupplyRange` to the report's exact-decimal representation.
fn supply_range_info(range: &SupplyRange) -> Option<SupplyRangeInfo> {
    let to_qty = |value: &PartValue| match value {
        PartValue::Quantity { value, unit } => Some(VoltageQuantity { value: value.clone(), unit: unit.clone() }),
        _ => None,
    };
    let supply_min = range.supply_min.as_ref().and_then(to_qty);
    let supply_max = range.supply_max.as_ref().and_then(to_qty);
    (supply_min.is_some() || supply_max.is_some()).then_some(SupplyRangeInfo { supply_min, supply_max })
}

fn terminal_pin(pin: &NetPin) -> TerminalPin {
    TerminalPin {
        terminal: pin.terminal.clone(),
        name: pin.name.clone(),
        electrical_type: pin.electrical_type,
        supply_range: pin.supply_range.clone(),
    }
}

fn rail_terminal_pin(rail_key: &str, pin: &NetPin) -> RailTerminalPin {
    RailTerminalPin {
        rail: rail_key.to_owned(),
        terminal: pin.terminal.clone(),
        name: pin.name.clone(),
        electrical_type: pin.electrical_type,
        supply_range: pin.supply_range.clone(),
    }
}

/// Produce a stable, collision-free rail key independent of connectivity traversal order.
fn unique_rail_key(net_id: Option<Uuid>, pins: &[NetPin], name: &str, used: &mut BTreeSet<String>) -> String {
    let base = if let Some(id) = net_id {
        id.to_string()
    } else if let Some(first) = pins.first() {
        format!("derived:component-{}:{}", first.component_ordinal, first.terminal)
    } else {
        format!("derived:net:{name}")
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}#{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

impl Session {
    /// Answer `schematic.power_tree` for the open project without changing revision or history.
    pub(crate) fn power_tree_reply(&self) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let tree = project.power_tree(self.revision()).map_err(CommandError::Unavailable)?;
        Ok(json!({"revision": self.revision(), "power_tree": tree}))
    }
}

#[cfg(test)]
mod tests;
