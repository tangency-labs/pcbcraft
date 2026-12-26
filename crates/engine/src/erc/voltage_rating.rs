//! Part voltage ratings against the working voltages declared on nets.
//!
//! The project chooses, per part category, the field that holds the voltage rating and how much of
//! it may be used. The rule then compares that share with the highest declared voltage between two
//! connected pins of each part. It is a comparison of entered values: nothing is simulated, and a
//! part whose rating or net voltages are not entered is listed as not checked, with the reason.
//! Supply input ranges of device terminals are not part of this rule.

mod rules;

use super::waivers::{self, Screen};
use crate::{
    PartInstance, Project, SheetTarget,
    library::parts::{FieldType, Quantity, Value, display_quantity},
    nets::intent::Declared,
    no_connect::Appearance,
    part_instances::Selection,
};
pub use rules::{Category, CategoryKey, INSPECT, MAX_RULES, Rule, Rules, SET};
pub(crate) use rules::{rules_schema, valid_rules};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// The declared voltage between two pins of a part is over the usable share of its rating.
pub const VOLTAGE_RATING_EXCEEDED: &str = "voltage_rating_exceeded";

/// The most findings, and the most unchecked parts, listed in detail.
const MAX_LISTED: usize = 256;
/// Voltages are compared as whole multiples of 10⁻¹⁸ V, the finest step a stored quantity has.
const PLACES: usize = 18;

/// One part whose declared voltage is over its limit. Voltages are exact decimal volts.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    /// `error` over the full rating, `warning` over the usable share of it only.
    pub severity: &'static str,
    /// `component-N`.
    pub part: String,
    pub reference: String,
    pub rating_volts: String,
    /// The percentage of the rating the project allows for this category.
    pub percent: u8,
    pub limit_volts: String,
    pub applied_volts: String,
    /// The limit less the applied voltage, so negative here.
    pub margin_volts: String,
    /// The two nets with the highest voltage between them.
    pub nets: [String; 2],
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Why a part could not be compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The part's category has no voltage field of the name in the rule.
    FieldMissing,
    /// The part records no value in the rating field.
    RatingMissing,
    /// The project requires a rating of the part, but no chosen part states one.
    RatingOnlyRequired,
    /// Fewer than two pins are connected.
    Unconnected,
    /// The declarations do not say what the voltage between the two nets is.
    VoltageUnknown,
    /// A declaration needs review, refers back to itself, or comes from classes that disagree.
    DeclarationUnclear,
    /// A value is too large to compare exactly.
    OutOfRange,
}

/// A part of a category with a rating rule that the rule could not compare.
#[derive(Clone, Debug, Serialize)]
pub struct NotChecked {
    /// `component-N`.
    pub part: String,
    pub reference: String,
    pub reason: Reason,
    /// The nets the reason is about, if any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<String>,
    pub message: String,
    pub appearances: Vec<Appearance>,
}

/// Snapshot-qualified results. Both lists hold at most 256 entries; the totals are exact.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    /// Parts compared and found within their limit.
    pub total_within_limit: usize,
    pub findings: Vec<Finding>,
    pub total_findings: usize,
    /// How many of `total_findings` are errors, counted past the detailed list. Not serialized.
    #[serde(skip)]
    pub total_errors: usize,
    /// Parts that could not be compared, and parts over their limit that have a pair of nets that
    /// could not be compared. Such a part is counted here and in the findings, or in the waived list.
    pub not_checked: Vec<NotChecked>,
    pub total_not_checked: usize,
    pub truncated: bool,
}

/// Where a voltage is measured from or to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Node {
    Earth,
    Net(Uuid),
    /// A connection without a persistent net, so without a declaration. Holds its graph index.
    Undeclared(usize),
}

/// A net followed through its references. Each step holds the range of voltages the starting net
/// has against that node, in quanta, so the first step is the net itself at zero.
#[derive(Clone, Debug)]
struct Chain {
    steps: Vec<(Node, i128, i128)>,
    /// Why the chain ends early, if it does.
    stopped: Option<Reason>,
    /// Whether the declarations lead back to a net of this chain, so its steps may contradict them.
    circular: bool,
}

impl Chain {
    /// Follow the declarations from `start` until Earth or a net without one, or until they lead
    /// back to a node already on the chain, which marks it circular.
    fn follow(project: &Project, start: Node) -> Self {
        Self::trace(project, start, false)
    }

    /// Follow voltage declarations from `start` until Earth, a missing declaration, or a cycle.
    /// When `dc_only` is true, encountering a peak AC declaration stops the chain with
    /// `Reason::VoltageUnknown` instead of extending the signed range. The returned `Chain` records
    /// cumulative `(low, high)` quanta at each visited node, any early-stop reason, and whether a
    /// cycle was detected.
    fn trace(project: &Project, start: Node, dc_only: bool) -> Self {
        let mut chain = Self { steps: vec![(start, 0, 0)], stopped: None, circular: false };
        // The nodes of `steps`, so that a long ladder of references is followed in linear time.
        let mut visited = HashSet::from([start]);
        let (mut low, mut high, mut node) = (0_i128, 0_i128, start);
        while let Node::Net(net) = node {
            let (volts, peak, reference) = match project.declared_voltage(net) {
                Declared::Missing => break,
                Declared::Unclear => {
                    chain.stopped = Some(Reason::DeclarationUnclear);
                    break;
                }
                Declared::Voltage { volts, peak, reference } => (volts, peak, reference),
            };
            if dc_only && peak {
                chain.stopped = Some(Reason::VoltageUnknown);
                break;
            }
            let range = quanta(&volts).and_then(|volts| {
                let own = if peak { (volts.checked_neg()?, volts) } else { (volts, volts) };
                Some((low.checked_add(own.0)?, high.checked_add(own.1)?))
            });
            let Some(range) = range else {
                chain.stopped = Some(Reason::OutOfRange);
                break;
            };
            (low, high) = range;
            node = reference.map_or(Node::Earth, Node::Net);
            if !visited.insert(node) {
                chain.circular = true;
                break;
            }
            chain.steps.push((node, low, high));
        }
        chain
    }

    /// The highest voltage between two nets, measured through the first reference they share. Going
    /// no further keeps what both have in common, such as a mains reference, out of the difference.
    fn highest_to(&self, other: &Self) -> Result<i128, Reason> {
        if self.circular || other.circular {
            return Err(Reason::DeclarationUnclear);
        }
        for &(node, low, high) in &self.steps {
            if let Some(&(_, other_low, other_high)) = other.steps.iter().find(|step| step.0 == node) {
                let between = |high: i128, low: i128| high.checked_sub(low).and_then(i128::checked_abs);
                return between(high, other_low).zip(between(other_high, low)).map(|(a, b)| a.max(b)).ok_or(Reason::OutOfRange);
            }
        }
        Err(self.stopped.or(other.stopped).unwrap_or(Reason::VoltageUnknown))
    }
}

/// Compare signed potentials, not the rating rule's absolute worst-case difference. A shared
/// floating reference is sufficient: only the steps leading to it need signed DC declarations.
pub(super) fn dc_potentials(project: &Project, nets: [Uuid; 2]) -> Result<[i128; 2], &'static str> {
    let [positive, negative] = nets.map(|net| Chain::trace(project, Node::Net(net), true));
    if positive.circular || negative.circular {
        return Err("circular voltage references");
    }
    let other: std::collections::HashMap<_, _> = negative.steps.iter().map(|&(node, low, _)| (node, low)).collect();
    for &(node, low, _) in &positive.steps {
        if let Some(&value) = other.get(&node) {
            return Ok([low, value]);
        }
    }
    Err(match positive.stopped.or(negative.stopped) {
        Some(Reason::DeclarationUnclear) => "ambiguous voltage declaration",
        Some(Reason::OutOfRange) => "voltage outside the exact comparison range",
        Some(_) => "peak AC does not establish DC polarity",
        None => "missing DC voltage or no common reference",
    })
}

/// A canonical decimal as a whole number of quanta, or `None` when it does not fit.
fn quanta(decimal: &str) -> Option<i128> {
    let (negative, digits) = decimal.strip_prefix('-').map_or((false, decimal), |digits| (true, digits));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let scaled: i128 = format!("{whole}{fraction:0<PLACES$}").parse().ok()?;
    Some(if negative { -scaled } else { scaled })
}

/// The canonical decimal of a number of quanta.
pub(super) fn decimal(quanta: i128) -> String {
    decimal_at(quanta, PLACES)
}

/// The canonical decimal of a number of hundredths of a quantum, as a derated limit is held so
/// that no fraction of a quantum is dropped. Whole quanta read as [`decimal`] does.
fn hundredths(value: i128) -> String {
    decimal_at(value, PLACES + 2)
}

/// The canonical decimal of `value` with `places` decimal places, without trailing zeros.
fn decimal_at(value: i128, places: usize) -> String {
    let digits = format!("{:0>width$}", value.unsigned_abs(), width = places + 1);
    let (whole, fraction) = digits.split_at(digits.len() - places);
    let fraction = fraction.trim_end_matches('0');
    let sign = if value < 0 { "-" } else { "" };
    if fraction.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") }
}

/// The recorded rating of a part, without its sign. A selected manufacturer part answers for
/// itself, so a rating it does not state is missing. Otherwise the reusable part's fixed value
/// counts. What the project requires of the part is a wish, not a rating.
fn rating<'a>(selection: &'a Selection, field: &str) -> Option<&'a str> {
    let value = match &selection.manufacturer {
        Some(manufacturer) => manufacturer.specifications.get(field),
        None => selection.resolved.definition.fixed_parameters.get(field),
    };
    match value? {
        Value::Quantity { value, unit } if unit == "V" => Some(value.strip_prefix('-').unwrap_or(value)),
        _ => None,
    }
}

/// Whether the part's category has `field` and it holds a voltage.
fn has_voltage_field(selection: &Selection, field: &str) -> bool {
    selection.resolved.category.as_ref().and_then(|category| category.fields.get(field)).is_some_and(|field| is_voltage(&field.value_type))
}

/// Whether a category field holds a voltage.
fn is_voltage(field: &FieldType) -> bool {
    matches!(field, FieldType::Quantity { quantity: Quantity::Voltage, .. })
}

/// A compared part: its rating and highest voltage in quanta, its limit and margin in hundredths
/// of a quantum, and the nets it is between.
#[derive(Debug)]
struct Comparison {
    rating: i128,
    limit: i128,
    applied: i128,
    /// The limit less the applied voltage.
    margin: i128,
    over: bool,
    nets: [usize; 2],
    /// The first pair of nets whose voltage is unknown, with the reason, for a part that is over
    /// its limit anyway. The part is then both a finding and not checked.
    unknown: Option<(Reason, Vec<usize>)>,
}

/// Compare one part. `nets` are its different connected nets with their chains. A voltage over the
/// limit is reported even when others are unknown, and keeps the first unknown pair in
/// [`Comparison::unknown`]; otherwise the first unknown pair leaves the part unchecked.
fn compare(rating: i128, percent: u8, nets: &[(usize, &Chain)]) -> Result<Comparison, (Reason, Vec<usize>)> {
    let out_of_range = || (Reason::OutOfRange, Vec::new());
    let allowed = rating.checked_mul(percent.into()).ok_or_else(out_of_range)?;
    let first = nets.first().map(|net| net.0).ok_or((Reason::Unconnected, Vec::new()))?;
    let (mut applied, mut between, mut unknown) = (0, [first; 2], None);
    for (index, (net, chain)) in nets.iter().enumerate() {
        for (other, other_chain) in &nets[index + 1..] {
            match chain.highest_to(other_chain) {
                Ok(voltage) if voltage > applied => (applied, between) = (voltage, [*net, *other]),
                Ok(_) => {}
                Err(reason) => unknown = unknown.or(Some((reason, vec![*net, *other]))),
            }
        }
    }
    let scaled = applied.checked_mul(100).ok_or_else(out_of_range)?;
    let over = scaled > allowed;
    let margin = allowed.checked_sub(scaled).ok_or_else(out_of_range)?;
    match unknown {
        Some(unknown) if !over => Err(unknown),
        unknown => Ok(Comparison { rating, limit: allowed, applied, margin, over, nets: between, unknown }),
    }
}

/// Compare every part whose category has a rating rule. Read-only, and without rules it does not
/// look at any net.
pub fn check(project: &Project, revision: u64) -> Report {
    screen(project, revision, &mut Screen::default())
}

/// The same check, leaving out the findings `screen` covers. A covered part is neither over nor
/// within its limit. A part over its limit with a pair of nets it could not compare is also listed
/// as not checked, whether or not a waiver covers its finding.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    let mut report = Report {
        project: project.id(),
        revision,
        total_within_limit: 0,
        findings: Vec::new(),
        total_findings: 0,
        total_errors: 0,
        not_checked: Vec::new(),
        total_not_checked: 0,
        truncated: false,
    };
    if project.rating_rules.is_empty() {
        return report;
    }
    let parts: Vec<(&PartInstance, &Selection, &Rule)> = project
        .components()
        .filter_map(|part| {
            let selection = part.part.as_ref()?;
            let category = selection.resolved.definition.category.as_ref()?;
            Some((part, selection, project.rating_rules.rule(&category.definition.library, &category.definition.id)?))
        })
        .collect();
    if parts.is_empty() {
        return report;
    }
    let graph = project.borrowed_electrical_connectivity();
    // A registry that cannot be resolved leaves every net undeclared, so parts end up unchecked.
    let persistent = project.persistent_terminal_nets().unwrap_or_default();
    let mut chains: BTreeMap<usize, Chain> = BTreeMap::new();
    for (part, selection, rule) in parts {
        let mut connected: BTreeMap<usize, Option<Uuid>> = BTreeMap::new();
        // Nets in the order of the part's pins, which is how a finding names them.
        let mut order = Vec::new();
        let mut pins = 0;
        for pin in part.definition.pins() {
            let Some(net) = project.component_terminals(part.ordinal, &pin.number).find_map(|terminal| graph.net_index_for(terminal)) else {
                continue;
            };
            pins += 1;
            let persistent = persistent.get(&(part.ordinal, pin.number.clone())).copied();
            if !order.contains(&net) {
                order.push(net);
            }
            let known = connected.entry(net).or_default();
            *known = known.or(persistent);
        }
        for (&net, &persistent) in &connected {
            chains.entry(net).or_insert_with(|| Chain::follow(project, persistent.map_or(Node::Undeclared(net), Node::Net)));
        }
        let nets: Vec<(usize, &Chain)> = order.iter().filter_map(|net| Some((*net, chains.get(net)?))).collect();
        let result = if !has_voltage_field(selection, &rule.field) {
            Err((Reason::FieldMissing, Vec::new()))
        } else {
            match rating(selection, &rule.field) {
                None if selection.requirements.contains_key(&rule.field) => Err((Reason::RatingOnlyRequired, Vec::new())),
                None => Err((Reason::RatingMissing, Vec::new())),
                Some(_) if pins < 2 => Err((Reason::Unconnected, Vec::new())),
                Some(rating) => quanta(rating).ok_or((Reason::OutOfRange, Vec::new())).and_then(|rating| compare(rating, rule.percent, &nets)),
            }
        };
        let unknown = match result {
            Ok(comparison) if !comparison.over => {
                report.total_within_limit += 1;
                None
            }
            Ok(comparison) => {
                let error = comparison.applied > comparison.rating;
                let found = || finding(project, part, rule, &comparison, error, comparison.nets.map(|net| graph.net_name(net)));
                let circuit = || {
                    let Finding { rating_volts, limit_volts, applied_volts, .. } = found();
                    vec![rule.field.clone(), rule.percent.to_string(), rating_volts, limit_volts, applied_volts]
                };
                if !screen.covers(&finding_key(part), None, circuit, || waivers::Finding::VoltageRating(found())) {
                    report.total_findings += 1;
                    report.total_errors += usize::from(error);
                    if report.findings.len() < MAX_LISTED {
                        report.findings.push(found());
                    }
                }
                // A waiver accepts the compared voltage, not the pairs that could not be compared.
                comparison.unknown
            }
            Err(unknown) => Some(unknown),
        };
        if let Some((reason, nets)) = unknown {
            report.total_not_checked += 1;
            if report.not_checked.len() < MAX_LISTED {
                let nets: Vec<String> = nets.into_iter().map(|net| graph.net_name(net)).collect();
                let message = explain(part.reference(), reason, &rule.field, &nets);
                let appearances = appearances(project, part.ordinal);
                report.not_checked.push(NotChecked { part: part.id(), reference: part.reference().to_owned(), reason, nets, message, appearances });
            }
        }
    }
    report.truncated = report.total_findings > report.findings.len() || report.total_not_checked > report.not_checked.len();
    report
}

/// The stable key of a part's finding.
fn finding_key(part: &PartInstance) -> String {
    format!("{VOLTAGE_RATING_EXCEEDED}/{}", part.id())
}

/// Describe a part over its limit. Above the full rating the message names the rating, not the
/// usable share of it.
fn finding(project: &Project, part: &PartInstance, rule: &Rule, comparison: &Comparison, error: bool, nets: [String; 2]) -> Finding {
    let volts = |quanta: i128| display_quantity(&decimal(quanta), "V");
    let (reference, percent) = (part.reference(), rule.percent);
    let rating = volts(comparison.rating);
    let limit = if error || percent == 100 {
        format!("its {rating} rating")
    } else {
        format!("{percent} % of its {rating} rating ({})", display_quantity(&hundredths(comparison.limit), "V"))
    };
    let message = format!("{reference}: {} between {} and {}, over {limit}", volts(comparison.applied), nets[0], nets[1]);
    Finding {
        key: finding_key(part),
        rule: VOLTAGE_RATING_EXCEEDED,
        severity: if error { "error" } else { "warning" },
        part: part.id(),
        reference: reference.to_owned(),
        rating_volts: decimal(comparison.rating),
        percent,
        limit_volts: hundredths(comparison.limit),
        applied_volts: decimal(comparison.applied),
        margin_volts: hundredths(comparison.margin),
        nets,
        message,
        appearances: appearances(project, part.ordinal),
    }
}

/// Say in one sentence why a part was not compared.
fn explain(reference: &str, reason: Reason, field: &str, nets: &[String]) -> String {
    let nets = nets.join(" and ");
    match reason {
        Reason::FieldMissing => format!("{reference} not checked: its category has no voltage field {field}"),
        Reason::RatingMissing => format!("{reference} not checked: no voltage rating is recorded"),
        Reason::RatingOnlyRequired => format!("{reference} not checked: a voltage rating is required, but no chosen part states one"),
        Reason::Unconnected => format!("{reference} not checked: fewer than two pins are connected"),
        Reason::VoltageUnknown => format!("{reference} not checked: no voltage is declared between {nets}"),
        Reason::DeclarationUnclear if nets.is_empty() => format!("{reference} not checked: a declared voltage needs review"),
        Reason::DeclarationUnclear => format!("{reference} not checked: the declared voltage of {nets} needs review"),
        Reason::OutOfRange => format!("{reference} not checked: a voltage is too large to compare"),
    }
}

/// The symbols that draw a part, for navigation.
pub(super) fn appearances(project: &Project, component: u64) -> Vec<Appearance> {
    let sheets = project.sheets.iter().map(|sheet| SheetTarget { project: project.id(), sheet: sheet.sheet_id });
    let views = sheets.filter_map(|sheet| Some((sheet, project.for_sheet(sheet)?)));
    views
        .flat_map(|(sheet, view)| {
            let own = view.symbols().iter().filter(|symbol| symbol.component == component);
            own.map(|symbol| Appearance { sheet, symbol: symbol.id(), at: symbol.position }).collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests;
