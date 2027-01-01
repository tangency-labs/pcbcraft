//! Consumer input-voltage range ERC rule.
//!
//! Compares each populated consumer's (`LoadEntry` and `ConverterEntry` input) `power_in`
//! terminal supply bounds (`supply_min`, `supply_max` from pinned library `terminal_ratings`)
//! and optional typed UVLO threshold (`pcbcraft:uvlo` from selected MPN specification or generic
//! `fixed_parameters`) against the connected rail's valid, return-referenced DC working voltage.
//!
//! Inclusive bounds pass (`supply_min <= rail_voltage <= supply_max` and `rail_voltage >= uvlo`).
//! Missing, stale, AC, conflicting, or unreferenced rail voltages and missing supply bounds are
//! reported explicitly in `not_checked` and never silently pass.

use super::{
    power_tree::{PowerTree, Rail, RailTerminalPin, SupplyRangeInfo, VoltageInfo, VoltageRefInfo, VoltageStatus},
    waivers::{self, Screen},
};
use crate::{
    PartInstance, Project, SheetTarget,
    library::parts::{Value, compare_decimal, decimal as is_canonical_decimal, display_quantity},
    no_connect::Appearance,
    part_instances::Selection,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Stable ERC rule identifier for consumer supply input-voltage ranges.
pub const RULE_ID: &str = "supply_range";
/// Finding rule key when rail voltage exceeds `supply_max`.
pub const SUPPLY_ABOVE_MAX: &str = "supply_above_max";
/// Finding rule key when rail voltage is below `supply_min`.
pub const SUPPLY_BELOW_MIN: &str = "supply_below_min";
/// Finding rule key when rail voltage is below typed `pcbcraft:uvlo`.
pub const SUPPLY_BELOW_UVLO: &str = "supply_below_uvlo";
/// Standard part-category field ID for an optional input UVLO threshold in volts (`V`).
pub const UVLO_FIELD: &str = "pcbcraft:uvlo";

const MAX_LISTED: usize = 256;

/// Consumer terminal identity on a supply input-range finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Consumer {
    pub component: String,
    pub reference: String,
    pub value: String,
    /// `"load"` or `"converter_input"`.
    pub role: &'static str,
    pub terminal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Rail identity and stated voltage on a supply input-range finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RailInfo {
    pub rail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_id: Option<Uuid>,
    pub name: String,
    pub voltage_volts: String,
}

/// One consumer terminal whose connected rail voltage violates `supply_min`, `supply_max`, or `pcbcraft:uvlo`.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    /// `supply_above_max`, `supply_below_min`, or `supply_below_uvlo`.
    pub rule: &'static str,
    pub severity: &'static str,
    pub consumer: Consumer,
    pub rail: RailInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supply_range: Option<SupplyRangeInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uvlo_volts: Option<String>,
    /// The violated bound value in canonical volts.
    pub bound_volts: String,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Why a consumer terminal could not be checked against its rail voltage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    PowerTreeUnavailable,
    DoNotPopulate,
    MissingSupplyRange,
    InvalidSupplyRange,
    InvalidUvlo,
    AmbiguousMultiRailUvlo,
    MissingRailVoltage,
    ConflictingRailVoltage,
    ConflictingReferenceVoltage,
    RailVoltageNeedsReview,
    RailVoltageNotDc,
    RailVoltageNotToReturn,
}

/// One consumer terminal that could not be compared with its rail voltage.
#[derive(Clone, Debug, Serialize)]
pub struct NotChecked {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail_name: Option<String>,
    pub reason: Reason,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified supply input-range report.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub total_within_range: usize,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    #[serde(skip)]
    pub total_errors: usize,
    pub not_checked: Vec<NotChecked>,
    pub total_not_checked: usize,
    pub truncated: bool,
}

/// Whether a referenced net is an acceptable 0 V / unstated return for comparing rail voltage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReturnState {
    Unstated,
    Zero,
    Conflicting,
    Invalid,
}

enum UvloLookup {
    Missing,
    Invalid(&'static str),
    Value(String),
}

fn lookup_uvlo(part: &PartInstance) -> UvloLookup {
    let Some(selection) = part.part.as_ref() else {
        return UvloLookup::Missing;
    };
    lookup_uvlo_selection(selection)
}

fn lookup_uvlo_selection(selection: &Selection) -> UvloLookup {
    let value = match &selection.manufacturer {
        Some(manufacturer) => manufacturer.specifications.get(UVLO_FIELD),
        None => selection.resolved.definition.fixed_parameters.get(UVLO_FIELD),
    };
    let Some(value) = value else {
        return UvloLookup::Missing;
    };
    let Value::Quantity { value, unit } = value else {
        return UvloLookup::Invalid("expected a voltage quantity in V");
    };
    if unit != "V" {
        return UvloLookup::Invalid("expected unit V");
    }
    if !is_canonical_decimal(value) {
        return UvloLookup::Invalid("value is not a canonical decimal");
    }
    UvloLookup::Value(value.clone())
}

/// Evaluate consumer input-voltage ranges and UVLO thresholds. Read-only.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// Evaluate consumer input-voltage ranges and UVLO thresholds, applying `screen`. Read-only.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let mut report = Report {
        project: project.id(),
        revision,
        total_within_range: 0,
        findings: Vec::new(),
        total_findings: 0,
        total_errors: 0,
        not_checked: Vec::new(),
        total_not_checked: 0,
        truncated: false,
    };

    let tree = match project.power_tree(revision) {
        Ok(tree) => tree,
        Err(err) => {
            push_not_checked(&mut report, || NotChecked {
                component: None,
                reference: None,
                terminal: None,
                rail: None,
                rail_name: None,
                reason: Reason::PowerTreeUnavailable,
                message: format!("Supply input ranges not checked: {err}"),
                appearances: Vec::new(),
            });
            return report;
        }
    };

    evaluate_tree(project, &tree, screen, &mut report);
    report.truncated = report.total_findings > report.findings.len() || report.total_not_checked > report.not_checked.len();
    report
}

/// Count one unchecked input, and describe it only while the list has room: finding a pin's places walks every sheet.
fn push_not_checked(report: &mut Report, item: impl FnOnce() -> NotChecked) {
    report.total_not_checked += 1;
    if report.not_checked.len() < MAX_LISTED {
        report.not_checked.push(item());
    }
}

/// Classify referenced nets, including those without power pins. Only a genuinely missing
/// declaration is unstated: a conflict also lacks a voltage value but cannot serve as a return.
fn return_states(tree: &PowerTree) -> HashMap<Uuid, ReturnState> {
    let mut states = HashMap::new();
    let classify = |status, voltage: Option<&VoltageInfo>| match (status, voltage) {
        (VoltageStatus::Missing, None) => ReturnState::Unstated,
        (VoltageStatus::Declared, Some(v)) if v.is_current_zero_dc_earth() => ReturnState::Zero,
        (VoltageStatus::ConflictingClasses, _) => ReturnState::Conflicting,
        _ => ReturnState::Invalid,
    };
    for r in &tree.reference_nets {
        if let Some(id) = r.net_id {
            states.insert(id, classify(r.voltage_status, r.voltage.as_ref()));
        }
    }
    for r in &tree.rails {
        if let Some(id) = r.net_id {
            states.entry(id).or_insert_with(|| classify(r.voltage_status, r.voltage.as_ref()));
        }
    }
    states
}

/// Accept current DC declarations relative to Earth, an unstated reference or a verified zero.
/// Report rail and reference conflicts separately before comparing any consumer bounds.
fn valid_rail_voltage<'a>(rail: &'a Rail, returns: &HashMap<Uuid, ReturnState>) -> Result<&'a str, Reason> {
    match rail.voltage_status {
        VoltageStatus::Missing => return Err(Reason::MissingRailVoltage),
        VoltageStatus::ConflictingClasses => return Err(Reason::ConflictingRailVoltage),
        VoltageStatus::Declared => {}
    }
    let Some(voltage) = rail.voltage.as_ref() else {
        return Err(Reason::MissingRailVoltage);
    };
    if voltage.review != "current" {
        return Err(Reason::RailVoltageNeedsReview);
    }
    if voltage.basis != "dc" {
        return Err(Reason::RailVoltageNotDc);
    }
    match &voltage.reference {
        VoltageRefInfo::Earth => {}
        VoltageRefInfo::Net { net, .. } => match returns.get(net) {
            Some(ReturnState::Unstated | ReturnState::Zero) => {}
            Some(ReturnState::Conflicting) => return Err(Reason::ConflictingReferenceVoltage),
            Some(ReturnState::Invalid) | None => return Err(Reason::RailVoltageNotToReturn),
        },
    }
    if !is_canonical_decimal(&voltage.magnitude.value) {
        return Err(Reason::MissingRailVoltage);
    }
    Ok(voltage.magnitude.value.as_str())
}

fn pin_appearances(project: &Project, component_ordinal: u64, terminal: &str) -> Vec<Appearance> {
    let mut out = Vec::new();
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        let Some(view) = project.for_sheet(target) else { continue };
        for symbol in view.symbols().iter().filter(|s| s.component == component_ordinal) {
            for (term, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                if term.number() == terminal {
                    out.push(Appearance { sheet: target, symbol: symbol.id(), at });
                }
            }
        }
    }
    if out.is_empty() { super::voltage_rating::appearances(project, component_ordinal) } else { out }
}

fn terminal_label(reference: &str, terminal: &str, name: Option<&str>) -> String {
    match name {
        Some(name) if !name.is_empty() => format!("{reference} pin {terminal} ({name})"),
        _ => format!("{reference} pin {terminal}"),
    }
}

struct ConsumerEntry<'a> {
    comp_id: &'a str,
    reference: &'a str,
    value: &'a str,
    dnp: bool,
    role: &'static str,
    input_rail_count: usize,
    terminals: &'a [RailTerminalPin],
}

/// Compare populated non-return inputs against usable rail voltages. Report ambiguous part-level
/// UVLO separately so it does not suppress per-pin bounds, and screen violations for waivers.
fn evaluate_tree(project: &Project, tree: &PowerTree, screen: &mut Screen, report: &mut Report) {
    let parts_by_id: HashMap<String, &PartInstance> = project.components().map(|part| (part.id(), part)).collect();
    let rails_by_key: BTreeMap<&str, &Rail> = tree.rails.iter().map(|r| (r.rail.as_str(), r)).collect();
    let returns = return_states(tree);
    // A declared ground return is neither a supply input to compare nor a second supply for UVLO.
    let return_rails = tree.return_rails();
    let supplies = |rails: &[String]| rails.iter().filter(|rail| !return_rails.contains(rail.as_str())).count();

    let mut entries: Vec<ConsumerEntry<'_>> = Vec::new();
    for load in &tree.loads {
        entries.push(ConsumerEntry {
            comp_id: load.component.as_str(),
            reference: load.reference.as_str(),
            value: load.value.as_str(),
            dnp: load.do_not_populate,
            role: "load",
            input_rail_count: supplies(&load.rails),
            terminals: load.terminals.as_slice(),
        });
    }
    for conv in &tree.converters {
        entries.push(ConsumerEntry {
            comp_id: conv.component.as_str(),
            reference: conv.reference.as_str(),
            value: conv.value.as_str(),
            dnp: conv.do_not_populate,
            role: "converter_input",
            input_rail_count: supplies(&conv.input_rails),
            terminals: conv.input_terminals.as_slice(),
        });
    }

    for ConsumerEntry { comp_id, reference, value, dnp, role, input_rail_count, terminals } in entries {
        let part = parts_by_id.get(comp_id).copied();
        let ordinal = part.map(|p| p.ordinal);

        for pin in terminals.iter().filter(|pin| !return_rails.contains(pin.rail.as_str())) {
            let Some(rail) = rails_by_key.get(pin.rail.as_str()).copied() else {
                continue;
            };
            let pin_apps = || ordinal.map_or_else(Vec::new, |ord| pin_appearances(project, ord, &pin.terminal));
            let label = terminal_label(reference, &pin.terminal, pin.name.as_deref());

            if dnp {
                push_not_checked(report, || NotChecked {
                    component: Some(comp_id.to_owned()),
                    reference: Some(reference.to_owned()),
                    terminal: Some(pin.terminal.clone()),
                    rail: Some(rail.rail.clone()),
                    rail_name: Some(rail.name.clone()),
                    reason: Reason::DoNotPopulate,
                    message: format!("{label} not checked: part is marked do not populate"),
                    appearances: pin_apps(),
                });
                continue;
            }

            let uvlo_state = part.map_or(UvloLookup::Missing, lookup_uvlo);
            let uvlo_volts = match &uvlo_state {
                UvloLookup::Missing => None,
                UvloLookup::Invalid(detail) => {
                    push_not_checked(report, || NotChecked {
                        component: Some(comp_id.to_owned()),
                        reference: Some(reference.to_owned()),
                        terminal: Some(pin.terminal.clone()),
                        rail: Some(rail.rail.clone()),
                        rail_name: Some(rail.name.clone()),
                        reason: Reason::InvalidUvlo,
                        message: format!("{label} not checked: {UVLO_FIELD} is invalid ({detail})"),
                        appearances: pin_apps(),
                    });
                    None
                }
                UvloLookup::Value(v) => {
                    if input_rail_count > 1 {
                        push_not_checked(report, || NotChecked {
                            component: Some(comp_id.to_owned()),
                            reference: Some(reference.to_owned()),
                            terminal: Some(pin.terminal.clone()),
                            rail: Some(rail.rail.clone()),
                            rail_name: Some(rail.name.clone()),
                            reason: Reason::AmbiguousMultiRailUvlo,
                            message: format!(
                                "{label} not checked for UVLO: {reference} draws from {input_rail_count} rails, so {UVLO_FIELD} cannot be assigned to rail {}",
                                rail.name
                            ),
                            appearances: pin_apps(),
                        });
                        None
                    } else {
                        Some(v.as_str())
                    }
                }
            };

            let supply_range = pin.supply_range.as_ref();
            if supply_range.is_none() && uvlo_volts.is_none() {
                if !matches!(uvlo_state, UvloLookup::Invalid(_) | UvloLookup::Value(_)) {
                    push_not_checked(report, || NotChecked {
                        component: Some(comp_id.to_owned()),
                        reference: Some(reference.to_owned()),
                        terminal: Some(pin.terminal.clone()),
                        rail: Some(rail.rail.clone()),
                        rail_name: Some(rail.name.clone()),
                        reason: Reason::MissingSupplyRange,
                        message: format!("{label} on rail {} not checked: no supply_min, supply_max, or {UVLO_FIELD}", rail.name),
                        appearances: pin_apps(),
                    });
                }
                continue;
            }

            if let Some(range) = supply_range {
                let min_bad = range.supply_min.as_ref().is_some_and(|v| v.unit != "V" || !is_canonical_decimal(&v.value));
                let max_bad = range.supply_max.as_ref().is_some_and(|v| v.unit != "V" || !is_canonical_decimal(&v.value));
                if min_bad || max_bad || (range.supply_min.is_none() && range.supply_max.is_none()) {
                    push_not_checked(report, || NotChecked {
                        component: Some(comp_id.to_owned()),
                        reference: Some(reference.to_owned()),
                        terminal: Some(pin.terminal.clone()),
                        rail: Some(rail.rail.clone()),
                        rail_name: Some(rail.name.clone()),
                        reason: Reason::InvalidSupplyRange,
                        message: format!("{label} on rail {} not checked: invalid supply_range bounds", rail.name),
                        appearances: pin_apps(),
                    });
                    continue;
                }
            }

            let rail_volts = match valid_rail_voltage(rail, &returns) {
                Ok(v) => v,
                Err(reason) => {
                    let why = match reason {
                        Reason::MissingRailVoltage => "rail voltage is not stated",
                        Reason::ConflictingRailVoltage => "rail has conflicting class working voltages",
                        Reason::ConflictingReferenceVoltage => "reference net has conflicting working voltages",
                        Reason::RailVoltageNeedsReview => "rail working voltage needs review",
                        Reason::RailVoltageNotDc => "rail working voltage is not DC",
                        Reason::RailVoltageNotToReturn => "rail working voltage is not referenced to earth or a 0 V return",
                        _ => "rail voltage unavailable",
                    };
                    push_not_checked(report, || NotChecked {
                        component: Some(comp_id.to_owned()),
                        reference: Some(reference.to_owned()),
                        terminal: Some(pin.terminal.clone()),
                        rail: Some(rail.rail.clone()),
                        rail_name: Some(rail.name.clone()),
                        reason,
                        message: format!("{label} on rail {} not checked: {why}", rail.name),
                        appearances: pin_apps(),
                    });
                    continue;
                }
            };

            let mut violated = false;
            let rail_disp = display_quantity(rail_volts, "V");

            let mut emit = |rule: &'static str, bound_volts: &str, message: String| {
                violated = true;
                let key = format!("{rule}/{comp_id}/{}/{}", pin.terminal, rail.rail);
                let circuit = || {
                    vec![rule.to_owned(), comp_id.to_owned(), pin.terminal.clone(), rail.rail.clone(), rail_volts.to_owned(), bound_volts.to_owned()]
                };
                let build = || Finding {
                    key: key.clone(),
                    rule,
                    severity: "error",
                    consumer: Consumer {
                        component: comp_id.to_owned(),
                        reference: reference.to_owned(),
                        value: value.to_owned(),
                        role,
                        terminal: pin.terminal.clone(),
                        name: pin.name.clone(),
                    },
                    rail: RailInfo { rail: rail.rail.clone(), net_id: rail.net_id, name: rail.name.clone(), voltage_volts: rail_volts.to_owned() },
                    supply_range: supply_range.cloned(),
                    uvlo_volts: uvlo_volts.map(str::to_owned),
                    bound_volts: bound_volts.to_owned(),
                    message: message.clone(),
                    appearances: pin_apps(),
                };
                if !screen.covers(&key, None, circuit, || waivers::Finding::SupplyRange(build())) {
                    report.total_findings += 1;
                    report.total_errors += 1;
                    if report.findings.len() < MAX_LISTED {
                        report.findings.push(build());
                    }
                }
            };

            if let Some(max) = supply_range.and_then(|r| r.supply_max.as_ref())
                && compare_decimal(rail_volts, &max.value).is_gt()
            {
                let max_disp = display_quantity(&max.value, "V");
                let msg = format!("{label}: supply_max {max_disp} is below rail {} stated {rail_disp}", rail.name);
                emit(SUPPLY_ABOVE_MAX, &max.value, msg);
            }

            if let Some(min) = supply_range.and_then(|r| r.supply_min.as_ref())
                && compare_decimal(rail_volts, &min.value).is_lt()
            {
                let min_disp = display_quantity(&min.value, "V");
                let msg = format!("{label}: supply_min {min_disp} is above rail {} stated {rail_disp}", rail.name);
                emit(SUPPLY_BELOW_MIN, &min.value, msg);
            }

            if let Some(uvlo) = uvlo_volts
                && compare_decimal(rail_volts, uvlo).is_lt()
            {
                let uvlo_disp = display_quantity(uvlo, "V");
                let msg = format!("{label}: rail {} stated {rail_disp} is below UVLO {uvlo_disp}", rail.name);
                emit(SUPPLY_BELOW_UVLO, uvlo, msg);
            }

            if !violated {
                report.total_within_range += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests;
