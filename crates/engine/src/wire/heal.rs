//! Bounded normalization of deliberately edited wire geometry, adapted from the independent
//! PCBcraft Next overlap/split/merge workflow. Crossings alone never create graph edges.

use super::{Anchor, MAX_BENDS, OnPath, locate, valid_point};
use crate::{
    CommandError, MAX_OBJECT_ID, Project,
    schematic::{Point, Wire, WireEndpoint, wiring::MAX_WIRES},
};
use protected::Protected;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, hash_map::Entry},
    sync::Arc,
};

mod box_index;
mod detach;
mod loops;
mod named_move;
mod protected;
mod tails;
mod touching;

use touching::Connections;
pub use touching::{Healing, Landing};

/// Normalize one orthogonal draft using the same retrace and self-loop cleanup as committed
/// edits. Endpoints stay fixed; this never inspects other wires or creates electrical links.
/// Accept at most twice the authored route bound to allow a temporary elbow at each anchor.
/// Invalid coordinates, diagonal legs and excessive comparison work fail without mutation.
pub fn normalized_path(path: &[Point]) -> Result<Vec<Point>, CommandError> {
    if path.is_empty()
        || path.len() > 2 * (MAX_BENDS + 2)
        || !path.iter().all(valid_point)
        || path.windows(2).any(|p| p[0].x_nm != p[1].x_nm && p[0].y_nm != p[1].y_nm)
    {
        return Err(CommandError::InvalidParams("invalid orthogonal wire preview".into()));
    }
    let mut path = path.to_vec();
    simplify(&mut path);
    loops::erase_path_loops(&mut path, &[], &mut 200_000)?;
    Ok(path)
}

/// One disposable edit owns allocation and comparison budgets; nothing reaches history on error.
pub(super) struct Edit {
    pub project: Project,
    next: u64,
    budget: usize,
    attachments: crate::no_connect::WireAttachments,
    /// Pins, original free ends, marked ends and real branches survive cleanup. Unmarked
    /// degree-two transit junctions may disappear when a retrace makes them redundant.
    protected: Protected,
    /// Positions of pins and named anchors, kept only while `contacts` or `heal` runs: neither
    /// moves a symbol or an anchor, so each route end is resolved once per pass, not per scan.
    ends: Option<RefCell<HashMap<WireEndpoint, Option<Point>>>>,
    /// The active drawing gesture wins over a redundant older route. Manual cleanup and
    /// geometry-only moves have no preferred path and retain their length-based policy.
    preferred: BTreeSet<u64>,
    pub touched: BTreeSet<u64>,
    /// Which wires each wire of the candidate descends from, through splits and healing merges.
    pub lineage: Lineage,
    /// Wires visited by endpoint rewrites in `merge` and `merge_within`, so tests can bound
    /// that work independently of the comparison budget.
    rewrites: usize,
    /// Free ends that `contacts` leaves off any pin they land on, so a move can be checked
    /// without the connections its caller asked for.
    held: BTreeSet<u64>,
}

/// Which wires of the project before an edit each wire of its candidate descends from. A wire
/// without a record descends only from itself, so a newly drawn wire descends from no older
/// wire. A piece cut from a wire inherits that wire's sources; a wire that healing merges
/// with another (a duplicate run or a straight-through junction) adds the removed wire's
/// sources to its own. Removing a wire without merging it into a survivor records nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lineage(BTreeMap<u64, BTreeSet<u64>>);

impl Lineage {
    /// The wires `wire` descends from: only itself unless a split or merge recorded more.
    pub fn sources(&self, wire: u64) -> BTreeSet<u64> {
        self.0.get(&wire).cloned().unwrap_or_else(|| BTreeSet::from([wire]))
    }

    /// The `wires` themselves and every piece cut from one of them so far, each with the wire it
    /// comes from.
    fn pieces(&self, wires: &BTreeSet<u64>) -> BTreeMap<u64, u64> {
        let cut = self.0.iter().filter_map(|(&piece, sources)| Some((piece, *sources.intersection(wires).next()?)));
        cut.chain(wires.iter().map(|&wire| (wire, wire))).collect()
    }

    /// Record that `piece` was cut from `wire`, so it descends from exactly what `wire` does.
    fn split(&mut self, wire: u64, piece: u64) {
        let sources = self.sources(wire);
        self.0.insert(piece, sources);
    }

    /// Record that `kept` now also draws the route of `removed`, which is gone: `kept` keeps
    /// its own sources and gains those of `removed`.
    fn absorb(&mut self, kept: u64, removed: u64) {
        let mut sources = self.sources(kept);
        sources.extend(self.sources(removed));
        self.0.remove(&removed);
        self.0.insert(kept, sources);
    }
}

/// Wires moved over stationary pins in one edit, which connect to those pins.
#[derive(Default)]
struct Passing {
    /// Ordinals of the wires.
    wires: BTreeSet<u64>,
    /// Connect only pins that are on no net yet, so passing a pin never joins two nets.
    unconnected_only: bool,
}

impl Passing {
    /// The wire whose leg or corner `edit` slides. Moving a junction reshapes every attached wire
    /// and connects only where the junction lands, so it passes none.
    fn slid(edit: &super::Reshape) -> Self {
        let wires = match edit {
            super::Reshape::Segment { wire, .. } | super::Reshape::Corner { wire, .. } => super::parse_id(wire, "wire-").into_iter().collect(),
            super::Reshape::Junction(_) => BTreeSet::new(),
        };
        Self { wires, unconnected_only: false }
    }
}

/// Remove repeated, redundant collinear and doubled-back points without changing the endpoints.
fn simplify(path: &mut Vec<Point>) {
    simplify_keeping(path, &[]);
}

/// [`simplify`], except that a doubled-back point stays when removing it would take one of
/// `keep` (a label or power pin on the route) off the path; straight-run points still go.
fn simplify_keeping(path: &mut Vec<Point>, keep: &[Point]) {
    path.dedup();
    let mut i = 1;
    while i + 1 < path.len() {
        let (a, b, c) = (path[i - 1], path[i], path[i + 1]);
        let drops = |p: Point| (on_segment(p, a, b) || on_segment(p, b, c)) && !on_segment(p, a, c);
        if ((a.x_nm == b.x_nm && b.x_nm == c.x_nm) || (a.y_nm == b.y_nm && b.y_nm == c.y_nm)) && !keep.iter().any(|&p| drops(p)) {
            path.remove(i);
            path.dedup();
            i = i.saturating_sub(1).max(1);
        } else {
            i += 1;
        }
    }
}

/// Whether an anchor is a symbol's pin, which no other pin can be merged into.
fn is_pin(anchor: Anchor) -> bool {
    matches!(anchor, Anchor::Existing(WireEndpoint::Terminal(_)))
}

/// A nonzero orthogonal interval includes its boundary, for intentional endpoint contact.
fn on_segment(p: Point, a: Point, b: Point) -> bool {
    (a.x_nm == b.x_nm && p.x_nm == a.x_nm && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm))
        || (a.y_nm == b.y_nm && p.y_nm == a.y_nm && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm))
}

/// Locate the nearer end of a three-leg U-shaped return. The shortcut must land inside the
/// first leg; a plain elbow, a straight continuation or a return past that leg is unchanged.
fn return_corner(path: &[Point]) -> Option<Point> {
    let [a, b, c, d] = *path.last_chunk::<4>()?;
    let at = if a.x_nm == b.x_nm && b.y_nm == c.y_nm && c.x_nm == d.x_nm {
        Point { x_nm: b.x_nm, y_nm: d.y_nm }
    } else if a.y_nm == b.y_nm && b.x_nm == c.x_nm && c.y_nm == d.y_nm {
        Point { x_nm: d.x_nm, y_nm: b.y_nm }
    } else {
        return None;
    };
    (at != a && at != b && at != d && on_segment(at, a, b)).then_some(at)
}

/// Pins hit by a drawn route, grouped by exact grid position: each entry is one contact.
type Contacts = BTreeMap<(i64, i64), Vec<WireEndpoint>>;

/// One piece of a route drawn in this edit, with the endpoints and path it has in the
/// candidate. `connect_drawn_pins` keeps these current through its own splits and merges.
struct DrawnPiece {
    id: u64,
    /// The piece's position in the sheet's wire list; wires are only appended while pins attach.
    index: usize,
    endpoints: [WireEndpoint; 2],
    path: Vec<Point>,
}

/// The two halves of a split wire path; both contain the split point.
type Halves = (Vec<Point>, Vec<Point>);

/// Split a wire path at a point on it into the two halves `Edit::split` stores, sharing the
/// point. Returns `None` when the point is either end of the path, where nothing is split, and
/// an error when it is not on exactly one leg or corner (see `locate`).
fn split_path(path: &[Point], at: Point) -> Result<Option<Halves>, CommandError> {
    Ok(match locate(path, at)? {
        OnPath::Corner(0) => None,
        OnPath::Corner(k) if k + 1 == path.len() => None,
        OnPath::Corner(k) => Some((path[..=k].to_vec(), path[k..].to_vec())),
        OnPath::Leg(k) => Some((path[..=k].iter().copied().chain([at]).collect(), [at].into_iter().chain(path[k + 1..].iter().copied()).collect())),
    })
}

/// A strictly positive collinear overlap; perpendicular crossings and point contact are excluded.
pub(super) fn overlap(a: &[Point], b: &[Point]) -> Option<(Point, Point)> {
    if a[0].y_nm == a[1].y_nm && b[0].y_nm == b[1].y_nm && a[0].y_nm == b[0].y_nm {
        let lo = a[0].x_nm.min(a[1].x_nm).max(b[0].x_nm.min(b[1].x_nm));
        let hi = a[0].x_nm.max(a[1].x_nm).min(b[0].x_nm.max(b[1].x_nm));
        (lo < hi).then_some((Point { x_nm: lo, y_nm: a[0].y_nm }, Point { x_nm: hi, y_nm: a[0].y_nm }))
    } else if a[0].x_nm == a[1].x_nm && b[0].x_nm == b[1].x_nm && a[0].x_nm == b[0].x_nm {
        let lo = a[0].y_nm.min(a[1].y_nm).max(b[0].y_nm.min(b[1].y_nm));
        let hi = a[0].y_nm.max(a[1].y_nm).min(b[0].y_nm.max(b[1].y_nm));
        (lo < hi).then_some((Point { x_nm: a[0].x_nm, y_nm: lo }, Point { x_nm: a[0].x_nm, y_nm: hi }))
    } else {
        None
    }
}

/// Below this touched-wire count, scanning route boxes directly stays linear without building
/// a 2D index. Larger selections index boxes once per overlap pass.
const DIRECT_TOUCHED_LIMIT: usize = 4;

/// Maximum box-meeting pairs collected before falling back to exact-order streaming, so dense
/// overlapping boxes cannot allocate unboundedly ahead of the leg-comparison budget.
const MAX_COLLECTED_PAIRS: usize = 262_144;

/// The first wire seen between an endpoint pair: its index and its oriented route once built.
type Kept = (usize, Option<Vec<Point>>);

/// Compare two relevant routes within the shared budget. The caller preserves stable pair
/// order while skipping pairs in which neither wire participated in this edit.
fn path_overlap(budget: &mut usize, a: &[Point], b: &[Point]) -> Result<Option<(Point, Point)>, CommandError> {
    for x in a.windows(2) {
        for y in b.windows(2) {
            *budget = budget.checked_sub(1).ok_or_else(|| CommandError::CapExceeded("wire healing exceeds this edit's comparison budget".into()))?;
            if let Some(pair) = overlap(x, y) {
                return Ok(Some(pair));
            }
        }
    }
    Ok(None)
}

/// Reusable broad-phase query state for pin-contact and part-insertion wire lookups.
struct WireQuery {
    use_index: bool,
    index: Option<box_index::BoxIndex>,
    stack: Vec<usize>,
    hits: Vec<usize>,
}

impl WireQuery {
    fn new(use_index: bool) -> Self {
        Self { use_index, index: None, stack: Vec::new(), hits: Vec::new() }
    }

    fn invalidate(&mut self) {
        self.index = None;
    }
}

impl Edit {
    /// Finish a candidate with optional normalization. With cleanup disabled, retain authored
    /// paths but reject graph shapes the native format cannot represent; never save invalid
    /// parallel edges or a wire whose endpoints have become the same identity.
    pub fn finish(self, auto_heal: bool) -> Result<Project, CommandError> {
        self.finish_with_lineage(auto_heal).map(|(project, _)| project)
    }

    /// [`Self::finish`], also returning which wires each candidate wire descends from (see
    /// [`Lineage`]), so a caller can report the edit's wire identities.
    pub fn finish_with_lineage(mut self, auto_heal: bool) -> Result<(Project, Lineage), CommandError> {
        if auto_heal {
            return self.heal_with_lineage();
        }
        let mut pairs = BTreeSet::new();
        for wire in self.project.wires.iter() {
            let [a, b] = wire.endpoints;
            if a == b || !pairs.insert((a.min(b), a.max(b))) {
                return Err(CommandError::InvalidParams("this connection needs wire healing; enable Auto-heal or separate the routes".into()));
            }
        }
        self.project.prune_junctions();
        self.project.sheet_mut().connectivity = Arc::default();
        Ok((self.project, self.lineage))
    }

    /// Collect indices of wires whose route box meets `target`, lazily indexing route boxes on
    /// larger selections and counting every broad-phase box test in test builds.
    fn wires_meeting(&self, target: box_index::Box2, query: &mut WireQuery) {
        query.hits.clear();
        if self.project.wires.is_empty() {
            return;
        }
        if query.use_index {
            let index = query.index.get_or_insert_with(|| {
                box_index::BoxIndex::build(self.project.wires.iter().enumerate().filter_map(|(i, wire)| self.route_box(wire).map(|b| (i, b))))
            });
            index.query(target, 0, &mut query.stack, |i| {
                query.hits.push(i);
                true
            });
        } else {
            for (i, wire) in self.project.wires.iter().enumerate() {
                if self.route_box(wire).is_some_and(|at| box_index::check_boxes_meet(at, target)) {
                    query.hits.push(i);
                }
            }
        }
    }

    /// Find one unambiguous electrical identity or interior route at a contact point, excluding
    /// routes already attached to the moving symbol. A crossing has no preferred branch. Wires
    /// that end on another symbol's pin there count only when nothing else is found, as the pins
    /// themselves are then connected; see [`Self::link_touching_pins`].
    fn contact_at(&self, point: Point, symbol: u64, query: &mut WireQuery) -> Result<Option<Anchor>, CommandError> {
        self.wires_meeting((point, point), query);
        let mut found = None;
        let mut other_pin = None;
        for &i in &query.hits {
            let wire = &self.project.wires[i];
            if wire.terminals().iter().any(|p| p.symbol == symbol) {
                continue;
            }
            let path = self.route(wire);
            if !path.windows(2).any(|s| on_segment(point, s[0], s[1])) {
                continue;
            }
            let anchor = if path.first() == Some(&point) {
                Anchor::Existing(wire.endpoints[0])
            } else if path.last() == Some(&point) {
                Anchor::Existing(wire.endpoints[1])
            } else {
                Anchor::Split { wire: wire.ordinal, at: point }
            };
            if is_pin(anchor) {
                other_pin = Some(anchor);
                continue;
            }
            if found.is_some_and(|old| old != anchor) {
                return Err(CommandError::InvalidParams("pin drop meets ambiguous wire connections".into()));
            }
            found = Some(anchor);
        }
        Ok(found.or(other_pin))
    }

    /// Connect moved/placed pins at exact contacts. A two-pin part dropped across one straight
    /// run replaces the run between its pins, so insertion does not short out the component.
    /// Moved free wire ends also attach to stationary pins, never to a nearby body or crossing.
    /// `landing` decides about pins that land on stationary pins and about joining nets.
    fn contacts(&mut self, before: &Project, landing: Landing) -> Result<(), CommandError> {
        self.ends = Some(RefCell::default());
        let result = self.contacts_inner(before, landing);
        self.ends = None;
        result
    }

    /// The pass behind [`Self::contacts`]. Each symbol whose terminals moved from `before`
    /// connects its pins to one unambiguous wire end, identity or interior at their exact points
    /// (a newly placed power terminal first captures its named contacts), and a two-pin part
    /// whose pins both lie on one straight run replaces that run between them, except where the run
    /// ends on a pin that `landing` leaves apart. Then moved pins
    /// connect to the stationary pins they lie on, moved hierarchical labels and sheet pins join
    /// the wires they land on ([`Self::connect_moved_hierarchy`]), and moved free points attach
    /// to coincident pins through `connect_pins`. Errors: an ambiguous contact, a
    /// pin that joins two nets unless `landing` accepts it, a two-pin insertion that crosses a branch or meets overlapping wires, and any refusal of
    /// the capture, cut, merge or pin-connection steps.
    ///
    /// Cache assumptions: the endpoint cache set by `contacts` stays valid only because this
    /// pass never moves a fixed endpoint, and the `WireQuery` box index describes the wire list
    /// it was built from, so every wire mutation here calls `query.invalidate()` before the
    /// next lookup.
    fn contacts_inner(&mut self, before: &Project, landing: Landing) -> Result<(), CommandError> {
        // A symbol whose placement is unchanged keeps every terminal where it was.
        let moved: Vec<_> = self
            .project
            .symbols
            .iter()
            .filter(|s| {
                !super::same_placement(before, &self.project, s.ordinal)
                    && s.terminals().iter().any(|&p| before.terminal_position(p) != self.project.terminal_position(p))
            })
            .cloned()
            .collect();
        let total_pins: usize = moved.iter().map(|s| s.terminals().len()).sum();
        let ordinals: BTreeSet<u64> = moved.iter().map(|symbol| symbol.ordinal).collect();
        let mut query = WireQuery::new(moved.len() > DIRECT_TOUCHED_LIMIT || total_pins > 2 * DIRECT_TOUCHED_LIMIT);
        let mut connections = None;
        for symbol in moved {
            let named = symbol
                .definition
                .power_terminal()
                .and_then(|number| symbol.unit_definition().pin_index(number))
                .filter(|_| self.project.component(&symbol).is_some())
                .map(|index| (WireEndpoint::Terminal(symbol.terminals()[index]), symbol.pins()[index]));
            if let Some((end, at)) = named
                && before.endpoint_position(end).is_none()
            {
                self.capture_named_contact(end, at)?;
                query.invalidate();
            }
            // An explicit naming role joins every exact contact in the named graph, including
            // branches/crossings. Capture those routes only when it moves, just as legacy labels
            // did, rather than choosing an arbitrary wire during placement.
            let pins: Vec<_> = symbol
                .terminals()
                .into_iter()
                .map(WireEndpoint::Terminal)
                .zip(symbol.pins())
                .filter(|(end, _)| named.is_none_or(|(power_end, _)| power_end != *end))
                .collect();
            let mut contacts = Vec::with_capacity(pins.len());
            for &(_, point) in &pins {
                contacts.push(self.contact_at(point, symbol.ordinal, &mut query)?);
            }
            let mut mutated = false;
            if pins.len() == 2 && pins[0].1 != pins[1].1 {
                // A route can span or overlap the pins' run only when its box meets that run's box.
                let run =
                    super::route_bounds(&Wire { ordinal: 0, endpoints: [pins[0].0, pins[1].0], bends: None, locked: false }, pins[0].1, pins[1].1);
                self.wires_meeting(run, &mut query);
                let mut spans = Vec::new();
                let mut crosses_branch = false;
                let check_branch = contacts.iter().all(Option::is_some);
                for &i in &query.hits {
                    let w = &self.project.wires[i];
                    if w.terminals().iter().any(|p| p.symbol == symbol.ordinal) {
                        continue;
                    }
                    let route = self.route(w);
                    if route.windows(2).any(|s| on_segment(pins[0].1, s[0], s[1]) && on_segment(pins[1].1, s[0], s[1])) {
                        spans.push(w.ordinal);
                    } else if check_branch && !crosses_branch && route.windows(2).any(|pair| overlap(pair, &[pins[0].1, pins[1].1]).is_some()) {
                        crosses_branch = true;
                    }
                }
                if spans.is_empty() && crosses_branch {
                    return Err(CommandError::InvalidParams("part insertion crosses a wire branch; separate that run first".into()));
                }
                if spans.len() > 1 {
                    return Err(CommandError::InvalidParams("part insertion meets overlapping wires; heal them first".into()));
                }
                // A run that ends on another part's pin can only be replaced by linking the two pins,
                // so it stays whole when touching pins are left apart.
                let apart = !landing.connect_pins && contacts.iter().flatten().any(|anchor| is_pin(*anchor));
                if let Some(&wire) = spans.first().filter(|_| !apart) {
                    let net = self.anchor_end(Anchor::Split { wire, at: pins[0].1 });
                    let known = connections.get_or_insert_with(|| Connections::new(&self.project, before));
                    let (a, b) = self.cut_pair(wire, pins[0].1, pins[1].1)?;
                    Arc::make_mut(&mut self.project.sheet_mut().wires).retain(|w| w.endpoints != [a, b] && w.endpoints != [b, a]);
                    // A run that ended on another symbol's pin leaves the two pins touching.
                    for (end, (pin, at)) in [a, b].into_iter().zip(&pins) {
                        if !is_pin(Anchor::Existing(end)) {
                            if let (Some(net), WireEndpoint::Terminal(pin)) = (net, *pin) {
                                known.connect(net, pin, *at);
                            }
                            self.attach(end, *pin, *at)?;
                        }
                    }
                    query.invalidate();
                    mutated = true;
                }
            }
            for ((pin, point), initial_contact) in pins.into_iter().zip(contacts) {
                let anchor = if mutated { self.contact_at(point, symbol.ordinal, &mut query)? } else { initial_contact };
                if let Some(anchor) = anchor.filter(|anchor| !is_pin(*anchor)) {
                    if let (Some(net), WireEndpoint::Terminal(pin)) = (self.anchor_end(anchor), pin) {
                        connections.get_or_insert_with(|| Connections::new(&self.project, before)).connect(net, pin, point);
                    }
                    let other = self.resolve(anchor)?;
                    self.attach(other, pin, point)?;
                    query.invalidate();
                    mutated = true;
                }
            }
        }
        if landing.connect_pins {
            self.link_touching_pins(before, &ordinals, &mut connections)?;
        }
        if let Some(connections) = connections {
            connections.review(landing)?;
        }
        self.connect_moved_hierarchy(before)?;
        let moved_ends: Vec<_> = super::junction_changes(&before.junctions, &self.project.junctions)
            .into_iter()
            .filter(|(id, _)| !self.held.contains(id))
            .filter_map(|(id, at)| Some((id, at?)))
            .collect();
        self.connect_pins(moved_ends)?;
        Ok(())
    }

    /// Whether two endpoints are already on one net through the candidate's wires.
    pub(super) fn joined(&self, a: WireEndpoint, b: WireEndpoint) -> bool {
        let graph = crate::schematic::Connectivity::build(&self.project.symbols, &self.project.wires);
        graph.net_index_for_endpoint(a).is_some_and(|net| graph.net_index_for_endpoint(b) == Some(net))
    }

    /// Whether two endpoints are already on one net through wires or a shared name, such as
    /// a contact label or power terminal at the point.
    pub(super) fn named_joined(&self, a: WireEndpoint, b: WireEndpoint) -> bool {
        let graph = self.project.named_connectivity(false);
        graph.net_index_for_endpoint(a).is_some_and(|net| graph.net_index_for_endpoint(b) == Some(net))
    }

    /// Join two touching pins with a zero-length wire, the same edge `schematic.connect_pins`
    /// and KiCad import store for coincident terminals. Pins already on one net, through wires
    /// or a shared name, gain no wire. A no-connect marker at the point refuses the edit, as
    /// for any other new wire. The wire is not marked as touched, so route cleanup never tries
    /// to merge the two fixed pins.
    pub(super) fn link_pins(&mut self, a: WireEndpoint, b: WireEndpoint, at: Point) -> Result<(), CommandError> {
        if a == b || self.named_joined(a, b) {
            return Ok(());
        }
        self.push_link(a, b, at)
    }

    /// Store the zero-length wire of [`Self::link_pins`] between pins known to be on different nets.
    fn push_link(&mut self, a: WireEndpoint, b: WireEndpoint, at: Point) -> Result<(), CommandError> {
        self.attachments.check(at)?;
        crate::limits::check("wires", MAX_WIRES, self.project.wires.len() + 1).map_err(CommandError::CapExceeded)?;
        let ordinal = self.id()?;
        Arc::make_mut(&mut self.project.sheet_mut().wires).push(Wire { ordinal, endpoints: [a.min(b), a.max(b)], bends: None, locked: false });
        Ok(())
    }

    /// Connect stationary pins lying on the routes drawn in this edit, as placing a part on
    /// a wire does. A pin inside a leg splits the route there; a free end of the route on a
    /// pin merges into it. Ends already on a pin or other fixed contact are left alone, and
    /// pins under a power terminal or contact label keep joining through that name. A
    /// no-connect marker on a pin under the route refuses the edit, and so do unjoined pins
    /// stacked at one point of the route (see `pin_contact`). A pin where the route crosses
    /// itself is left unattached rather than refusing the draw. A straight piece left between
    /// both pins of a two-pin part is removed, as placing the part on the wire does, also when
    /// one of those pins shares an exact contact with a pin the route attached first.
    ///
    /// Each drawn route gathers the pins on it in one pass over the sheet, skipping pins
    /// outside its bounds without spending the comparison budget, and then only searches its
    /// own pieces for each pin. Those pieces are carried with their list positions, paths and
    /// endpoints through each split and merge, so one comparison reads one piece rather than the
    /// sheet's wire list. Each split addresses its piece by position, and each merge rewrites
    /// only the wires holding the junction it removes: the route's own junction ends, whose
    /// holders are gathered once per route, or a split point, held by its two halves. The work
    /// therefore grows with the pins on the route, not with the wires on the sheet times the
    /// attachments.
    pub(super) fn connect_drawn_pins(&mut self) -> Result<(), CommandError> {
        let drawn = self.preferred.iter().copied().collect();
        self.connect_route_pins(drawn, &|_, _, _, _| false)
    }

    /// Connect the stationary pins that the moved routes of `passing` now pass through and did
    /// not in `before`, as [`Self::connect_drawn_pins`] does for a drawn route. Pins that moved
    /// themselves are left to [`Self::contacts`], and a pin under a free end that this edit keeps
    /// apart is left alone. [`Self::contacts`] may have cut a moved wire, so each of its pieces is
    /// followed. When only pins without a net connect, a pin that this edit has already joined to
    /// another net no longer counts as one.
    fn connect_passed_pins(&mut self, before: &Project, passing: &Passing) -> Result<(), CommandError> {
        if passing.wires.is_empty() {
            return Ok(());
        }
        let old: BTreeMap<u64, Vec<Point>> =
            before.wires.iter().filter(|wire| passing.wires.contains(&wire.ordinal)).map(|wire| (wire.ordinal, before.wire_path(wire))).collect();
        let held: Vec<Point> = self.held.iter().filter_map(|id| self.project.junctions.get(id).copied()).collect();
        let nets = passing.unconnected_only.then(|| before.connectivity());
        let sources = self.lineage.pieces(&passing.wires);
        self.connect_route_pins(sources.keys().copied().collect(), &|project, wire, pin, at| {
            before.endpoint_position(pin) != Some(at)
                || held.contains(&at)
                || sources.get(&wire).and_then(|source| old.get(source)).is_none_or(|path| super::path_contains_point(path, at))
                || nets.is_some_and(|nets| nets.net_index_for_endpoint(pin).is_some() || project.wired_apart(pin, wire))
        })
    }

    /// The attachment pass of [`Self::connect_drawn_pins`] for the routes `drawn`, leaving out
    /// each pin for which `skip` (given the candidate so far, the route's wire ordinal, the pin and
    /// its point) holds.
    fn connect_route_pins(&mut self, drawn: Vec<u64>, skip: &dyn Fn(&Project, u64, WireEndpoint, Point) -> bool) -> Result<(), CommandError> {
        // A named marker already joins coincident pins and the routes through its anchor.
        let named: BTreeSet<_> = self
            .project
            .power_terminals()
            .map(|(_, _, at)| at)
            .chain(self.project.net_labels().iter().filter(|label| label.style.contact()).map(|label| label.at))
            .map(|at| (at.x_nm, at.y_nm))
            .collect();
        let pins: Vec<_> = self
            .project
            .symbols
            .iter()
            .flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins()))
            .map(|(pin, at)| (WireEndpoint::Terminal(pin), at))
            .filter(|(_, at)| !named.contains(&(at.x_nm, at.y_nm)))
            .collect();
        for id in drawn {
            let Some(wire) = self.project.wires.iter().find(|w| w.ordinal == id).cloned() else {
                continue;
            };
            let path = self.project.wire_path(&wire);
            let Some((low, high)) = super::bounds(path.iter().copied()) else {
                continue;
            };
            let mut hits = Vec::new();
            for &(pin, at) in &pins {
                if at.x_nm < low.x_nm || at.x_nm > high.x_nm || at.y_nm < low.y_nm || at.y_nm > high.y_nm {
                    continue;
                }
                self.compare()?;
                // A pin where the drawn route crosses itself is ambiguous there; leave it alone
                // even after other pins split the route into pieces that each pass it once.
                if path.windows(2).any(|s| on_segment(at, s[0], s[1])) && locate(&path, at).is_ok() && !skip(&self.project, id, pin, at) {
                    hits.push((pin, at));
                }
            }
            // Pins at a fixed end of the drawn route are not joined by it, as before. Elsewhere,
            // unjoined pins stacked at one point are as ambiguous as for a wire dropped there.
            let fixed_ends: Vec<_> = wire
                .endpoints
                .iter()
                .filter(|end| !matches!(end, WireEndpoint::Junction(_)))
                .filter_map(|&end| self.project.endpoint_position(end))
                .collect();
            hits.retain(|(_, at)| !fixed_ends.contains(at));
            let mut stacked = BTreeSet::new();
            for (index, &(_, at)) in hits.iter().enumerate() {
                if hits[..index].iter().any(|(_, other)| *other == at) && stacked.insert((at.x_nm, at.y_nm)) {
                    self.pin_contact(at, None)?;
                }
            }
            // Every pin at a hit point is one exact contact: stacked pins that are not already
            // joined were refused above. The part-span cut works on these contacts, so a pin
            // the route reaches through an earlier joined pin still counts as attached.
            let mut contacts: Contacts = BTreeMap::new();
            for &(pin, at) in &hits {
                contacts.entry((at.x_nm, at.y_nm)).or_default().push(pin);
            }
            // The drawn route and the pieces it is split into, carried with their endpoints and
            // paths through each split and merge, so finding a hit's piece never rescans the
            // sheet's wire list. Only these pieces can hold a hit.
            let Some(start) = self.project.wires.iter().position(|w| w.ordinal == id) else {
                continue;
            };
            // The wires holding each junction a pin may merge into: the drawn route's own
            // junction ends, gathered once, and each split point, held only by its two halves.
            let mut holders: BTreeMap<WireEndpoint, Vec<usize>> =
                wire.endpoints.iter().filter(|end| matches!(end, WireEndpoint::Junction(_))).map(|&end| (end, Vec::new())).collect();
            if !holders.is_empty() {
                for (index, other) in self.project.wires.iter().enumerate() {
                    for end in other.endpoints {
                        if let Some(list) = holders.get_mut(&end) {
                            list.push(index);
                        }
                    }
                }
            }
            let mut pieces = vec![DrawnPiece { id, index: start, endpoints: wire.endpoints, path: path.clone() }];
            let mut attached = BTreeSet::new();
            for (pin, at) in hits {
                let mut found = None;
                for (slot, piece) in pieces.iter().enumerate() {
                    self.compare()?;
                    if piece.path.windows(2).any(|s| on_segment(at, s[0], s[1])) {
                        found = Some(slot);
                        break;
                    }
                }
                let Some(slot) = found else {
                    continue;
                };
                let DrawnPiece { id: piece, index, endpoints, ref path } = pieces[slot];
                if endpoints.contains(&pin) {
                    continue;
                }
                let end = if path.first() == Some(&at) {
                    Some(endpoints[0])
                } else if path.last() == Some(&at) {
                    Some(endpoints[1])
                } else {
                    None
                };
                let node = match end {
                    Some(end @ WireEndpoint::Junction(_)) => end,
                    // A pin of this contact is already on the piece's end at this point.
                    Some(_) => {
                        attached.insert((at.x_nm, at.y_nm));
                        continue;
                    }
                    None => {
                        let before = self.project.wires.len();
                        let halves = split_path(path, at)?;
                        let node = self.split_index(index, at)?;
                        // `split` keeps the first half under the piece's ID and appends the second.
                        if let (Some((left, right_path)), Some(right)) = (halves, self.project.wires.get(before)) {
                            pieces.push(DrawnPiece { id: right.ordinal, index: before, endpoints: right.endpoints, path: right_path });
                            pieces[slot] = DrawnPiece { id: piece, index, endpoints: [endpoints[0], node], path: left };
                            // The piece's far end moved to the appended half.
                            if let Some(list) = holders.get_mut(&endpoints[1]) {
                                for held in list.iter_mut().filter(|held| **held == index) {
                                    *held = before;
                                }
                            }
                            holders.insert(node, vec![index, before]);
                        }
                        node
                    }
                };
                // A pin is kept over the junction, so only the junction's holders change. A
                // junction without gathered holders falls back to the whole wire list.
                let keep = match holders.remove(&node) {
                    Some(held) => self.merge_within(node, pin, held)?,
                    None => self.merge(node, pin)?,
                };
                for end in pieces.iter_mut().flat_map(|piece| piece.endpoints.iter_mut()) {
                    if *end == node {
                        *end = keep;
                    }
                }
                attached.insert((at.x_nm, at.y_nm));
            }
            contacts.retain(|at, _| attached.contains(at));
            self.cut_part_spans(&pieces, &contacts);
        }
        Ok(())
    }

    /// Remove each straight piece of a drawn route that runs between the two pins of one
    /// two-pin part, as placing the part on the wire cuts that span. Without this the part
    /// would be shorted, depending on edit order. `contacts` holds the pins of each exact
    /// contact this route attached, keyed by position; a pin counts when it belongs to the
    /// contact at a piece's end, even if the route reached it through another pin already
    /// joined to it there. Pieces ending at a fixed end of the drawn route have no entry and
    /// are kept.
    fn cut_part_spans(&mut self, pieces: &[DrawnPiece], contacts: &Contacts) {
        let two_pin = |symbol: u64| self.project.symbols.iter().find(|s| s.ordinal == symbol).is_some_and(|s| s.terminals().len() == 2);
        let contact = |at: Point| contacts.get(&(at.x_nm, at.y_nm));
        let spans: BTreeSet<u64> = pieces
            .iter()
            .filter(|piece| {
                let [first, last] = piece.path[..] else {
                    return false;
                };
                let (Some(near), Some(far)) = (contact(first), contact(last)) else {
                    return false;
                };
                first != last
                    && near.iter().any(|a| {
                        far.iter().any(|b| {
                            matches!((a, b), (WireEndpoint::Terminal(a), WireEndpoint::Terminal(b)) if a != b && a.symbol == b.symbol && two_pin(a.symbol))
                        })
                    })
            })
            .map(|piece| piece.id)
            .collect();
        if !spans.is_empty() {
            Arc::make_mut(&mut self.project.sheet_mut().wires).retain(|wire| !spans.contains(&wire.ordinal));
        }
    }

    /// Resolve one exact contact. A named marker deliberately joins coincident physical pins;
    /// without that marker, multiple fixed pins remain ambiguous unless they belong to one
    /// symbol or are already joined into one net. An existing route target is
    /// retained when it already belongs to the declared contact rather than rewriting its ID.
    fn pin_contact(&self, point: Point, preferred: Option<WireEndpoint>) -> Result<Option<WireEndpoint>, CommandError> {
        let pins: Vec<_> = self
            .project
            .symbols
            .iter()
            .flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins()))
            .filter(|(_, at)| *at == point)
            .map(|(pin, _)| WireEndpoint::Terminal(pin))
            .chain(self.project.hierarchy_endpoints().filter(|(_, at)| *at == point).map(|(end, _)| end))
            .collect();
        let named = pins
            .iter()
            .copied()
            .find(|pin| matches!(pin, WireEndpoint::NetLabel(_)) || self.project.power_terminals().any(|(end, _, _)| end == *pin));
        if named.is_none() && pins.len() > 1 {
            let WireEndpoint::Terminal(first) = pins[0] else {
                return Err(CommandError::InvalidParams("wire drop meets coincident component pins".into()));
            };
            // Pins of one symbol, or touching pins already joined into one net, are one contact.
            if pins.iter().any(|end| !matches!(end, WireEndpoint::Terminal(pin) if pin.symbol == first.symbol || self.joined(pins[0], *end))) {
                return Err(CommandError::InvalidParams("wire drop meets coincident component pins".into()));
            }
            return Ok(Some(preferred.filter(|end| pins.contains(end)).unwrap_or(pins[0])));
        }
        if let Some(preferred) = preferred
            && ((named.is_some() && self.project.endpoint_position(preferred) == Some(point)) || pins.contains(&preferred))
        {
            return Ok(Some(preferred));
        }
        let mut physical = pins.iter().copied().filter(|pin| Some(*pin) != named);
        let first = physical.next();
        Ok(if physical.next().is_some() { named } else { first.or(named) })
    }

    /// Attach exactly coincident free ends to one physical or explicitly named contact,
    /// including manual healing. Undeclared coincident fixed pins remain rejected.
    fn connect_pins(&mut self, ends: Vec<(u64, Point)>) -> Result<(), CommandError> {
        let occupied: Option<HashSet<(i64, i64)>> = (ends.len() > 1).then(|| {
            self.project
                .symbols
                .iter()
                .flat_map(|symbol| symbol.pins())
                .chain(self.project.hierarchy_endpoints().map(|(_, at)| at))
                .map(|at| (at.x_nm, at.y_nm))
                .collect()
        });
        for (id, point) in ends {
            if occupied.as_ref().is_some_and(|points| !points.contains(&(point.x_nm, point.y_nm))) {
                continue;
            }
            if let Some(pin) = self.pin_contact(point, None)? {
                self.merge(WireEndpoint::Junction(id), pin)?;
            }
        }
        Ok(())
    }

    /// Start above all persistent and session IDs, including IDs removed by earlier undo.
    /// Remember original endpoints and branches so overlap cleanup cannot mistake an
    /// intentionally dangling wire for an obsolete degree-two transit corner.
    pub fn new(project: &Project, revision: u64) -> Self {
        let highest = project.allocation_high_water().max(revision);
        let protected = Protected::new(project.wires.clone(), project.no_connect_ends.clone());
        let mut project = project.clone();
        project.named_graph = Arc::default();
        Self {
            attachments: project.wire_attachment_policy(),
            project,
            next: highest.saturating_add(1),
            budget: 200_000,
            protected,
            ends: None,
            preferred: BTreeSet::new(),
            touched: BTreeSet::new(),
            lineage: Lineage::default(),
            rewrites: 0,
            held: BTreeSet::new(),
        }
    }

    /// Bound pair scans independently of the number of successful splits and merges.
    fn compare(&mut self) -> Result<(), CommandError> {
        self.budget =
            self.budget.checked_sub(1).ok_or_else(|| CommandError::CapExceeded("wire healing exceeds this edit's comparison budget".into()))?;
        Ok(())
    }

    /// Resolve an endpoint, reusing pin and anchor positions while a pass keeps them.
    fn position(&self, end: WireEndpoint) -> Option<Point> {
        match (end, &self.ends) {
            (WireEndpoint::Junction(id), _) => self.project.junctions.get(&id).copied(),
            (_, Some(ends)) => *ends.borrow_mut().entry(end).or_insert_with(|| self.project.endpoint_position(end)),
            (_, None) => self.project.endpoint_position(end),
        }
    }

    /// [`Project::wire_path`] through [`Self::position`].
    fn route(&self, wire: &Wire) -> Vec<Point> {
        let [Some(from), Some(to)] = wire.endpoints.map(|end| self.position(end)) else {
            return Vec::new();
        };
        super::wire_path(wire, from, to)
    }

    /// The box holding [`Self::route`] without building it; `None` when the route is empty.
    fn route_box(&self, wire: &Wire) -> Option<(Point, Point)> {
        let [Some(from), Some(to)] = wire.endpoints.map(|end| self.position(end)) else {
            return None;
        };
        Some(super::route_bounds(wire, from, to))
    }

    /// Allocate monotonically within the native format's exact integer range.
    pub fn id(&mut self) -> Result<u64, CommandError> {
        if self.next > MAX_OBJECT_ID {
            return Err(CommandError::CapExceeded("project has exhausted its object IDs".into()));
        }
        let id = self.next;
        self.next += 1;
        self.project.numeric_id_high_water = Some(id);
        Ok(id)
    }

    /// Allocate an explicit free end after validating its model coordinate.
    fn free(&mut self, point: Point) -> Result<WireEndpoint, CommandError> {
        if !valid_point(&point) {
            return Err(CommandError::InvalidParams("wire point is outside schematic bounds".into()));
        }
        let id = self.id()?;
        Arc::make_mut(&mut self.project.sheet_mut().junctions).insert(id, point);
        Ok(WireEndpoint::Junction(id))
    }

    /// Resolve explicit endpoints or split a targeted wire. Resolving a free point never uses
    /// coordinate coincidence to pick an electrical identity.
    pub fn resolve(&mut self, anchor: Anchor) -> Result<WireEndpoint, CommandError> {
        if let Some(at) = anchor.position(&self.project) {
            self.attachments.check(at)?;
        }
        match anchor {
            Anchor::Existing(end) => {
                self.project.endpoint_position(end).map(|_| end).ok_or_else(|| CommandError::NotFound("wire endpoint does not exist".into()))
            }
            Anchor::Free(point) => {
                let end = self.free(point)?;
                self.protected.insert(end);
                Ok(end)
            }
            Anchor::Split { wire, at } => self.split(wire, at),
        }
    }

    /// Add a distinct path between resolved identities. A native wire pair must be unique, so
    /// a second route is represented through an explicit corner junction before optional loop
    /// cleanup. This also lets cleanup-off preserve intentional parallel paths on save/reopen.
    pub(super) fn draw(&mut self, endpoints: [WireEndpoint; 2], path: &[Point]) -> Result<(), CommandError> {
        for end in endpoints {
            if let Some(at) = self.project.endpoint_position(end) {
                self.attachments.check(at)?;
            }
        }
        if let Some(existing) = self.project.wires.iter().find(|w| w.endpoints == endpoints || w.endpoints == [endpoints[1], endpoints[0]]).cloned() {
            let old = self.project.wire_path(&existing);
            if old == path || old.iter().rev().eq(path.iter()) {
                return Err(CommandError::InvalidParams("these endpoints are already joined by this route".into()));
            }
            self.touched.insert(existing.ordinal);
            if old.len() > 2 {
                self.split(existing.ordinal, old[1])?;
            } else if path.len() > 2 {
                let node = self.free(path[1])?;
                self.push_wire([endpoints[0], node], &path[..2])?;
                return self.push_wire([node, endpoints[1]], &path[1..]);
            } else {
                return Err(CommandError::InvalidParams("these endpoints are already joined by a wire".into()));
            }
        }
        self.push_wire(endpoints, path)
    }

    /// Allocate one authored drawing route within the wire limit and prefer that gesture
    /// over older branch-free alternatives during local normalization.
    fn push_wire(&mut self, endpoints: [WireEndpoint; 2], path: &[Point]) -> Result<(), CommandError> {
        crate::limits::check("wires", MAX_WIRES, self.project.wires.len() + 1).map_err(CommandError::CapExceeded)?;
        let ordinal = self.id()?;
        let bends = super::interior(path)?;
        Arc::make_mut(&mut self.project.sheet_mut().wires).push(Wire { ordinal, endpoints, bends: Some(bends), locked: false });
        self.touched.insert(ordinal);
        self.preferred.insert(ordinal);
        Ok(())
    }

    /// Split at an unambiguous route point, preserving the first piece's ID and active-draw
    /// preference and lineage on both pieces. Endpoints reuse their identities; a new interior
    /// junction and second wire are allocated atomically.
    pub fn split(&mut self, id: u64, at: Point) -> Result<WireEndpoint, CommandError> {
        let index = self.project.wires.iter().position(|w| w.ordinal == id).ok_or_else(|| CommandError::NotFound("wire does not exist".into()))?;
        self.split_index(index, at)
    }

    /// Split the wire at `index` in the sheet's wire list, as `split` does, without searching
    /// the list for it. `index` must be in range; the second piece is appended to the list.
    fn split_index(&mut self, index: usize, at: Point) -> Result<WireEndpoint, CommandError> {
        let id = self.project.wires[index].ordinal;
        let wire = self.project.wires[index].clone();
        let path = self.project.wire_path(&wire);
        let (left, right) = match split_path(&path, at)? {
            Some(halves) => halves,
            None if path.first() == Some(&at) => return Ok(wire.endpoints[0]),
            None => return Ok(wire.endpoints[1]),
        };
        crate::limits::check("wires", MAX_WIRES, self.project.wires.len() + 1).map_err(CommandError::CapExceeded)?;
        let node = self.free(at)?;
        let ordinal = self.id()?;
        let wires = Arc::make_mut(&mut self.project.sheet_mut().wires);
        wires[index].endpoints[1] = node;
        wires[index].bends = Some(super::interior(&left)?);
        wires.push(Wire { ordinal, endpoints: [node, wire.endpoints[1]], bends: Some(super::interior(&right)?), locked: wire.locked });
        self.touched.extend([id, ordinal]);
        self.lineage.split(id, ordinal);
        if self.preferred.contains(&id) {
            self.preferred.insert(ordinal);
        }
        Ok(node)
    }

    /// Connect `pin` to the wire end `end` that it meets at `at`. A net label or hierarchical label
    /// there already connects the pin by touching it, so the wire keeps that end. Any other end
    /// is merged, which refuses a second fixed identity: a sheet pin does not connect by touch.
    fn attach(&mut self, end: WireEndpoint, pin: WireEndpoint, at: Point) -> Result<(), CommandError> {
        if matches!(end, WireEndpoint::NetLabel(_) | WireEndpoint::Label(_)) { self.attachments.check(at) } else { self.merge(end, pin).map(|_| ()) }
    }

    /// Merge coincident identities, retaining a pin over a junction and otherwise the older
    /// junction. Marked contacts and distinct coincident fixed pins are refused rather than losing intent or identity.
    pub fn merge(&mut self, a: WireEndpoint, b: WireEndpoint) -> Result<WireEndpoint, CommandError> {
        let all = 0..self.project.wires.len();
        self.merge_within(a, b, all)
    }

    /// Merge as `merge` does, but rewrite the removed endpoint only on the wires at `indices`.
    /// The caller guarantees that no other wire holds the endpoint removed; each listed wire counts
    /// as one rewrite visit.
    fn merge_within(&mut self, a: WireEndpoint, b: WireEndpoint, indices: impl IntoIterator<Item = usize>) -> Result<WireEndpoint, CommandError> {
        if a == b {
            return Ok(a);
        }
        if self.project.endpoint_position(a) != self.project.endpoint_position(b) {
            return Err(CommandError::InvalidParams("wire attachment positions disagree".into()));
        }
        if let Some(at) = self.project.endpoint_position(a) {
            self.attachments.check(at)?;
        }

        let (keep, remove) = match (a, b) {
            (a, b) if !matches!(a, WireEndpoint::Junction(_)) && !matches!(b, WireEndpoint::Junction(_)) => {
                return Err(CommandError::InvalidParams("separate coincident fixed pins before joining wires".into()));
            }
            (a, _) if !matches!(a, WireEndpoint::Junction(_)) => (a, b),
            (_, b) if !matches!(b, WireEndpoint::Junction(_)) => (b, a),
            _ => (a.min(b), a.max(b)),
        };
        if self.protected.remove(&remove) {
            self.protected.insert(keep);
        }
        let wires = Arc::make_mut(&mut self.project.sheet_mut().wires);
        for index in indices {
            self.rewrites += 1;
            let wire = &mut wires[index];
            if wire.endpoints.contains(&remove) {
                for end in &mut wire.endpoints {
                    if *end == remove {
                        *end = keep;
                    }
                }
                self.touched.insert(wire.ordinal);
            }
        }
        Ok(keep)
    }

    /// Resolve both boundaries of one overlap, following the newly split piece for the second.
    pub(super) fn cut_pair(&mut self, wire: u64, p: Point, q: Point) -> Result<(WireEndpoint, WireEndpoint), CommandError> {
        let existing: BTreeSet<_> = self.project.wires.iter().map(|w| w.ordinal).collect();
        let a = self.split(wire, p)?;
        let second = self
            .project
            .wires
            .iter()
            .find(|w| {
                (w.ordinal == wire || !existing.contains(&w.ordinal)) && self.project.wire_path(w).windows(2).any(|s| on_segment(q, s[0], s[1]))
            })
            .map(|w| w.ordinal)
            .ok_or_else(|| CommandError::InvalidParams("overlap boundary cannot be resolved".into()))?;
        let b = self.split(second, q)?;
        Ok((a, b))
    }

    /// Lazily resolve both routes and test one box-meeting pair against the comparison budget.
    fn check_overlap_pair(
        &mut self,
        wires: &[Wire],
        paths: &mut [Option<Vec<Point>>],
        i: usize,
        j: usize,
    ) -> Result<Option<(u64, u64, Point, Point)>, CommandError> {
        for k in [i, j] {
            if paths[k].is_none() {
                paths[k] = Some(self.route(&wires[k]));
            }
        }
        let (Some(pa), Some(pb)) = (&paths[i], &paths[j]) else { return Ok(None) };
        Ok(path_overlap(&mut self.budget, pa, pb)?.map(|(p, q)| (wires[i].ordinal, wires[j].ordinal, p, q)))
    }

    /// Find the first positive overlap involving edited geometry in stable wire/leg order.
    /// Unchanged pairs are skipped, pairs whose route boxes do not meet are pruned with a 2D
    /// box index on larger selections, and each route is resolved at most once per call only
    /// when its box meets another's.
    fn next_overlap(&mut self) -> Result<Option<(u64, u64, Point, Point)>, CommandError> {
        let wires = self.project.wires.clone();
        let is_touched: Vec<bool> = wires.iter().map(|w| self.touched.contains(&w.ordinal)).collect();
        let edited: Vec<usize> = is_touched.iter().enumerate().filter_map(|(i, &t)| t.then_some(i)).collect();
        let Some(&last) = edited.last() else { return Ok(None) };
        let boxes: Vec<_> = wires.iter().map(|wire| self.route_box(wire)).collect();
        let mut paths: Vec<Option<Vec<Point>>> = vec![None; wires.len()];
        if edited.len() <= DIRECT_TOUCHED_LIMIT {
            // Untouched wires after the last edited one have no later edited partner.
            for i in 0..=last {
                let Some(own) = boxes[i] else { continue };
                let touched = is_touched[i];
                let first_edited = edited.partition_point(|&j| j <= i);
                let count = if touched { wires.len() - i - 1 } else { edited.len() - first_edited };
                for step in 0..count {
                    let j = if touched { i + 1 + step } else { edited[first_edited + step] };
                    if !boxes[j].is_some_and(|other| box_index::check_boxes_meet(own, other)) {
                        continue;
                    }
                    if let Some(found) = self.check_overlap_pair(&wires, &mut paths, i, j)? {
                        return Ok(Some(found));
                    }
                }
            }
            return Ok(None);
        }

        let all_boxes = box_index::BoxIndex::build(boxes.iter().enumerate().filter_map(|(i, &b)| b.map(|b| (i, b))));
        let mut stack = Vec::new();
        let mut pairs = Vec::new();
        let mut overflowed = false;
        for &t in &edited {
            let Some(own) = boxes[t] else { continue };
            all_boxes.query(own, 0, &mut stack, |other| {
                if other == t || (other < t && is_touched[other]) {
                    return true;
                }
                if pairs.len() >= MAX_COLLECTED_PAIRS {
                    overflowed = true;
                    return false;
                }
                pairs.push((t.min(other), t.max(other)));
                true
            });
            if overflowed {
                break;
            }
        }
        if !overflowed {
            pairs.sort_unstable();
            for (i, j) in pairs {
                if let Some(found) = self.check_overlap_pair(&wires, &mut paths, i, j)? {
                    return Ok(Some(found));
                }
            }
            return Ok(None);
        }

        drop(pairs);
        let touched_boxes = box_index::BoxIndex::build(edited.iter().filter_map(|&i| boxes[i].map(|b| (i, b))));
        let mut hits = Vec::new();
        for i in 0..=last {
            let Some(own) = boxes[i] else { continue };
            hits.clear();
            let tree = if is_touched[i] { &all_boxes } else { &touched_boxes };
            tree.query(own, i + 1, &mut stack, |j| {
                hits.push(j);
                true
            });
            hits.sort_unstable();
            for &j in &hits {
                if let Some(found) = self.check_overlap_pair(&wires, &mut paths, i, j)? {
                    return Ok(Some(found));
                }
            }
        }
        Ok(None)
    }

    /// Remove identical runs, preserving the earlier ID, which takes over the removed run's
    /// lineage (see [`Lineage`]). Other parallel edges reject the candidate without dropping
    /// paths. Tail cleanup waits until all overlaps are resolved,
    /// so another participating endpoint can still protect a merged transit identity.
    /// Routes are built only for a wire joining an identity to itself and for wires that
    /// share their endpoint pair, which a healed sheet has none of.
    fn deduplicate(&mut self) -> Result<(), CommandError> {
        let wires = self.project.wires.clone();
        // Endpoint pair -> the first wire's index and, once compared, its oriented route.
        let mut seen: HashMap<(WireEndpoint, WireEndpoint), Kept> = HashMap::with_capacity(wires.len());
        let mut remove = BTreeSet::new();
        let mut absorbed = Vec::new();
        for (index, wire) in wires.iter().enumerate() {
            let [a, b] = wire.endpoints;
            if a == b {
                let mut path = self.route(wire);
                simplify(&mut path);
                if path.len() < 2 {
                    remove.insert(wire.ordinal);
                    continue;
                }
                return Err(CommandError::InvalidParams("healing would create a closed wire loop".into()));
            }
            match seen.entry((a.min(b), a.max(b))) {
                Entry::Vacant(slot) => {
                    slot.insert((index, None));
                }
                Entry::Occupied(mut slot) => {
                    let (kept, old) = slot.get_mut();
                    let kept = *kept;
                    let old = old.get_or_insert_with(|| self.oriented_route(&wires[kept]));
                    if *old != self.oriented_route(wire) {
                        return Err(CommandError::InvalidParams("healing would create different parallel routes between the same endpoints".into()));
                    }
                    if self.preferred.contains(&wire.ordinal) {
                        self.preferred.insert(wires[kept].ordinal);
                    }
                    absorbed.push((wires[kept].ordinal, wire.ordinal));
                    remove.insert(wire.ordinal);
                }
            }
        }
        for (kept, removed) in absorbed {
            self.lineage.absorb(kept, removed);
        }
        if !remove.is_empty() {
            Arc::make_mut(&mut self.project.sheet_mut().wires).retain(|w| !remove.contains(&w.ordinal));
        }
        Ok(())
    }

    /// Where labels and power pins sit: the contacts a route passes. Loop removal and
    /// straightening must keep each one on the route that carries it.
    fn kept_points(&self) -> Vec<Point> {
        self.project.wire_markers().map(|(_, _, at, _)| at).collect()
    }

    /// A wire's simplified route from its lower endpoint identity to its higher one.
    fn oriented_route(&self, wire: &Wire) -> Vec<Point> {
        let mut path = self.route(wire);
        simplify(&mut path);
        if wire.endpoints[0] > wire.endpoints[1] {
            path.reverse();
        }
        path
    }

    /// The junction IDs at the ends of touched wires.
    fn touched_junctions(&self, wires: &[Wire]) -> BTreeSet<u64> {
        wires
            .iter()
            .filter(|wire| self.touched.contains(&wire.ordinal))
            .flat_map(|wire| wire.endpoints)
            .filter_map(|end| if let WireEndpoint::Junction(id) = end { Some(id) } else { None })
            .collect()
    }

    /// Remove redundant straight-through degree-two junctions touched by the edit, retaining
    /// active-draw preference and both wires' lineage on the joined wire. Intentional corners
    /// and branch points remain; untouched routes and their authored/automatic state stay. A label
    /// or power pin on a doubled-back stretch keeps that stretch.
    fn collapse(&mut self) -> Result<(), CommandError> {
        let keep = self.kept_points();
        for _ in 0..128 {
            let mut joined = None;
            // Only an unmarked junction at an end of a touched wire qualifies; index just those.
            let wires = self.project.wires.clone();
            let candidates = self.touched_junctions(&wires);
            let mut adjacent = BTreeMap::<u64, Vec<&Wire>>::new();
            for wire in wires.iter() {
                for end in wire.endpoints {
                    if let WireEndpoint::Junction(id) = end
                        && candidates.contains(&id)
                        && !self.project.no_connect_ends.contains(&id)
                    {
                        adjacent.entry(id).or_default().push(wire);
                    }
                }
            }
            for (id, edges) in adjacent {
                let node = WireEndpoint::Junction(id);
                if edges.len() != 2 || !edges.iter().any(|w| self.touched.contains(&w.ordinal)) {
                    continue;
                }
                self.budget = self
                    .budget
                    .checked_sub(1)
                    .ok_or_else(|| CommandError::CapExceeded("wire healing exceeds this edit's comparison budget".into()))?;
                let (a, b) = (edges[0], edges[1]);
                let mut pa = self.route(a);
                if a.endpoints[0] == node {
                    pa.reverse();
                }
                let mut pb = self.route(b);
                if b.endpoints[1] == node {
                    pb.reverse();
                }
                if pa.len() < 2 || pb.len() < 2 {
                    continue;
                }
                let (x, y, z) = (pa[pa.len() - 2], pa[pa.len() - 1], pb[1]);
                if !((x.x_nm == y.x_nm && y.x_nm == z.x_nm) || (x.y_nm == y.y_nm && y.y_nm == z.y_nm)) {
                    continue;
                }
                let from = if a.endpoints[1] == node { a.endpoints[0] } else { a.endpoints[1] };
                let to = if b.endpoints[0] == node { b.endpoints[1] } else { b.endpoints[0] };
                if from == to {
                    continue;
                }
                pa.extend(pb.into_iter().skip(1));
                simplify_keeping(&mut pa, &keep);
                if !(2..=MAX_BENDS + 2).contains(&pa.len()) {
                    continue;
                }
                joined = Some((a.ordinal, b.ordinal, [from, to], pa));
                break;
            }
            let Some((a, b, ends, path)) = joined else {
                return Ok(());
            };
            if self.preferred.contains(&a) || self.preferred.contains(&b) {
                self.preferred.insert(a);
            }
            for wire in Arc::make_mut(&mut self.project.sheet_mut().wires) {
                if wire.ordinal == a {
                    wire.endpoints = ends;
                    wire.bends = Some(super::interior(&path)?);
                }
            }
            Arc::make_mut(&mut self.project.sheet_mut().wires).retain(|w| w.ordinal != b);
            self.lineage.absorb(a, b);
            self.project.prune_junctions();
            self.touched.insert(a);
        }
        Err(CommandError::CapExceeded("too many redundant junctions to heal in one edit".into()))
    }

    /// Shorten one U-shaped return touched directly or through an incident wire by sliding
    /// its existing junction along an attached
    /// straight run. Every other incident leg must remain collinear, and at least one must cover
    /// the shortcut. Never pass another corner/endpoint, move a pin, or join a separate crossing.
    /// IDs and endpoint identities stay fixed; only the participating paths and junction move.
    /// A shortcut that would take a label or power pin off every participating route is skipped.
    fn straighten_return(&mut self) -> Result<bool, CommandError> {
        // Only a junction at an end of a touched wire has a touched neighbor; index just those.
        let candidates = self.touched_junctions(&self.project.wires.clone());
        if candidates.is_empty() {
            return Ok(false);
        }
        let keep = self.kept_points();
        let mut adjacent = BTreeMap::<u64, Vec<usize>>::new();
        for (index, wire) in self.project.wires.iter().enumerate() {
            for end in wire.endpoints {
                if let WireEndpoint::Junction(id) = end
                    && candidates.contains(&id)
                {
                    adjacent.entry(id).or_default().push(index);
                }
            }
        }
        for index in 0..self.project.wires.len() {
            if !self.project.wires[index].endpoints.iter().any(|end| matches!(end, WireEndpoint::Junction(id) if candidates.contains(id))) {
                continue;
            }
            let wire = self.project.wires[index].clone();
            for end in wire.endpoints {
                let WireEndpoint::Junction(id) = end else { continue };
                let Some(neighbors) = adjacent.get(&id) else { continue };
                if !neighbors.iter().any(|&i| self.touched.contains(&self.project.wires[i].ordinal)) {
                    continue;
                }
                let mut path = self.route(&wire);
                let mut old_routes = vec![path.clone()];
                let reversed = wire.endpoints[0] == end;
                if reversed {
                    path.reverse();
                }
                let Some(at) = return_corner(&path) else { continue };
                let old = path[path.len() - 1];
                let mut covered = false;
                let mut allowed = true;
                let mut paths = Vec::new();
                for &other in neighbors.iter().filter(|&&other| other != index) {
                    self.compare()?;
                    let neighbor = &self.project.wires[other];
                    let mut route = self.route(neighbor);
                    old_routes.push(route.clone());
                    let reverse = neighbor.endpoints[0] == end;
                    if reverse {
                        route.reverse();
                    }
                    let Some(&q) = route.iter().rev().nth(1) else {
                        allowed = false;
                        break;
                    };
                    if !((old.x_nm == at.x_nm && q.x_nm == at.x_nm) || (old.y_nm == at.y_nm && q.y_nm == at.y_nm)) || on_segment(q, old, at) {
                        allowed = false;
                        break;
                    }
                    covered |= on_segment(at, old, q);
                    route.pop();
                    route.push(at);
                    simplify(&mut route);
                    if reverse {
                        route.reverse();
                    }
                    paths.push((other, route));
                }
                if !allowed || !covered {
                    continue;
                }
                path.truncate(path.len() - 3);
                path.push(at);
                simplify(&mut path);
                if reversed {
                    path.reverse();
                }
                paths.push((index, path));
                // A label or power pin on the old routes must stay on a new one, or the shortcut is skipped.
                let on = |route: &[Point], at: Point| super::path_contains_point(route, at);
                if keep.iter().any(|&p| old_routes.iter().any(|r| on(r, p)) && !paths.iter().any(|(_, r)| on(r, p))) {
                    continue;
                }
                for (index, path) in paths {
                    let bends = super::interior(&path)?;
                    let wire = &mut Arc::make_mut(&mut self.project.sheet_mut().wires)[index];
                    wire.bends = Some(bends);
                    self.touched.insert(wire.ordinal);
                }
                Arc::make_mut(&mut self.project.sheet_mut().junctions).insert(id, at);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Normalize touched routes and their positive overlaps in a bounded, deterministic candidate.
    /// A route that shrinks to a point merges its ends, except a wire between two touching
    /// fixed pins, which stays as a zero-length contact.
    pub fn heal(self) -> Result<Project, CommandError> {
        self.heal_with_lineage().map(|(project, _)| project)
    }

    /// [`Self::heal`], also returning which wires each healed wire descends from (see
    /// [`Lineage`]). Errors discard the candidate, as in `heal`.
    fn heal_with_lineage(mut self) -> Result<(Project, Lineage), CommandError> {
        self.ends = Some(RefCell::default());
        let sorted = self.project.wires.is_sorted_by_key(|w| w.ordinal);
        let ids: Vec<_> = self.touched.iter().copied().collect();
        let keep = self.kept_points();
        for id in ids {
            let Some(index) = (if sorted {
                self.project.wires.binary_search_by_key(&id, |w| w.ordinal).ok()
            } else {
                self.project.wires.iter().position(|w| w.ordinal == id)
            }) else {
                continue;
            };
            let original = self.route(&self.project.wires[index]);
            let mut path = original.clone();
            simplify_keeping(&mut path, &keep);
            loops::erase_path_loops(&mut path, &keep, &mut self.budget)?;
            let [a, b] = self.project.wires[index].endpoints;
            let fixed = |end: WireEndpoint| !matches!(end, WireEndpoint::Junction(_));
            if path.len() < 2 && fixed(a) && fixed(b) && a != b {
                // Two touching pins stay joined by a zero-length wire; they cannot merge.
                if path != original {
                    Arc::make_mut(&mut self.project.sheet_mut().wires)[index].bends = None;
                }
            } else if path.len() < 2 {
                self.merge(a, b)?;
                Arc::make_mut(&mut self.project.sheet_mut().wires).retain(|w| w.ordinal != id);
            } else if path != original {
                Arc::make_mut(&mut self.project.sheet_mut().wires)[index].bends = Some(super::interior(&path)?);
            }
        }
        for _ in 0..64 {
            if self.remove_redundant_loop(&keep)? {
                continue;
            }
            if self.straighten_return()? {
                continue;
            }
            let Some((a, b, p, q)) = self.next_overlap()? else {
                self.deduplicate()?;
                let wires_after_dedup = self.project.wires.clone();
                self.trim_retrace_tails()?;
                self.collapse()?;
                if self.straighten_return()? {
                    continue;
                }
                if !Arc::ptr_eq(&wires_after_dedup, &self.project.wires) {
                    self.deduplicate()?;
                }
                self.project.prune_junctions();
                self.project.sheet_mut().connectivity = Arc::default();
                self.ends = None;
                return Ok((self.project, self.lineage));
            };
            let (ap, aq) = self.cut_pair(a, p, q)?;
            let (bp, bq) = self.cut_pair(b, p, q)?;
            self.merge(ap, bp)?;
            self.merge(aq, bq)?;
            self.deduplicate()?;
            self.touched.extend([a, b]);
        }
        Err(CommandError::CapExceeded("too many overlapping runs or return bends in one edit".into()))
    }
}

impl Project {
    /// Heal the explicitly selected wires and exact pin contacts without moving symbols or
    /// autorouting around obstacles. Missing identities and selections containing components
    /// or named-net anchors are refused.
    pub fn healed_wires(&self, items: &crate::selection::Selection, revision: u64) -> Result<Project, CommandError> {
        if !items.symbols.is_empty() || !items.net_labels.is_empty() || items.wires.is_empty() {
            return Err(CommandError::InvalidParams("select one or more wires to heal".into()));
        }
        let mut edit = Edit::new(self, revision);
        for id in &items.wires {
            let wire = self.wires.iter().find(|w| w.id() == *id).ok_or_else(|| CommandError::NotFound("selected wire does not exist".into()))?;
            edit.touched.insert(wire.ordinal);
        }
        let ends: BTreeSet<_> = self
            .wires
            .iter()
            .filter(|w| edit.touched.contains(&w.ordinal))
            .flat_map(|w| w.endpoints)
            .filter_map(|e| if let WireEndpoint::Junction(id) = e { Some(id) } else { None })
            .collect();
        let ends = self.junctions().filter(|(id, _)| ends.contains(id)).collect();
        edit.connect_pins(ends)?;
        edit.heal()
    }

    /// Normalize only routes changed by an edit, including routes whose component pins moved.
    /// Preview and commit use the same revision for deterministic new IDs. Loading never calls it.
    /// `false` for `healing` still connects exact contacts, but preserves route geometry;
    /// [`Healing`] also chooses what happens to pins that land on other pins.
    pub fn healed(&self, before: &Project, revision: u64, healing: impl Into<Healing>) -> Result<Project, CommandError> {
        self.healed_candidate(before, revision, healing.into(), &[], &[], &Passing::default())
    }

    /// Normalize a [`Project::reshaped`] candidate as [`Project::healed`] does, and connect the
    /// stationary pins that a slid leg or corner now passes through, as drawing the wire there
    /// would. Pins the wire already passed without connecting stay apart. The explicitly
    /// requested free ends in `connect_ends`, at most two distinct degree-one ends, join exact
    /// stationary pin or wire contacts; an ambiguous target fails the entire candidate. The
    /// result can join nets; the command refuses that, a preview shows it.
    pub fn healed_reshape(
        &self,
        before: &Project,
        revision: u64,
        auto_heal: bool,
        edit: &super::Reshape,
        connect_ends: &[u64],
    ) -> Result<Project, CommandError> {
        if connect_ends.len() > 2 || (connect_ends.len() == 2 && connect_ends[0] == connect_ends[1]) {
            return Err(CommandError::InvalidParams("choose at most two distinct free ends".into()));
        }
        self.healed_candidate(before, revision, auto_heal.into(), connect_ends, &[], &Passing::slid(edit))
    }

    /// Complete a moved selection as [`Project::healed`] does, and connect the stationary pins
    /// without a net that one of the selected `wires` now passes through, unless `healing`
    /// leaves landing pins apart.
    pub(crate) fn healed_selection(
        &self,
        before: &Project,
        revision: u64,
        healing: Healing,
        wires: &BTreeSet<String>,
    ) -> Result<Project, CommandError> {
        let wires = if healing.landing.connect_pins { wires.iter().filter_map(|id| super::parse_id(id, "wire-")).collect() } else { BTreeSet::new() };
        self.healed_candidate(before, revision, healing, &[], &[], &Passing { wires, unconnected_only: true })
    }

    /// Whether a wire ends on `pin` and the wire `ordinal` is not on that wire's net.
    fn wired_apart(&self, pin: WireEndpoint, ordinal: u64) -> bool {
        if !self.wires.iter().any(|wire| wire.endpoints.contains(&pin)) {
            return false;
        }
        let graph = crate::schematic::Connectivity::build(&self.symbols, &self.wires);
        let net = self.wires.iter().find(|wire| wire.ordinal == ordinal).and_then(|wire| graph.net_index_for_endpoint(wire.endpoints[0]));
        net.is_none() || graph.net_index_for_endpoint(pin) != net
    }

    /// Complete a slid wire as [`Project::healed_reshape`] does, but leave the free ends in `held`
    /// off any pin they land on, so the result shows what the move does without connections
    /// asked for at those ends.
    pub(crate) fn healed_holding(
        &self,
        before: &Project,
        revision: u64,
        auto_heal: bool,
        edit: &super::Reshape,
        held: &[u64],
    ) -> Result<Project, CommandError> {
        self.healed_candidate(before, revision, auto_heal.into(), &[], held, &Passing::slid(edit))
    }

    /// Heal the candidate for [`Project::healed`], [`Project::healed_reshape`] and
    /// [`Project::healed_holding`]: join `connect_ends` to their contacts and keep the free ends
    /// in `held` off automatic pin contacts. Then connect the pins that the routes in `passing`
    /// came to lie on.
    fn healed_candidate(
        &self,
        before: &Project,
        revision: u64,
        healing: Healing,
        connect_ends: &[u64],
        held: &[u64],
        passing: &Passing,
    ) -> Result<Project, CommandError> {
        let Healing { auto_heal, landing } = healing;
        let mut edit = Edit::new(self, revision);
        edit.held.extend(held.iter().copied());
        // Find each earlier route once: a per-wire scan of `before` is quadratic on every drag
        // frame. Wires are kept in ID order; any other order falls back to an index. Only
        // wires that changed or whose ends may have moved are routed and compared.
        let sorted = before.wires.is_sorted_by_key(|wire| wire.ordinal);
        let index: BTreeMap<u64, &Wire> = if sorted { BTreeMap::new() } else { before.wires.iter().map(|wire| (wire.ordinal, wire)).collect() };
        let earlier = |id: u64| {
            if sorted { before.wires.binary_search_by_key(&id, |wire| wire.ordinal).ok().map(|i| &before.wires[i]) } else { index.get(&id).copied() }
        };
        let ends = super::MovedEnds::between(before, self);
        for wire in self.wires.iter() {
            let old = earlier(wire.ordinal);
            if ends.may_reroute(old, wire) && old.is_none_or(|old| old != wire || before.wire_path(old) != self.wire_path(wire)) {
                edit.touched.insert(wire.ordinal);
            }
        }
        edit.connect_wire_ends(connect_ends)?;
        edit.contacts(before, landing)?;
        edit.connect_passed_pins(before, passing)?;
        if edit.touched.is_empty() && edit.project.wires.len() == self.wires.len() {
            return Ok(self.clone());
        }
        let touched = edit.touched.clone();
        let mut next = edit.finish(auto_heal)?;
        if before.symbols.iter().flat_map(|s| s.terminals()).eq(next.symbols.iter().flat_map(|s| s.terminals()))
            && before.wires.iter().map(|w| (w.ordinal, w.endpoints)).eq(next.wires.iter().map(|w| (w.ordinal, w.endpoints)))
            && !moved_route_meets_marker(before, &next, &touched)
            && marker_contacts(before) == marker_contacts(&next)
        {
            next.sheet_mut().connectivity = before.connectivity.clone();
        }
        Ok(next)
    }

    /// Attach a dragged junction to an explicit pin, endpoint or wire interior, then heal the
    /// touched routes as one candidate. Allocation uses the gesture's captured revision.
    /// The optional cleanup mode is shared with commands and gesture previews.
    pub fn attached(&self, junction: u64, target: Anchor, revision: u64, auto_heal: bool) -> Result<Project, CommandError> {
        if target == Anchor::Existing(WireEndpoint::Junction(junction)) {
            return Err(CommandError::InvalidParams("choose a different endpoint to attach to".into()));
        }
        if matches!(target, Anchor::Free(_)) {
            return Err(CommandError::InvalidParams("attachment requires a pin, endpoint or wire segment".into()));
        }
        if target.is_bus_label(self) {
            return Err(CommandError::InvalidParams(crate::net_labels::BUS_WIRE_ENDPOINT_REFUSAL.to_owned()));
        }
        let point = target.position(self).ok_or_else(|| CommandError::NotFound("attachment target does not exist".into()))?;
        let attachments = self.wire_attachment_policy();
        if let Some(source) = self.endpoint_position(WireEndpoint::Junction(junction)) {
            attachments.check(source)?;
        }
        attachments.check(point)?;
        let moved = self.reshaped(&super::Reshape::Junction(junction), point)?;
        let mut edit = Edit::new(&moved, revision);
        let end = edit.resolve(target)?;
        for wire in Arc::make_mut(&mut edit.project.sheet_mut().wires) {
            for endpoint in &mut wire.endpoints {
                if *endpoint == WireEndpoint::Junction(junction) {
                    *endpoint = end;
                }
            }
        }
        for wire in moved.wires.iter().filter(|w| w.endpoints.contains(&WireEndpoint::Junction(junction))) {
            edit.touched.insert(wire.ordinal);
        }
        edit.finish(auto_heal)
    }

    /// Preview a symbol move together with pin contact and local wire healing.
    /// With automatic cleanup disabled, exact pin contact still connects without normalization.
    pub fn moved_symbol(&self, symbol: &str, to: Point, revision: u64, auto_heal: bool) -> Result<Project, CommandError> {
        self.transformed_symbol(symbol, to, None, None, false, revision, auto_heal)
    }

    /// Preview one symbol's move and optional orientation together. Rotation is in quarter
    /// turns (0..=3); mirroring reflects left-to-right before that rotation. None preserves
    /// either value. Disconnection leaves old routes in place. Invalid bounds, orientation or
    /// contacts fail atomically, as does a move whose attached wires would follow their pins over
    /// another net's label, or a new orientation that would lay them along another net's wire or
    /// over its pin; an unchanged pose is a no-op. Attached wires keep the fixed labels and
    /// power pins they passed through.
    #[allow(clippy::too_many_arguments)]
    pub fn transformed_symbol(
        &self,
        symbol: &str,
        to: Point,
        rotation: Option<u8>,
        mirrored: Option<bool>,
        disconnect: bool,
        revision: u64,
        healing: impl Into<Healing>,
    ) -> Result<Project, CommandError> {
        let healing = healing.into();
        let auto_heal = healing.auto_heal;
        let index = super::parse_id(symbol, "symbol-")
            .and_then(|id| self.symbol_index(id))
            .ok_or_else(|| CommandError::NotFound("symbol does not exist".into()))?;
        if !valid_point(&to) {
            return Err(CommandError::InvalidParams("symbol exceeds schematic bounds".into()));
        }
        let rotation = rotation.unwrap_or(self.symbols[index].rotation);
        let mirrored = mirrored.unwrap_or(self.symbols[index].mirrored);
        let turned = rotation != self.symbols[index].rotation || mirrored != self.symbols[index].mirrored;
        if rotation > 3 {
            return Err(CommandError::InvalidParams("symbol orientation must be 0 through 3 quarter turns".into()));
        }
        if self.symbols[index].position == to && self.symbols[index].rotation == rotation && self.symbols[index].mirrored == mirrored {
            return Ok(self.clone());
        }
        if disconnect {
            return self.transformed_symbol_disconnected(index, to, rotation, mirrored, revision, healing);
        }
        let mut edit = Edit::new(self, revision);
        edit.pose_symbol(index, to, rotation, mirrored)?;
        edit.project = edit.project.carried_labels(self)?.kept_anchor_routes(self)?;
        edit.keep_label_contacts(self, auto_heal)?;
        edit.project = edit.project.led_around_own_pins(self, &BTreeSet::new());
        // Only a new orientation can swap pins along their wires, so a plain drag skips this pass.
        // It runs before healing, which would merge collinear runs and hide the overlap.
        if turned {
            edit.project.check_followed_crossings(self, &BTreeSet::new())?;
        }
        let posed = if auto_heal && edit.touched.is_empty() {
            edit.project.sheet_mut().connectivity = Arc::default();
            edit.project
        } else {
            edit.finish(auto_heal)?
        };
        let moved = posed.healed(self, revision, healing)?;
        moved.check_followed_wires(self, &BTreeSet::new(), healing.landing)?;
        moved.review_carried_labels(self, &BTreeSet::new(), healing.landing)?;
        Ok(moved)
    }
}

impl crate::Session {
    /// Apply explicit wire healing at the caller's revision as one undo step; no-op healing
    /// leaves the session revision and history unchanged.
    pub(crate) fn heal_wires(&mut self, params: &serde_json::Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let items =
            crate::selection::Selection::parse(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid wire selection".into()))?;
        let project = self.open_project()?;
        let next = project.healed_wires(&items, self.revision())?;
        if next.wires != project.wires || next.junctions != project.junctions {
            self.change(next)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// Every pair of a wire marker, such as a net label, and a pin, sheet pin, label or other marker
/// at the same point. These contacts join nets without a wire, so an edit that changes them
/// needs a new graph even when every wire keeps its ends. Empty without markers.
fn marker_contacts(project: &Project) -> BTreeSet<(WireEndpoint, WireEndpoint)> {
    let mut markers: BTreeMap<(i64, i64), Vec<WireEndpoint>> = BTreeMap::new();
    for (end, _, at, _) in project.wire_markers() {
        markers.entry((at.x_nm, at.y_nm)).or_default().push(end);
    }
    if markers.is_empty() {
        return BTreeSet::new();
    }
    let others = project.named_contact_endpoints().chain(project.wire_markers().map(|(end, _, at, _)| (end, at)));
    others
        .filter_map(|(end, at)| markers.get(&(at.x_nm, at.y_nm)).map(|here| (end, here)))
        .flat_map(|(end, here)| here.iter().map(move |marker| (*marker, end)))
        .filter(|(marker, end)| marker != end)
        .collect()
}

/// Whether a `touched` wire, by ordinal, whose route `next` changed passes a wire marker, such
/// as a net label, before or after the edit. A marker joins a route wherever the route lies, not
/// through its endpoints, so the graph of `before` cannot be reused for such an edit even when
/// every wire keeps its ends. Only the touched wires are routed, so a drag frame does not route
/// the whole sheet. `before` and `next` must hold the same wires in the same order.
fn moved_route_meets_marker(before: &Project, next: &Project, touched: &BTreeSet<u64>) -> bool {
    let markers: Vec<Point> = next.wire_markers().map(|(_, _, at, _)| at).collect();
    if markers.is_empty() || touched.is_empty() {
        return false;
    }
    before.wires.iter().zip(next.wires.iter()).filter(|(old, _)| touched.contains(&old.ordinal)).any(|(old, new)| {
        let (was, now) = (before.wire_path(old), next.wire_path(new));
        was != now && markers.iter().any(|&at| super::path_contains_point(&was, at) || super::path_contains_point(&now, at))
    })
}
