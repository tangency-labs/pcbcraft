//! Per-net pin-type and hierarchical-interface conflict evaluation.
//!
//! Each electrical net is aggregated into fixed-size per-kind buckets (11 component pin
//! [`crate::schematic::ElectricalType`] values and 5 hierarchical interface
//! [`crate::hierarchy::Direction`] values) and evaluated against [`ConflictTable`] using only
//! those 16 per-net counts. A net with 500 passive pins and one output performs at most two
//! table lookups (`passive:passive` and `passive:output`), never enumerating pin pairs.
//!
//! Whole-project nets evaluate all `pin x pin` cells across sheets (deduplicating logical
//! terminals drawn across multiple units of one part). Power-behavior terminals
//! (`symbol.definition.power_terminal()`, such as bundled `GND` and `+3V3` symbols) act as net
//! labels rather than component `power_in` pins and are skipped from pin buckets. Hierarchical
//! interface cells (`pin x interface` and `interface x interface`) use sheet-local electrical
//! membership and [`ConnectionKind::from_sheet_pin`] on parent sheets or
//! [`ConnectionKind::from_hierarchical_label`] on child sheets. A connection made only through
//! another sheet cannot join local groups.

pub(super) mod cooperative;

use super::conflict_table::{ConflictPair, ConflictSeverity, ConflictTable, ConnectionKind};
use super::waivers::{self, Screen};
use crate::no_connect::Appearance;
use crate::schematic::Point;
use crate::{Project, SheetTarget, WireEndpoint};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Stable rule identity in the shared ERC registry.
pub const RULE_ID: &str = "pin_conflict";
/// Maximum number of detailed conflict findings retained in one report.
pub const MAX_FINDINGS: usize = 256;
/// Maximum number of participating endpoints retained in one finding's `members` list.
pub const MAX_FINDING_MEMBERS: usize = 64;

const PIN_KIND_COUNT: usize = ConnectionKind::PIN_TYPES.len();

/// Which schematic object contributed a connection kind to a net.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "object", rename_all = "snake_case")]
pub enum Endpoint {
    /// A logical component pin (deduplicated across multi-unit appearances).
    Pin {
        part: String,
        reference: String,
        terminal: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        appearances: Vec<Appearance>,
    },
    /// A parent-side sheet symbol pin exposing a child sheet's hierarchical label.
    SheetPin { sheet: SheetTarget, sheet_symbol: String, label: String, name: String, at: Point },
    /// A child-side hierarchical label on its owning sheet.
    HierarchicalLabel { sheet: SheetTarget, label: String, name: String, at: Point },
}

/// One pin or hierarchical interface participating in a pin-conflict finding.
#[derive(Clone, Debug, Serialize)]
pub struct Member {
    /// Conflict-table axis kind (`output`, `input`, `interface_output`, ...).
    pub kind: ConnectionKind,
    /// Stable identity and navigable location(s) of this endpoint.
    pub endpoint: Endpoint,
}

/// One pin-type or hierarchical-interface conflict on a net, produced by a single non-`ok`
/// cell of [`ConflictTable`] from per-net connection-kind counts.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    /// Stable finding key derived only from rule identity, net/sheet anchor and table cell.
    pub key: String,
    /// Stable rule identity (`"pin_conflict"`).
    pub rule: &'static str,
    /// Severity from the conflict table cell (`"warning"` or `"error"`).
    pub severity: ConflictSeverity,
    /// Canonical symmetric table cell key (`<first>:<second>`).
    pub cell: String,
    /// Lower-indexed connection kind of the conflicting cell.
    pub first_kind: ConnectionKind,
    /// Higher-indexed connection kind of the conflicting cell.
    pub second_kind: ConnectionKind,
    /// Persistent net UUID when the net registry assigns one; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_id: Option<Uuid>,
    /// Net display name (same name the Net Inspector and netlist show).
    pub net: String,
    /// Sheet where a sheet-local interface conflict was evaluated; absent for whole-project
    /// pin-pin conflicts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<SheetTarget>,
    /// Documented default rationale for this cell when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    /// Exact count of endpoints of `first_kind` on this net (or sheet-local net).
    pub first_count: usize,
    /// Exact count of endpoints of `second_kind` on this net (or sheet-local net).
    /// Equals `first_count` for a diagonal (same-kind) cell.
    pub second_count: usize,
    /// Exact total number of participating endpoints across the conflicting kind(s).
    pub total_members: usize,
    /// Whether `members` is a bounded sample of the participating endpoints.
    pub members_truncated: bool,
    /// Participating pins/interfaces, ordered deterministically and capped at
    /// [`MAX_FINDING_MEMBERS`].
    pub members: Vec<Member>,
}

impl Finding {
    /// Return the canonical symmetric table cell that produced this finding.
    pub fn pair(&self) -> ConflictPair {
        ConflictPair::new(self.first_kind, self.second_kind)
    }
}

/// Bounded per-net pin-type and hierarchical-interface conflict report for one project snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    /// Detailed findings, ordered deterministically and capped at [`MAX_FINDINGS`].
    pub findings: Vec<Finding>,
    /// Exact total number of conflict findings across all nets (including truncated ones).
    pub total_findings: usize,
    /// Exact number of error-severity findings across all nets.
    pub error_count: usize,
    /// Exact number of warning-severity findings across all nets.
    pub warning_count: usize,
    /// Number of distinct electrical nets evaluated (with at least two connection endpoints).
    pub nets_checked: usize,
    /// Number of conflict-table cell evaluations performed across all nets.
    pub cell_checks: usize,
    /// Whether any findings, members or additional pin appearances were omitted.
    pub truncated: bool,
}

#[derive(Default)]
struct KindBucket {
    count: usize,
    members: Vec<Member>,
}

impl KindBucket {
    /// Count every member while retaining only the first members that fit the report limit.
    fn push(&mut self, member: Member) {
        self.count += 1;
        if self.members.len() < MAX_FINDING_MEMBERS {
            self.members.push(member);
        }
    }
}

/// Canonical sort key for an interface endpoint on a sheet (`0` = sheet pin, `1` = label).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct InterfaceOrder {
    is_label: bool,
    owner_id: u64,
    label_id: u64,
}

impl InterfaceOrder {
    /// Recover the graph endpoint for this sheet-side interface.
    fn endpoint(self) -> WireEndpoint {
        if self.is_label { WireEndpoint::Label(self.label_id) } else { WireEndpoint::SheetPin(self.label_id) }
    }

    /// Give label and sheet-pin ids separate namespaces in finding keys.
    fn key_token(self) -> String {
        if self.is_label { format!("label-{}", self.label_id) } else { format!("sheet-symbol-{}/label-{}", self.owner_id, self.label_id) }
    }
}

type PinKey = (u64, usize);
type PinAppearances = BTreeMap<PinKey, Vec<Appearance>>;
type OrderedPinNet = (PinKey, usize, PinAppearances);

struct SheetNetData {
    target: SheetTarget,
    pins: PinAppearances,
    interfaces: BTreeMap<InterfaceOrder, Member>,
}

struct NetContext<'a> {
    net_id: Option<Uuid>,
    net_name: &'a str,
    sheet: Option<SheetTarget>,
    scope_key: &'a str,
    /// What a waiver of a conflict on this net depends on; empty unless `screen` watches for one.
    circuit: &'a [String],
}

impl Project {
    /// Evaluate pin-type and hierarchical-interface conflicts on every electrical net using the
    /// documented default [`ConflictTable`]. Read-only: changes no project data or revision.
    pub fn check_pin_conflicts(&self, revision: u64) -> Report {
        self.check_pin_conflicts_with_table(revision, &ConflictTable::defaults())
    }

    /// Evaluate pin-type and hierarchical-interface conflicts on every electrical net against
    /// `table` using per-net connection-kind counts (no pin-pair enumeration). Read-only.
    pub fn check_pin_conflicts_with_table(&self, revision: u64, table: &ConflictTable) -> Report {
        self.screen_pin_conflicts(revision, table, &mut Screen::default())
    }

    /// The same check, leaving the findings `screen` covers out of the list and every total.
    pub(crate) fn screen_pin_conflicts(&self, revision: u64, table: &ConflictTable, screen: &mut Screen) -> Report {
        let electrical = self.borrowed_electrical_connectivity();
        let net_ids = self.persistent_net_ids().unwrap_or_default();

        // Whole-project logical terminals per net, deduplicated by `(part_ordinal, pin_index)`.
        let mut net_pins: BTreeMap<usize, PinAppearances> = BTreeMap::new();
        // Sheet-local pins and hierarchical interfaces, populated only for sheets with hierarchy.
        let mut sheet_nets: BTreeMap<(Uuid, usize), SheetNetData> = BTreeMap::new();

        let mut pin_indices: BTreeMap<u64, BTreeMap<&str, usize>> = BTreeMap::new();
        for sheet in self.sheets() {
            let sheet_target = sheet.target;
            let Some(view) = self.for_sheet(sheet_target) else {
                continue;
            };
            let has_hierarchy = !view.sheet_symbols().is_empty() || !view.hierarchical_labels().is_empty();
            let local = has_hierarchy.then(|| view.sheet_local_named_connectivity());

            for symbol in view.symbols() {
                let Some(part) = self.components.get(&symbol.component) else {
                    continue;
                };
                // Ordinary power symbols (`GND`, `+3V3`, ...) act as net labels, not `power_in` component pins.
                let power_terminal = symbol.definition.power_terminal();
                for (terminal, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                    if power_terminal == Some(terminal.number()) {
                        continue;
                    }
                    let Some(net_index) = electrical.net_index_for(terminal) else {
                        continue;
                    };
                    let indices = pin_indices
                        .entry(symbol.component)
                        .or_insert_with(|| part.definition.pins().iter().enumerate().map(|(index, pin)| (pin.number.as_str(), index)).collect());
                    let Some(&pin_index) = indices.get(terminal.number()) else {
                        continue;
                    };
                    let appearance = Appearance { sheet: sheet_target, symbol: symbol.id(), at };
                    net_pins.entry(net_index).or_default().entry((symbol.component, pin_index)).or_default().push(appearance.clone());

                    if let Some(local_index) = local.as_ref().and_then(|graph| graph.net_index_for(terminal)) {
                        let entry = sheet_nets.entry((sheet_target.id(), local_index)).or_insert_with(|| SheetNetData {
                            target: sheet_target,
                            pins: BTreeMap::new(),
                            interfaces: BTreeMap::new(),
                        });
                        entry.pins.entry((symbol.component, pin_index)).or_default().push(appearance);
                    }
                }
            }

            let Some(local) = local else {
                continue;
            };
            let interface_nets: BTreeMap<_, _> = (0..local.nets.len())
                .flat_map(|index| local.endpoints(index).map(move |endpoint| (endpoint, index)))
                .filter(|(endpoint, _)| matches!(endpoint, WireEndpoint::SheetPin(_) | WireEndpoint::Label(_)))
                .collect();

            for block in view.sheet_symbols() {
                for pin in view.sheet_pins(block) {
                    let Some(&local_index) = interface_nets.get(&WireEndpoint::SheetPin(pin.label.id)) else {
                        continue;
                    };
                    let kind = ConnectionKind::from_sheet_pin(pin.label.direction);
                    let order = InterfaceOrder { is_label: false, owner_id: block.id, label_id: pin.label.id };
                    let member = Member {
                        kind,
                        endpoint: Endpoint::SheetPin {
                            sheet: sheet_target,
                            sheet_symbol: format!("sheet-symbol-{}", block.id),
                            label: format!("label-{}", pin.label.id),
                            name: pin.label.name.clone(),
                            at: pin.at,
                        },
                    };
                    let entry = sheet_nets.entry((sheet_target.id(), local_index)).or_insert_with(|| SheetNetData {
                        target: sheet_target,
                        pins: BTreeMap::new(),
                        interfaces: BTreeMap::new(),
                    });
                    entry.interfaces.insert(order, member);
                }
            }

            for label in view.hierarchical_labels() {
                let Some(&local_index) = interface_nets.get(&WireEndpoint::Label(label.id)) else {
                    continue;
                };
                let kind = ConnectionKind::from_hierarchical_label(label.direction);
                let order = InterfaceOrder { is_label: true, owner_id: 0, label_id: label.id };
                let member = Member {
                    kind,
                    endpoint: Endpoint::HierarchicalLabel {
                        sheet: sheet_target,
                        label: format!("label-{}", label.id),
                        name: label.name.clone(),
                        at: label.at,
                    },
                };
                let entry = sheet_nets.entry((sheet_target.id(), local_index)).or_insert_with(|| SheetNetData {
                    target: sheet_target,
                    pins: BTreeMap::new(),
                    interfaces: BTreeMap::new(),
                });
                entry.interfaces.insert(order, member);
            }
        }

        let mut report = Report {
            project: self.id(),
            revision,
            findings: Vec::new(),
            total_findings: 0,
            error_count: 0,
            warning_count: 0,
            nets_checked: 0,
            cell_checks: 0,
            truncated: false,
        };
        let mut checked_nets = BTreeSet::new();

        // Pass 1: whole-project pin x pin conflicts, sorted by each net's canonical first terminal.
        let mut ordered_pin_nets: Vec<OrderedPinNet> =
            net_pins.into_iter().filter_map(|(net_index, pins)| pins.keys().next().copied().map(|first| (first, net_index, pins))).collect();
        ordered_pin_nets.sort_by_key(|(first, _, _)| *first);

        for ((first_part, first_pin_index), net_index, pins) in ordered_pin_nets {
            if pins.len() < 2 {
                continue;
            }
            checked_nets.insert(net_index);

            let circuit = if screen.watches() { self.conflict_circuit(electrical.net_names(net_index), &pins, &BTreeMap::new()) } else { Vec::new() };
            let mut buckets: [KindBucket; ConnectionKind::COUNT] = std::array::from_fn(|_| KindBucket::default());
            for ((part_ordinal, pin_index), appearances) in pins {
                if let Some(member) = self.pin_member(part_ordinal, pin_index, appearances)
                    && let Some(bucket) = buckets.get_mut(member.kind.index())
                {
                    bucket.push(member);
                }
            }

            let net_id = net_ids.get(net_index).copied().flatten();
            let net_name = electrical.net_name(net_index);
            let scope_key = match net_id {
                Some(id) => format!("net/{id}"),
                None => {
                    let terminal = self
                        .components
                        .get(&first_part)
                        .and_then(|part| part.definition.pins().get(first_pin_index))
                        .map_or("", |pin| pin.number.as_str());
                    format!("terminal/component-{first_part}/{terminal}")
                }
            };
            let context = NetContext { net_id, net_name: &net_name, sheet: None, scope_key: &scope_key, circuit: &circuit };
            evaluate_buckets(&mut report, screen, table, &buckets, 0..PIN_KIND_COUNT, 0..PIN_KIND_COUNT, &context);
        }

        // Pass 2: sheet-local pin x interface and interface x interface conflicts.
        let mut ordered_sheet_nets: Vec<_> = sheet_nets
            .into_iter()
            .filter_map(|((sheet_id, _local_index), data)| {
                let first_iface = *data.interfaces.keys().next()?;
                Some(((sheet_id, first_iface), data))
            })
            .collect();
        ordered_sheet_nets.sort_by_key(|(sort_key, _)| *sort_key);

        for ((sheet_id, first_iface), data) in ordered_sheet_nets {
            if data.pins.len() + data.interfaces.len() < 2 {
                continue;
            }
            // Use the global identity for display and totals, not as the local bucket key.
            let Some(net_index) = electrical.overview_net_index(first_iface.endpoint()) else {
                continue;
            };
            checked_nets.insert(net_index);

            let circuit =
                if screen.watches() { self.conflict_circuit(electrical.net_names(net_index), &data.pins, &data.interfaces) } else { Vec::new() };
            let mut buckets: [KindBucket; ConnectionKind::COUNT] = std::array::from_fn(|_| KindBucket::default());
            for ((part_ordinal, pin_index), appearances) in data.pins {
                if let Some(member) = self.pin_member(part_ordinal, pin_index, appearances)
                    && let Some(bucket) = buckets.get_mut(member.kind.index())
                {
                    bucket.push(member);
                }
            }
            for member in data.interfaces.into_values() {
                if let Some(bucket) = buckets.get_mut(member.kind.index()) {
                    bucket.push(member);
                }
            }

            let net_id = net_ids.get(net_index).copied().flatten();
            let net_name = electrical.net_name(net_index);
            // Distinct local groups can share the same global net ID.
            let scope_key = format!("sheet/{sheet_id}/interface/{}", first_iface.key_token());
            let context = NetContext { net_id, net_name: &net_name, sheet: Some(data.target), scope_key: &scope_key, circuit: &circuit };
            evaluate_buckets(&mut report, screen, table, &buckets, 0..ConnectionKind::COUNT, PIN_KIND_COUNT..ConnectionKind::COUNT, &context);
        }

        report.nets_checked = checked_nets.len();
        report.truncated = report.total_findings > report.findings.len() || report.findings.iter().any(|finding| finding.members_truncated);
        report
    }

    /// What a waiver of a conflict depends on: the names of the net, and every pin and interface
    /// evaluated on it with its kind. Part references, positions and the order of pins in a symbol
    /// are left out.
    fn conflict_circuit(&self, names: &[String], pins: &PinAppearances, interfaces: &BTreeMap<InterfaceOrder, Member>) -> Vec<String> {
        let mut members: Vec<String> = pins
            .keys()
            .filter_map(|&(part_ordinal, pin_index)| {
                let part = self.components.get(&part_ordinal)?;
                let pin = part.definition.pins().get(pin_index)?;
                Some(format!("{}/{} {}", part.id(), pin.number, self.effective_pin(part, pin).1.as_str()))
            })
            .chain(interfaces.iter().map(|(order, member)| format!("{} {}", order.key_token(), member.kind.as_str())))
            .collect();
        members.sort();
        waivers::counted(names, members)
    }

    /// Build a canonical pin [`Member`] from a logical component terminal and its appearances.
    fn pin_member(&self, part_ordinal: u64, pin_index: usize, appearances: Vec<Appearance>) -> Option<Member> {
        let part = self.components.get(&part_ordinal)?;
        let pin = part.definition.pins().get(pin_index)?;
        let (name, electrical_type) = self.effective_pin(part, pin);
        Some(Member {
            kind: ConnectionKind::Pin(electrical_type),
            endpoint: Endpoint::Pin {
                part: part.id(),
                reference: part.reference().to_owned(),
                terminal: pin.number.clone(),
                name: name.map(str::to_owned),
                appearances,
            },
        })
    }
}

/// Evaluate all unordered `(first, second)` cells with `first in first_range`,
/// `second in second_range` and `first <= second`, strictly from per-kind counts.
fn evaluate_buckets(
    report: &mut Report,
    screen: &mut Screen,
    table: &ConflictTable,
    buckets: &[KindBucket; ConnectionKind::COUNT],
    first_range: std::ops::Range<usize>,
    second_range: std::ops::Range<usize>,
    context: &NetContext<'_>,
) {
    for first_idx in first_range {
        let Some(first_bucket) = buckets.get(first_idx) else {
            continue;
        };
        if first_bucket.count == 0 {
            continue;
        }
        let Some(&first_kind) = ConnectionKind::ALL.get(first_idx) else {
            continue;
        };

        let second_start = first_idx.max(second_range.start);
        for second_idx in second_start..second_range.end {
            let Some(second_bucket) = buckets.get(second_idx) else {
                continue;
            };
            let required = if second_idx == first_idx { 2 } else { 1 };
            if second_bucket.count < required {
                continue;
            }
            let Some(&second_kind) = ConnectionKind::ALL.get(second_idx) else {
                continue;
            };

            report.cell_checks += 1;
            let severity = table.get(first_kind, second_kind);
            if severity == ConflictSeverity::Ok {
                continue;
            }

            let pair = ConflictPair::new(first_kind, second_kind);
            let cell = pair.key();
            let key = format!("{RULE_ID}/{}/{cell}", context.scope_key);
            let finding = || conflict_finding(pair, severity, key.clone(), first_bucket, second_bucket, context);
            if screen.covers(&key, None, || context.circuit.to_vec(), || waivers::Finding::PinConflict(finding())) {
                continue;
            }

            report.total_findings += 1;
            match severity {
                ConflictSeverity::Error => report.error_count += 1,
                ConflictSeverity::Warning => report.warning_count += 1,
                ConflictSeverity::Ok => {}
            }
            if report.findings.len() < MAX_FINDINGS {
                report.findings.push(finding());
            }
        }
    }
}

/// Describe the conflict of one table cell on a net, with a bounded sample of its members. For a
/// diagonal cell both buckets are the same one, and its members are listed once.
fn conflict_finding(
    pair: ConflictPair,
    severity: ConflictSeverity,
    key: String,
    first: &KindBucket,
    second: &KindBucket,
    context: &NetContext<'_>,
) -> Finding {
    let (total_members, members) = if pair.first() == pair.second() {
        (first.count, first.members.clone())
    } else {
        let half = MAX_FINDING_MEMBERS / 2;
        let take_first = first.members.len().min(half + (MAX_FINDING_MEMBERS - half).saturating_sub(second.members.len()));
        let take_second = second.members.len().min(MAX_FINDING_MEMBERS.saturating_sub(take_first));
        let members = first.members.iter().take(take_first).chain(second.members.iter().take(take_second)).cloned().collect();
        (first.count + second.count, members)
    };
    Finding {
        key,
        rule: RULE_ID,
        severity,
        cell: pair.key(),
        first_kind: pair.first(),
        second_kind: pair.second(),
        net_id: context.net_id,
        net: context.net_name.to_owned(),
        sheet: context.sheet,
        reason: ConflictTable::default_reason(pair.first(), pair.second()),
        first_count: first.count,
        second_count: second.count,
        total_members,
        members_truncated: total_members > members.len(),
        members,
    }
}

#[cfg(test)]
mod tests;
