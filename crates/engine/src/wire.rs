//! Authored wire geometry and atomic edits shared by the editor and MCP.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use serde_json::{Value, json};

use crate::{
    CommandError, MAX_OBJECT_ID, Project, Session,
    schematic::{
        Connectivity, GRID_NM, MAX_CENTER_NM, Point, Terminal, Wire, WireEndpoint,
        wiring::{MAX_WIRES, orthogonal_path, parse_id},
    },
};

mod changes;
pub use changes::{WireChanges, WirePiece, WireSplit};
pub mod cleanup;
mod heal;
pub mod route;
pub(crate) use heal::Lineage;
pub mod lock;
pub use heal::{Healing, Landing, normalized_path};
mod join;
pub use join::WireJoin;
mod junction;
mod own_pins;
pub use junction::{Branch, DetachPreview, Heading, JunctionInspection, MIN_DETACH_BRANCHES, Side};
mod reshape;
pub use reshape::Reshape;

/// Automatic normalization defaults on for existing command clients. An explicit false
/// preserves authored routes while still resolving deliberate connection targets.
pub(crate) fn auto_heal(params: &Value) -> bool {
    params["auto_heal"].as_bool().unwrap_or(true)
}

/// Maximum intermediate points accepted in a single authored wire.
pub const MAX_BENDS: usize = 64;

/// A connecting leg created when a retained pose keeps a fixed named contact attached.
/// The recorded endpoints and bends distinguish it from authored routes on a later return.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GeneratedLeg {
    pub(crate) wire: u64,
    pub(crate) end: WireEndpoint,
    pub(crate) other: WireEndpoint,
    pub(crate) bends: Option<Vec<Point>>,
}

impl GeneratedLeg {
    /// Whether this record still describes the exact wire it was created from. Any later
    /// endpoint or bend edit makes the route authored again and must preserve it.
    pub(crate) fn matches(&self, wire: &Wire) -> bool {
        wire.ordinal() == self.wire && wire.endpoints() == [self.other, self.end] && wire.bends() == self.bends.as_deref()
    }
}

/// A wire gesture targets an existing electrical identity or creates a free endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Existing(WireEndpoint),
    Free(Point),
    /// Explicitly branch into this wire at an unambiguous point on its current route.
    Split {
        wire: u64,
        at: Point,
    },
}

impl Anchor {
    /// Parse a strict electrical endpoint, explicit wire/at target or bounded free point.
    pub fn parse(value: &Value) -> Option<Self> {
        if let Some(endpoint) = WireEndpoint::parse(value) {
            return Some(Self::Existing(endpoint));
        }
        if let Some(object) = value.as_object()
            && object.len() == 2
            && object.contains_key("wire")
            && object.contains_key("at")
        {
            let wire = object["wire"].as_str().and_then(|id| parse_id(id, "wire-"))?;
            let at = serde_json::from_value::<Point>(object["at"].clone()).ok().filter(valid_point)?;
            return Some(Self::Split { wire, at });
        }
        serde_json::from_value::<Point>(value.clone()).ok().filter(valid_point).map(Self::Free)
    }

    /// Describe one target in the shared draw-wire command representation.
    pub fn inspect(self) -> Value {
        match self {
            Self::Existing(endpoint) => endpoint.inspect(),
            Self::Free(point) => json!(point),
            Self::Split { wire, at } => json!({"wire":format!("wire-{wire}"),"at":at}),
        }
    }

    /// Whether this target names a bus label on the addressed sheet. Bus labels stand for
    /// several nets and cannot end a wire, so callers refuse them explicitly rather than
    /// reporting a missing endpoint.
    pub(crate) fn is_bus_label(self, project: &Project) -> bool {
        matches!(
            self,
            Self::Existing(WireEndpoint::NetLabel(id))
                if project.net_labels().iter().any(|label| label.id == id && label.style == crate::net_labels::Style::Bus)
        )
    }

    /// Resolve a gesture target in its current project; missing identities are rejected.
    pub fn position(self, project: &Project) -> Option<Point> {
        match self {
            Self::Existing(endpoint) => project.endpoint_position(endpoint),
            Self::Free(point) => Some(point),
            Self::Split { wire, at } => {
                project.wires.iter().find(|w| w.ordinal == wire).filter(|w| locate(&project.wire_path(w), at).is_ok()).map(|_| at)
            }
        }
    }
}

/// Test point bounds without arithmetic that can overflow on integer extremes.
pub(crate) fn valid_point(point: &Point) -> bool {
    (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&point.x_nm) && (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&point.y_nm)
}

/// Parse bounded authored bends without accepting fractions, extra fields or unknown coordinates.
pub(crate) fn parse_bends(value: &Value) -> Option<Vec<Point>> {
    let points = value.as_array()?;
    if points.len() > MAX_BENDS {
        return None;
    }
    points.iter().map(|value| serde_json::from_value::<Point>(value.clone()).ok().filter(valid_point)).collect()
}

impl Project {
    /// Whether a selected straight leg has any attachment for Break to release. An internal
    /// corner, terminal or shared junction counts; already detached straight wires do not.
    /// Missing wires and ambiguous points return false without changing the project.
    pub fn wire_segment_can_break(&self, wire: &str, at: Point) -> bool {
        let Some(wire) = self.wires.iter().find(|candidate| candidate.id() == wire) else {
            return false;
        };
        let path = self.wire_path(wire);
        let Ok(leg) = leg_at(&path, at) else {
            return false;
        };
        leg > 0 || leg + 2 < path.len() || wire.endpoints.iter().any(|&end| self.wire_end_has_attachment(end))
    }

    /// Part instance/hierarchy pins and shared junctions anchor a route end; degree-one
    /// junctions are already free and keep their identity when a neighboring leg is broken.
    fn wire_end_has_attachment(&self, end: WireEndpoint) -> bool {
        !matches!(end, WireEndpoint::Junction(_)) || self.wires.iter().filter(|wire| wire.endpoints.contains(&end)).count() > 1
    }

    /// Resolve an explicit electrical endpoint within this sheet projection.
    pub fn endpoint_position(&self, endpoint: WireEndpoint) -> Option<Point> {
        match endpoint {
            WireEndpoint::Terminal(pin) => self.terminal_position(pin),
            WireEndpoint::Junction(id) => self.junctions.get(&id).copied(),
            _ => self.hierarchy_endpoints().find(|(end, _)| *end == endpoint).map(|(_, point)| point),
        }
    }

    /// Inspect free endpoint and junction positions in stable identity order.
    pub fn junctions(&self) -> impl Iterator<Item = (u64, Point)> + '_ {
        self.junctions.iter().map(|(&id, &point)| (id, point))
    }

    /// Pins contribute one connection of their own. Yield each pin shared by at least two
    /// wire ends once, with the first attached wire for styling. Match endpoint identities
    /// so an unrelated route crossing the pin cannot add a dot.
    pub fn pin_junctions(&self) -> impl Iterator<Item = (WireEndpoint, &Wire)> {
        let mut pins = BTreeMap::new();
        for wire in self.wires() {
            for end in wire.endpoints() {
                if matches!(end, WireEndpoint::Terminal(_) | WireEndpoint::SheetPin(_)) {
                    pins.entry(end).and_modify(|(_, shared)| *shared = true).or_insert((wire, false));
                }
            }
        }
        pins.into_iter().filter_map(|(end, (wire, shared))| shared.then_some((end, wire)))
    }

    /// Resolve the drawn polyline, adapting the end legs when a connected symbol moves or rotates.
    pub fn wire_path(&self, wire: &Wire) -> Vec<Point> {
        let [Some(from), Some(to)] = wire.endpoints.map(|end| self.endpoint_position(end)) else {
            return Vec::new();
        };
        wire_path(wire, from, to)
    }

    /// Remove unused free points after deleting an edge or a connected symbol. When every
    /// point is still in use, nothing is copied, so drag frames keep sharing the sheet's points.
    pub(crate) fn prune_junctions(&mut self) {
        let mut used: Vec<u64> = self
            .wires
            .iter()
            .flat_map(|wire| wire.endpoints)
            .filter_map(|endpoint| match endpoint {
                WireEndpoint::Junction(id) => Some(id),
                _ => None,
            })
            .collect();
        used.sort_unstable();
        used.dedup();
        let is_used = |id: &u64| used.binary_search(id).is_ok();
        if self.junctions.keys().all(is_used) && self.no_connect_ends.iter().all(is_used) {
            return;
        }
        Arc::make_mut(&mut self.sheet_mut().junctions).retain(|id, _| is_used(id));
        Arc::make_mut(&mut self.sheet_mut().no_connect_ends).retain(|id| is_used(id));
    }
}

/// Whether the axis-aligned `stretch` lies within the union of the `had` stretches on its line.
/// Stretches on one line that overlap or meet end to end count as one, so an overlap that two
/// legs of an old route covered together stays covered. A diagonal stretch is never covered.
fn covered((lo, hi): (Point, Point), had: &[(Point, Point)]) -> bool {
    // A stretch as (horizontal, the fixed coordinate, its span along the line).
    let line = |(a, b): (Point, Point)| -> Option<(bool, i64, (i64, i64))> {
        if a.y_nm == b.y_nm {
            Some((true, a.y_nm, (a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm))))
        } else if a.x_nm == b.x_nm {
            Some((false, a.x_nm, (a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm))))
        } else {
            None
        }
    };
    let Some((horizontal, fixed, (start, end))) = line((lo, hi)) else { return false };
    let mut spans: Vec<(i64, i64)> =
        had.iter().filter_map(|&stretch| line(stretch)).filter(|&(h, f, _)| h == horizontal && f == fixed).map(|(_, _, span)| span).collect();
    spans.sort_unstable();
    let mut reach: Option<(i64, i64)> = None;
    for (from, to) in spans {
        reach = match reach {
            Some((first, last)) if from <= last => Some((first, last.max(to))),
            Some((first, last)) if first <= start && end <= last => return true,
            _ => Some((from, to)),
        };
    }
    reach.is_some_and(|(first, last)| first <= start && end <= last)
}

/// Whether an exact point touches an orthogonal path, including a corner or a repeated
/// traversal. Contact markers need only one contact; unlike splitting a wire, they do not
/// require a unique route index. Empty paths have no contact.
pub fn path_contains_point(path: &[Point], at: Point) -> bool {
    path.first() == Some(&at)
        || path.windows(2).any(|pair| {
            let [a, b] = [pair[0], pair[1]];
            (a.x_nm == b.x_nm && at.x_nm == a.x_nm && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&at.y_nm))
                || (a.y_nm == b.y_nm && at.y_nm == a.y_nm && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&at.x_nm))
        })
}

/// Where a point lies on a drawn route: on a corner or end (by point index), or strictly inside
/// one leg (by the index of the leg's first point).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnPath {
    Corner(usize),
    Leg(usize),
}

/// Find `at` on an orthogonal route. A route that passes through the same point twice is
/// ambiguous and rejected, as is a point off the route.
pub(crate) fn locate(path: &[Point], at: Point) -> Result<OnPath, CommandError> {
    let strictly_between = |a: i64, b: i64, c: i64| a.min(c) < b && b < a.max(c);
    let corners = path.iter().enumerate().filter(|(_, point)| **point == at).map(|(k, _)| OnPath::Corner(k));
    let legs = path.windows(2).enumerate().filter_map(|(i, pair)| {
        let [a, b] = [pair[0], pair[1]];
        let inside = (a.x_nm == b.x_nm && at.x_nm == a.x_nm && strictly_between(a.y_nm, at.y_nm, b.y_nm))
            || (a.y_nm == b.y_nm && at.y_nm == a.y_nm && strictly_between(a.x_nm, at.x_nm, b.x_nm));
        inside.then_some(OnPath::Leg(i))
    });
    let mut hits = corners.chain(legs);
    match (hits.next(), hits.next()) {
        (Some(hit), None) => Ok(hit),
        (None, _) => Err(CommandError::InvalidParams("that point is not on the wire".to_owned())),
        (Some(_), Some(_)) => Err(CommandError::InvalidParams("the wire passes through that point more than once".to_owned())),
    }
}

/// How a piece of a replaced wire ends: on the original wire's endpoint at that end, on a new
/// free endpoint of its own, or on the one new junction the pieces share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Keep,
    Fresh,
    Shared,
}

/// One wire made from part of a replaced wire's route, with how each end attaches.
struct Piece {
    start: End,
    route: Vec<Point>,
    end: End,
}

/// The leg strictly containing `at`. A corner touches two legs, so it is rejected as ambiguous.
fn leg_at(path: &[Point], at: Point) -> Result<usize, CommandError> {
    match locate(path, at)? {
        OnPath::Leg(leg) => Ok(leg),
        OnPath::Corner(_) => Err(CommandError::InvalidParams("that point is a corner of two legs; choose a point inside one leg".to_owned())),
    }
}

/// The authored bends of a piece of route: every point but its two ends, within [`MAX_BENDS`].
fn interior(piece: &[Point]) -> Result<Vec<Point>, CommandError> {
    let bends = piece.get(1..piece.len().saturating_sub(1)).unwrap_or_default().to_vec();
    if bends.len() > MAX_BENDS {
        return Err(CommandError::CapExceeded(format!("a wire piece would have more than {MAX_BENDS} bends")));
    }
    Ok(bends)
}

#[cfg(test)]
thread_local! {
    /// Routes built on this thread, so tests can bound the work of one edit independently of timing.
    pub(crate) static ROUTES_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Box-intersection checks run by wire healing broad-phase queries (pin contacts and overlap
    /// discovery) on this thread, including rejections.
    pub(crate) static HEAL_BOX_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Produce a wire's display path at supplied endpoints, including disposable symbol-move previews.
/// A direct terminal connection at one point has no segment to draw.
pub fn wire_path(wire: &Wire, from: Point, to: Point) -> Vec<Point> {
    #[cfg(test)]
    ROUTES_BUILT.set(ROUTES_BUILT.get() + 1);
    if let Some(bends) = wire.bends() {
        crate::schematic::orthogonal_path(std::iter::once(from).chain(bends.iter().copied()).chain(std::iter::once(to)), true)
    } else if from == to {
        vec![from]
    } else if from.x_nm == to.x_nm || from.y_nm == to.y_nm {
        vec![from, to]
    } else {
        let middle = (from.x_nm + to.x_nm) / 2;
        vec![from, Point { x_nm: middle, y_nm: from.y_nm }, Point { x_nm: middle, y_nm: to.y_nm }, to]
    }
}

/// Grid channels tried on each side of a pin-to-pin route's midpoint before it is refused.
const DETOUR_STEPS: i64 = 64;

impl Project {
    /// Choose the bends of a new wire between two terminals, ordered as its endpoints. The
    /// derived route is kept (`None`) when it touches no pin, label or wire of another net;
    /// otherwise the shortest clear one- or two-bend detour on the grid is returned. Coincident
    /// terminals need no route geometry. Healing
    /// joins collinear runs, so a route along another net's wire would later short the nets;
    /// when no detour within the bound is clear, the connection is refused instead. Only pins
    /// and wires reaching into the box around both ends and every detour's bends are checked.
    pub(crate) fn pin_route(&self, terminals: [Terminal; 2]) -> Result<Option<Vec<Point>>, CommandError> {
        self.end_route(terminals.map(WireEndpoint::Terminal))
    }

    /// [`Self::pin_route`] between any two wire ends of this sheet, such as a label and a pin.
    pub(crate) fn end_route(&self, ends: [WireEndpoint; 2]) -> Result<Option<Vec<Point>>, CommandError> {
        let [Some(a), Some(b)] = ends.map(|end| self.endpoint_position(end)) else {
            return Err(CommandError::NotFound("terminal does not exist".into()));
        };
        let connectivity = crate::phase_timing::timed("connectivity", || self.connectivity());
        let own: BTreeSet<_> = ends.iter().filter_map(|end| connectivity.net_index_for_endpoint(*end)).collect();
        let foreign = |end: WireEndpoint| !ends.contains(&end) && connectivity.net_index_for_endpoint(end).is_none_or(|net| !own.contains(&net));
        if a == b {
            return Ok(None);
        }
        let snap = |value: i64| value.div_euclid(GRID_NM) * GRID_NM;
        let (x, y) = (snap((a.x_nm + b.x_nm) / 2), snap((a.y_nm + b.y_nm) / 2));
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut detours = vec![vec![point(b.x_nm, a.y_nm)], vec![point(a.x_nm, b.y_nm)]];
        for step in (-DETOUR_STEPS..=DETOUR_STEPS).map(|k| k * GRID_NM) {
            detours.push(vec![point(x + step, a.y_nm), point(x + step, b.y_nm)]);
            detours.push(vec![point(a.x_nm, y + step), point(b.x_nm, y + step)]);
        }
        // Every route tried, the derived one included, stays inside this box, so a pin or wire
        // that does not reach into it cannot touch one and is left out of every check.
        let reach = bounds([a, b].into_iter().chain(detours.iter().flatten().copied()));
        let near = |at: &[Point]| {
            bounds(at.iter().copied()).zip(reach).is_some_and(|((low, high), (min, max))| {
                low.x_nm <= max.x_nm && high.x_nm >= min.x_nm && low.y_nm <= max.y_nm && high.y_nm >= min.y_nm
            })
        };
        let (points, routes) = crate::phase_timing::timed("obstacles", || {
            let points: Vec<_> = self
                .symbols
                .iter()
                .flat_map(|symbol| symbol.terminals().into_iter().map(WireEndpoint::Terminal).zip(symbol.pins()))
                .chain(self.hierarchy_endpoints())
                .filter(|(end, at)| near(&[*at]) && foreign(*end) && *at != a && *at != b)
                .map(|(_, at)| at)
                .collect();
            let routes: Vec<_> =
                self.wires.iter().filter(|wire| foreign(wire.endpoints[0])).map(|wire| self.wire_path(wire)).filter(|route| near(route)).collect();
            (points, routes)
        });
        let clear = |path: &[Point]| {
            points.iter().all(|at| !path_contains_point(path, *at))
                && routes.iter().all(|route| {
                    route.iter().filter(|at| **at != a && **at != b).all(|at| !path_contains_point(path, *at))
                        && path.get(1..path.len().saturating_sub(1)).unwrap_or_default().iter().all(|at| !path_contains_point(route, *at))
                        && path.windows(2).all(|leg| route.windows(2).all(|other| heal::overlap(leg, other).is_none()))
                })
        };
        if crate::phase_timing::timed("derived_check", || clear(&wire_path(&Wire { ordinal: 0, endpoints: ends, bends: None, locked: false }, a, b)))
        {
            return Ok(None);
        }
        let mut detours: Vec<_> = detours
            .into_iter()
            .filter(|bends| bends.iter().all(valid_point))
            .map(|bends| orthogonal_path(std::iter::once(a).chain(bends).chain(std::iter::once(b)), true))
            // A detour that doubles back on itself is a retrace, never a clear route.
            .filter(|path| path.len() > 2 && path.windows(3).all(|run| (run[0].x_nm == run[1].x_nm) != (run[1].x_nm == run[2].x_nm)))
            .collect();
        detours.sort_by_key(|path| path.windows(2).map(|leg| (leg[0].x_nm - leg[1].x_nm).abs() + (leg[0].y_nm - leg[1].y_nm).abs()).sum::<i64>());
        detours.into_iter().find(|path| clear(path)).map(|path| Some(path[1..path.len() - 1].to_vec())).ok_or_else(|| {
            CommandError::Unavailable("every route between these pins touches another net's pin or wire; draw it with bends instead".into())
        })
    }
}

impl Project {
    /// Keep each followed wire on the fixed named-net anchors it passed through. A wire whose
    /// end moved but whose authored bends did not change is redrawn from its new ends, so a
    /// label or power pin that stayed in place partway along its old route could fall off the
    /// new one and silently leave the net. Such a wire keeps its old route as bends, and each
    /// moved end joins that route with one orthogonal leg. This includes a fixed port at a
    /// moving end. Skip other endpoint anchors and wires whose ends stayed put or whose
    /// bends the edit set itself.
    /// Only unchanged wires with an end that may have moved ([`MovedEnds`]) are routed, and
    /// nothing is routed when no fixed anchor exists, so a drag frame does not visit every wire.
    /// A changed candidate drops its cached connectivity, which depends on the routes.
    pub(crate) fn kept_anchor_routes(&self, before: &Project) -> Result<Project, CommandError> {
        self.kept_anchor_routes_except(before, &BTreeSet::new())
    }

    /// [`Self::kept_anchor_routes`], leaving out the wires listed by ID in `skip`. A group mirror
    /// reflects its selected wires itself, so only the wires that follow its pins from outside the
    /// selection keep their old route.
    pub(crate) fn kept_anchor_routes_except(&self, before: &Project, skip: &BTreeSet<String>) -> Result<Project, CommandError> {
        let ends = MovedEnds::between(before, self);
        let candidates: Vec<(usize, &Wire)> = self
            .wires
            .iter()
            .enumerate()
            .filter_map(|(index, wire)| {
                let old = before.wires.binary_search_by_key(&wire.ordinal(), |wire| wire.ordinal()).ok().map(|index| &before.wires[index])?;
                (old == wire && wire.endpoints.iter().any(|&end| ends.may_move(end)) && (skip.is_empty() || !skip.contains(&wire.id())))
                    .then_some((index, old))
            })
            .collect();
        if candidates.is_empty() {
            return Ok(self.clone());
        }
        // Label positions are resolved in one pass, and only when one of them may have moved.
        let labels_now: Option<HashMap<WireEndpoint, Point>> = ends.hierarchy.then(|| self.hierarchy_endpoints().collect());
        let anchors: Vec<_> = before
            .wire_markers()
            .filter(|&(end, _, at, _)| match end {
                WireEndpoint::Terminal(_) => !ends.may_move(end),
                _ => labels_now.as_ref().is_none_or(|now| now.get(&end) == Some(&at)),
            })
            .map(|(marker, _, at, _)| (marker, at))
            .collect();
        if anchors.is_empty() {
            return Ok(self.clone());
        }
        let mut next = None;
        for (index, old) in candidates {
            let [Some(from), Some(to)] = old.endpoints().map(|end| self.endpoint_position(end)) else { continue };
            let old_path = before.wire_path(old);
            let (Some(&start), Some(&end)) = (old_path.first(), old_path.last()) else { continue };
            if start == from && end == to {
                continue;
            }
            if !anchors.iter().any(|&(marker, at)| {
                if at == start || at == end {
                    matches!(marker, WireEndpoint::Label(_)) && at != from && at != to
                } else {
                    path_contains_point(&old_path, at)
                }
            }) {
                continue;
            }
            // A pin that returns along the route, as a second mirror does, drops the legs it
            // retraces instead of doubling back over them.
            let fixed: Vec<Point> = anchors.iter().map(|&(_, at)| at).filter(|&at| path_contains_point(&old_path, at)).collect();
            let mut kept = retraced_from(&old_path, from, &fixed);
            kept.reverse();
            let mut kept = retraced_from(&kept, to, &fixed);
            kept.reverse();
            let path = orthogonal_path(std::iter::once(from).chain(kept).chain(std::iter::once(to)), true);
            if path.len() < 2 || path.len() > MAX_BENDS + 2 {
                return Err(CommandError::InvalidParams("moved wire route exceeds its bounds".to_owned()));
            }
            let next = next.get_or_insert_with(|| self.clone());
            Arc::make_mut(&mut next.sheet_mut().wires)[index].bends = Some(path[1..path.len() - 1].to_vec());
        }
        let Some(mut next) = next else { return Ok(self.clone()) };
        next.sheet_mut().connectivity = Arc::default();
        next.named_graph = Arc::default();
        Ok(next)
    }

    /// Refuse a candidate in which a wire that follows a moved pin now runs over a net label or
    /// power pin of another net. Such a wire keeps its bends, or derives them from its ends, so
    /// its end legs can sweep across a marker, and a marker on a wire joins the two nets. Wires
    /// listed in `moved` move on purpose with a selection and are left to the user, as are
    /// wires whose drawn route did not change. Compare original net membership because a marker
    /// can move onto a leg shared by the old and new routes. Where `landing` accepts joined nets, a
    /// marker exactly where a moved pin of the wire's own net landed is one of those joins.
    /// Also refuse a followed route that leaves a hierarchical label or a net label it passed
    /// while the label stayed put, unless another wire or pin of the same net still touches the
    /// net label; [`Self::kept_anchor_routes`] normally keeps such routes on their labels.
    pub(crate) fn check_followed_wires(&self, before: &Project, moved: &BTreeSet<String>, landing: Landing) -> Result<(), CommandError> {
        let nets = before.connectivity();
        let accepted: BTreeSet<(usize, i64, i64)> = if landing.join_nets {
            let pins = self.symbols().iter().flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins()));
            pins.filter(|&(pin, at)| before.terminal_position(pin).is_some_and(|old| old != at))
                .filter_map(|(pin, at)| Some((nets.net_index_for(pin)?, at.x_nm, at.y_nm)))
                .collect()
        } else {
            BTreeSet::new()
        };
        let markers: Vec<_> = self.wire_markers().map(|(end, name, at, _)| (end, name, at)).collect();
        // A wire that is unchanged and whose ends cannot have moved keeps its route; only the
        // rest are resolved and compared, so a drag frame does not route every wire twice.
        let ends = MovedEnds::between(before, self);
        for wire in self.wires.iter().filter(|wire| !moved.contains(&wire.id())) {
            let earlier = before.wires.binary_search_by_key(&wire.ordinal(), |wire| wire.ordinal()).ok().map(|index| &before.wires[index]);
            if !ends.may_reroute(earlier, wire) {
                continue;
            }
            let path = self.wire_path(wire);
            let old = earlier.map(|old| before.wire_path(old)).unwrap_or_default();
            if path == old {
                continue;
            }
            // Healing can simplify a followed route after its fixed bends were prepared.
            if let Some(port) = self.hierarchical_labels().iter().find(|port| {
                path_contains_point(&old, port.at)
                    && !path_contains_point(&path, port.at)
                    && before.hierarchical_labels().iter().any(|prior| prior.id == port.id && prior.at == port.at)
            }) {
                return Err(CommandError::InvalidParams(format!("Moving these pins would disconnect hierarchical label {}.", port.name)));
            }
            let Some(net) = wire.endpoints().into_iter().find_map(|end| nets.net_index_for_endpoint(end)) else { continue };
            if let Some(name) = self.left_net_label(before, nets, net, wire.ordinal(), &path, &old) {
                return Err(CommandError::InvalidParams(format!(
                    "Moving these pins would take the wire off label {name} and disconnect it. Reroute the wire first."
                )));
            }
            if let Some((_, name, _)) = markers.iter().find(|(end, _, at)| {
                path_contains_point(&path, *at) && !accepted.contains(&(net, at.x_nm, at.y_nm)) && nets.net_index_for_endpoint(*end) != Some(net)
            }) {
                return Err(CommandError::InvalidParams(format!(
                    "A wire that follows the moved pins would run through {name} and join two nets. Reroute the wire first."
                )));
            }
        }
        Ok(())
    }

    /// Refuse a turned or mirrored candidate in which a wire that follows a moved pin now lies
    /// along a wire of another net, or runs over a pin of another net partway along its route.
    /// Connectivity comes from wire ends, so such an overlap looks joined without being joined,
    /// and healing would later merge the collinear runs and short the nets. Wires listed in
    /// `moved` move on purpose with a selection and are left to the user, as are new wires,
    /// wires whose route did not change and contacts the old route already had; an old overlap
    /// with another net's wire is kept only along the stretch it already covered. Nets are those of
    /// `before`, so a bare pin, on no net, never refuses. Only wires whose box reaches a changed
    /// route are routed.
    pub(crate) fn check_followed_crossings(&self, before: &Project, moved: &BTreeSet<String>) -> Result<(), CommandError> {
        let nets = before.connectivity();
        let ends = MovedEnds::between(before, self);
        let earlier = |ordinal: u64| before.wires.binary_search_by_key(&ordinal, |wire| wire.ordinal()).ok().map(|index| &before.wires[index]);
        // The collinear stretches two routes share, leg against leg.
        let shared = |path: &[Point], route: &[Point]| -> Vec<(Point, Point)> {
            path.windows(2).flat_map(|leg| route.windows(2).filter_map(move |run| heal::overlap(leg, run))).collect()
        };
        let mut pins: Option<Vec<(usize, Terminal, Point)>> = None;
        for wire in self.wires.iter().filter(|wire| !moved.contains(&wire.id())) {
            let Some(was) = earlier(wire.ordinal()) else { continue };
            if !ends.may_reroute(Some(was), wire) {
                continue;
            }
            let path = self.wire_path(wire);
            let old = before.wire_path(was);
            let (Some(&start), Some(&end), Some(reach)) = (path.first(), path.last(), bounds(path.iter().copied())) else { continue };
            if path == old {
                continue;
            }
            let Some(net) = wire.endpoints().into_iter().find_map(|end| nets.net_index_for_endpoint(end)) else { continue };
            let pins = pins.get_or_insert_with(|| {
                self.symbols
                    .iter()
                    .enumerate()
                    .flat_map(|(index, symbol)| symbol.terminals().into_iter().zip(symbol.pins()).map(move |(pin, at)| (index, pin, at)))
                    .collect()
            });
            let crossed = pins.iter().find(|&&(_, pin, at)| {
                at != start
                    && at != end
                    && boxes_meet((at, at), reach)
                    && path_contains_point(&path, at)
                    && nets.net_index_for(pin).is_some_and(|other| other != net)
                    && !(path_contains_point(&old, at) && before.terminal_position(pin) == Some(at))
            });
            if let Some(&(index, pin, _)) = crossed {
                return Err(CommandError::InvalidParams(format!(
                    "A wire that follows the moved pins would run over pin {} of {}, which is on another net. Reroute the wire first.",
                    pin.number(),
                    self.reference(&self.symbols[index])
                )));
            }
            for other in self.wires.iter().filter(|other| other.ordinal() != wire.ordinal()) {
                let [Some(from), Some(to)] = other.endpoints().map(|end| self.endpoint_position(end)) else { continue };
                if !boxes_meet(route_bounds(other, from, to), reach) {
                    continue;
                }
                let Some(other_net) = other.endpoints().into_iter().find_map(|end| nets.net_index_for_endpoint(end)) else { continue };
                if other_net == net {
                    continue;
                }
                let route = wire_path(other, from, to);
                // An overlap the old routes already had stays allowed, but only along that stretch:
                // a new one elsewhere between the same two wires is refused.
                let had = earlier(other.ordinal()).map(|was| shared(&old, &before.wire_path(was))).unwrap_or_default();
                if shared(&path, &route).into_iter().any(|stretch| !covered(stretch, &had)) {
                    return Err(CommandError::InvalidParams(format!(
                        "A wire that follows the moved pins would lie along a wire of {}, which is on another net. Reroute the wire first.",
                        nets.net_name(other_net)
                    )));
                }
            }
        }
        Ok(())
    }

    /// The name of the first contact net label of `net` (by `nets` of `before`) that the old
    /// route of the followed wire `ordinal` passed and its new `path` misses while the label
    /// stayed where it was. A label that another wire or a pin of the same net still touches
    /// keeps its net and is not reported. Only labels on the old route are inspected.
    fn left_net_label(&self, before: &Project, nets: &Connectivity, net: usize, ordinal: u64, path: &[Point], old: &[Point]) -> Option<&str> {
        self.net_labels()
            .iter()
            .filter(|label| label.style.contact() && path_contains_point(old, label.at) && !path_contains_point(path, label.at))
            .find(|label| {
                before.net_labels().iter().any(|prior| prior.id == label.id && prior.at == label.at)
                    && nets.net_index_for_endpoint(WireEndpoint::NetLabel(label.id)) == Some(net)
                    && !self.net_touches(nets, net, ordinal, label.at)
            })
            .map(|label| label.name.as_str())
    }

    /// Whether a pin, a sheet pin, a hierarchical label, or a wire other than `except`, of `net`
    /// (by `nets` of an earlier snapshot) touches `at`. Contact net labels are not counted, so
    /// the label at `at` never vouches for itself. Only wires whose route box reaches the point
    /// are routed.
    fn net_touches(&self, nets: &Connectivity, net: usize, except: u64, at: Point) -> bool {
        let in_net = |end: WireEndpoint| nets.net_index_for_endpoint(end) == Some(net);
        self.symbols
            .iter()
            .any(|symbol| symbol.terminals().into_iter().zip(symbol.pins()).any(|(pin, point)| point == at && in_net(WireEndpoint::Terminal(pin))))
            || self
                .hierarchy_endpoints()
                .any(|(end, point)| point == at && matches!(end, WireEndpoint::SheetPin(_) | WireEndpoint::Label(_)) && in_net(end))
            || self.wires.iter().filter(|wire| wire.ordinal() != except).any(|wire| {
                let [Some(from), Some(to)] = wire.endpoints().map(|end| self.endpoint_position(end)) else { return false };
                boxes_meet(route_bounds(wire, from, to), (at, at))
                    && wire.endpoints().into_iter().any(in_net)
                    && path_contains_point(&wire_path(wire, from, to), at)
            })
    }
}

/// `route` without the leading part that `at` retraces. When `at` lies on a leg reached before
/// any point of `fixed` (other than `at` itself), the route starts at `at` on the last such leg,
/// so a pin that moves back along a leg an earlier edit added leaves no spur. A route that `at`
/// does not touch, or touches only past a fixed point, is returned unchanged.
fn retraced_from(route: &[Point], at: Point, fixed: &[Point]) -> Vec<Point> {
    let blocks = |part: &[Point]| fixed.iter().any(|&point| point != at && path_contains_point(part, point));
    let mut cut = None;
    for leg in 0..route.len().saturating_sub(1) {
        let [start, end] = [route[leg], route[leg + 1]];
        if path_contains_point(&[start, end], at) && !blocks(&[start, at]) {
            cut = Some(leg);
        }
        if blocks(&[start, end]) {
            break;
        }
    }
    match cut {
        Some(leg) => std::iter::once(at).chain(route[leg + 1..].iter().copied()).collect(),
        None => route.to_vec(),
    }
}

/// The box holding every point of a wire's route between resolved ends: the ends and the
/// authored bends. Elbows and the automatic middle only mix those coordinates.
pub(crate) fn route_bounds(wire: &Wire, from: Point, to: Point) -> (Point, Point) {
    bounds([from, to].into_iter().chain(wire.bends().unwrap_or_default().iter().copied())).unwrap_or((from, to))
}

/// Whether two closed boxes share at least one point.
pub(crate) fn boxes_meet((low, high): (Point, Point), (min, max): (Point, Point)) -> bool {
    low.x_nm <= max.x_nm && high.x_nm >= min.x_nm && low.y_nm <= max.y_nm && high.y_nm >= min.y_nm
}

/// The endpoints whose position may differ between two snapshots of one sheet: terminals of
/// symbols whose placement changed, changed free points, and every hierarchy or named anchor
/// when any of them changed. Anything else resolves to the same point in both snapshots, so
/// an unchanged wire between such ends keeps its route without resolving it.
pub(crate) struct MovedEnds {
    symbols: HashSet<u64>,
    junctions: HashSet<u64>,
    hierarchy: bool,
}

/// Whether a symbol ordinal resolves to the same placement geometry in both snapshots (or to
/// none in both), so each of its terminals keeps its position.
pub(crate) fn same_placement(before: &Project, after: &Project, ordinal: u64) -> bool {
    match (before.symbol_index(ordinal), after.symbol_index(ordinal)) {
        (Some(a), Some(b)) => {
            let (a, b) = (&before.symbols[a], &after.symbols[b]);
            Arc::ptr_eq(&a.definition, &b.definition)
                && a.unit_index == b.unit_index
                && a.position == b.position
                && a.rotation == b.rotation
                && a.mirrored == b.mirrored
        }
        (None, None) => true,
        _ => false,
    }
}

/// Free points that differ between two point tables, in ascending ID order, with the later
/// position (`None`: removed). One merge walk over both tables; shared tables differ nowhere.
pub(crate) fn junction_changes(before: &Arc<BTreeMap<u64, Point>>, after: &Arc<BTreeMap<u64, Point>>) -> Vec<(u64, Option<Point>)> {
    let mut changes = Vec::new();
    if Arc::ptr_eq(before, after) {
        return changes;
    }
    let (mut a, mut b) = (before.iter().peekable(), after.iter().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (Some((x, p)), Some((y, q))) => match x.cmp(y) {
                std::cmp::Ordering::Equal => {
                    if p != q {
                        changes.push((*x, Some(*q)));
                    }
                    a.next();
                    b.next();
                }
                std::cmp::Ordering::Less => {
                    changes.push((*x, None));
                    a.next();
                }
                std::cmp::Ordering::Greater => {
                    changes.push((*y, Some(*q)));
                    b.next();
                }
            },
            (Some((x, _)), None) => {
                changes.push((*x, None));
                a.next();
            }
            (None, Some((y, q))) => {
                changes.push((*y, Some(*q)));
                b.next();
            }
            (None, None) => return changes,
        }
    }
}

impl MovedEnds {
    /// Compare two snapshots of the same sheet. A shared symbol table moves no terminal;
    /// otherwise each ordinal in either snapshot whose placement differs (or exists in only one)
    /// marks its terminals. Free points are compared by ID. Hierarchy endpoints (contact net
    /// labels, hierarchical labels and sheet pins) are compared as one ordered list: any
    /// difference conservatively marks every non-terminal, non-junction endpoint as movable.
    pub(crate) fn between(before: &Project, after: &Project) -> Self {
        let mut symbols = HashSet::new();
        if !Arc::ptr_eq(&before.symbols, &after.symbols) {
            for ordinal in after.symbols.iter().chain(before.symbols.iter()).map(|symbol| symbol.ordinal) {
                if !same_placement(before, after, ordinal) {
                    symbols.insert(ordinal);
                }
            }
        }
        let junctions = junction_changes(&before.junctions, &after.junctions).into_iter().map(|(id, _)| id).collect();
        let hierarchy = !before.hierarchy_endpoints().eq(after.hierarchy_endpoints());
        Self { symbols, junctions, hierarchy }
    }

    /// Whether this endpoint may resolve to a different point (or exist in only one snapshot).
    pub(crate) fn may_move(&self, end: WireEndpoint) -> bool {
        match end {
            WireEndpoint::Terminal(pin) => self.symbols.contains(&pin.symbol),
            WireEndpoint::Junction(id) => self.junctions.contains(&id),
            _ => self.hierarchy,
        }
    }

    /// Whether a wire's route may differ from its earlier version (`None`: it is new).
    pub(crate) fn may_reroute(&self, earlier: Option<&Wire>, wire: &Wire) -> bool {
        earlier != Some(wire) || wire.endpoints.iter().any(|&end| self.may_move(end))
    }
}

/// The smallest box holding every point, as its low and high corners; `None` without points.
fn bounds(points: impl IntoIterator<Item = Point>) -> Option<(Point, Point)> {
    points.into_iter().fold(None, |bounds, at| {
        let (low, high) = bounds.unwrap_or((at, at));
        Some((
            Point { x_nm: low.x_nm.min(at.x_nm), y_nm: low.y_nm.min(at.y_nm) },
            Point { x_nm: high.x_nm.max(at.x_nm), y_nm: high.y_nm.max(at.y_nm) },
        ))
    })
}

impl Session {
    /// Commit one complete route, including its free points, as one revision and undo step.
    /// Interior wire targets split only on commit; overlaps heal in the same candidate.
    /// Stationary pins lying on the new route connect to it, as a part placed on a wire does.
    /// Two targets at one point without bends join directly (see `join_coincident`).
    /// All geometry and endpoint checks precede adoption, so a rejected draft changes nothing.
    /// A committed draw leaves the candidate's wire lineage for
    /// [`Self::draw_wire_with_changes`] to take within the same command.
    pub(crate) fn draw_wire(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        crate::limits::check("wires", MAX_WIRES, project.wires.len() + 1).map_err(CommandError::CapExceeded)?;
        let parse = |key: &str| Anchor::parse(&params[key]).ok_or_else(|| CommandError::InvalidParams(format!("invalid {key} wire endpoint")));
        let anchors = [parse("from")?, parse("to")?];
        if anchors.into_iter().any(|anchor| anchor.is_bus_label(project)) {
            return Err(CommandError::InvalidParams(crate::net_labels::BUS_WIRE_ENDPOINT_REFUSAL.to_owned()));
        }
        let positions = anchors.map(|anchor| anchor.position(project));
        let [Some(from), Some(to)] = positions else {
            return Err(CommandError::NotFound("wire endpoint does not exist".to_owned()));
        };
        let bends = parse_bends(&params["bends"]).ok_or_else(|| CommandError::InvalidParams("invalid wire bends".to_owned()))?;
        if from == to && bends.is_empty() {
            let candidate = Self::join_coincident(project, self.revision(), anchors, auto_heal(params))?;
            self.change(candidate)?;
            return Ok(());
        }
        if from == to {
            return Err(CommandError::InvalidParams("a wire needs distinct endpoint positions".to_owned()));
        }
        let path: Vec<_> = std::iter::once(from).chain(bends.iter().copied()).chain(std::iter::once(to)).collect();
        if path.windows(2).any(|pair| pair[0] == pair[1] || (pair[0].x_nm != pair[1].x_nm && pair[0].y_nm != pair[1].y_nm)) {
            return Err(CommandError::InvalidParams("wire legs must be nonzero and horizontal or vertical".to_owned()));
        }
        let mut edit = heal::Edit::new(project, self.revision());
        let endpoints = match anchors {
            [Anchor::Split { wire: a, at: p }, Anchor::Split { wire: b, at: q }] if a == b => {
                let (from, to) = edit.cut_pair(a, p, q)?;
                [from, to]
            }
            _ => [edit.resolve(anchors[0])?, edit.resolve(anchors[1])?],
        };
        edit.draw(endpoints, &path)?;
        edit.connect_drawn_pins()?;
        let (candidate, lineage) = edit.finish_with_lineage(auto_heal(params))?;
        self.change(candidate)?;
        self.wire_lineage = Some(lineage);
        Ok(())
    }

    /// Join two targets at one point, the zero-length case of drawing a wire: two touching
    /// pins gain a zero-length wire, and a pin or junction merges with a wire end or wire
    /// point under it. Free points, labels and sheet pins still need a wire with distinct
    /// endpoint positions, and targets already on one net are refused.
    fn join_coincident(project: &Project, revision: u64, anchors: [Anchor; 2], auto_heal: bool) -> Result<Project, CommandError> {
        if anchors.iter().any(|anchor| matches!(anchor, Anchor::Free(_))) {
            return Err(CommandError::InvalidParams("a wire needs distinct endpoint positions".to_owned()));
        }
        let mut edit = heal::Edit::new(project, revision);
        let ends = [edit.resolve(anchors[0])?, edit.resolve(anchors[1])?];
        // Two pins may already share a net through a contact label or power name.
        let pins = matches!(ends, [WireEndpoint::Terminal(_), WireEndpoint::Terminal(_)]);
        if ends[0] == ends[1] || edit.joined(ends[0], ends[1]) || (pins && edit.named_joined(ends[0], ends[1])) {
            return Err(CommandError::InvalidParams("these endpoints are already connected".to_owned()));
        }
        let at = edit.project.endpoint_position(ends[0]).ok_or_else(|| CommandError::NotFound("wire endpoint does not exist".to_owned()))?;
        match ends {
            [WireEndpoint::Terminal(_), WireEndpoint::Terminal(_)] => edit.link_pins(ends[0], ends[1], at)?,
            [WireEndpoint::Junction(_), WireEndpoint::Junction(_) | WireEndpoint::Terminal(_)]
            | [WireEndpoint::Terminal(_), WireEndpoint::Junction(_)] => {
                edit.merge(ends[0], ends[1])?;
            }
            _ => return Err(CommandError::InvalidParams("a wire needs distinct endpoint positions".to_owned())),
        }
        edit.finish(auto_heal)
    }

    /// Slice one wire at a point on its drawn route into two wires joined by a new junction there.
    /// Connectivity is unchanged: the halves keep the original endpoints, so a following edit can
    /// branch from or delete either one. The first half keeps the wire's identity. `at` must be on
    /// the route, away from both ends, and on exactly one leg or corner.
    pub(crate) fn slice_wire(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let (index, path, at) = self.wire_target(params)?;
        let (first, second) = match locate(&path, at)? {
            OnPath::Corner(k) if k == 0 || k + 1 == path.len() => {
                return Err(CommandError::InvalidParams("a wire is sliced between its ends, not at one".to_owned()));
            }
            OnPath::Corner(k) => (path[..=k].to_vec(), path[k..].to_vec()),
            OnPath::Leg(i) => (path[..=i].iter().copied().chain([at]).collect(), [at].into_iter().chain(path[i + 1..].iter().copied()).collect()),
        };
        self.replace_wire(
            index,
            vec![Piece { start: End::Keep, route: first, end: End::Shared }, Piece { start: End::Shared, route: second, end: End::Keep }],
        )
    }

    /// Detach the selected straight leg from every neighboring leg, pin and shared junction.
    /// Its geometry stays put; already-free outer ends keep their identity. Other wires retain
    /// their existing pin/junction attachments. Refuse an already detached straight wire.
    pub(crate) fn break_wire(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let (index, path, at) = self.wire_target(params)?;
        let leg = leg_at(&path, at)?;
        let (before, after) = (leg > 0, leg + 2 < path.len());
        let project = self.open_project()?;
        let wire = &project.wires[index];
        let sever_start = before || project.wire_end_has_attachment(wire.endpoints[0]);
        let sever_end = after || project.wire_end_has_attachment(wire.endpoints[1]);
        if !sever_start && !sever_end {
            return Err(CommandError::InvalidParams("this wire segment is already detached".to_owned()));
        }
        let mut pieces = Vec::new();
        if before {
            pieces.push(Piece { start: End::Keep, route: path[..=leg].to_vec(), end: End::Fresh });
        }
        let ends = (if sever_start { End::Fresh } else { End::Keep }, if sever_end { End::Fresh } else { End::Keep });
        pieces.push(Piece { start: ends.0, route: path[leg..=leg + 1].to_vec(), end: ends.1 });
        if after {
            pieces.push(Piece { start: End::Fresh, route: path[leg + 1..].to_vec(), end: End::Keep });
        }
        self.replace_wire(index, pieces)
    }

    /// Delete the straight leg of a wire that contains `at`, keeping the rest of its route.
    /// Each remaining piece ends at a new free endpoint where the leg was, so the break is
    /// electrical as well as visible; the first remaining piece keeps the wire's identity. A
    /// one-leg wire is deleted whole. A corner touches two legs, so it is rejected as ambiguous.
    pub(crate) fn delete_wire_segment(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let (index, path, at) = self.wire_target(params)?;
        let leg = leg_at(&path, at)?;
        let mut pieces = Vec::new();
        if leg > 0 {
            pieces.push(Piece { start: End::Keep, route: path[..=leg].to_vec(), end: End::Fresh });
        }
        if leg + 2 < path.len() {
            pieces.push(Piece { start: End::Fresh, route: path[leg + 1..].to_vec(), end: End::Keep });
        }
        self.replace_wire(index, pieces)
    }

    /// Replace the wire at `index` with `pieces` of its route as one revision and undo step.
    /// `End::Keep` on a piece's start or end means the original wire's `from` or `to`
    /// endpoint; `End::Fresh` makes a new free endpoint for that piece alone; `End::Shared` uses
    /// one new junction shared by every piece that names it. The first piece keeps the wire's
    /// identity and the others get new IDs; no pieces deletes the wire. Unused free endpoints are
    /// pruned. Limits on wires, bends and IDs are checked before anything changes.
    fn replace_wire(&mut self, index: usize, pieces: Vec<Piece>) -> Result<(), CommandError> {
        let project = self.open_project()?;
        crate::limits::check("wires", MAX_WIRES, project.wires.len() - 1 + pieces.len()).map_err(CommandError::CapExceeded)?;
        let mut next = if pieces.is_empty() { 0 } else { self.next_object_id()? };
        // At most two new endpoints per piece, then the new wire IDs, which must be the highest.
        if next > MAX_OBJECT_ID - 3 * pieces.len() as u64 {
            return Err(CommandError::CapExceeded("project has exhausted its object IDs".to_owned()));
        }
        let original = project.wires[index].clone();
        let [from, to] = original.endpoints;
        let mut candidate = project.clone();
        let mut shared = None;
        let mut endpoint = |end: End, kept: WireEndpoint, at: Point, junctions: &mut std::collections::BTreeMap<u64, Point>| match end {
            End::Keep => kept,
            End::Shared => *shared.get_or_insert_with(|| {
                let id = next;
                next += 1;
                junctions.insert(id, at);
                WireEndpoint::Junction(id)
            }),
            End::Fresh => {
                let id = next;
                next += 1;
                junctions.insert(id, at);
                WireEndpoint::Junction(id)
            }
        };
        let mut wires = Vec::new();
        let junctions = Arc::make_mut(&mut candidate.sheet_mut().junctions);
        for piece in &pieces {
            let (Some(&first), Some(&last)) = (piece.route.first(), piece.route.last()) else {
                return Err(CommandError::InvalidParams("a wire piece needs a route".to_owned()));
            };
            let endpoints = [endpoint(piece.start, from, first, junctions), endpoint(piece.end, to, last, junctions)];
            wires.push((endpoints, interior(&piece.route)?));
        }
        let list = Arc::make_mut(&mut candidate.sheet_mut().wires);
        let mut wires = wires.into_iter();
        match wires.next() {
            Some((endpoints, bends)) => list[index] = Wire { ordinal: original.ordinal, endpoints, bends: Some(bends), locked: original.locked },
            None => {
                list.remove(index);
            }
        }
        for (endpoints, bends) in wires {
            list.push(Wire { ordinal: next, endpoints, bends: Some(bends), locked: original.locked });
            next += 1;
        }
        candidate.prune_junctions();
        candidate.sheet_mut().connectivity = Arc::default();
        self.change(candidate)?;
        Ok(())
    }

    /// Resolve the `wire` and `at` parameters shared by the segment edits: the wire's index, its
    /// drawn route and the point. Fails when the wire is missing or its route can't be resolved.
    fn wire_target(&self, params: &Value) -> Result<(usize, Vec<Point>, Point), CommandError> {
        let id = params["wire"].as_str().and_then(|value| parse_id(value, "wire-"));
        let project = self.open_project()?;
        let index =
            project.wires.iter().position(|wire| Some(wire.ordinal) == id).ok_or_else(|| CommandError::NotFound("wire does not exist".to_owned()))?;
        let at = serde_json::from_value::<Point>(params["at"].clone())
            .ok()
            .filter(valid_point)
            .ok_or_else(|| CommandError::InvalidParams("invalid point on the wire".to_owned()))?;
        let path = project.wire_path(&project.wires[index]);
        if path.len() < 2 {
            return Err(CommandError::Unavailable("the wire's route can't be resolved".to_owned()));
        }
        Ok((index, path, at))
    }

    /// Delete only the selected electrical edge, preserving other branches and removing orphan points.
    pub(crate) fn delete_wire(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let id = params["wire"].as_str().and_then(|value| parse_id(value, "wire-"));
        let project = self.open_project()?;
        let index =
            project.wires.iter().position(|wire| Some(wire.ordinal) == id).ok_or_else(|| CommandError::NotFound("wire does not exist".to_owned()))?;
        let mut candidate = project.clone();
        Arc::make_mut(&mut candidate.sheet_mut().wires).remove(index);
        candidate.prune_junctions();
        candidate.sheet_mut().connectivity = Arc::default();
        self.change(candidate)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BREAK_WIRE, DELETE_WIRE, DELETE_WIRE_SEGMENT, DRAW_WIRE, PLACE_SYMBOL, ROTATE_SYMBOL, SLICE_WIRE,
        persistence::{self, Encoding},
        schematic::{GRID_NM, WireEndpoint},
    };

    /// Start an empty session for free-route and topology tests.
    fn empty() -> Session {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Routes"})).unwrap();
        session
    }

    /// Make a bounded point on the schematic grid.
    fn point(x: i64, y: i64) -> Value {
        json!({"x_nm":x * GRID_NM,"y_nm":y * GRID_NM})
    }

    /// Draw a complete route at the current revision and return its inspection.
    fn draw(session: &mut Session, from: Value, to: Value, bends: Value) -> Value {
        session.execute(DRAW_WIRE, &json!({"from":from,"to":to,"bends":bends,"expected_revision":session.revision()})).unwrap()
    }

    /// A contact net label sitting on a same-net hierarchical label keeps its net without the wire,
    /// so the label touch counts. The net label itself never counts as its own touch.
    #[test]
    fn a_same_net_hierarchical_label_touches_a_net_label_point() {
        let mut session = empty();
        draw(&mut session, point(0, 0), point(10, 0), json!([]));
        let at = Point { x_nm: 5 * GRID_NM, y_nm: 0 };
        let label = json!({"name":"MID","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()});
        session.execute(crate::net_labels::ADD, &label).unwrap();
        let project = session.snapshot().unwrap();
        let (ordinal, nets) = (project.wires()[0].ordinal(), project.connectivity());
        let net = nets.net_index_for_endpoint(WireEndpoint::NetLabel(project.net_labels()[0].id)).unwrap();
        assert!(!project.net_touches(nets, net, ordinal, at));

        let port = json!({"name":"MID","direction":"input","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()});
        session.execute(crate::hierarchy::ADD_LABEL, &port).unwrap();
        let project = session.snapshot().unwrap();
        let nets = project.connectivity();
        let net = nets.net_index_for_endpoint(WireEndpoint::NetLabel(project.net_labels()[0].id)).unwrap();
        assert_eq!(nets.net_index_for_endpoint(WireEndpoint::Label(project.hierarchical_labels()[0].id)), Some(net));
        assert!(project.net_touches(nets, net, ordinal, at));
    }

    /// A pin that returns along a route drops the legs it retraces; a fixed point on the way
    /// stops the cut, and a point off the route leaves it unchanged.
    #[test]
    fn a_returning_pin_drops_the_legs_it_retraces() {
        let p = |x: i64, y: i64| Point { x_nm: x, y_nm: y };
        let route = [p(4, 0), p(-10, 0), p(-10, -8)];
        assert_eq!(retraced_from(&route, p(-4, 0), &[p(-7, 0)]), vec![p(-4, 0), p(-10, 0), p(-10, -8)]);
        assert_eq!(retraced_from(&route, p(-4, 0), &[p(0, 0)]), route.to_vec());
        assert_eq!(retraced_from(&route, p(9, 9), &[]), route.to_vec());
        let looped = [p(0, 4), p(0, 0), p(-4, 0), p(-10, 0)];
        assert_eq!(retraced_from(&looped, p(-4, 0), &[]), vec![p(-4, 0), p(-10, 0)]);
    }

    /// Free routes allocate unique identities atomically and round-trip in both native encodings.
    #[test]
    fn free_routes_round_trip_and_undo_as_one_edit() {
        let mut session = empty();
        let before = session.snapshot().unwrap();
        let state = draw(&mut session, point(0, 0), point(8, 6), json!([point(8, 0)]));
        let project = session.snapshot().unwrap();
        assert_eq!(project.junctions().count(), 2);
        assert_eq!(session.revision(), 4);
        assert_eq!(project.connectivity().nets, vec![Vec::<crate::schematic::Terminal>::new()]);
        assert_eq!(project.wire_path(&project.wires()[0]).len(), 3);
        for encoding in [Encoding::Json, Encoding::Zip] {
            let bytes = persistence::diagnostic_test_file(project.clone(), encoding).unwrap();
            let (loaded, detected) = persistence::decode_diagnostic_file(&bytes).unwrap();
            assert_eq!(detected, encoding);
            assert_eq!(persistence::diagnostic_test_file(loaded.clone(), encoding).unwrap(), bytes);
            assert_eq!(loaded.inspect_schematic(), state["project"]["schematic"]);
            let mut reopened = Session::default();
            reopened.open_snapshot(loaded);
            assert!(reopened.revision() > 4);
        }
        session.apply("edit.undo", &Value::Null).unwrap();
        crate::assert_same_content(&before, &session.snapshot().unwrap());
        session.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&project, &session.snapshot().unwrap()));
        session.apply("edit.undo", &Value::Null).unwrap();
        let replacement = draw(&mut session, point(0, 0), point(4, 0), json!([]));
        assert_ne!(replacement["project"]["schematic"]["wires"][0]["id"], "wire-4");
    }

    /// Only explicit endpoint reuse joins nets; crossings and coincident new points stay separate.
    #[test]
    fn endpoints_connect_branches_but_crossings_do_not() {
        let mut session = empty();
        let first = draw(&mut session, point(-8, 0), point(8, 0), json!([]));
        let endpoint = first["project"]["schematic"]["wires"][0]["to"].clone();
        draw(&mut session, point(0, -8), point(0, 8), json!([]));
        draw(&mut session, point(8, 0), point(12, 0), json!([]));
        assert_eq!(session.project().unwrap().connectivity().nets.len(), 3);
        draw(&mut session, endpoint.clone(), point(8, 8), json!([]));
        assert_eq!(session.project().unwrap().connectivity().nets.len(), 3);
        let snapshot = session.snapshot().unwrap();
        let id = snapshot.wires().last().unwrap().id();
        session.apply(DELETE_WIRE, &json!({"wire":id,"expected_revision":session.revision()})).unwrap();
        assert_eq!(session.project().unwrap().junctions().count(), 6);
        assert!(Anchor::parse(&endpoint).unwrap().position(session.project().unwrap()).is_some());
        session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    }

    /// Pinned wires follow rotation without losing identity or changing stored bend records.
    #[test]
    fn authored_pin_route_follows_rotation_and_legacy_duplicates_are_rejected() {
        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":1})).unwrap();
        let pin = json!({"symbol":"symbol-2","terminal":"2"});
        draw(&mut session, pin.clone(), point(8, 4), json!([point(8, 0)]));
        let before = session.snapshot().unwrap();
        session.apply(ROTATE_SYMBOL, &json!({"symbol":"symbol-2","expected_revision":session.revision()})).unwrap();
        let after = session.snapshot().unwrap();
        assert!(before.same_connectivity(&after));
        assert_eq!(before.wires(), after.wires());
        let path = after.wire_path(&after.wires()[0]);
        assert_ne!(path[0], before.wire_path(&before.wires()[0])[0]);
        assert!(path.windows(2).all(|pair| pair[0].x_nm == pair[1].x_nm || pair[0].y_nm == pair[1].y_nm));
        let bytes = persistence::encode_documents(after).unwrap();
        assert_eq!(persistence::encode_documents(persistence::decode_documents(&bytes).unwrap()).unwrap(), bytes);
        session.apply(crate::DELETE_SYMBOL, &json!({"symbol":"symbol-2","expected_revision":session.revision()})).unwrap();
        assert!(session.project().unwrap().wires().is_empty());
        assert_eq!(session.project().unwrap().junctions().count(), 0);

        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":1})).unwrap();
        let other = json!({"symbol":"symbol-2","terminal":"1"});
        draw(&mut session, pin.clone(), other.clone(), json!([]));
        let before = session.inspect();
        assert!(session.apply(crate::CONNECT_PINS, &json!({"from":other,"to":pin,"expected_revision":session.revision()})).is_err());
        assert_eq!(session.inspect(), before);
    }

    /// Add a straight free wire as an older file can hold it: running over a pin without the
    /// contact that drawing it now makes.
    fn legacy_wire(session: &mut Session, from: Value, to: Value) {
        let [from, to] = [from, to].map(|point| serde_json::from_value::<Point>(point).unwrap());
        let mut project = session.project().unwrap().clone();
        let first = session.next_object_id().unwrap();
        let sheet = project.sheet_mut();
        Arc::make_mut(&mut sheet.junctions).extend([(first, from), (first + 1, to)]);
        let endpoints = [WireEndpoint::Junction(first), WireEndpoint::Junction(first + 1)];
        Arc::make_mut(&mut sheet.wires).push(Wire { ordinal: first + 2, endpoints, bends: Some(Vec::new()), locked: false });
        sheet.connectivity = Arc::default();
        project.numeric_id_high_water = Some(first + 2);
        session.change(project).unwrap();
    }

    /// Place a connector turned half a turn beside a resistor, as in a supply input.
    fn connector_and_resistor() -> Session {
        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"connector","x_nm":0,"y_nm":0,"rotation":180,"expected_revision":1})).unwrap();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":16 * GRID_NM,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        session
    }

    /// Join one pin of each placed symbol at the current revision.
    fn connect(session: &mut Session, from: (&str, &str), to: (&str, &str)) -> Result<(), CommandError> {
        let ends = json!({"from":{"symbol":from.0,"terminal":from.1},"to":{"symbol":to.0,"terminal":to.1},"expected_revision":session.revision()});
        session.apply(crate::CONNECT_PINS, &ends).map(|_| ())
    }

    /// Place a port over the first terminal of the resistor, returning its exact position.
    fn port_on_resistor(session: &mut Session) -> Point {
        let at = session.project().unwrap().symbols()[1].pins()[0];
        session
            .apply(
                crate::hierarchy::ADD_LABEL,
                &json!({"name":"PORT","direction":"input","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()}),
            )
            .unwrap();
        at
    }

    /// A port on a requested pin already belongs to that pin's net, as a text label does, so
    /// the automatic two-pin command joins the other pin to the port's net.
    #[test]
    fn port_at_requested_pin_joins_the_route() {
        for (a, b) in [("symbol-2", "symbol-3"), ("symbol-3", "symbol-2")] {
            let mut session = connector_and_resistor();
            port_on_resistor(&mut session);
            connect(&mut session, (a, "1"), (b, "1")).unwrap();
            let project = session.project().unwrap();
            let graph = project.electrical_connectivity();
            let port = graph.net_index_for_endpoint(WireEndpoint::Label(project.hierarchical_labels()[0].id));
            assert!(port.is_some());
            for symbol in &project.symbols()[..2] {
                let pin = symbol.terminals().into_iter().find(|pin| pin.number() == "1").unwrap();
                assert_eq!(graph.net_index_for(pin), port, "{}", symbol.id());
            }
        }
    }

    /// A connected move must keep the port where the wire used to end.
    #[test]
    fn fixed_port_at_moving_wire_end_stays_connected() {
        for heal in [false, true] {
            let mut session = connector_and_resistor();
            connect(&mut session, ("symbol-2", "1"), ("symbol-3", "1")).unwrap();
            let at = port_on_resistor(&mut session);
            let project = session.project().unwrap();
            let moved = project
                .transformed_symbol("symbol-3", Point { x_nm: 16 * GRID_NM, y_nm: 10 * GRID_NM }, None, None, false, session.revision(), heal)
                .unwrap();
            let graph = moved.electrical_connectivity();
            let port = WireEndpoint::Label(moved.hierarchical_labels()[0].id);
            assert!(moved.wires().iter().any(|wire| path_contains_point(&moved.wire_path(wire), at)));
            assert_eq!(graph.net_index_for_endpoint(port), graph.net_index_for(moved.symbols()[1].terminals()[0]));
        }
    }

    /// A port on a pin joins that pin and the legacy wire through it, as a text label does, so
    /// wire cleanup does not report the pin as an obstruction of that wire.
    #[test]
    fn port_on_legacy_wire_joins_the_pin_it_sits_on() {
        let mut session = connector_and_resistor();
        let at = port_on_resistor(&mut session);
        legacy_wire(&mut session, json!({"x_nm":at.x_nm,"y_nm":at.y_nm-5*GRID_NM}), json!({"x_nm":at.x_nm,"y_nm":at.y_nm+5*GRID_NM}));
        let project = session.project().unwrap();
        let graph = project.electrical_connectivity();
        let port = graph.net_index_for_endpoint(WireEndpoint::Label(project.hierarchical_labels()[0].id));
        assert!(port.is_some());
        assert_eq!(graph.net_index_for(project.symbols()[1].terminals()[0]), port);
        assert_eq!(graph.net_index_for_endpoint(project.wires()[0].endpoints()[0]), port);
        let mut items = crate::selection::Selection::default();
        items.wires.insert(project.wires()[0].id());
        assert!(!project.wire_obstructions(&items).unwrap().iter().any(|hit| hit.symbol == "symbol-3" && hit.pin.as_deref() == Some("1")));
    }

    /// A pin-to-pin wire never runs over another net's pin or along its wire, so an edit that
    /// later heals the touched routes cannot merge the two nets.
    #[test]
    fn connected_pins_keep_other_nets_apart() {
        let mut session = connector_and_resistor();
        connect(&mut session, ("symbol-2", "1"), ("symbol-3", "1")).unwrap();
        connect(&mut session, ("symbol-2", "2"), ("symbol-3", "2")).unwrap();
        let project = session.snapshot().unwrap();
        for wire in project.wires() {
            let path = project.wire_path(wire);
            for symbol in project.symbols.iter() {
                for (pin, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                    assert!(wire.terminals().contains(&pin) || !path_contains_point(&path, at), "{} runs over {pin:?}", wire.id());
                }
            }
        }
        session
            .apply(crate::MOVE_SYMBOL, &json!({"symbol":"symbol-3","x_nm":16 * GRID_NM,"y_nm":8 * GRID_NM,"expected_revision":session.revision()}))
            .unwrap();
        let nets = &session.project().unwrap().connectivity().nets;
        assert_eq!(nets.len(), 2, "{nets:?}");
    }

    /// A pin stacked on a connection's endpoint was in contact before the wire, so the route
    /// does not refuse it. Placed there unconnected it stays on its own net, and moving it away
    /// and back joins it only without `connect_pins: false`.
    #[test]
    fn a_pin_stacked_on_an_endpoint_stays_on_its_own_net() {
        let mut session = empty();
        for y in [0, 0, 16] {
            session
                .apply(
                    PLACE_SYMBOL,
                    &json!({"definition":"resistor","x_nm":0,"y_nm":y * GRID_NM,"connect_pins":false,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        connect(&mut session, ("symbol-2", "1"), ("symbol-4", "1")).unwrap();
        let stacked = crate::schematic::Terminal::parse(&json!({"symbol":"symbol-3","terminal":"1"})).unwrap();
        for connect_pins in [false, true] {
            for x in [16, 0] {
                let params =
                    json!({"symbol":"symbol-3","x_nm":x * GRID_NM,"y_nm":0,"connect_pins":connect_pins,"expected_revision":session.revision()});
                session.apply(crate::MOVE_SYMBOL, &params).unwrap();
            }
            let connectivity = session.project().unwrap().connectivity();
            let wired = crate::schematic::Terminal::parse(&json!({"symbol":"symbol-2","terminal":"1"})).unwrap();
            assert!(connectivity.net_for(wired).is_some());
            assert_eq!(connectivity.net_for(stacked) == connectivity.net_for(wired), connect_pins, "{:?}", connectivity.nets);
        }
    }

    /// A pin whose every way out runs along another net's wire is refused without an edit.
    #[test]
    fn a_pin_boxed_in_by_another_net_is_refused() {
        let mut session = connector_and_resistor();
        legacy_wire(&mut session, point(11, 0), point(13, 0));
        legacy_wire(&mut session, point(12, -1), point(12, 1));
        let before = session.inspect();
        assert!(matches!(connect(&mut session, ("symbol-3", "1"), ("symbol-2", "1")), Err(CommandError::Unavailable(_))));
        assert_eq!(session.inspect(), before);
    }

    /// A wire is checked along its whole length, so one whose ends lie far outside the box the
    /// detours stay in still refuses every route that leaves a pin along it.
    #[test]
    fn a_wire_reaching_in_from_far_away_still_boxes_a_pin_in() {
        let mut session = connector_and_resistor();
        legacy_wire(&mut session, point(11, 0), point(13, 0));
        legacy_wire(&mut session, point(12, -200), point(12, 200));
        let before = session.inspect();
        assert!(matches!(connect(&mut session, ("symbol-3", "1"), ("symbol-2", "1")), Err(CommandError::Unavailable(_))));
        assert_eq!(session.inspect(), before);
    }

    /// Run a segment edit on a wire at a grid point, at the current revision.
    fn edit(session: &mut Session, command: &str, wire: &str, at: Value) -> Result<u64, CommandError> {
        session.apply(command, &json!({"wire":wire,"at":at,"expected_revision":session.revision()}))
    }

    /// Every wire's drawn route, in wire order.
    fn routes(session: &Session) -> Vec<Vec<Point>> {
        let project = session.project().unwrap();
        project.wires().iter().map(|wire| project.wire_path(wire)).collect()
    }

    /// A grid point as a model point.
    fn grid(x: i64, y: i64) -> Point {
        Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
    }

    /// Slicing keeps the route and its connections, splits identity at a new shared junction,
    /// saves with no diff on a second save and undoes as one step.
    #[test]
    fn slicing_a_wire_keeps_its_route_and_connections() {
        let mut session = empty();
        draw(&mut session, point(0, 0), point(8, 6), json!([point(8, 0)]));
        let before = session.snapshot().unwrap();
        let route = routes(&session)[0].clone();
        assert_eq!(route, vec![grid(0, 0), grid(8, 0), grid(8, 6)]);

        edit(&mut session, SLICE_WIRE, "wire-4", point(4, 0)).unwrap();
        let project = session.snapshot().unwrap();
        assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(4, 0)], vec![grid(4, 0), grid(8, 0), grid(8, 6)]]);
        assert_eq!(project.wires()[0].id(), "wire-4", "the first half keeps the wire's identity");
        let [_, middle] = project.wires()[0].endpoints();
        assert_eq!(project.wires()[1].endpoints()[0], middle, "the halves share the new junction");
        assert_eq!(project.connectivity().nets.len(), before.connectivity().nets.len());
        let bytes = persistence::encode_documents(project.clone()).unwrap();
        assert_eq!(persistence::encode_documents(persistence::decode_documents(&bytes).unwrap()).unwrap(), bytes);

        // Slicing at a corner splits there without adding a point to either half.
        session.apply("edit.undo", &Value::Null).unwrap();
        crate::assert_same_content(&before, &session.snapshot().unwrap());
        edit(&mut session, SLICE_WIRE, "wire-4", point(8, 0)).unwrap();
        assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(8, 0)], vec![grid(8, 0), grid(8, 6)]]);
        session.apply("edit.undo", &Value::Null).unwrap();
        session.apply("edit.redo", &Value::Null).unwrap();
        assert_eq!(routes(&session).len(), 2);
    }

    /// Ends, points off the route, corners for segment deletion, missing wires and stale revisions
    /// are all rejected without changing the project.
    #[test]
    fn invalid_segment_targets_change_nothing() {
        let mut session = empty();
        draw(&mut session, point(0, 0), point(8, 6), json!([point(8, 0)]));
        let before = session.inspect();
        for (command, wire, at) in [
            (SLICE_WIRE, "wire-4", point(0, 0)),
            (SLICE_WIRE, "wire-4", point(8, 6)),
            (SLICE_WIRE, "wire-4", point(4, 1)),
            (SLICE_WIRE, "wire-99", point(4, 0)),
            (DELETE_WIRE_SEGMENT, "wire-4", point(8, 0)),
            (DELETE_WIRE_SEGMENT, "wire-4", point(0, 0)),
            (DELETE_WIRE_SEGMENT, "wire-4", point(9, 3)),
            (DELETE_WIRE_SEGMENT, "wire-99", point(4, 0)),
        ] {
            assert!(edit(&mut session, command, wire, at.clone()).is_err(), "{command} {wire} {at}");
            assert_eq!(session.inspect(), before);
        }
        let stale = json!({"wire":"wire-4","at":point(4, 0),"expected_revision":session.revision() - 1});
        assert!(session.apply(SLICE_WIRE, &stale).is_err());
        assert!(session.apply(DELETE_WIRE_SEGMENT, &stale).is_err());
        assert!(session.apply(SLICE_WIRE, &json!({"wire":"wire-4","at":{"x_nm":0.5,"y_nm":0},"expected_revision":session.revision()})).is_err());
        assert_eq!(session.inspect(), before);
    }

    /// Deleting a middle leg between two resistors disconnects them and leaves free ends exactly
    /// where the leg was; an unrelated crossing wire and a branch keep their identity and route.
    #[test]
    fn deleting_a_middle_segment_breaks_only_that_leg() {
        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":1})).unwrap();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":20 * GRID_NM,"expected_revision":session.revision()})).unwrap();
        let terminal = |symbol: &str, number: &str| crate::schematic::Terminal::parse(&json!({"symbol":symbol,"terminal":number})).unwrap();
        let (one, two) = (terminal("symbol-2", "2"), terminal("symbol-3", "1"));
        let project = session.snapshot().unwrap();
        let (p, q) = (project.terminal_position(one).unwrap(), project.terminal_position(two).unwrap());
        let (east, west, mid) = (p.x_nm + 4 * GRID_NM, q.x_nm - 4 * GRID_NM, 10 * GRID_NM);
        let bend = |x_nm, y_nm| json!({"x_nm":x_nm,"y_nm":y_nm});
        let bends = json!([bend(east, p.y_nm), bend(east, mid), bend(west, mid), bend(west, q.y_nm)]);
        let routed = draw(&mut session, json!({"symbol":"symbol-2","terminal":"2"}), json!({"symbol":"symbol-3","terminal":"1"}), bends);
        let wire = routed["project"]["schematic"]["wires"][0]["id"].as_str().unwrap().to_owned();
        draw(&mut session, bend((east + west) / 2 + GRID_NM, mid - 4 * GRID_NM), bend((east + west) / 2 + GRID_NM, mid + 4 * GRID_NM), json!([]));
        draw(&mut session, bend(east, p.y_nm - 4 * GRID_NM), bend(east + 4 * GRID_NM, p.y_nm - 4 * GRID_NM), json!([]));
        let route = routes(&session)[0].clone();
        assert_eq!(route.len(), 6);
        assert_eq!(session.project().unwrap().connectivity().net_for(one).unwrap(), &[one, two]);
        let others: Vec<_> = session.project().unwrap().wires()[1..].to_vec();
        let other_routes = routes(&session)[1..].to_vec();

        edit(&mut session, DELETE_WIRE_SEGMENT, &wire, bend((east + west) / 2, mid)).unwrap();
        let project = session.snapshot().unwrap();
        assert_eq!(project.wires()[0].id(), wire);
        assert_eq!(routes(&session)[0], route[..=2]);
        assert_eq!(routes(&session).last().unwrap(), &route[3..]);
        assert_eq!(&project.wires()[1..3], others.as_slice(), "the crossing and the other wire are untouched");
        assert_eq!(&routes(&session)[1..3], other_routes.as_slice());
        assert_eq!(project.connectivity().net_for(one).unwrap(), &[one]);
        assert_eq!(project.connectivity().net_for(two).unwrap(), &[two]);
        let bytes = persistence::encode_documents(project.clone()).unwrap();
        assert_eq!(persistence::encode_documents(persistence::decode_documents(&bytes).unwrap()).unwrap(), bytes);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.project().unwrap().connectivity().net_for(one).unwrap(), &[one, two]);
        assert_eq!(routes(&session)[0], route);
    }

    /// Breaking a middle leg keeps all three pieces where they were but disconnects them: each
    /// gap has a free endpoint on either side. End legs also detach their pin/shared-junction
    /// attachment; already-free straight wires and ambiguous corners are refused.
    #[test]
    fn breaking_a_leg_separates_it_from_its_neighbours() {
        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":1})).unwrap();
        let pin = json!({"symbol":"symbol-2","terminal":"2"});
        let terminal = crate::schematic::Terminal::parse(&pin).unwrap();
        let start = session.project().unwrap().terminal_position(terminal).unwrap();
        let (x, y) = (start.x_nm, start.y_nm);
        let p = |dx: i64, dy: i64| json!({"x_nm":x + dx * GRID_NM,"y_nm":y + dy * GRID_NM});
        let drawn = draw(&mut session, pin.clone(), p(8, 8), json!([p(4, 0), p(4, 8)]));
        let id = drawn["project"]["schematic"]["wires"][0]["id"].as_str().unwrap().to_owned();
        let route = routes(&session)[0].clone();
        assert_eq!(route.len(), 4);
        let before = session.inspect();
        for (command, at) in [(BREAK_WIRE, p(4, 0)), (BREAK_WIRE, p(9, 8))] {
            assert!(edit(&mut session, command, &id, at).is_err());
            assert_eq!(session.inspect(), before);
        }

        edit(&mut session, BREAK_WIRE, &id, p(4, 3)).unwrap();
        assert_eq!(routes(&session), vec![route[..=1].to_vec(), route[1..=2].to_vec(), route[2..].to_vec()]);
        let project = session.snapshot().unwrap();
        let wires = project.wires();
        assert_eq!(wires[0].endpoints()[0], WireEndpoint::Terminal(terminal), "the pin stays attached");
        assert_ne!(wires[0].endpoints()[1], wires[1].endpoints()[0], "the gap is a real break");
        assert_ne!(wires[1].endpoints()[1], wires[2].endpoints()[0]);
        assert_eq!(project.junctions().count(), 5);
        assert_eq!(project.connectivity().net_for(terminal).unwrap(), &[terminal]);
        let bytes = persistence::encode_documents(project.clone()).unwrap();
        assert_eq!(persistence::encode_documents(persistence::decode_documents(&bytes).unwrap()).unwrap(), bytes);
        session.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.inspect()["project"], before["project"]);

        // The first leg detaches from both the pin and its neighboring leg.
        edit(&mut session, BREAK_WIRE, &id, p(2, 0)).unwrap();
        assert_eq!(routes(&session), vec![route[..=1].to_vec(), route[1..].to_vec()]);
        assert_ne!(session.project().unwrap().wires()[0].endpoints()[0], WireEndpoint::Terminal(terminal));

        let mut single = empty();
        draw(&mut single, point(0, 0), point(8, 0), json!([]));
        let before = single.inspect();
        assert!(edit(&mut single, BREAK_WIRE, "wire-4", point(4, 0)).is_err());
        assert_eq!(single.inspect(), before);
    }

    /// Deleting an end leg shortens the wire in place; deleting a one-leg wire's only leg removes
    /// it with its unused free endpoints.
    #[test]
    fn deleting_an_end_or_only_segment_shortens_or_removes_the_wire() {
        let mut session = empty();
        draw(&mut session, point(0, 0), point(8, 6), json!([point(8, 0)]));
        edit(&mut session, DELETE_WIRE_SEGMENT, "wire-4", point(8, 3)).unwrap();
        assert_eq!(routes(&session), vec![vec![grid(0, 0), grid(8, 0)]]);
        assert_eq!(session.project().unwrap().wires()[0].id(), "wire-4");
        assert_eq!(session.project().unwrap().junctions().count(), 2, "the far end was pruned and the cut end added");
        edit(&mut session, DELETE_WIRE_SEGMENT, "wire-4", point(1, 0)).unwrap();
        assert!(session.project().unwrap().wires().is_empty());
        assert_eq!(session.project().unwrap().junctions().count(), 0);
    }

    /// Malformed geometry, stale revisions and invalid identities fail before any allocation is adopted.
    #[test]
    fn invalid_routes_are_atomic_and_old_formats_reject_new_geometry() {
        let mut session = empty();
        let before = session.inspect();
        let valid = json!({"from":point(0,0),"to":point(8,0),"bends":[],"expected_revision":1});
        for (field, value) in [
            ("from", json!({"junction":"junction-999"})),
            ("from", json!({"symbol":"symbol-999","terminal":"1"})),
            ("from", json!({"x_nm":i64::MIN,"y_nm":0})),
            ("from", json!({"x_nm":0,"y_nm":0,"extra":true})),
            ("to", point(0, 0)),
            ("to", point(8, 8)),
            ("bends", json!([point(0, 0)])),
            ("bends", json!([point(2, 3)])),
            ("bends", json!(vec![point(1, 0); MAX_BENDS + 1])),
            ("expected_revision", json!(0)),
        ] {
            let mut bad = valid.clone();
            bad[field] = value;
            assert!(session.apply(DRAW_WIRE, &bad).is_err(), "{bad}");
            assert_eq!(session.inspect(), before);
        }
        session.apply(DRAW_WIRE, &valid).unwrap();
        let snapshot = session.inspect();
        assert!(session.apply(DRAW_WIRE, &valid).is_err());
        assert_eq!(session.inspect(), snapshot);
        let bytes = persistence::encode(persistence::diagnostic_snapshot(session.snapshot().unwrap())).unwrap();
        let stored: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(stored["format"], "pcbcraft-project/10");
        for (path, value) in [
            ("/format", json!("pcbcraft-project/2")),
            ("/sheet/wires/0/from/junction", json!(99)),
            ("/sheet/junctions/0/id", json!(4)),
            ("/sheet/junctions/0/x_nm", json!(i64::MAX)),
            ("/sheet/wires/0/bends", json!(vec![point(0, 0); MAX_BENDS + 1])),
        ] {
            let mut bad = stored.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(persistence::decode(&serde_json::to_vec(&bad).unwrap()).is_err(), "{bad}");
        }
    }

    /// A wire drawn over a row of 40 pins on a sheet of 5,000 pins connects all of them within
    /// the edit's comparison budget, however many other pins the sheet holds (#967).
    #[test]
    fn a_wire_over_a_long_row_of_pins_on_a_large_sheet_connects_them_all() {
        let mut session = empty();
        for index in 0..2_500_i64 {
            let (column, row) = (index % 100, index / 100);
            let at = json!({"definition":"resistor","x_nm":column * 4 * GRID_NM,"y_nm":row * 30 * GRID_NM,"rotation":90,"expected_revision":session.revision()});
            session.apply(PLACE_SYMBOL, &at).unwrap_or_else(|error| panic!("symbol {index}: {error}"));
        }
        let project = session.snapshot().unwrap();
        let pins: Vec<_> = project.symbols.iter().flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins())).collect();
        assert_eq!(pins.len(), 5_000);
        let y = pins[0].1.y_nm;
        let mut row: Vec<_> = pins.iter().filter(|(_, at)| at.y_nm == y).collect();
        row.sort_by_key(|(_, at)| at.x_nm);
        let row = &row[..40];
        let from = json!({"x_nm":row[0].1.x_nm - GRID_NM,"y_nm":y});
        let to = json!({"x_nm":row[39].1.x_nm + GRID_NM,"y_nm":y});
        session.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":session.revision()})).unwrap();
        let nets = &session.project().unwrap().connectivity().nets;
        let joined = nets.iter().find(|net| net.contains(&row[0].0)).unwrap();
        assert!(row.iter().all(|(pin, _)| joined.contains(pin)), "{} of 40 pins joined", joined.len());
    }

    /// A wire end joins a pin under it with a zero-length draw, but a net label at the same
    /// point still needs a wire with distinct endpoint positions, as before (#967).
    #[test]
    fn a_coincident_wire_end_and_net_label_are_not_joined() {
        let mut session = empty();
        let label = json!({"name":"SIG","style":"local","x_nm":8 * GRID_NM,"y_nm":0,"expected_revision":session.revision()});
        session.apply(crate::net_labels::ADD, &label).unwrap();
        draw(&mut session, point(0, 0), point(8, 0), json!([]));
        let project = session.snapshot().unwrap();
        let end = project.wires().last().unwrap().endpoints()[1];
        let label = WireEndpoint::NetLabel(project.net_labels()[0].id);
        let before = session.inspect();
        let joined = session.apply(DRAW_WIRE, &json!({"from":end.inspect(),"to":label.inspect(),"bends":[],"expected_revision":session.revision()}));
        assert!(matches!(joined, Err(CommandError::InvalidParams(ref message)) if message.contains("distinct endpoint positions")), "{joined:?}");
        assert_eq!(session.inspect(), before);
    }

    /// A route that crosses itself on a stationary pin is still drawn: the pin is not
    /// attached at the ambiguous crossing, and the draw is not refused (#967).
    #[test]
    fn a_route_crossing_itself_on_a_pin_is_still_drawn() {
        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let pin = session.snapshot().unwrap().symbols[0].pins()[0];
        let at = |x: i64, y: i64| json!({"x_nm":pin.x_nm + x * GRID_NM,"y_nm":pin.y_nm + y * GRID_NM});
        let route = json!({"from":at(-2, 0),"to":at(0, -4),"bends":[at(2, 0),at(2, 4),at(0, 4)],"expected_revision":session.revision()});
        session.apply(DRAW_WIRE, &route).unwrap();
    }

    /// A route that crosses itself on one pin of a resistor and passes the other pin once
    /// attaches only the single-hit pin, even when that pin splits the route first, so the
    /// resistor is not shorted with healing off (#967).
    #[test]
    fn a_self_crossing_on_a_pin_after_an_earlier_split_does_not_short_the_part() {
        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let symbol = session.snapshot().unwrap().symbols[0].clone();
        let mut pins: Vec<_> = symbol.terminals().into_iter().zip(symbol.pins()).collect();
        pins.sort_by_key(|(_, at)| at.x_nm);
        let [(left, near), (right, pin)] = [pins[0], pins[1]];
        assert_eq!((near.x_nm - pin.x_nm, near.y_nm - pin.y_nm), (-8 * GRID_NM, 0));
        let at = |x: i64, y: i64| json!({"x_nm":pin.x_nm + x * GRID_NM,"y_nm":pin.y_nm + y * GRID_NM});
        let bends = json!([at(2, 0), at(2, 4), at(-8, 4), at(-8, -4), at(0, -4)]);
        let route = json!({"from":at(-2, 0),"to":at(0, 2),"bends":bends,"auto_heal":false,"expected_revision":session.revision()});
        session.apply(DRAW_WIRE, &route).unwrap();
        let nets = &session.project().unwrap().connectivity().nets;
        assert!(nets.iter().any(|net| net.contains(&left)), "the single-hit pin attaches: {nets:?}");
        assert!(!nets.iter().any(|net| net.contains(&left) && net.contains(&right)), "the resistor is shorted: {nets:?}");
    }

    /// Touching pins already on one net through a contact label are already connected: a
    /// zero-length draw between them is refused and adds no wire (#967).
    #[test]
    fn touching_pins_joined_by_a_label_gain_no_wire() {
        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let first = session.snapshot().unwrap().symbols[0].clone();
        let mut pins: Vec<_> = first.terminals().into_iter().zip(first.pins()).collect();
        pins.sort_by_key(|(_, at)| at.x_nm);
        let span = pins[1].1.x_nm - pins[0].1.x_nm;
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":span,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let at = pins[1].1;
        let label = json!({"name":"SIG","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()});
        session.apply(crate::net_labels::ADD, &label).unwrap();
        let project = session.snapshot().unwrap();
        let touching: Vec<_> = project
            .symbols
            .iter()
            .flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins()))
            .filter(|(_, pin)| *pin == at)
            .map(|(terminal, _)| terminal)
            .collect();
        assert_eq!(touching.len(), 2);
        let nets = &session.project().unwrap().connectivity().nets;
        assert!(nets.iter().any(|net| net.contains(&touching[0]) && net.contains(&touching[1])), "the label joins them: {nets:?}");
        let before = session.inspect();
        let [a, b] = [touching[0], touching[1]].map(|terminal| WireEndpoint::Terminal(terminal).inspect());
        let joined = session.apply(DRAW_WIRE, &json!({"from":a,"to":b,"bends":[],"expected_revision":session.revision()}));
        assert!(matches!(joined, Err(CommandError::InvalidParams(ref message)) if message.contains("already connected")), "{joined:?}");
        assert_eq!(session.inspect(), before);
    }

    /// A route drawn through two unjoined pins stacked at one point is refused like a wire
    /// dropped there, instead of connecting one pin and silently skipping the other (#967).
    #[test]
    fn a_route_over_stacked_unjoined_pins_is_refused() {
        let mut session = empty();
        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let first = session.snapshot().unwrap().symbols[0].clone();
        let mut pins: Vec<_> = first.pins();
        pins.sort_by_key(|at| at.x_nm);
        let span = pins[1].x_nm - pins[0].x_nm;
        session
            .apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":span,"y_nm":0,"connect_pins":false,"expected_revision":session.revision()}))
            .unwrap();
        let at = pins[1];
        let before = session.inspect();
        let ends = [-4, 4].map(|dy| json!({"x_nm":at.x_nm,"y_nm":at.y_nm + dy * GRID_NM}));
        let drawn = session.apply(DRAW_WIRE, &json!({"from":ends[0],"to":ends[1],"bends":[],"expected_revision":session.revision()}));
        assert!(matches!(drawn, Err(CommandError::InvalidParams(ref message)) if message.contains("coincident component pins")), "{drawn:?}");
        assert_eq!(session.inspect(), before);
    }

    /// A straight wire through both pins of a resistor ends with the same wires and nets
    /// whether the part or the wire came first: the span between the pins is cut, so the
    /// resistor is not shorted (#967).
    #[test]
    fn a_wire_through_both_pins_of_a_part_matches_placing_the_part_on_the_wire() {
        let place = |session: &mut Session| {
            session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        };
        let wire = |session: &mut Session| {
            let ends = [-12, 12].map(|x| json!({"x_nm":x * GRID_NM,"y_nm":0}));
            session.apply(DRAW_WIRE, &json!({"from":ends[0],"to":ends[1],"bends":[],"expected_revision":session.revision()})).unwrap();
        };
        let outcome = |part_first: bool| {
            let mut session = empty();
            if part_first {
                place(&mut session);
                wire(&mut session);
            } else {
                wire(&mut session);
                place(&mut session);
            }
            let project = session.snapshot().unwrap();
            let symbol = project.symbols[0].clone();
            let terminals = symbol.terminals();
            let nets = &session.project().unwrap().connectivity().nets;
            assert!(!nets.iter().any(|net| terminals.iter().all(|pin| net.contains(pin))), "shorted with part_first={part_first}: {nets:?}");
            let mut routes: Vec<Vec<(i64, i64)>> =
                project.wires().iter().map(|wire| project.wire_path(wire).iter().map(|at| (at.x_nm, at.y_nm)).collect()).collect();
            routes.sort();
            let attached: Vec<usize> = terminals.iter().map(|pin| project.wires().iter().filter(|w| w.terminals().contains(pin)).count()).collect();
            (routes, attached)
        };
        assert_eq!(outcome(true), outcome(false));
    }

    /// A straight wire through a resistor whose first pin already shares an explicitly joined
    /// contact with another part's pin keeps that join and still cuts the span between the
    /// resistor's pins, so its ends stay on separate nets. The route reaches the shared point
    /// through the earlier part's pin, which must count as the resistor's contact (#967).
    #[test]
    fn a_wire_through_a_part_sharing_a_joined_contact_keeps_the_join_without_a_short() {
        for auto_heal in [false, true] {
            let mut session = empty();
            for (x, y, rotation) in [(-4, 4, 90), (0, 0, 0)] {
                let at = json!({"definition":"resistor","x_nm":x * GRID_NM,"y_nm":y * GRID_NM,"rotation":rotation,"connect_pins":false,"expected_revision":session.revision()});
                session.apply(PLACE_SYMBOL, &at).unwrap();
            }
            let project = session.snapshot().unwrap();
            let shared = Point { x_nm: -4 * GRID_NM, y_nm: 0 };
            let pin_at = |index: usize, at: Point| {
                let symbol = &project.symbols[index];
                symbol.terminals().into_iter().zip(symbol.pins()).find(|(_, pin)| *pin == at).map(|(terminal, _)| terminal)
            };
            let vertical = pin_at(0, shared).expect("the vertical resistor has a pin at the shared point");
            let left = pin_at(1, shared).expect("the horizontal resistor has a pin at the shared point");
            let right = pin_at(1, Point { x_nm: 4 * GRID_NM, y_nm: 0 }).expect("the horizontal resistor's other pin");
            let [from, to] = [vertical, left].map(|terminal| WireEndpoint::Terminal(terminal).inspect());
            session.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":session.revision()})).unwrap();
            let join = session.snapshot().unwrap().wires().last().unwrap().id();
            let route = json!({"from":point(-12, 0),"to":point(12, 0),"bends":[],"auto_heal":auto_heal,"expected_revision":session.revision()});
            session.apply(DRAW_WIRE, &route).unwrap();
            let project = session.snapshot().unwrap();
            let kept = project.wires().iter().find(|wire| wire.id() == join).expect("the explicit join is kept");
            assert!(kept.terminals().contains(&vertical) && kept.terminals().contains(&left), "auto_heal={auto_heal}");
            let nets = &session.project().unwrap().connectivity().nets;
            assert!(nets.iter().any(|net| net.contains(&vertical) && net.contains(&left)), "auto_heal={auto_heal}: {nets:?}");
            assert!(nets.iter().any(|net| net.contains(&right)), "the far pin attaches, auto_heal={auto_heal}: {nets:?}");
            assert!(!nets.iter().any(|net| net.contains(&left) && net.contains(&right)), "the resistor is shorted, auto_heal={auto_heal}: {nets:?}");
        }
    }
}

#[cfg(test)]
mod covered_tests {
    use super::{Point, covered};

    fn at(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// A stretch is covered by the union of old stretches on its own line, not by ones elsewhere.
    #[test]
    fn a_stretch_is_covered_by_the_union_on_its_line() {
        let had = [(at(-9, 0), at(-4, 0)), (at(-6, 0), at(-2, 0)), (at(0, 5), at(0, 9))];
        assert!(covered((at(-9, 0), at(-2, 0)), &had));
        assert!(covered((at(-5, 0), at(-3, 0)), &had));
        assert!(!covered((at(-10, 0), at(-2, 0)), &had));
        assert!(!covered((at(-9, 1), at(-2, 1)), &had));
        assert!(covered((at(0, 5), at(0, 9)), &had));
        assert!(!covered((at(0, 4), at(0, 9)), &had));
        let gap = [(at(0, 0), at(3, 0)), (at(4, 0), at(6, 0))];
        assert!(!covered((at(0, 0), at(6, 0)), &gap));
        assert!(covered((at(4, 0), at(6, 0)), &gap));
        let touching = [(at(0, 0), at(3, 0)), (at(3, 0), at(6, 0))];
        assert!(covered((at(0, 0), at(6, 0)), &touching));
    }
}
