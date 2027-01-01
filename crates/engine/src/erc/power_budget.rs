//! Power rail current budget ERC rule.
//!
//! Compares the exact decimal sum of stated load currents (`pcbcraft:load-current`) on each
//! unambiguous power rail against the single source or converter's stated rated output current
//! (`pcbcraft:rated-output-current`). Values resolve from the selected manufacturer part's
//! specifications first, falling back to the generic part's `fixed_parameters` when no MPN is
//! selected. Instance requirements and net electrical-intent `current_a` targets are never used.
//!
//! Each populated consumer (including downstream converters) is counted once per unambiguous rail
//! regardless of how many `power_in` pins it connects to that rail. Missing, invalid, multi-source,
//! multi-rail-source, or unallocatable multi-rail-consumer data is reported explicitly in
//! `not_checked` and never treated as 0 A or silently passed.

use super::{
    power_tree::PowerTree,
    voltage_rating::{appearances, decimal},
    waivers::{self, Screen},
};
use crate::{
    PartInstance, Project,
    library::parts::{Value, display_quantity},
    no_connect::Appearance,
    part_instances::Selection,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Stable ERC rule identifier for rail current budgets.
pub const RULE_ID: &str = "power_budget";
/// Standard part-category field ID for a source or regulator's rated output current (> 0 A).
pub const RATED_OUTPUT_CURRENT_FIELD: &str = "pcbcraft:rated-output-current";
/// Standard part-category field ID for a consumer's stated load draw (>= 0 A).
pub const LOAD_CURRENT_FIELD: &str = "pcbcraft:load-current";
/// Default warning threshold percentage of rated output current.
pub const DEFAULT_MARGIN_PERCENT: u8 = 80;

const MAX_LISTED: usize = 256;
const PLACES: usize = 18;

/// One populated consumer contributing to a rail's current sum.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Contributor {
    pub component: String,
    pub reference: String,
    /// `"load"` or `"converter_input"`.
    pub role: &'static str,
    pub load_current_amps: String,
}

/// One rail whose total load current exceeds the configured margin or 100% of its source's rating.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    /// `"error"` when load_sum > 100% of rated; `"warning"` when > margin% through 100%.
    pub severity: &'static str,
    pub rail: String,
    pub rail_name: String,
    pub source: String,
    pub source_reference: String,
    pub rated_output_amps: String,
    pub load_sum_amps: String,
    pub margin_percent: u8,
    /// Percentage text to one decimal (e.g. `"120"`, `"85"`, `"80.5"`, or `">100"` just above a whole percent).
    pub percent: String,
    pub contributors: Vec<Contributor>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dnp_excluded: Vec<String>,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Why a rail could not be checked for current budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    PowerTreeUnavailable,
    MissingSource,
    MultipleSources,
    MultiRailSource,
    MissingRatedOutputCurrent,
    InvalidRatedOutputCurrent,
    MissingLoadCurrent,
    InvalidLoadCurrent,
    UnallocatableMultiRailConsumer,
    OutOfRange,
}

/// One rail whose current budget could not be verified.
#[derive(Clone, Debug, Serialize)]
pub struct NotChecked {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub reason: Reason,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified rail current budget report.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub margin_percent: u8,
    pub total_within_budget: usize,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    #[serde(skip)]
    pub total_errors: usize,
    pub not_checked: Vec<NotChecked>,
    pub total_not_checked: usize,
    pub truncated: bool,
}

/// Resolve a typed current field from a part selection: selected MPN specification first,
/// falling back to the generic part's `fixed_parameters` only when no MPN is selected.
enum FieldLookup {
    Missing,
    Invalid(&'static str),
    Value(i128, String),
}

/// An instance without a pinned part has no stated current. Otherwise resolve its selection,
/// requiring a positive rating for a driver but allowing a stated zero for a load.
fn lookup_current(part: &PartInstance, field: &str, require_positive: bool) -> FieldLookup {
    let Some(selection) = part.part.as_ref() else {
        return FieldLookup::Missing;
    };
    lookup_current_selection(selection, field, require_positive)
}

/// Read only the selected MPN's specifications, or the generic fixed fields if no MPN is
/// selected. Distinguish an absent field from a wrong unit, unrepresentable value or bad sign.
fn lookup_current_selection(selection: &Selection, field: &str, require_positive: bool) -> FieldLookup {
    let value = match &selection.manufacturer {
        Some(manufacturer) => manufacturer.specifications.get(field),
        None => selection.resolved.definition.fixed_parameters.get(field),
    };
    let Some(value) = value else {
        return FieldLookup::Missing;
    };
    let Value::Quantity { value, unit } = value else {
        return FieldLookup::Invalid("expected a current quantity in A");
    };
    if unit != "A" {
        return FieldLookup::Invalid("expected unit A");
    }
    let Some(q) = quanta(value) else {
        return FieldLookup::Invalid("value is not a representable canonical decimal");
    };
    if require_positive && q <= 0 {
        return FieldLookup::Invalid("rated output current must be greater than 0 A");
    }
    if !require_positive && q < 0 {
        return FieldLookup::Invalid("load current cannot be negative");
    }
    FieldLookup::Value(q, value.clone())
}

/// Convert canonical amps (at most 36 digits, 18 fractional places) to signed attoamps.
/// Reject noncanonical input or a scaled magnitude larger than `i128::MAX` rather than round.
fn quanta(decimal_str: &str) -> Option<i128> {
    if !crate::library::parts::decimal(decimal_str) {
        return None;
    }
    let (negative, digits) = decimal_str.strip_prefix('-').map_or((false, decimal_str), |d| (true, d));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let scaled: i128 = format!("{whole}{fraction:0<PLACES$}").parse().ok()?;
    Some(if negative { -scaled } else { scaled })
}

/// Divide the already checked `100 * sum` by the positive rating, rounding half up to tenths.
/// Use `<` or `>` when rounding would hide which side of a whole percent the share falls on.
fn format_percent(scaled_sum: i128, rated: i128) -> String {
    let whole = scaled_sum / rated;
    let rem = scaled_sum % rated;
    if rem == 0 {
        return whole.to_string();
    }
    // Count carries in (10 * rem + rated / 2) / rated without forming the oversized numerator.
    // Each addition below stays below rated; on a carry subtract the gap instead.
    let gap = rated - rem;
    let mut remainder = rated / 2;
    let mut tenths = 0;
    for _ in 0..10 {
        if remainder >= gap {
            remainder -= gap;
            tenths += 1;
        } else {
            remainder += rem;
        }
    }
    match tenths {
        10 => format!("<{}", whole + 1),
        0 => format!(">{whole}"),
        _ => format!("{whole}.{tenths}"),
    }
}

/// Evaluate rail current budgets with the default 80% margin. Read-only.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, DEFAULT_MARGIN_PERCENT, &mut Screen::default())
}

/// Evaluate rail current budgets with a custom warning margin percentage (`1..=100`). Read-only.
pub(crate) fn screen(project: &Project, revision: u64, margin_percent: u8, screen: &mut Screen) -> Report {
    let margin_percent = margin_percent.clamp(1, 100);
    let mut report = Report {
        project: project.id(),
        revision,
        margin_percent,
        total_within_budget: 0,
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
                rail: None,
                rail_name: None,
                component: None,
                reference: None,
                reason: Reason::PowerTreeUnavailable,
                message: format!("Power budget not checked: {err}"),
                appearances: Vec::new(),
            });
            return report;
        }
    };

    evaluate_tree(project, &tree, margin_percent, screen, &mut report);
    report.truncated = report.total_findings > report.findings.len() || report.total_not_checked > report.not_checked.len();
    report
}

/// Count one unchecked item, and describe it only while the list has room: finding a part's places walks every sheet.
fn push_not_checked(report: &mut Report, item: impl FnOnce() -> NotChecked) {
    report.total_not_checked += 1;
    if report.not_checked.len() < MAX_LISTED {
        report.not_checked.push(item());
    }
}

/// Skip returns and empty rails, and count populated loads and converter inputs once per rail.
/// A missing or ambiguous driver, unallocatable multi-rail current, missing or invalid field,
/// or arithmetic overflow blocks comparison. Screen valid over-budget findings for waivers.
fn evaluate_tree(project: &Project, tree: &PowerTree, margin_percent: u8, screen: &mut Screen, report: &mut Report) {
    let parts_by_id: HashMap<String, &PartInstance> = project.components().map(|part| (part.id(), part)).collect();
    let sources_by_id: BTreeMap<&str, _> = tree.sources.iter().map(|s| (s.component.as_str(), s)).collect();
    let converters_by_id: BTreeMap<&str, _> = tree.converters.iter().map(|c| (c.component.as_str(), c)).collect();
    let loads_by_id: BTreeMap<&str, _> = tree.loads.iter().map(|l| (l.component.as_str(), l)).collect();
    // A declared ground return has no budget and is not a second supply of its consumers.
    let returns = tree.return_rails();
    let supplies = |rails: &[String]| rails.iter().filter(|rail| !returns.contains(rail.as_str())).count();

    for rail in tree.rails.iter().filter(|rail| !returns.contains(rail.rail.as_str())) {
        // Gather populated drivers (sources and upstream converters outputting to this rail).
        let mut drivers: Vec<(&str, &str, usize)> = Vec::new(); // (component_id, reference, output_rail_count)
        for src_id in &rail.sources {
            if let Some(src) = sources_by_id.get(src_id.as_str())
                && !src.do_not_populate
            {
                drivers.push((src.component.as_str(), src.reference.as_str(), src.rails.len()));
            }
        }
        for conv_id in &rail.converters_in {
            if let Some(conv) = converters_by_id.get(conv_id.as_str())
                && !conv.do_not_populate
            {
                drivers.push((conv.component.as_str(), conv.reference.as_str(), conv.output_rails.len()));
            }
        }

        // Gather populated consumers (loads and downstream converters drawing from this rail)
        // and DNP consumers excluded from the sum. Each consumer appears at most once per rail.
        let mut consumers: Vec<(&str, &str, &'static str, usize)> = Vec::new(); // (component_id, reference, role, input_rail_count)
        let mut dnp_excluded: Vec<String> = Vec::new();
        for load_id in &rail.loads {
            if let Some(load) = loads_by_id.get(load_id.as_str()) {
                if load.do_not_populate {
                    dnp_excluded.push(load.reference.clone());
                } else {
                    consumers.push((load.component.as_str(), load.reference.as_str(), "load", supplies(&load.rails)));
                }
            }
        }
        for conv_id in &rail.converters_out {
            if let Some(conv) = converters_by_id.get(conv_id.as_str()) {
                if conv.do_not_populate {
                    dnp_excluded.push(conv.reference.clone());
                } else {
                    consumers.push((conv.component.as_str(), conv.reference.as_str(), "converter_input", supplies(&conv.input_rails)));
                }
            }
        }
        dnp_excluded.sort();

        if drivers.is_empty() && consumers.is_empty() {
            continue;
        }
        if drivers.is_empty() {
            push_not_checked(report, || NotChecked {
                rail: Some(rail.rail.clone()),
                rail_name: Some(rail.name.clone()),
                component: None,
                reference: None,
                reason: Reason::MissingSource,
                message: format!("Rail {} budget not checked: no populated power source or converter drives this rail", rail.name),
                appearances: Vec::new(),
            });
            continue;
        }
        if drivers.len() > 1 {
            let names: Vec<_> = drivers.iter().map(|(_, r, _)| *r).collect();
            push_not_checked(report, || NotChecked {
                rail: Some(rail.rail.clone()),
                rail_name: Some(rail.name.clone()),
                component: Some(drivers[0].0.to_owned()),
                reference: Some(drivers[0].1.to_owned()),
                reason: Reason::MultipleSources,
                message: format!("Rail {} budget not checked: multiple populated sources ({}) drive this rail", rail.name, names.join(", ")),
                appearances: parts_by_id.get(drivers[0].0).map_or_else(Vec::new, |p| appearances(project, p.ordinal)),
            });
            continue;
        }

        let (driver_id, driver_ref, driver_out_rails) = drivers[0];
        let Some(driver_part) = parts_by_id.get(driver_id).copied() else {
            continue;
        };
        let driver_appearances = || appearances(project, driver_part.ordinal);

        if driver_out_rails > 1 {
            push_not_checked(report, || NotChecked {
                rail: Some(rail.rail.clone()),
                rail_name: Some(rail.name.clone()),
                component: Some(driver_id.to_owned()),
                reference: Some(driver_ref.to_owned()),
                reason: Reason::MultiRailSource,
                message: format!(
                    "Rail {} budget not checked: source {driver_ref} drives {driver_out_rails} rails, so {RATED_OUTPUT_CURRENT_FIELD} cannot be allocated per rail",
                    rail.name
                ),
                appearances: driver_appearances(),
            });
            continue;
        }

        let (rated_quanta, rated_str) = match lookup_current(driver_part, RATED_OUTPUT_CURRENT_FIELD, true) {
            FieldLookup::Value(q, s) => (q, s),
            FieldLookup::Missing => {
                push_not_checked(report, || NotChecked {
                    rail: Some(rail.rail.clone()),
                    rail_name: Some(rail.name.clone()),
                    component: Some(driver_id.to_owned()),
                    reference: Some(driver_ref.to_owned()),
                    reason: Reason::MissingRatedOutputCurrent,
                    message: format!("Rail {} budget not checked: {driver_ref} has no {RATED_OUTPUT_CURRENT_FIELD}", rail.name),
                    appearances: driver_appearances(),
                });
                continue;
            }
            FieldLookup::Invalid(detail) => {
                push_not_checked(report, || NotChecked {
                    rail: Some(rail.rail.clone()),
                    rail_name: Some(rail.name.clone()),
                    component: Some(driver_id.to_owned()),
                    reference: Some(driver_ref.to_owned()),
                    reason: Reason::InvalidRatedOutputCurrent,
                    message: format!("Rail {} budget not checked: {driver_ref} {RATED_OUTPUT_CURRENT_FIELD} is invalid ({detail})", rail.name),
                    appearances: driver_appearances(),
                });
                continue;
            }
        };

        // Evaluate all populated consumers; any missing, invalid, or multi-rail consumer blocks budgeting this rail.
        let mut contributors = Vec::with_capacity(consumers.len());
        let mut sum_quanta: i128 = 0;
        let mut rail_blocked = false;
        for (comp_id, comp_ref, role, input_rail_count) in consumers {
            let Some(part) = parts_by_id.get(comp_id).copied() else {
                continue;
            };
            if input_rail_count > 1 {
                push_not_checked(report, || NotChecked {
                    rail: Some(rail.rail.clone()),
                    rail_name: Some(rail.name.clone()),
                    component: Some(comp_id.to_owned()),
                    reference: Some(comp_ref.to_owned()),
                    reason: Reason::UnallocatableMultiRailConsumer,
                    message: format!(
                        "Rail {} budget not checked: consumer {comp_ref} draws from {input_rail_count} rails, so {LOAD_CURRENT_FIELD} cannot be allocated per rail",
                        rail.name
                    ),
                    appearances: appearances(project, part.ordinal),
                });
                rail_blocked = true;
                continue;
            }
            match lookup_current(part, LOAD_CURRENT_FIELD, false) {
                FieldLookup::Value(q, s) => {
                    let Some(next) = sum_quanta.checked_add(q) else {
                        push_not_checked(report, || NotChecked {
                            rail: Some(rail.rail.clone()),
                            rail_name: Some(rail.name.clone()),
                            component: Some(comp_id.to_owned()),
                            reference: Some(comp_ref.to_owned()),
                            reason: Reason::OutOfRange,
                            message: format!("Rail {} budget not checked: total load current exceeds exact comparison range", rail.name),
                            appearances: appearances(project, part.ordinal),
                        });
                        rail_blocked = true;
                        continue;
                    };
                    sum_quanta = next;
                    contributors.push(Contributor { component: comp_id.to_owned(), reference: comp_ref.to_owned(), role, load_current_amps: s });
                }
                FieldLookup::Missing => {
                    push_not_checked(report, || NotChecked {
                        rail: Some(rail.rail.clone()),
                        rail_name: Some(rail.name.clone()),
                        component: Some(comp_id.to_owned()),
                        reference: Some(comp_ref.to_owned()),
                        reason: Reason::MissingLoadCurrent,
                        message: format!("Rail {} budget not checked: consumer {comp_ref} has no {LOAD_CURRENT_FIELD}", rail.name),
                        appearances: appearances(project, part.ordinal),
                    });
                    rail_blocked = true;
                }
                FieldLookup::Invalid(detail) => {
                    push_not_checked(report, || NotChecked {
                        rail: Some(rail.rail.clone()),
                        rail_name: Some(rail.name.clone()),
                        component: Some(comp_id.to_owned()),
                        reference: Some(comp_ref.to_owned()),
                        reason: Reason::InvalidLoadCurrent,
                        message: format!("Rail {} budget not checked: consumer {comp_ref} {LOAD_CURRENT_FIELD} is invalid ({detail})", rail.name),
                        appearances: appearances(project, part.ordinal),
                    });
                    rail_blocked = true;
                }
            }
        }
        if rail_blocked {
            continue;
        }

        let Some((scaled_sum, margin_limit)) = sum_quanta.checked_mul(100).zip(rated_quanta.checked_mul(i128::from(margin_percent))) else {
            push_not_checked(report, || NotChecked {
                rail: Some(rail.rail.clone()),
                rail_name: Some(rail.name.clone()),
                component: Some(driver_id.to_owned()),
                reference: Some(driver_ref.to_owned()),
                reason: Reason::OutOfRange,
                message: format!("Rail {} budget not checked: current values exceed exact comparison range", rail.name),
                appearances: driver_appearances(),
            });
            continue;
        };

        let over_error = sum_quanta > rated_quanta;
        let over_margin = scaled_sum > margin_limit;
        let sum_str = decimal(sum_quanta);
        let key = format!("{RULE_ID}/{}/{}", rail.rail, driver_id);
        // The margin is an option of the run, not part of the circuit, so one waiver holds at every margin.
        // Contributors are listed by reference; the circuit orders them by component, so renumbering parts keeps it.
        let circuit = || {
            let mut loads: Vec<_> = contributors.iter().map(|c| (&c.component, &c.load_current_amps)).collect();
            loads.sort();
            let mut parts = vec![rail.rail.clone(), driver_id.to_owned(), rated_str.clone(), sum_str.clone()];
            parts.extend(loads.into_iter().flat_map(|(component, amps)| [component.clone(), amps.clone()]));
            parts
        };
        if !over_error && !over_margin {
            screen.set_aside(&key, circuit);
            report.total_within_budget += 1;
            continue;
        }

        let percent = format_percent(scaled_sum, rated_quanta);
        let severity = if over_error { "error" } else { "warning" };
        let contrib_summary: Vec<String> =
            contributors.iter().map(|c| format!("{}: {}", c.reference, display_quantity(&c.load_current_amps, "A"))).collect();
        let sum_disp = display_quantity(&sum_str, "A");
        let rated_disp = display_quantity(&rated_str, "A");
        let message = if over_error {
            format!("{driver_ref} on {}: load {sum_disp} exceeds {rated_disp} rated output ({percent}%) [{}]", rail.name, contrib_summary.join(", "))
        } else {
            format!(
                "{driver_ref} on {}: load {sum_disp} exceeds {margin_percent}% margin of {rated_disp} rated output ({percent}%) [{}]",
                rail.name,
                contrib_summary.join(", ")
            )
        };

        let build_finding = || Finding {
            key: key.clone(),
            rule: RULE_ID,
            severity,
            rail: rail.rail.clone(),
            rail_name: rail.name.clone(),
            source: driver_id.to_owned(),
            source_reference: driver_ref.to_owned(),
            rated_output_amps: rated_str.clone(),
            load_sum_amps: sum_str.clone(),
            margin_percent,
            percent: percent.clone(),
            contributors: contributors.clone(),
            dnp_excluded: dnp_excluded.clone(),
            message: message.clone(),
            appearances: driver_appearances(),
        };

        if !screen.covers(&key, None, circuit, || waivers::Finding::PowerBudget(build_finding())) {
            report.total_findings += 1;
            report.total_errors += usize::from(over_error);
            if report.findings.len() < MAX_LISTED {
                report.findings.push(build_finding());
            }
        }
    }
}

#[cfg(test)]
mod tests;
