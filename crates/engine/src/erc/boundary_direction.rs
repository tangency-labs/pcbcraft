//! Hierarchy boundary direction ERC rule, judged through the pin-type conflict table.
//!
//! Every child hierarchical label that a parent sheet symbol shows as a sheet pin is one sheet
//! boundary. Each side of it is checked on its own:
//! - the parent side: every component pin wired to the sheet pin, against the sheet pin's
//!   interface kind ([`ConnectionKind::from_sheet_pin`]);
//! - the child side: every component pin wired to the hierarchical label, against the label's
//!   net-facing kind ([`ConnectionKind::from_hierarchical_label`]), so an `input` label feeds
//!   its child net like a driver and an `output` label reads it.
//!
//! The net on each side is the project net with that one boundary cut, so pins reached through
//! net labels, globals or other sheets still count. If the sides remain connected, check the
//! shared net once, against the receiving face (the parent face for symmetric directions).
//! This avoids comparing a driver with its own signal. A cell that is `warning` or `error` in the
//! table produces one finding with that severity for the pin; an `ok` cell produces nothing.
//! The rule reads the table it is given, so changing a cell changes the result.

use super::waivers::{self, Screen};
use crate::{
    PartInstance, Project, SheetTarget,
    erc::conflict_table::{ConflictPair, ConflictSeverity, ConflictTable, ConnectionKind},
    hierarchy::Direction,
    schematic::{PinDefinition, Point, SymbolPlacement, Terminal, wiring::WireEndpoint},
};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::Arc;
use uuid::Uuid;

/// A component pin on one side of a sheet boundary conflicts with the boundary's direction.
pub const BOUNDARY_DIRECTION_CONFLICT: &str = "boundary_direction_conflict";
/// Maximum detailed findings retained in one report; `total_findings` is always exact.
pub const MAX_FINDINGS: usize = 256;
/// Number of component pin electrical types along the conflict-table axis.
const PIN_KIND_COUNT: usize = ConnectionKind::PIN_TYPES.len();

/// Which side of the sheet boundary a finding's pin is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The parent sheet, wired to the sheet pin.
    Parent,
    /// The child sheet, wired to the hierarchical label.
    Child,
}

impl Side {
    /// Return the lowercase side token (`"parent"` or `"child"`) used in finding keys and waiver circuits.
    fn as_str(self) -> &'static str {
        match self {
            Self::Parent => "parent",
            Self::Child => "child",
        }
    }
}

/// A navigable schematic position.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Appearance {
    pub sheet: SheetTarget,
    pub at: Point,
}

/// One conflicting pin on one side of a sheet boundary.
///
/// The key is `boundary_direction_conflict/<child sheet>/label-<id>/<side>/<part>/<terminal>`,
/// independent of report order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub key: String,
    pub rule: &'static str,
    pub severity: &'static str,
    /// The interface name shared by the sheet pin and the child label.
    pub name: String,
    /// The child label's authored direction.
    pub direction: Direction,
    /// `Parent/Child` path of the child sheet.
    pub path: String,
    pub side: Side,
    /// The table cell `<kind>:<kind>` that decided the severity.
    pub cell: String,
    /// The boundary kind on this side, such as `interface_output` for a child `input` label.
    pub interface_kind: ConnectionKind,
    pub part: String,
    pub reference: String,
    pub terminal: String,
    pub pin_kind: ConnectionKind,
    /// The sheet pin (parent side) or hierarchical label (child side).
    pub boundary: Appearance,
    /// The conflicting pin.
    pub pin: Appearance,
}

/// Snapshot-qualified boundary direction results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub project: Uuid,
    pub revision: u64,
    pub findings: Vec<Finding>,
    pub total_findings: u64,
    /// Error count across all findings, including omitted details.
    pub total_errors: u64,
    pub truncated: bool,
}

impl Report {
    /// A side counts at most one conflict per logical pin, but the same pins can conflict
    /// at thousands of boundaries. Widen before summing across sides, including on wasm32.
    fn record_side(&mut self, conflicts: usize, errors: usize) {
        self.total_findings += conflicts as u64;
        self.total_errors += errors as u64;
        self.truncated = self.total_findings > MAX_FINDINGS as u64;
    }
}

/// Where a placed unit is, and the part it belongs to.
struct Placed<'a> {
    sheet: SheetTarget,
    symbol: &'a SymbolPlacement,
    part: &'a PartInstance,
}

/// One sheet boundary connecting a parent sheet pin and its child hierarchical label.
struct BoundaryPair {
    name: String,
    direction: Direction,
    path: Arc<str>,
    label: u64,
    parent: Appearance,
    child: Appearance,
}

/// One deduplicated logical pin on a boundary-incident cut-net.
#[derive(Clone, Copy)]
struct NetPin<'a> {
    part_ordinal: u64,
    number: &'a str,
    terminal: Terminal,
    placed: &'a Placed<'a>,
    pin_kind: ConnectionKind,
}

impl PartialEq for NetPin<'_> {
    fn eq(&self, other: &Self) -> bool {
        (self.part_ordinal, self.number) == (other.part_ordinal, other.number)
    }
}

impl Eq for NetPin<'_> {}

impl PartialOrd for NetPin<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NetPin<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.part_ordinal, self.number).cmp(&(other.part_ordinal, other.number))
    }
}

/// One or two half-open intervals `[lo, hi)` in the bridge-block forest's Euler tour.
#[derive(Clone, Copy)]
enum EulerRanges {
    Empty,
    One(usize, usize),
    Two(usize, usize, usize, usize),
}

impl EulerRanges {
    /// Return the total count of pins with `kind_idx` across the stored half-open Euler ranges.
    ///
    /// Preconditions: `prefix` is a non-decreasing prefix-sum table with `kind_idx < PIN_KIND_COUNT`,
    /// every stored interval `[lo, hi)` satisfies `lo <= hi < prefix.len()`, and the two intervals
    /// in `EulerRanges::Two` are disjoint so pins are not double-counted.
    fn count(self, prefix: &[[usize; PIN_KIND_COUNT]], kind_idx: usize) -> usize {
        match self {
            Self::Empty => 0,
            Self::One(lo, hi) => prefix[hi][kind_idx] - prefix[lo][kind_idx],
            Self::Two(lo1, hi1, lo2, hi2) => (prefix[hi1][kind_idx] - prefix[lo1][kind_idx]) + (prefix[hi2][kind_idx] - prefix[lo2][kind_idx]),
        }
    }

    /// Return `true` when Euler position `pos` falls inside any stored half-open interval `[lo, hi)`.
    ///
    /// Intervals with `lo >= hi` are treated as empty and match no positions.
    fn contains(self, pos: usize) -> bool {
        match self {
            Self::Empty => false,
            Self::One(lo, hi) => lo <= pos && pos < hi,
            Self::Two(lo1, hi1, lo2, hi2) => (lo1 <= pos && pos < hi1) || (lo2 <= pos && pos < hi2),
        }
    }

    /// Invoke `f(lo, hi)` in order for each non-empty half-open interval (`lo < hi`).
    ///
    /// Empty ranges (`EulerRanges::Empty` or any interval with `lo >= hi`) are skipped.
    fn for_each(self, mut f: impl FnMut(usize, usize)) {
        match self {
            Self::Empty => {}
            Self::One(lo, hi) => {
                if lo < hi {
                    f(lo, hi);
                }
            }
            Self::Two(lo1, hi1, lo2, hi2) => {
                if lo1 < hi1 {
                    f(lo1, hi1);
                }
                if lo2 < hi2 {
                    f(lo2, hi2);
                }
            }
        }
    }
}

/// Bridge-block forest over boundary-incident cut-nets. Removing a single boundary edge either
/// leaves its connected component intact (non-bridge) or splits its rooted tree into one subtree
/// interval `[tin[sub], tout[sub])` and its complement `[tin[root], tin[sub]) U [tout[sub], tout[root])`.
struct BridgeForest {
    comp: Vec<usize>,
    tin: Vec<usize>,
    tout: Vec<usize>,
    root_of: Vec<usize>,
    is_bridge: Vec<bool>,
    bridge_child: Vec<Option<usize>>,
    comp_count: usize,
}

impl BridgeForest {
    /// Build the 2-edge-connected components and Euler-indexed bridge forest iteratively.
    fn build(vertex_count: usize, edges: &[(Option<usize>, Option<usize>)]) -> Self {
        let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); vertex_count];
        for (edge_id, &(u, v)) in edges.iter().enumerate() {
            if let (Some(u), Some(v)) = (u, v)
                && u != v
            {
                adj[u].push((edge_id, v));
                adj[v].push((edge_id, u));
            }
        }

        // Iterative Tarjan bridge finding on the boundary multigraph (parallel edges tracked by edge_id).
        struct TarjanFrame {
            node: usize,
            parent_edge: Option<usize>,
            next_adj: usize,
        }
        let mut disc = vec![0usize; vertex_count];
        let mut low = vec![0usize; vertex_count];
        let mut is_bridge = vec![false; edges.len()];
        let mut timer = 0usize;
        let mut stack: Vec<TarjanFrame> = Vec::new();
        for start in 0..vertex_count {
            if disc[start] != 0 {
                continue;
            }
            timer += 1;
            disc[start] = timer;
            low[start] = timer;
            stack.push(TarjanFrame { node: start, parent_edge: None, next_adj: 0 });
            while let Some(frame) = stack.last_mut() {
                let u = frame.node;
                if frame.next_adj < adj[u].len() {
                    let (edge_id, v) = adj[u][frame.next_adj];
                    frame.next_adj += 1;
                    if Some(edge_id) == frame.parent_edge {
                        continue;
                    }
                    if disc[v] == 0 {
                        timer += 1;
                        disc[v] = timer;
                        low[v] = timer;
                        stack.push(TarjanFrame { node: v, parent_edge: Some(edge_id), next_adj: 0 });
                    } else {
                        low[u] = low[u].min(disc[v]);
                    }
                } else if let Some(finished) = stack.pop()
                    && let (Some(parent), Some(edge_id)) = (stack.last(), finished.parent_edge)
                {
                    let p = parent.node;
                    low[p] = low[p].min(low[u]);
                    if low[u] > disc[p] {
                        is_bridge[edge_id] = true;
                    }
                }
            }
        }

        // Contract non-bridge edges into 2-edge-connected components iteratively.
        let mut comp = vec![usize::MAX; vertex_count];
        let mut comp_count = 0usize;
        let mut pending: Vec<usize> = Vec::new();
        for start in 0..vertex_count {
            if comp[start] != usize::MAX {
                continue;
            }
            let id = comp_count;
            comp_count += 1;
            comp[start] = id;
            pending.push(start);
            while let Some(u) = pending.pop() {
                for &(edge_id, v) in &adj[u] {
                    if !is_bridge[edge_id] && comp[v] == usize::MAX {
                        comp[v] = id;
                        pending.push(v);
                    }
                }
            }
        }

        // Build the bridge forest and its Euler tour intervals iteratively.
        let mut tree_adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); comp_count];
        for (edge_id, &(u, v)) in edges.iter().enumerate() {
            if is_bridge[edge_id]
                && let (Some(u), Some(v)) = (u, v)
            {
                let (c1, c2) = (comp[u], comp[v]);
                if c1 != c2 {
                    tree_adj[c1].push((edge_id, c2));
                    tree_adj[c2].push((edge_id, c1));
                }
            }
        }
        struct TreeFrame {
            node: usize,
            parent: Option<usize>,
            next_adj: usize,
        }
        let mut tin = vec![usize::MAX; comp_count];
        let mut tout = vec![0usize; comp_count];
        let mut root_of = vec![0usize; comp_count];
        let mut bridge_child = vec![None; edges.len()];
        let mut euler_timer = 0usize;
        let mut tree_stack: Vec<TreeFrame> = Vec::new();
        for root in 0..comp_count {
            if tin[root] != usize::MAX {
                continue;
            }
            tin[root] = euler_timer;
            euler_timer += 1;
            root_of[root] = root;
            tree_stack.push(TreeFrame { node: root, parent: None, next_adj: 0 });
            while let Some(frame) = tree_stack.last_mut() {
                let c = frame.node;
                if frame.next_adj < tree_adj[c].len() {
                    let (edge_id, next) = tree_adj[c][frame.next_adj];
                    frame.next_adj += 1;
                    if Some(next) == frame.parent || tin[next] != usize::MAX {
                        continue;
                    }
                    tin[next] = euler_timer;
                    euler_timer += 1;
                    root_of[next] = root;
                    bridge_child[edge_id] = Some(next);
                    tree_stack.push(TreeFrame { node: next, parent: Some(c), next_adj: 0 });
                } else {
                    tout[c] = euler_timer;
                    tree_stack.pop();
                }
            }
        }

        Self { comp, tin, tout, root_of, is_bridge, bridge_child, comp_count }
    }

    /// Euler intervals of all 2ECCs reachable from `start_vertex` when only `boundary_idx` is cut.
    fn side_ranges(&self, boundary_idx: usize, start_vertex: Option<usize>) -> EulerRanges {
        let Some(v) = start_vertex else {
            return EulerRanges::Empty;
        };
        let c = self.comp[v];
        let r = self.root_of[c];
        if !self.is_bridge[boundary_idx] {
            return EulerRanges::One(self.tin[r], self.tout[r]);
        }
        let Some(sub) = self.bridge_child[boundary_idx] else {
            return EulerRanges::One(self.tin[r], self.tout[r]);
        };
        if c == sub {
            EulerRanges::One(self.tin[sub], self.tout[sub])
        } else {
            EulerRanges::Two(self.tin[r], self.tin[sub], self.tout[sub], self.tout[r])
        }
    }
}

/// Build the `Parent/Child/...` path of one sheet, stopping on the first revisit if cyclic.
fn sheet_path_for(id: Uuid, names: &BTreeMap<Uuid, &str>, parents: &BTreeMap<Uuid, Uuid>) -> Arc<str> {
    let mut segments = Vec::new();
    let mut visited = BTreeSet::new();
    let mut cursor = Some(id);
    while let Some(sheet) = cursor {
        if !visited.insert(sheet) {
            break;
        }
        segments.push(names.get(&sheet).copied().unwrap_or_default());
        cursor = parents.get(&sheet).copied();
    }
    segments.reverse();
    Arc::from(segments.join("/"))
}

/// `Parent/Child/...` path of each sheet, guarding against cycles with a visited set.
fn sheet_paths(project: &Project) -> BTreeMap<Uuid, Arc<str>> {
    let names: BTreeMap<Uuid, &str> = project.sheets.iter().map(|sheet| (sheet.sheet_id, sheet.sheet_name.as_str())).collect();
    let parents: BTreeMap<Uuid, Uuid> =
        project.sheets.iter().flat_map(|sheet| sheet.subsheets.iter().map(move |block| (block.child, sheet.sheet_id))).collect();
    names.keys().map(|&id| (id, sheet_path_for(id, &names, &parents))).collect()
}

/// Every sheet boundary, in sheet order, sheet-symbol order and child-label order.
fn boundaries(project: &Project) -> Vec<BoundaryPair> {
    let paths = sheet_paths(project);
    let mut out = Vec::new();
    for sheet in project.sheets.iter() {
        let parent_target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        for block in sheet.subsheets.iter() {
            let Some(path) = paths.get(&block.child) else {
                continue;
            };
            let child_target = SheetTarget { project: project.id(), sheet: block.child };
            for pin in project.sheet_pins(block) {
                let label = pin.label;
                out.push(BoundaryPair {
                    name: label.name.clone(),
                    direction: label.direction,
                    path: Arc::clone(path),
                    label: label.id,
                    parent: Appearance { sheet: parent_target, at: pin.at },
                    child: Appearance { sheet: child_target, at: label.at },
                });
            }
        }
    }
    out
}

/// Evaluate boundary directions on `project` with the default conflict table. Read-only.
pub fn check(project: &Project, revision: u64) -> Report {
    check_with(project, revision, &ConflictTable::defaults())
}

/// The same check with the default table, leaving out the findings `screen` covers.
pub(crate) fn screen(project: &Project, revision: u64, screen: &mut Screen) -> Report {
    screen_with(project, revision, &ConflictTable::defaults(), screen)
}

/// Evaluate boundary directions on `project` with `table`. Read-only; two runs with one table
/// on one revision produce identical findings in identical order.
pub fn check_with(project: &Project, revision: u64, table: &ConflictTable) -> Report {
    screen_with(project, revision, table, &mut Screen::default())
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkCounts {
    watched_candidates: usize,
    detail_pins_visited: usize,
}

#[cfg(not(test))]
struct WorkCounts;

impl WorkCounts {
    fn new() -> Self {
        #[cfg(test)]
        {
            Self { watched_candidates: 0, detail_pins_visited: 0 }
        }
        #[cfg(not(test))]
        {
            Self
        }
    }

    #[inline]
    fn record_watched_candidate(&mut self) {
        #[cfg(test)]
        {
            self.watched_candidates += 1;
        }
    }

    #[inline]
    fn record_detail_pin(&mut self) {
        #[cfg(test)]
        {
            self.detail_pins_visited += 1;
        }
    }
}

type FaceKey = (Uuid, u64, Side);
type PinKey<'a> = (u64, &'a str);

struct ParsedKey<'a> {
    child_sheet: Uuid,
    label: u64,
    side: Side,
    part_ordinal: u64,
    terminal: &'a str,
}

/// Parse a `boundary_direction_conflict/<sheet-uuid>/label-<id>/<side>/component-<ordinal>/<terminal>`
/// finding key into its structured fields for targeted waiver screening.
///
/// Returns `None` if the key lacks the `boundary_direction_conflict/` prefix, has fewer than six
/// `/`-separated segments, contains an invalid sheet UUID, lacks a valid `label-<u64>` or
/// `component-<u64>` segment, or uses a side token other than `"parent"` or `"child"`. Everything
/// after the fifth `/` is preserved verbatim as `terminal`.
fn parse_finding_key(key: &str) -> Option<ParsedKey<'_>> {
    let rest = key.strip_prefix(BOUNDARY_DIRECTION_CONFLICT)?.strip_prefix('/')?;
    let (sheet_str, rest) = rest.split_once('/')?;
    let child_sheet = Uuid::parse_str(sheet_str).ok()?;
    let (label_str, rest) = rest.split_once('/')?;
    let label = label_str.strip_prefix("label-")?.parse::<u64>().ok()?;
    let (side_str, rest) = rest.split_once('/')?;
    let side = match side_str {
        "parent" => Side::Parent,
        "child" => Side::Child,
        _ => return None,
    };
    let (part_str, terminal) = rest.split_once('/')?;
    let part_ordinal = part_str.strip_prefix("component-")?.parse::<u64>().ok()?;
    Some(ParsedKey { child_sheet, label, side, part_ordinal, terminal })
}

/// Format the stable finding key for one conflicting pin on a boundary side.
fn finding_key(pair: &BoundaryPair, side: Side, pin: NetPin<'_>) -> String {
    format!("{BOUNDARY_DIRECTION_CONFLICT}/{}/label-{}/{}/{}/{}", pair.child.sheet.id(), pair.label, side.as_str(), pin.placed.part.id(), pin.number)
}

/// Build one detailed `Finding`, falling back to the symbol origin if pin geometry is unavailable.
fn make_finding(
    pair: &BoundaryPair,
    side: Side,
    side_kind: ConnectionKind,
    boundary_at: &Appearance,
    pin: NetPin<'_>,
    severity: &'static str,
    key: String,
) -> Finding {
    let position = pin
        .placed
        .symbol
        .unit_definition()
        .pin_index(pin.terminal.number())
        .and_then(|idx| pin.placed.symbol.pins().get(idx).copied())
        .unwrap_or(pin.placed.symbol.position);
    Finding {
        key,
        rule: BOUNDARY_DIRECTION_CONFLICT,
        severity,
        name: pair.name.clone(),
        direction: pair.direction,
        path: pair.path.to_string(),
        side,
        cell: ConflictPair::new(pin.pin_kind, side_kind).key(),
        interface_kind: side_kind,
        part: pin.placed.part.id(),
        reference: pin.placed.part.reference().to_owned(),
        terminal: pin.number.to_owned(),
        pin_kind: pin.pin_kind,
        boundary: boundary_at.clone(),
        pin: Appearance { sheet: pin.placed.sheet, at: position },
    }
}

/// Evaluate boundary directions against `table`, applying waiver screening from `screen`.
fn screen_with(project: &Project, revision: u64, table: &ConflictTable, screen: &mut Screen<'_>) -> Report {
    screen_with_work(project, revision, table, screen).0
}

/// Evaluate all sheet boundaries against `table` under `screen`, returning the report and test
/// work counters.
///
/// Returns an empty report immediately when the project has no sheet boundaries. Otherwise builds
/// the boundary-cut graph and bridge-block Euler forest once, deduplicating logical pins per
/// component and skipping power-symbol terminals. Non-bridge edges with both endpoints present
/// check only the receiving side (`Side::Child` for `Direction::Output`, `Side::Parent` otherwise)
/// so a bypassed net is not counted against its own driver.
///
/// Per-side conflict and error totals come from Euler prefix sums. When `screen.watches()` is true,
/// only parsed watched keys for each `(child_sheet, label, side)` face are checked against
/// `screen.covers`: each covered conflict decrements `side_conflicts` (and `side_errors` for
/// `ConflictSeverity::Error`) by one and skips detail emission, while uncovered, probe-only,
/// stale/changed, `Ok`, or out-of-range watched candidates leave the counts unchanged. Each side is
/// then accumulated via `Report::record_side`, retaining at most `MAX_FINDINGS` lowest-ordered
/// uncovered findings while keeping `total_findings`, `total_errors`, and `truncated` exact.
fn screen_with_work(project: &Project, revision: u64, table: &ConflictTable, screen: &mut Screen<'_>) -> (Report, WorkCounts) {
    let mut report = Report { project: project.id(), revision, findings: Vec::new(), total_findings: 0, total_errors: 0, truncated: false };
    let mut work = WorkCounts::new();
    let pairs = boundaries(project);
    if pairs.is_empty() {
        return (report, work);
    }

    // Index watched boundary-direction keys (open waivers and unresolved probe) by face so
    // aggregate prefix counting stays active even when `screen.watches()` is true.
    let mut watched: BTreeMap<FaceKey, BTreeSet<PinKey<'_>>> = BTreeMap::new();
    let mut watched_pins: BTreeMap<u64, BTreeSet<&str>> = BTreeMap::new();
    if screen.watches() {
        for raw_key in screen.watched_keys() {
            if let Some(parsed) = parse_finding_key(raw_key) {
                watched.entry((parsed.child_sheet, parsed.label, parsed.side)).or_default().insert((parsed.part_ordinal, parsed.terminal));
                watched_pins.entry(parsed.part_ordinal).or_default().insert(parsed.terminal);
            }
        }
    }

    let mut placed: BTreeMap<u64, Placed<'_>> = BTreeMap::new();
    for sheet in project.sheets.iter() {
        let target = SheetTarget { project: project.id(), sheet: sheet.sheet_id };
        for symbol in sheet.symbols.iter() {
            if let Some(part) = project.components.get(&symbol.component) {
                placed.insert(symbol.ordinal, Placed { sheet: target, symbol, part });
            }
        }
    }

    // Build the boundary-cut connectivity graph once; `overview_net_index` builds the interface
    // lookup map once and serves every SheetPin/Label lookup in O(log N_interfaces).
    let graph = project.boundary_cut_connectivity();

    // Map each boundary-incident cut-net to a dense vertex id and record the boundary edges.
    let mut net_to_vertex: BTreeMap<usize, usize> = BTreeMap::new();
    let mut vertex_to_net: Vec<usize> = Vec::new();
    let mut edges: Vec<(Option<usize>, Option<usize>)> = Vec::with_capacity(pairs.len());
    for pair in &pairs {
        let mut intern = |endpoint| {
            let net_idx = graph.overview_net_index(endpoint)?;
            let vertex = *net_to_vertex.entry(net_idx).or_insert_with(|| {
                let id = vertex_to_net.len();
                vertex_to_net.push(net_idx);
                id
            });
            Some(vertex)
        };
        let parent_v = intern(WireEndpoint::SheetPin(pair.label));
        let child_v = intern(WireEndpoint::Label(pair.label));
        edges.push((parent_v, child_v));
    }

    let forest = BridgeForest::build(vertex_to_net.len(), &edges);

    // Deduplicate logical pins once per boundary-incident cut-net and bucket by (pin_kind, euler_pos).
    let mut pin_defs: BTreeMap<u64, BTreeMap<&str, &PinDefinition>> = BTreeMap::new();
    let mut seen_pins: BTreeSet<(u64, &str)> = BTreeSet::new();
    let mut counts: Vec<[usize; PIN_KIND_COUNT]> = vec![[0; PIN_KIND_COUNT]; forest.comp_count];
    let mut by_kind_and_pos: [BTreeMap<usize, Vec<NetPin<'_>>>; PIN_KIND_COUNT] = std::array::from_fn(|_| BTreeMap::new());
    let mut watched_pin_info: BTreeMap<u64, BTreeMap<&str, (usize, NetPin<'_>)>> = BTreeMap::new();

    for (vertex, &net_idx) in vertex_to_net.iter().enumerate() {
        let pos = forest.tin[forest.comp[vertex]];
        for &terminal in &graph.nets[net_idx] {
            let Some(at) = placed.get(&terminal.symbol) else {
                continue;
            };
            // A power symbol names and joins the rail but is not a physical load.
            if at.symbol.definition.power_terminal() == Some(terminal.number()) {
                continue;
            }
            let defs =
                pin_defs.entry(at.part.ordinal).or_insert_with(|| at.part.definition.pins().iter().map(|pin| (pin.number.as_str(), pin)).collect());
            let Some(&definition) = defs.get(terminal.number()) else {
                continue;
            };
            let number = definition.number.as_str();
            if !seen_pins.insert((at.part.ordinal, number)) {
                continue;
            }
            let pin_kind = ConnectionKind::from(project.effective_pin(at.part, definition).1);
            let kind_idx = pin_kind.index();
            if kind_idx >= PIN_KIND_COUNT {
                continue;
            }
            let net_pin = NetPin { part_ordinal: at.part.ordinal, number, terminal, placed: at, pin_kind };
            counts[pos][kind_idx] += 1;
            by_kind_and_pos[kind_idx].entry(pos).or_default().push(net_pin);
            if watched_pins.get(&at.part.ordinal).is_some_and(|pins| pins.contains(number)) {
                watched_pin_info.entry(at.part.ordinal).or_default().insert(number, (pos, net_pin));
            }
        }
    }

    // Flatten non-empty Euler buckets per pin kind and sort each bucket once by (part_ordinal, number).
    let mut nonempty_pos: [Vec<usize>; PIN_KIND_COUNT] = std::array::from_fn(|_| Vec::new());
    let mut pins_at_pos: [Vec<Vec<NetPin<'_>>>; PIN_KIND_COUNT] = std::array::from_fn(|_| Vec::new());
    for (k, buckets) in by_kind_and_pos.into_iter().enumerate() {
        nonempty_pos[k].reserve(buckets.len());
        pins_at_pos[k].reserve(buckets.len());
        for (pos, mut pins) in buckets {
            pins.sort_unstable();
            nonempty_pos[k].push(pos);
            pins_at_pos[k].push(pins);
        }
    }

    // Prefix sums over Euler order yield exact per-side conflict counts in O(PIN_KIND_COUNT).
    let mut prefix: Vec<[usize; PIN_KIND_COUNT]> = Vec::with_capacity(forest.comp_count + 1);
    prefix.push([0; PIN_KIND_COUNT]);
    let mut running = [0usize; PIN_KIND_COUNT];
    for row in &counts {
        for (acc, &delta) in running.iter_mut().zip(row.iter()) {
            *acc += delta;
        }
        prefix.push(running);
    }

    for (boundary_idx, pair) in pairs.iter().enumerate() {
        let (parent_v, child_v) = edges[boundary_idx];
        // A missing endpoint is also a non-bridge, but its opposite side still needs checking.
        // Only a bypass makes both faces see the same pins, including the signal's own driver.
        let shared_net = parent_v.is_some() && child_v.is_some() && !forest.is_bridge[boundary_idx];
        let receiving_side = if pair.direction == Direction::Output { Side::Child } else { Side::Parent };
        let sides = [
            (Side::Parent, parent_v, ConnectionKind::from_sheet_pin(pair.direction), &pair.parent),
            (Side::Child, child_v, ConnectionKind::from_hierarchical_label(pair.direction), &pair.child),
        ];
        for (side, start_vertex, side_kind, boundary_at) in sides {
            if shared_net && side != receiving_side {
                continue;
            }
            let ranges = forest.side_ranges(boundary_idx, start_vertex);
            let mut side_conflicts = 0usize;
            let mut side_errors = 0usize;
            for (k, &pin_type) in ConnectionKind::PIN_TYPES.iter().enumerate() {
                let severity = table.get(ConnectionKind::Pin(pin_type), side_kind);
                if severity != ConflictSeverity::Ok {
                    let count = ranges.count(&prefix, k);
                    side_conflicts += count;
                    if severity == ConflictSeverity::Error {
                        side_errors += count;
                    }
                }
            }

            let mut covered_pins: BTreeSet<(u64, &str)> = BTreeSet::new();
            if let Some(candidates) = watched.get(&(pair.child.sheet.id(), pair.label, side)) {
                for &(part_ordinal, terminal) in candidates {
                    work.record_watched_candidate();
                    let Some(&(pos, pin)) = watched_pin_info.get(&part_ordinal).and_then(|pins| pins.get(terminal)) else {
                        continue;
                    };
                    if !ranges.contains(pos) {
                        continue;
                    }
                    let severity = table.get(pin.pin_kind, side_kind);
                    let severity_str = match severity {
                        ConflictSeverity::Ok => continue,
                        ConflictSeverity::Warning => "warning",
                        ConflictSeverity::Error => "error",
                    };
                    let key = finding_key(pair, side, pin);
                    let circuit = || {
                        vec![
                            pair.name.clone(),
                            serde_json::json!(pair.direction).to_string(),
                            side.as_str().to_owned(),
                            serde_json::json!(pin.pin_kind).to_string(),
                            severity_str.to_owned(),
                        ]
                    };
                    if screen.covers(&key, None, circuit, || {
                        waivers::Finding::BoundaryDirection(make_finding(pair, side, side_kind, boundary_at, pin, severity_str, key.clone()))
                    }) {
                        side_conflicts -= 1;
                        if severity == ConflictSeverity::Error {
                            side_errors -= 1;
                        }
                        covered_pins.insert((pin.part_ordinal, pin.number));
                    }
                }
            }

            report.record_side(side_conflicts, side_errors);
            let need = MAX_FINDINGS.saturating_sub(report.findings.len());
            if side_conflicts == 0 || need == 0 {
                continue;
            }

            let mut selected = BinaryHeap::with_capacity(need.min(side_conflicts));
            for (k, &pin_type) in ConnectionKind::PIN_TYPES.iter().enumerate() {
                if table.get(ConnectionKind::Pin(pin_type), side_kind) == ConflictSeverity::Ok {
                    continue;
                }
                ranges.for_each(|lo, hi| {
                    let positions = &nonempty_pos[k];
                    let start = positions.partition_point(|&pos| pos < lo);
                    for idx in start..positions.len() {
                        if positions[idx] >= hi {
                            break;
                        }
                        for &pin in &pins_at_pos[k][idx] {
                            work.record_detail_pin();
                            if !covered_pins.is_empty() && covered_pins.contains(&(pin.part_ordinal, pin.number)) {
                                continue;
                            }
                            if selected.len() < need {
                                selected.push(pin);
                            } else if selected.peek().is_some_and(|worst| pin < *worst) {
                                selected.pop();
                                selected.push(pin);
                            } else {
                                break;
                            }
                        }
                    }
                });
            }

            for pin in selected.into_sorted_vec() {
                let severity = match table.get(pin.pin_kind, side_kind) {
                    ConflictSeverity::Ok => continue,
                    ConflictSeverity::Warning => "warning",
                    ConflictSeverity::Error => "error",
                };
                let key = finding_key(pair, side, pin);
                report.findings.push(make_finding(pair, side, side_kind, boundary_at, pin, severity, key));
            }
        }
    }

    (report, work)
}

#[cfg(test)]
mod tests;
