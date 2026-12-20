//! Read-back comparison of netlist documents. Terminals are matched by their logical address
//! (component ID and terminal number), never by net name or list position, because both can
//! change without any change in connectivity. Nets are paired by persistent ID first, then by
//! an identical terminal set, then by the largest number of shared terminals. Without
//! persistent IDs, ambiguous edits need not identify which net or terminal originally moved.
//! Paired nets whose terminal sets differ are also summarized as the terminals each gained
//! or lost, so nets joined or left by an added or removed part are visible.

use super::{Basis, Component, ComponentKind, DefinitionRef, Net, Netlist, PackageRef, TerminalInfo, Unit};
use crate::{CommandError, Project, Session};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

/// Compare a netlist document with an open project export, or compare several inputs with the
/// first, without editing them.
pub const COMPARE_NETLIST: &str = "project.compare_netlist";
/// The largest netlist text the command reads, checked before parsing; it applies to each input.
pub const MAX_TEXT_BYTES: usize = 8 << 20;
/// The fewest inputs a multi-input comparison reads: a reference and one other.
pub const MIN_INPUTS: usize = 2;
/// The most inputs one comparison reads: a reference and up to seven others.
pub const MAX_INPUTS: usize = 8;
const MAX_REPORT_BYTES: usize = 16 << 20;
const MAX_REPORT_ROWS: usize = 16_384;
/// The most pin pairs a mapped twin comparison accepts in one call.
pub const MAX_PIN_MAP: usize = MAX_REPORT_ROWS;
// The fixed header includes the two count tuples, booleans and field/list delimiters.
const REPORT_HEADER_BYTES: usize = 512;

/// The result of comparing an expected netlist with one that was found, such as a file read
/// back against the design it was exported from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Comparison<'a> {
    /// No entry in `differences`: the same project, basis and board, the same components with
    /// the same terminals, every terminal on the paired net (or unconnected, or listed nowhere)
    /// in both, and in `accepted` netlists the same pads for every terminal. Without persistent
    /// net IDs the pairing is a best match by shared terminals, not a proof of identity.
    pub matches: bool,
    /// The two documents are equal in every field, so they serialize to the same bytes.
    pub identical: bool,
    pub expected: Counts,
    pub found: Counts,
    /// Connectivity differences; any entry means the documents do not match. In order: project,
    /// basis and board; then, per expected component, a missing component, or its missing and
    /// re-padded terminals in its terminal order, then its extra terminals, then its moved ones;
    /// then components only `found` has; then expected nets with no counterpart, in expected
    /// order; then nets only `found` has.
    pub differences: Vec<Difference<'a>>,
    /// Differences that leave connectivity unchanged, such as a renamed net or a new value.
    pub notes: Vec<Difference<'a>>,
    /// Membership changes of nets present on both sides, in design net order: every paired
    /// net whose terminal set differs, including terminals of added or removed parts. Each one
    /// summarizes rows already in `differences`, so it never changes `matches`.
    pub net_changes: Vec<NetChange<'a>>,
}

/// How one paired net's terminals differ, read from the file to the design: `gained` are the
/// terminals only the design's net lists and `lost` those only the file's net lists. Both are
/// sorted by part ID, then terminal number. The net's display name is not repeated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetChange<'a> {
    /// The net's index in the design export's `nets`.
    pub expected_net: usize,
    /// The paired net's index in the file's `nets`.
    pub found_net: usize,
    pub gained: Vec<Address<'a>>,
    pub lost: Vec<Address<'a>>,
}

/// A logical terminal address, as the netlist lists it in a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Address<'a> {
    pub part: &'a str,
    pub terminal: &'a str,
}

/// What one document lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub components: usize,
    /// Terminals in the components' terminal tables.
    pub terminals: usize,
    pub nets: usize,
    /// Terminal-to-net pairs: the terminals listed across all nets.
    pub connections: usize,
    pub unconnected: usize,
}

impl Counts {
    /// Count what `netlist` lists; terminals listed twice are counted twice.
    fn of(netlist: &Netlist) -> Self {
        Self {
            components: netlist.components.len(),
            terminals: netlist.components.iter().map(|component| component.terminals.len()).sum(),
            nets: netlist.nets.len(),
            connections: netlist.nets.iter().map(|net| net.terminals.len()).sum(),
            unconnected: netlist.unconnected.len(),
        }
    }
}

/// What kind of difference an entry describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The documents describe different projects.
    Project,
    /// One describes the schematic and the other a board's accepted state.
    Basis,
    /// The accepted netlists describe different boards.
    Board,
    PartMissing,
    PartExtra,
    TerminalMissing,
    TerminalExtra,
    /// A terminal changed place: from one net to another, unconnected, or unlisted.
    TerminalMoved,
    /// A terminal maps to different footprint pads.
    PadsChanged,
    /// An expected net has no counterpart in the found document.
    NetMissing,
    /// A found net has no counterpart in the expected document.
    NetExtra,
    /// Notes only: a paired net has another name or authored names.
    NetRenamed,
    /// Notes only: a paired net has another persistent ID.
    NetIdChanged,
    /// Notes only: another project name, board name or board source.
    Header,
    /// Notes only: another reference, value, kind, definition, unit placement or package.
    PartChanged,
    /// Notes only: another terminal name or electrical type.
    TerminalChanged,
}

/// One difference between the documents. Net-level rows identify each applicable net by its
/// index in that side's export. Moved terminals use `{net: {id, index}}` on either side, or
/// `unconnected`/`unlisted`. Both forms are unambiguous even for equal names and null IDs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Difference<'a> {
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_net: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found_net: Option<usize>,
    /// The changed field, for header, component and terminal notes and for renamed nets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<&'static str>,
    #[serde(skip_serializing_if = "Datum::absent")]
    expected: Datum<'a>,
    #[serde(skip_serializing_if = "Datum::absent")]
    found: Datum<'a>,
    pub message: &'static str,
}

/// Borrow rich payloads until the row passes the budget; do not clone a long name or array.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
enum Datum<'a> {
    Absent,
    Text(&'a str),
    Id(Uuid),
    Basis(Basis),
    Source(&'a crate::board::update::SourceCapture),
    Kind(ComponentKind),
    Definition(&'a DefinitionRef),
    Units(&'a [Unit]),
    Package(&'a PackageRef),
    Strings(&'a [String]),
    Electrical(super::ElectricalType),
    Net { net: NetRef },
}

impl Datum<'_> {
    /// Whether the value should be omitted in the report.
    fn absent(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

/// The position in the named export, plus its optional persistent identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct NetRef {
    id: Option<Uuid>,
    index: usize,
}

impl<'a> Difference<'a> {
    /// Start a row with no optional addresses or values.
    fn new(kind: Kind, message: &'static str) -> Self {
        Self {
            kind,
            part: None,
            terminal: None,
            expected_net: None,
            found_net: None,
            field: None,
            expected: Datum::Absent,
            found: Datum::Absent,
            message,
        }
    }

    /// Attach the expected and found values without copying them.
    fn values(mut self, expected: Datum<'a>, found: Datum<'a>) -> Self {
        self.expected = expected;
        self.found = found;
        self
    }

    /// Address a component or one of its logical terminals.
    fn at(mut self, part: &'a str, terminal: Option<&'a str>) -> Self {
        self.part = Some(part);
        self.terminal = terminal;
        self
    }

    /// Name the applicable net indices in each export.
    fn nets(mut self, expected: Option<usize>, found: Option<usize>) -> Self {
        self.expected_net = expected;
        self.found_net = found;
        self
    }

    /// Name the field changed by an annotation-only edit.
    fn field(mut self, field: &'static str) -> Self {
        self.field = Some(field);
        self
    }
}

/// Charge escaped JSON bytes without buffering them. A rejected row is never stored.
struct ByteBudget(usize);

impl io::Write for ByteBudget {
    /// Count a serialized fragment without storing it.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.checked_sub(bytes.len()).ok_or_else(|| io::Error::other("netlist comparison budget exceeded"))?;
        Ok(bytes.len())
    }

    /// No buffered data to flush.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The byte and row allowance shared by every part of one report, across all its inputs.
struct Budget {
    bytes: ByteBudget,
    rows_left: usize,
}

/// The refusal for a report that does not fit its budget.
fn too_large() -> CommandError {
    CommandError::Unavailable("Netlist comparison report exceeds its size limit (16 MiB or 16,384 entries).".into())
}

impl Budget {
    /// Charge one report entry, a difference, note or net row: one against the entry limit and
    /// its serialized bytes, plus a list separator, against the byte limit.
    fn entry(&mut self, item: &impl Serialize) -> Result<(), CommandError> {
        self.rows_left = self.rows_left.checked_sub(1).ok_or_else(too_large)?;
        self.bytes.0 = self.bytes.0.checked_sub(1).ok_or_else(too_large)?; // Allow for a list separator.
        serde_json::to_writer(&mut self.bytes, item).map_err(|_| too_large())
    }
}

struct Report<'a, 'b> {
    budget: &'b mut Budget,
    differences: Vec<Difference<'a>>,
    notes: Vec<Difference<'a>>,
    net_changes: Vec<NetChange<'a>>,
}

impl<'a> Report<'a, '_> {
    /// Append a row only if it fits the shared note/difference byte and row budgets.
    fn push(&mut self, row: Difference<'a>, is_note: bool) -> Result<(), CommandError> {
        self.budget.entry(&row)?;
        if is_note {
            self.notes.push(row);
        } else {
            self.differences.push(row);
        }
        Ok(())
    }

    /// Add a connectivity difference to the bounded report.
    fn difference(&mut self, row: Difference<'a>) -> Result<(), CommandError> {
        self.push(row, false)
    }

    /// Add an annotation-only change to the bounded report.
    fn note(&mut self, row: Difference<'a>) -> Result<(), CommandError> {
        self.push(row, true)
    }

    /// Add a paired net's membership change to the bounded report, as one entry.
    fn net_change(&mut self, row: NetChange<'a>) -> Result<(), CommandError> {
        self.budget.entry(&row)?;
        self.net_changes.push(row);
        Ok(())
    }
}

/// Where a terminal is in one document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Net(usize),
    Unconnected,
    Unlisted,
}

type Key<'a> = (&'a str, &'a str);

/// A declared correspondence between two logical pins, not necessarily numbered alike.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TwinPin {
    pub reference: super::TerminalRef,
    pub twin: super::TerminalRef,
}

/// Compare only the mapped pins of two independent boards by exact net display name.
/// Refuse ambiguous names and unknown or repeated endpoints rather than silently matching them.
/// A terminal without a net has a null name, whether explicitly unconnected or unlisted.
pub fn compare_twins(reference: &Netlist, twin: &Netlist, mapping: &[TwinPin]) -> Result<Value, CommandError> {
    compare_twins_cancellable(reference, twin, mapping, None)?.ok_or_else(|| CommandError::Unavailable("netlist comparison canceled".into()))
}

fn compare_twins_cancellable(
    reference: &Netlist,
    twin: &Netlist,
    mapping: &[TwinPin],
    cancelled: Option<&AtomicBool>,
) -> Result<Option<Value>, CommandError> {
    fn pin_nets<'a>(document: &'a Netlist, cancelled: Option<&AtomicBool>) -> Result<Option<BTreeMap<Key<'a>, Option<&'a str>>>, CommandError> {
        let mut pins = BTreeMap::new();
        for part in &document.components {
            if is_cancelled(cancelled) {
                return Ok(None);
            }
            for pin in &part.terminals {
                pins.insert((part.id.as_str(), pin.terminal.as_str()), None);
            }
        }
        let mut names = BTreeSet::new();
        for net in &document.nets {
            if is_cancelled(cancelled) {
                return Ok(None);
            }
            if net.name.is_empty() || !names.insert(&net.name) {
                return Err(CommandError::InvalidParams("twin comparison needs nonempty, unique net names on each board".into()));
            }
            // Only a part's own terminals are known pins. A net listing any other address, which a
            // directly decoded document can do, does not make that address resolvable.
            for pin in &net.terminals {
                if let Some(slot) = pins.get_mut(&(pin.part.as_str(), pin.terminal.as_str())) {
                    *slot = Some(net.name.as_str());
                }
            }
        }
        Ok(Some(pins))
    }
    if is_cancelled(cancelled) {
        return Ok(None);
    }
    if mapping.is_empty() || mapping.len() > MAX_PIN_MAP {
        return Err(CommandError::InvalidParams(format!("`pin_map` must list 1 to {MAX_PIN_MAP} pin pairs")));
    }
    let Some(mut left) = pin_nets(reference, cancelled)? else {
        return Ok(None);
    };
    let Some(mut right) = pin_nets(twin, cancelled)? else {
        return Ok(None);
    };
    let mut differences = Vec::new();
    let mut budget = Budget { bytes: ByteBudget(MAX_REPORT_BYTES), rows_left: MAX_REPORT_ROWS };
    for pair in mapping {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        let lookup = |pin: &super::TerminalRef| CommandError::InvalidParams(format!("unknown or repeated pin {}.{}", pin.part, pin.terminal));
        let a = &pair.reference;
        let b = &pair.twin;
        let expected = left.remove(&(a.part.as_str(), a.terminal.as_str())).ok_or_else(|| lookup(a))?;
        let found = right.remove(&(b.part.as_str(), b.terminal.as_str())).ok_or_else(|| lookup(b))?;
        if expected != found {
            let row = json!({"reference":a,"twin":b,"reference_net":expected,"twin_net":found});
            budget.entry(&row)?;
            differences.push(row);
        }
    }
    within_report_limit(json!({"matches": differences.is_empty(), "differences": differences})).map(Some)
}

/// Refuse a finished report whose complete compact JSON encoding exceeds the 16 MiB limit.
/// Building it charged every row without reserving room for the fixed framing around them, so
/// a report is refused only when its whole encoding is over the limit. Counting stops at the
/// first byte past the limit, and nothing is buffered.
fn within_report_limit(report: Value) -> Result<Value, CommandError> {
    serde_json::to_writer(ByteBudget(MAX_REPORT_BYTES), &report).map_err(|_| too_large())?;
    Ok(report)
}

/// Each listed terminal's place; a terminal listed twice keeps its first place, although
/// [`Netlist::parse`] refuses such documents.
fn places(netlist: &Netlist) -> BTreeMap<Key<'_>, Place> {
    let mut places = BTreeMap::new();
    for (index, net) in netlist.nets.iter().enumerate() {
        for terminal in &net.terminals {
            places.entry((terminal.part.as_str(), terminal.terminal.as_str())).or_insert(Place::Net(index));
        }
    }
    for terminal in &netlist.unconnected {
        places.entry((terminal.part.as_str(), terminal.terminal.as_str())).or_insert(Place::Unconnected);
    }
    places
}

/// The `{part, terminal}` addresses a net lists, as a set.
fn members(net: &Net) -> BTreeSet<Key<'_>> {
    net.terminals.iter().map(|terminal| (terminal.part.as_str(), terminal.terminal.as_str())).collect()
}

/// Cooperative cancellation check used across multi-input export, parsing, pairing and tree builds.
fn is_cancelled(cancelled: Option<&AtomicBool>) -> bool {
    cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// The finished `reply`, or `None` when `cancelled` was set at any point before this final read,
/// such as during the report's last serialization, which no earlier check covers.
fn unless_cancelled(reply: Option<Value>, cancelled: &AtomicBool) -> Option<Value> {
    reply.filter(|_| !is_cancelled(Some(cancelled)))
}

/// Zero-sized in non-test builds; lets unit tests assert export, reference-index and pairing reuse.
#[derive(Default)]
struct WorkStats {
    #[cfg(test)]
    project_exports: usize,
    #[cfg(test)]
    reference_places_builds: usize,
    #[cfg(test)]
    pairings: usize,
}

impl WorkStats {
    fn record_export(&mut self) {
        #[cfg(test)]
        {
            self.project_exports += 1;
        }
    }

    fn record_reference_places(&mut self) {
        #[cfg(test)]
        {
            self.reference_places_builds += 1;
        }
    }

    fn record_pairing(&mut self) {
        #[cfg(test)]
        {
            self.pairings += 1;
        }
    }
}

/// Pair each expected net with at most one found net: by equal persistent ID, then by an
/// identical terminal set, then greedily by the most shared terminals. Among equal overlaps the
/// pair with the fewest unshared terminals wins, then the earlier expected and the earlier found
/// net. This is deterministic tie-breaking, not a recovery of missing net identity.
/// Returns the found index for each expected net, or `None` if `cancelled` was set.
fn pair_nets_cancellable(
    expected: &Netlist,
    found: &Netlist,
    found_places: &BTreeMap<Key<'_>, Place>,
    cancelled: Option<&AtomicBool>,
) -> Option<Vec<Option<usize>>> {
    if is_cancelled(cancelled) {
        return None;
    }
    let mut pairs = vec![None; expected.nets.len()];
    let mut taken = vec![false; found.nets.len()];
    let mut by_id = BTreeMap::new();
    for (index, net) in found.nets.iter().enumerate() {
        if let Some(id) = net.id {
            by_id.entry(id).or_insert(index);
        }
    }
    for (pair, net) in pairs.iter_mut().zip(&expected.nets) {
        if let Some(&index) = net.id.and_then(|id| by_id.get(&id))
            && !taken[index]
        {
            *pair = Some(index);
            taken[index] = true;
        }
    }
    if is_cancelled(cancelled) {
        return None;
    }
    let mut by_members = BTreeMap::<_, VecDeque<usize>>::new();
    for (index, net) in found.nets.iter().enumerate().filter(|(index, _)| !taken[*index]) {
        if is_cancelled(cancelled) {
            return None;
        }
        by_members.entry(members(net)).or_default().push_back(index);
    }
    for (pair, net) in pairs.iter_mut().zip(&expected.nets).filter(|(pair, _)| pair.is_none()) {
        if is_cancelled(cancelled) {
            return None;
        }
        // Only this loop takes from these lists, so the front candidate is still free.
        if let Some(index) = by_members.get_mut(&members(net)).and_then(VecDeque::pop_front) {
            *pair = Some(index);
            taken[index] = true;
        }
    }
    let found_sizes: Vec<usize> = found.nets.iter().map(|net| members(net).len()).collect();
    let mut overlaps = Vec::new();
    for (expected_index, net) in expected.nets.iter().enumerate().filter(|(index, _)| pairs[*index].is_none()) {
        if is_cancelled(cancelled) {
            return None;
        }
        let own = members(net);
        let size = own.len();
        let mut shared = BTreeMap::<usize, usize>::new();
        for key in own {
            if let Some(&Place::Net(index)) = found_places.get(&key)
                && !taken[index]
            {
                *shared.entry(index).or_default() += 1;
            }
        }
        overlaps.extend(shared.into_iter().map(|(found_index, count)| {
            let union = size + found_sizes.get(found_index).copied().unwrap_or(0) - count;
            (Reverse(count), union, expected_index, found_index)
        }));
    }
    if is_cancelled(cancelled) {
        return None;
    }
    overlaps.sort_unstable();
    for (_, _, expected_index, found_index) in overlaps {
        if pairs[expected_index].is_none() && !taken[found_index] {
            pairs[expected_index] = Some(found_index);
            taken[found_index] = true;
        }
    }
    Some(pairs)
}

/// Precomputed reference-side lookups shared across every peer in one multi-input comparison.
struct ReferenceIndex<'a> {
    places: BTreeMap<Key<'a>, Place>,
    component_ids: BTreeSet<&'a str>,
    counts: Counts,
}

impl<'a> ReferenceIndex<'a> {
    fn of(expected: &'a Netlist, counts: Counts) -> Self {
        Self { places: places(expected), component_ids: expected.components.iter().map(|component| component.id.as_str()).collect(), counts }
    }
}

/// Identify a terminal's place without copying a potentially long net name.
fn place_value(netlist: &Netlist, place: Place) -> Datum<'static> {
    match place {
        Place::Net(index) => netlist.nets.get(index).map_or(Datum::Absent, |net| Datum::Net { net: NetRef { id: net.id, index } }),
        Place::Unconnected => Datum::Text("unconnected"),
        Place::Unlisted => Datum::Text("unlisted"),
    }
}

/// Compare two decoded documents without editing either. Refuse reports exceeding the byte
/// or row limit. The function compares data as supplied; use [`Netlist::parse`] for file text.
pub fn compare<'a>(expected: &'a Netlist, found: &'a Netlist) -> Result<Comparison<'a>, CommandError> {
    compare_with_budget(expected, found, MAX_REPORT_BYTES - REPORT_HEADER_BYTES, MAX_REPORT_ROWS)
}

/// Assemble a report with a shared escaped-row byte and row count budget, excluding the header.
fn compare_with_budget<'a>(expected: &'a Netlist, found: &'a Netlist, bytes: usize, rows: usize) -> Result<Comparison<'a>, CommandError> {
    compare_within(expected, found, &mut Budget { bytes: ByteBudget(bytes), rows_left: rows })
}

/// Assemble one comparison's rows within a budget that other parts of the report may share.
fn compare_within<'a>(expected: &'a Netlist, found: &'a Netlist, budget: &mut Budget) -> Result<Comparison<'a>, CommandError> {
    let reference = ReferenceIndex::of(expected, Counts::of(expected));
    let found_places = places(found);
    let pairs = pair_nets_cancellable(expected, found, &found_places, None).unwrap_or_default();
    compare_within_indexed(expected, found, &reference, &found_places, &pairs, budget, None)?
        .ok_or_else(|| CommandError::Unavailable("netlist comparison canceled".into()))
}

/// Assemble one comparison's rows reusing precomputed reference lookups, peer places and net
/// pairings, stopping cooperatively if `cancelled` is set.
fn compare_within_indexed<'a>(
    expected: &'a Netlist,
    found: &'a Netlist,
    reference: &ReferenceIndex<'a>,
    found_places: &BTreeMap<Key<'_>, Place>,
    pairs: &[Option<usize>],
    budget: &mut Budget,
    cancelled: Option<&AtomicBool>,
) -> Result<Option<Comparison<'a>>, CommandError> {
    if is_cancelled(cancelled) {
        return Ok(None);
    }
    let mut report = Report { budget, differences: Vec::new(), notes: Vec::new(), net_changes: Vec::new() };
    if expected.project.id != found.project.id {
        report
            .difference(Difference::new(Kind::Project, "Project IDs differ.").values(Datum::Id(expected.project.id), Datum::Id(found.project.id)))?;
    } else if expected.project.name != found.project.name {
        report.note(
            Difference::new(Kind::Header, "Project names differ.")
                .field("project.name")
                .values(Datum::Text(&expected.project.name), Datum::Text(&found.project.name)),
        )?;
    }
    if expected.basis != found.basis {
        report.difference(Difference::new(Kind::Basis, "Netlist bases differ.").values(Datum::Basis(expected.basis), Datum::Basis(found.basis)))?;
    }
    compare_boards(expected, found, &mut report)?;

    let found_parts: BTreeMap<_, _> = found.components.iter().rev().map(|component| (component.id.as_str(), component)).collect();
    let mut paired = vec![false; found.nets.len()];
    for component in &expected.components {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        let Some(other) = found_parts.get(component.id.as_str()) else {
            report.difference(Difference::new(Kind::PartMissing, "Part is missing from the file.").at(&component.id, None))?;
            continue;
        };
        compare_part(component, other, &mut report)?;
        let numbers: BTreeSet<&str> = other.terminals.iter().map(|terminal| terminal.terminal.as_str()).collect();
        for terminal in component.terminals.iter().filter(|terminal| numbers.contains(terminal.terminal.as_str())) {
            let key = (component.id.as_str(), terminal.terminal.as_str());
            let was = reference.places.get(&key).copied().unwrap_or(Place::Unlisted);
            let is = found_places.get(&key).copied().unwrap_or(Place::Unlisted);
            let same = match was {
                Place::Net(index) => pairs.get(index).copied().flatten().map(Place::Net) == Some(is),
                Place::Unconnected | Place::Unlisted => was == is,
            };
            if !same {
                report.difference(
                    Difference::new(Kind::TerminalMoved, "Terminal connection changed.")
                        .at(&component.id, Some(&terminal.terminal))
                        .values(place_value(expected, was), place_value(found, is)),
                )?;
            }
        }
    }
    for component in found.components.iter().filter(|component| !reference.component_ids.contains(component.id.as_str())) {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        report.difference(Difference::new(Kind::PartExtra, "File has an extra part.").at(&component.id, None))?;
    }

    for (index, (net, pair)) in expected.nets.iter().zip(pairs).enumerate() {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        let Some((other_index, other)) = pair.and_then(|i| found.nets.get(i).map(|net| (i, net))) else {
            report.difference(Difference::new(Kind::NetMissing, "Design net has no counterpart.").nets(Some(index), None))?;
            continue;
        };
        paired[other_index] = true;
        if net.id != other.id {
            report.note(
                Difference::new(Kind::NetIdChanged, "Paired nets have different persistent IDs.")
                    .nets(Some(index), Some(other_index))
                    .values(net.id.map_or(Datum::Absent, Datum::Id), other.id.map_or(Datum::Absent, Datum::Id)),
            )?;
        }
        if net.name != other.name {
            report.note(
                Difference::new(Kind::NetRenamed, "Paired nets have different display names.")
                    .nets(Some(index), Some(other_index))
                    .field("name")
                    .values(Datum::Text(&net.name), Datum::Text(&other.name)),
            )?;
        }
        if net.names != other.names {
            report.note(
                Difference::new(Kind::NetRenamed, "Paired nets have different authored names.")
                    .nets(Some(index), Some(other_index))
                    .field("names")
                    .values(Datum::Strings(&net.names), Datum::Strings(&other.names)),
            )?;
        }
    }
    for (index, _) in paired.iter().enumerate().filter(|(_, matched)| !**matched) {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        report.difference(Difference::new(Kind::NetExtra, "File net has no counterpart.").nets(None, Some(index)))?;
    }
    for (index, (net, pair)) in expected.nets.iter().zip(pairs).enumerate() {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        if let Some(other_index) = *pair
            && let Some(other) = found.nets.get(other_index)
        {
            let (own, theirs) = (members(net), members(other));
            let address = |&(part, terminal): &Key<'a>| Address { part, terminal };
            let gained: Vec<_> = own.difference(&theirs).map(address).collect();
            let lost: Vec<_> = theirs.difference(&own).map(address).collect();
            if !gained.is_empty() || !lost.is_empty() {
                report.net_change(NetChange { expected_net: index, found_net: other_index, gained, lost })?;
            }
        }
    }
    Ok(Some(Comparison {
        matches: report.differences.is_empty(),
        identical: expected == found,
        expected: reference.counts,
        found: Counts::of(found),
        differences: report.differences,
        notes: report.notes,
        net_changes: report.net_changes,
    }))
}

/// A different board, or a board on only one side, is a difference; another name or accepted
/// source of the same board is a note.
fn compare_boards<'a>(expected: &'a Netlist, found: &'a Netlist, report: &mut Report<'a, '_>) -> Result<(), CommandError> {
    match (&expected.board, &found.board) {
        (Some(a), Some(b)) if a.id == b.id => {
            if a.name != b.name {
                report.note(
                    Difference::new(Kind::Header, "Board names differ.").field("board.name").values(Datum::Text(&a.name), Datum::Text(&b.name)),
                )?;
            }
            if a.source != b.source {
                report.note(
                    Difference::new(Kind::Header, "Accepted sources differ.")
                        .field("board.source")
                        .values(a.source.as_ref().map_or(Datum::Absent, Datum::Source), b.source.as_ref().map_or(Datum::Absent, Datum::Source)),
                )?;
            }
        }
        (None, None) => {}
        (a, b) => {
            let id = |board: &Option<super::BoardRef>| board.as_ref().map_or(Datum::Absent, |board| Datum::Id(board.id));
            report.difference(Difference::new(Kind::Board, "The netlists describe different boards.").values(id(a), id(b)))?;
        }
    }
    Ok(())
}

/// Physical connectivity is pad membership, not the ordering used for picking a representative.
fn same_pads(a: Option<&[String]>, b: Option<&[String]>) -> bool {
    a == b
        || match (a, b) {
            (Some(a), Some(b)) => a.iter().collect::<BTreeSet<_>>() == b.iter().collect::<BTreeSet<_>>(),
            _ => false,
        }
}

/// Report terminals only one side lists and different pads as differences, and changed
/// annotation, definition, units, package, terminal names and electrical types as notes.
fn compare_part<'a>(component: &'a Component, other: &'a Component, report: &mut Report<'a, '_>) -> Result<(), CommandError> {
    let fields = [
        ("reference", Datum::Text(&component.reference), Datum::Text(&other.reference)),
        ("value", Datum::Text(&component.value), Datum::Text(&other.value)),
        ("kind", Datum::Kind(component.kind), Datum::Kind(other.kind)),
        ("definition", Datum::Definition(&component.definition), Datum::Definition(&other.definition)),
        ("units", Datum::Units(&component.units), Datum::Units(&other.units)),
        ("package", component.package.as_ref().map_or(Datum::Absent, Datum::Package), other.package.as_ref().map_or(Datum::Absent, Datum::Package)),
    ];
    for (field, a, b) in fields.into_iter().filter(|(_, a, b)| a != b) {
        report.note(Difference::new(Kind::PartChanged, "Part metadata changed.").at(&component.id, None).field(field).values(a, b))?;
    }
    let found_terminals: BTreeMap<&str, &TerminalInfo> =
        other.terminals.iter().rev().map(|terminal| (terminal.terminal.as_str(), terminal)).collect();
    let own: BTreeSet<&str> = component.terminals.iter().map(|terminal| terminal.terminal.as_str()).collect();
    for terminal in &component.terminals {
        let Some(found) = found_terminals.get(terminal.terminal.as_str()) else {
            report.difference(
                Difference::new(Kind::TerminalMissing, "Terminal is missing from the file.").at(&component.id, Some(&terminal.terminal)),
            )?;
            continue;
        };
        let at = Some(terminal.terminal.as_str());
        if !same_pads(terminal.pads.as_deref(), found.pads.as_deref()) {
            report.difference(Difference::new(Kind::PadsChanged, "Terminal maps to different pads.").at(&component.id, at).values(
                terminal.pads.as_deref().map_or(Datum::Absent, Datum::Strings),
                found.pads.as_deref().map_or(Datum::Absent, Datum::Strings),
            ))?;
        }
        for (field, a, b) in [
            ("name", terminal.name.as_deref().map_or(Datum::Absent, Datum::Text), found.name.as_deref().map_or(Datum::Absent, Datum::Text)),
            (
                "electrical_type",
                terminal.electrical_type.map_or(Datum::Absent, Datum::Electrical),
                found.electrical_type.map_or(Datum::Absent, Datum::Electrical),
            ),
        ] {
            if a != b {
                report.note(Difference::new(Kind::TerminalChanged, "Terminal metadata changed.").at(&component.id, at).field(field).values(a, b))?;
            }
        }
    }
    for terminal in other.terminals.iter().filter(|terminal| !own.contains(terminal.terminal.as_str())) {
        report.difference(Difference::new(Kind::TerminalExtra, "File has an extra terminal.").at(&component.id, Some(&terminal.terminal)))?;
    }
    Ok(())
}

/// One input of a comparison.
#[derive(Clone, Debug)]
pub enum Input<'a> {
    /// A netlist document, such as an export read back from a file.
    Document(Box<Netlist>),
    /// A project, compared through what it exports now: its schematic netlist or, when the first
    /// document input describes a board's accepted state, that board's accepted netlist.
    /// `name` says which project in errors, for example "the open project".
    Project { project: &'a Project, name: &'a str },
}

/// How much a comparison reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Detail {
    /// Counts, connectivity differences and notes for each input against the reference.
    #[default]
    Summary,
    /// The summary plus every net with the terminals on it and a status for each input.
    Full,
}

impl Detail {
    /// Read the `report` parameter: `full`, or the summary when it is absent.
    pub fn parse(value: &Value) -> Result<Self, CommandError> {
        match value.as_str() {
            None if value.is_null() => Ok(Self::Summary),
            Some("summary") => Ok(Self::Summary),
            Some("full") => Ok(Self::Full),
            _ => Err(CommandError::InvalidParams("`report` must be summary or full".into())),
        }
    }
}

/// How an input stands against the reference in a full report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Both have the net with identical terminals, or the input agrees with the reference on
    /// whether the terminal is listed on this net. The reference's own entry is `Same` only
    /// where it has the net or lists the terminal, respectively.
    Same,
    /// The input has this net and the reference lacks it or has different terminals. For a
    /// terminal, the input lists it on this net and the reference does not.
    Differs,
    /// The input lacks this net. For a terminal, the input does not list it on this net and
    /// either the reference lists it or this is the reference's own entry.
    Missing,
}

/// One net of a full report, with its terminals, so a viewer can show nets as a tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetRow<'a> {
    /// The net's display name in the first input that has it.
    pub name: &'a str,
    /// For each input, the index of this net in that input's `nets`, or `None` where it has no
    /// counterpart.
    pub indices: Vec<Option<usize>>,
    /// For each input: `same` when both have this net with identical terminals, `differs` when
    /// the input has it but the reference lacks it or has different terminals, and `missing`
    /// when the input lacks it. The reference entry is `same` for its own nets, `missing` otherwise.
    pub status: Vec<Status>,
    /// Every terminal any input lists on this net: the reference's in its order, then the others'.
    pub terminals: Vec<TerminalRow<'a>>,
}

/// One terminal of a net in a full report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TerminalRow<'a> {
    pub part: &'a str,
    pub terminal: &'a str,
    /// For each input: `same` when it agrees with the reference about this terminal being on the
    /// net, `missing` when only the reference lists it here, `differs` when only that input does.
    /// The reference's own entry is `same` when it lists the terminal here, otherwise `missing`.
    pub status: Vec<Status>,
}

/// The netlist a project input stands for, chosen by the first document's basis and board.
fn project_netlist(project: &Project, name: &str, basis: Option<(Basis, Option<Uuid>)>) -> Result<Netlist, CommandError> {
    let design = match basis {
        None | Some((Basis::Schematic, _)) => project.netlist(),
        Some((Basis::Accepted, Some(board))) => {
            let unknown = || CommandError::InvalidParams(format!("the netlist's board {board} is not in {name}"));
            let target = project.resolve_board(Some(&board.to_string())).map_err(|_| unknown())?;
            project.board_view(target).ok_or_else(unknown)?.netlist()
        }
        Some((Basis::Accepted, None)) => return Err(CommandError::InvalidParams("an accepted netlist names its board".into())),
    };
    design.map(|export| export.netlist).map_err(CommandError::Unavailable)
}

/// Turn every input into a shared netlist; a project follows the first document's basis and board,
/// and repeated references to the same project share one export within the request.
fn resolve_cancellable(
    inputs: Vec<Input<'_>>,
    cancelled: Option<&AtomicBool>,
    stats: &mut WorkStats,
) -> Result<Option<Vec<Arc<Netlist>>>, CommandError> {
    if is_cancelled(cancelled) {
        return Ok(None);
    }
    let basis = inputs.iter().find_map(|input| match input {
        Input::Document(netlist) => Some((netlist.basis, netlist.board.as_ref().map(|board| board.id))),
        Input::Project { .. } => None,
    });
    let mut cached: Vec<(*const Project, Arc<Netlist>)> = Vec::new();
    let mut resolved = Vec::with_capacity(inputs.len());
    for input in inputs {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        match input {
            Input::Document(netlist) => resolved.push(Arc::new(*netlist)),
            Input::Project { project, name } => {
                let key = std::ptr::from_ref(project);
                if let Some((_, existing)) = cached.iter().find(|(ptr, _)| *ptr == key) {
                    resolved.push(Arc::clone(existing));
                } else {
                    stats.record_export();
                    let netlist = Arc::new(project_netlist(project, name, basis)?);
                    cached.push((key, Arc::clone(&netlist)));
                    resolved.push(netlist);
                }
            }
        }
    }
    Ok(Some(resolved))
}

/// Each later netlist's comparison with the first and, for a full report, the net rows.
type Assembled<'a> = (Vec<Comparison<'a>>, Option<Vec<NetRow<'a>>>);

/// Compare every later netlist with the first, and for a full report list every net, all within
/// one 16 MiB and 16,384-entry budget for their rows. The caller checks the finished report's
/// complete encoding with [`within_report_limit`], so no room is reserved here for framing.
fn assemble_cancellable<'a>(
    netlists: &[&'a Netlist],
    detail: Detail,
    cancelled: Option<&AtomicBool>,
    stats: &mut WorkStats,
) -> Result<Option<Assembled<'a>>, CommandError> {
    assemble_refs(netlists, detail, Budget { bytes: ByteBudget(MAX_REPORT_BYTES), rows_left: MAX_REPORT_ROWS }, cancelled, stats)
}

/// [`assemble_cancellable`] within `budget`, which every comparison and every net row draw on.
#[cfg(test)]
fn assemble_within(netlists: &[Netlist], detail: Detail, budget: Budget) -> Result<Assembled<'_>, CommandError> {
    let refs: Vec<&Netlist> = netlists.iter().collect();
    assemble_refs(&refs, detail, budget, None, &mut WorkStats::default())?
        .ok_or_else(|| CommandError::Unavailable("netlist comparison canceled".into()))
}

/// Assemble comparisons and an optional net tree reusing reference lookups, peer places and net
/// pairings across both phases. A slot backed by the same `Netlist` as the reference is identical
/// without any work. A peer `Netlist` that backs several slots (such as one shared open-project
/// export behind repeated `"open"` inputs) is placed, paired and compared once; each later slot
/// copies that comparison and pairing but still charges its rows to `budget`, so the size and
/// entry limits apply exactly as if every slot were compared afresh. Separate documents with equal
/// text are separate `Netlist`s and are compared separately.
fn assemble_refs<'a>(
    netlists: &[&'a Netlist],
    detail: Detail,
    mut budget: Budget,
    cancelled: Option<&AtomicBool>,
    stats: &mut WorkStats,
) -> Result<Option<Assembled<'a>>, CommandError> {
    if is_cancelled(cancelled) {
        return Ok(None);
    }
    let Some((&reference, others)) = netlists.split_first() else {
        return Ok(Some((Vec::new(), None)));
    };
    let expected_counts = Counts::of(reference);
    let mut reference_index: Option<ReferenceIndex<'a>> = None;
    let mut comparisons = Vec::with_capacity(others.len());
    let mut all_pairs: Vec<Vec<Option<usize>>> = Vec::with_capacity(if detail == Detail::Full { others.len() } else { 0 });
    // The comparison index of each distinct peer already compared, keyed by its address; at most
    // seven entries, so a linear search is enough.
    let mut compared: Vec<(*const Netlist, usize)> = Vec::new();
    for &other in others {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        if std::ptr::eq(reference, other) {
            comparisons.push(Comparison {
                matches: true,
                identical: true,
                expected: expected_counts,
                found: expected_counts,
                differences: Vec::new(),
                notes: Vec::new(),
                net_changes: Vec::new(),
            });
            if detail == Detail::Full {
                all_pairs.push((0..reference.nets.len()).map(Some).collect());
            }
            continue;
        }
        let key = std::ptr::from_ref(other);
        if let Some(&(_, first)) = compared.iter().find(|(ptr, _)| *ptr == key) {
            let comparison = comparisons[first].clone();
            for row in comparison.differences.iter().chain(&comparison.notes) {
                budget.entry(row)?;
            }
            for row in &comparison.net_changes {
                budget.entry(row)?;
            }
            comparisons.push(comparison);
            if detail == Detail::Full {
                let pairs = all_pairs[first].clone();
                all_pairs.push(pairs);
            }
            continue;
        }
        let ref_index = reference_index.get_or_insert_with(|| {
            stats.record_reference_places();
            ReferenceIndex::of(reference, expected_counts)
        });
        let found_places = places(other);
        stats.record_pairing();
        let Some(pairs) = pair_nets_cancellable(reference, other, &found_places, cancelled) else {
            return Ok(None);
        };
        let Some(comparison) = compare_within_indexed(reference, other, ref_index, &found_places, &pairs, &mut budget, cancelled)? else {
            return Ok(None);
        };
        compared.push((key, comparisons.len()));
        comparisons.push(comparison);
        if detail == Detail::Full {
            all_pairs.push(pairs);
        }
    }
    let nets = match detail {
        Detail::Summary => None,
        Detail::Full => match net_tree_refs(netlists, &all_pairs, &mut budget, cancelled)? {
            Some(rows) => Some(rows),
            None => return Ok(None),
        },
    };
    Ok(Some((comparisons, nets)))
}

/// List the reference's nets in order, each paired with its counterpart in every other input,
/// then each other input's nets with no counterpart in the reference, in input order. Each row
/// is one entry of `budget`. Reuses the pairings computed during comparison.
fn net_tree_refs<'a>(
    netlists: &[&'a Netlist],
    pairs: &[Vec<Option<usize>>],
    budget: &mut Budget,
    cancelled: Option<&AtomicBool>,
) -> Result<Option<Vec<NetRow<'a>>>, CommandError> {
    let Some((&reference, others)) = netlists.split_first() else {
        return Ok(Some(Vec::new()));
    };
    let mut rows = Vec::new();
    for (index, net) in reference.nets.iter().enumerate() {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        let mut indices = vec![Some(index)];
        indices.extend(pairs.iter().map(|pairs| pairs.get(index).copied().flatten()));
        let row = net_row(netlists, &net.name, indices);
        budget.entry(&row)?;
        rows.push(row);
    }
    // Preserve first-seen order. Without a persistent ID, only an exact nonempty terminal
    // set identifies a shared addition: names and empty sets can be ambiguous.
    let mut extra: Vec<(&'a str, Vec<Option<usize>>)> = Vec::new();
    let mut by_id: BTreeMap<Uuid, usize> = BTreeMap::new();
    let mut by_members = BTreeMap::new();
    for (position, (&other, pairs)) in others.iter().zip(pairs).enumerate() {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        let mut paired = vec![false; other.nets.len()];
        for &index in pairs.iter().flatten() {
            if let Some(slot) = paired.get_mut(index) {
                *slot = true;
            }
        }
        for (index, net) in other.nets.iter().enumerate().filter(|(index, _)| !paired[*index]) {
            if is_cancelled(cancelled) {
                return Ok(None);
            }
            let group = if let Some(id) = net.id {
                *by_id.entry(id).or_insert(extra.len())
            } else if !net.terminals.is_empty() {
                *by_members.entry(members(net)).or_insert(extra.len())
            } else {
                extra.len()
            };
            if let Some((_, indices)) = extra.get_mut(group)
                && indices[position + 1].is_none()
            {
                indices[position + 1] = Some(index);
                continue;
            }
            let mut indices = vec![None; netlists.len()];
            indices[position + 1] = Some(index);
            extra.push((&net.name, indices));
        }
    }
    for (name, indices) in extra {
        if is_cancelled(cancelled) {
            return Ok(None);
        }
        let row = net_row(netlists, name, indices);
        budget.entry(&row)?;
        rows.push(row);
    }
    Ok(Some(rows))
}

/// Build one net's row from the net each input has in it, if any.
fn net_row<'a>(netlists: &[&'a Netlist], name: &'a str, indices: Vec<Option<usize>>) -> NetRow<'a> {
    let nets: Vec<Option<&'a Net>> = netlists.iter().zip(&indices).map(|(netlist, index)| index.and_then(|index| netlist.nets.get(index))).collect();
    let has_reference = nets.first().is_some_and(Option::is_some);
    let reference_netlist = netlists.first().copied();
    let reference_index = indices.first().copied().flatten();
    let same_as_reference = |position: usize| {
        position > 0
            && has_reference
            && reference_netlist.is_some_and(|reference| std::ptr::eq(reference, netlists[position]))
            && reference_index.is_some()
            && indices[position] == reference_index
    };
    let sets: Vec<Option<BTreeSet<Key<'a>>>> =
        nets.iter().enumerate().map(|(position, net)| if same_as_reference(position) { None } else { net.map(members) }).collect();
    let empty = BTreeSet::new();
    let reference = sets.first().and_then(Option::as_ref).unwrap_or(&empty);
    let status = nets
        .iter()
        .enumerate()
        .map(|(position, net)| match net {
            None => Status::Missing,
            Some(_) if same_as_reference(position) => Status::Same,
            Some(_) if has_reference && sets[position].as_ref() == Some(reference) => Status::Same,
            Some(_) => Status::Differs,
        })
        .collect();
    let mut seen = BTreeSet::new();
    let mut terminals = Vec::new();
    for (position, net) in nets.iter().enumerate() {
        if same_as_reference(position) {
            continue;
        }
        let Some(net) = net else {
            continue;
        };
        for terminal in &net.terminals {
            let key = (terminal.part.as_str(), terminal.terminal.as_str());
            if !seen.insert(key) {
                continue;
            }
            let listed = reference.contains(&key);
            let status = sets
                .iter()
                .enumerate()
                .map(|(slot, set)| {
                    let present = if same_as_reference(slot) { listed } else { set.as_ref().is_some_and(|set| set.contains(&key)) };
                    match (listed, present) {
                        (false, _) if slot == 0 => Status::Missing,
                        (here, there) if here == there => Status::Same,
                        (true, _) => Status::Missing,
                        (false, _) => Status::Differs,
                    }
                })
                .collect();
            terminals.push(TerminalRow { part: key.0, terminal: key.1, status });
        }
    }
    NetRow { name, indices, status, terminals }
}

/// Serialize a report, refusing one that cannot be written.
fn to_value(report: &impl Serialize) -> Result<Value, CommandError> {
    serde_json::to_value(report).map_err(|err| CommandError::Unavailable(err.to_string()))
}

/// Compare two to eight inputs with the first, the reference, without editing any of them.
/// Returns `matches` and `identical` (true when they hold for every input), one comparison per
/// later input in input order with the reference as the expected side, and for a full report
/// `nets`. Each input's text limit is checked by its reader; the report shares one 16 MiB and
/// 16,384-entry budget. Fails for too few or too many inputs, a project without the board an
/// accepted document names, a failed export, or a report over its budget.
pub fn compare_inputs(inputs: Vec<Input<'_>>, detail: Detail) -> Result<Value, CommandError> {
    compare_inputs_inner(inputs, detail, None, &mut WorkStats::default())?
        .ok_or_else(|| CommandError::Unavailable("netlist comparison canceled".into()))
}

fn compare_inputs_inner(
    inputs: Vec<Input<'_>>,
    detail: Detail,
    cancelled: Option<&AtomicBool>,
    stats: &mut WorkStats,
) -> Result<Option<Value>, CommandError> {
    if !(MIN_INPUTS..=MAX_INPUTS).contains(&inputs.len()) {
        return Err(CommandError::InvalidParams(format!("a comparison reads {MIN_INPUTS} to {MAX_INPUTS} inputs, not {}", inputs.len())));
    }
    let Some(netlists) = resolve_cancellable(inputs, cancelled, stats)? else {
        return Ok(None);
    };
    let refs: Vec<&Netlist> = netlists.iter().map(Arc::as_ref).collect();
    let Some((comparisons, nets)) = assemble_cancellable(&refs, detail, cancelled, stats)? else {
        return Ok(None);
    };
    let mut report = json!({
        "matches": comparisons.iter().all(|comparison| comparison.matches),
        "identical": comparisons.iter().all(|comparison| comparison.identical),
        "comparisons": to_value(&comparisons)?,
    });
    if let Some(nets) = nets {
        report["nets"] = to_value(&nets)?;
    }
    within_report_limit(report).map(Some)
}

/// The open project as an input.
fn open_input(project: &Project) -> Input<'_> {
    Input::Project { project, name: "the open project" }
}

/// Name an input in a refusal, counting from zero as the `inputs` list does.
fn input_error(index: usize) -> impl Fn(String) -> CommandError {
    move |error| CommandError::InvalidParams(format!("input {index}: {error}"))
}

/// Runtime authority for a deferred read-only netlist comparison, detecting session changes,
/// project reopenings, or any edit/Undo/Redo while the comparison runs off the editor thread.
#[derive(Clone, Debug)]
pub struct NetlistComparisonSource {
    snapshot: Option<Arc<Project>>,
    session: Arc<()>,
    opening: u64,
    revision: u64,
}

impl NetlistComparisonSource {
    /// Reject a different session, project reopening, or any edit/Undo/Redo since capture. This is
    /// deliberately conservative: it applies to file-only `inputs` too, which read no open
    /// project, because every reply reports the revision it was prepared at, so any edit since
    /// capture makes such a comparison stale.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && match &self.snapshot {
                Some(captured) => session.snapshot().is_some_and(|current| Arc::ptr_eq(captured, &current)),
                None => true,
            }
    }
}

enum RawInput {
    Open,
    Text(String),
}

enum RawComparison {
    Single(String),
    Many(Vec<RawInput>),
}

enum RawInputRef<'a> {
    Open,
    Text(&'a str),
}

enum RawComparisonRef<'a> {
    Single(&'a str),
    Many(Vec<RawInputRef<'a>>),
}

/// Validated read-only netlist comparison work that can parse, export and compare off the editor
/// thread without mutating session state. Dropping or cancelling it leaves the project untouched.
pub struct NetlistComparisonJob {
    source: NetlistComparisonSource,
    detail: Detail,
    pin_map: Option<Vec<TwinPin>>,
    comparison: RawComparison,
}

impl NetlistComparisonJob {
    /// Captured snapshot authority for staleness checks while work is in flight.
    pub fn source(&self) -> &NetlistComparisonSource {
        &self.source
    }

    /// Run parsing, export and comparison off the editor thread, stopping cooperatively if
    /// `cancelled` is set. Returns `Ok(None)` when canceled, including a cancel that arrives
    /// while the finished report is being serialized.
    pub fn run_cancellable(self, cancelled: &AtomicBool) -> Result<Option<Value>, CommandError> {
        let revision = self.source.revision;
        let reply =
            self.run_report(Some(cancelled), &mut WorkStats::default())?.map(|comparison| json!({"revision": revision, "comparison": comparison}));
        Ok(unless_cancelled(reply, cancelled))
    }

    fn run_report(&self, cancelled: Option<&AtomicBool>, stats: &mut WorkStats) -> Result<Option<Value>, CommandError> {
        let raw = match &self.comparison {
            RawComparison::Single(text) => RawComparisonRef::Single(text.as_str()),
            RawComparison::Many(items) => RawComparisonRef::Many(
                items
                    .iter()
                    .map(|item| match item {
                        RawInput::Open => RawInputRef::Open,
                        RawInput::Text(text) => RawInputRef::Text(text.as_str()),
                    })
                    .collect(),
            ),
        };
        run_raw_comparison(self.source.snapshot.as_deref(), self.detail, self.pin_map.as_deref(), raw, cancelled, stats)
    }

    #[cfg(test)]
    fn finish_with_stats(self) -> Result<(Value, WorkStats), CommandError> {
        let revision = self.source.revision;
        let mut stats = WorkStats::default();
        let comparison = self.run_report(None, &mut stats)?.ok_or_else(|| CommandError::Unavailable("netlist comparison canceled".into()))?;
        Ok((json!({"revision": revision, "comparison": comparison}), stats))
    }
}

fn parse_pin_map(value: Option<Value>, detail: Detail, input_count: usize) -> Result<Option<Vec<TwinPin>>, CommandError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if detail == Detail::Full {
        return Err(CommandError::InvalidParams("`report: \"full\"` is not supported with `pin_map`".into()));
    }
    if input_count != 2 {
        return Err(CommandError::InvalidParams("`pin_map` compares exactly two inputs".into()));
    }
    let pins: Vec<TwinPin> = serde_json::from_value(value).map_err(|error| CommandError::InvalidParams(format!("invalid `pin_map`: {error}")))?;
    if pins.is_empty() || pins.len() > MAX_PIN_MAP {
        return Err(CommandError::InvalidParams(format!("`pin_map` must list 1 to {MAX_PIN_MAP} pin pairs")));
    }
    Ok(Some(pins))
}

fn run_raw_comparison(
    snapshot: Option<&Project>,
    detail: Detail,
    pin_map: Option<&[TwinPin]>,
    raw: RawComparisonRef<'_>,
    cancelled: Option<&AtomicBool>,
    stats: &mut WorkStats,
) -> Result<Option<Value>, CommandError> {
    if is_cancelled(cancelled) {
        return Ok(None);
    }
    match raw {
        RawComparisonRef::Single(text) => {
            let project = snapshot.ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
            let found = Netlist::parse(text).map_err(CommandError::InvalidParams)?;
            let Some(netlists) = resolve_cancellable(vec![open_input(project), Input::Document(Box::new(found))], cancelled, stats)? else {
                return Ok(None);
            };
            if let Some(mapping) = pin_map {
                return compare_twins_cancellable(&netlists[0], &netlists[1], mapping, cancelled);
            }
            let refs: Vec<&Netlist> = netlists.iter().map(Arc::as_ref).collect();
            let Some((comparisons, nets)) = assemble_cancellable(&refs, detail, cancelled, stats)? else {
                return Ok(None);
            };
            let comparison = comparisons.first().ok_or_else(|| CommandError::Unavailable("the comparison produced no report".into()))?;
            let mut report = to_value(comparison)?;
            if let Some(nets) = nets {
                report["nets"] = to_value(&nets)?;
            }
            within_report_limit(report).map(Some)
        }
        RawComparisonRef::Many(items) => {
            let mut inputs = Vec::with_capacity(items.len());
            for (index, item) in items.into_iter().enumerate() {
                if is_cancelled(cancelled) {
                    return Ok(None);
                }
                match item {
                    RawInputRef::Open => {
                        let project = snapshot.ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
                        inputs.push(open_input(project));
                    }
                    RawInputRef::Text(text) => {
                        let parsed = Netlist::parse(text).map_err(input_error(index))?;
                        inputs.push(Input::Document(Box::new(parsed)));
                    }
                }
            }
            if let Some(mapping) = pin_map {
                if inputs.len() != 2 {
                    return Err(CommandError::InvalidParams("`pin_map` compares exactly two inputs".into()));
                }
                let Some(netlists) = resolve_cancellable(inputs, cancelled, stats)? else {
                    return Ok(None);
                };
                return compare_twins_cancellable(&netlists[0], &netlists[1], mapping, cancelled);
            }
            compare_inputs_inner(inputs, detail, cancelled, stats)
        }
    }
}

impl Session {
    /// Validate scope and parameter shape synchronously and capture an immutable snapshot handle
    /// (when an open project is needed), moving owned parameter strings into a background job
    /// without parsing, exporting or comparing on the caller's thread.
    pub fn prepare_netlist_comparison_owned(&self, mut params: Value) -> Result<NetlistComparisonJob, CommandError> {
        self.authorize_command(COMPARE_NETLIST)?;
        self.validate_project_command(COMPARE_NETLIST, &params)?;
        let detail = Detail::parse(&params["report"])?;
        let object = params.as_object_mut().ok_or_else(|| CommandError::InvalidParams("parameters must be an object".into()))?;
        let (netlist, inputs, pin_map) = (object.remove("netlist"), object.remove("inputs"), object.remove("pin_map"));
        let (snapshot, comparison, input_count) = match (netlist, inputs) {
            (Some(Value::String(text)), None) => {
                let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
                (Some(snapshot), RawComparison::Single(text), 2)
            }
            (Some(_), None) => return Err(CommandError::InvalidParams("`netlist` must be netlist text".into())),
            (None, Some(Value::Array(list))) => {
                let mut snapshot = None;
                let mut items = Vec::with_capacity(list.len());
                for (index, item) in list.into_iter().enumerate() {
                    match item {
                        Value::String(tag) if tag == "open" => {
                            if snapshot.is_none() {
                                snapshot = Some(self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?);
                            }
                            items.push(RawInput::Open);
                        }
                        Value::Object(mut entry) => {
                            let Some(Value::String(text)) = entry.remove("netlist") else {
                                return Err(input_error(index)("must be \"open\" or {\"netlist\": text}".into()));
                            };
                            items.push(RawInput::Text(text));
                        }
                        _ => return Err(input_error(index)("must be \"open\" or {\"netlist\": text}".into())),
                    }
                }
                let count = items.len();
                (snapshot, RawComparison::Many(items), count)
            }
            (None, Some(_)) => return Err(CommandError::InvalidParams("`inputs` must be a list".into())),
            _ => return Err(CommandError::InvalidParams(format!("`{COMPARE_NETLIST}` needs `netlist` or `inputs`, not both"))),
        };
        let pin_map = parse_pin_map(pin_map, detail, input_count)?;
        Ok(NetlistComparisonJob {
            source: NetlistComparisonSource {
                snapshot,
                session: Arc::clone(&self.clearance_identity),
                opening: self.history_root_revision(),
                revision: self.revision(),
            },
            detail,
            pin_map,
            comparison,
        })
    }

    /// Compare netlists without editing anything. With `params["netlist"]`, compare that text
    /// with what the open project exports now: the project netlist for a `schematic` document,
    /// or the accepted netlist of the board it names for an `accepted` one; the file is the found
    /// side and the design the expected side. With `params["inputs"]`, compare each listed input,
    /// `"open"` or `{"netlist": text}`, with the first ([`compare_inputs`]). `report: "full"` adds
    /// every net and terminal with a status per input. With `params["pin_map"]` and two inputs,
    /// compare only the declared pin pairs by exact net display name ([`compare_twins`]). Fails
    /// when neither or both of `netlist`/`inputs` are given, an open project is needed and none is
    /// open, a text is not a valid netlist, its board is not in the project, the export fails,
    /// `pin_map` is invalid or paired with more than two inputs or `report: "full"`, or the report
    /// exceeds its budget.
    pub(crate) fn compare_netlist(&self, params: &Value) -> Result<Value, CommandError> {
        let detail = Detail::parse(&params["report"])?;
        let (snapshot, raw, input_count) = match (params.get("netlist"), params.get("inputs")) {
            (Some(text), None) => {
                let project = self.open_project()?;
                let text = text.as_str().ok_or_else(|| CommandError::InvalidParams("`netlist` must be netlist text".into()))?;
                (Some(project), RawComparisonRef::Single(text), 2)
            }
            (None, Some(list)) => {
                let list = list.as_array().ok_or_else(|| CommandError::InvalidParams("`inputs` must be a list".into()))?;
                let mut snapshot = None;
                let mut items = Vec::with_capacity(list.len());
                for (index, item) in list.iter().enumerate() {
                    match item.as_str() {
                        Some("open") => {
                            if snapshot.is_none() {
                                snapshot = Some(self.open_project()?);
                            }
                            items.push(RawInputRef::Open);
                        }
                        _ => {
                            let text =
                                item["netlist"].as_str().ok_or_else(|| input_error(index)("must be \"open\" or {\"netlist\": text}".into()))?;
                            items.push(RawInputRef::Text(text));
                        }
                    }
                }
                let count = items.len();
                (snapshot, RawComparisonRef::Many(items), count)
            }
            _ => return Err(CommandError::InvalidParams(format!("`{COMPARE_NETLIST}` needs `netlist` or `inputs`, not both"))),
        };
        let pin_map = parse_pin_map(params.get("pin_map").cloned(), detail, input_count)?;
        run_raw_comparison(snapshot, detail, pin_map.as_deref(), raw, None, &mut WorkStats::default())?
            .ok_or_else(|| CommandError::Unavailable("netlist comparison canceled".into()))
    }
}

#[cfg(test)]
mod tests;
