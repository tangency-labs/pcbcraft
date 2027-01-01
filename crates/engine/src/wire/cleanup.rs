//! Reroute selected schematic wires between their unchanged endpoints.
//!
//! Cleanup only replaces the bends of selected wires. Endpoints, junctions, wire identities
//! and every unselected wire stay as they are, and a rerouted wire still runs through exactly
//! the named-net anchors and bus entry wire ends it ran through before, so the netlist and every
//! entry's assignment cannot change. Locked wires in the selection stay as drawn and are
//! reported as skipped. The editor and MCP share [`Project::wire_cleanup`], which is
//! deterministic for a given project.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Value, json};

use super::{bounds, heal, interior, path_contains_point, valid_point};
use crate::{
    CommandError, Project, Session,
    net_labels::{Label, Style},
    schematic::{GRID_NM, Point, TextAlign, Wire},
    selection::Selection,
};

/// Report what cleaning up the selected wires would change, without editing.
pub const PREVIEW: &str = "schematic.preview_wire_cleanup";
/// Reroute the selected wires exactly as [`PREVIEW`] reports, as one undo step.
pub const CLEAN_UP: &str = "schematic.clean_up_wires";

/// Most wires one cleanup may reroute; a larger selection is refused instead of truncated.
pub const MAX_WIRES: usize = 256;
/// Grid channels tried beyond the box around a wire's current route.
const CHANNEL_MARGIN: i64 = 8;
/// Most channels tried per axis; a longer wire keeps the channels nearest its middle.
const MAX_CHANNELS: i64 = 256;
/// What one crossing costs, in grid steps of extra length. A crossing is worth removing
/// with a two-bend detour only when that detour stays short.
pub(super) const CROSSING_COST: i64 = 30;
/// What one bend costs, in grid steps of extra length.
pub(super) const BEND_COST: i64 = 10;
/// Most checks of a route leg against a neighboring wire point, obstacle, pin contact or
/// named anchor in one cleanup, so a dense selection is refused instead of stalling the caller.
const WORK_BUDGET: usize = 64_000_000;
/// Rounds over the selection. Later rounds let a wire use room an earlier reroute freed.
const PASSES: usize = 3;

/// Bend, crossing and length totals of the selected wires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Totals {
    /// Direction changes along the selected routes.
    pub bends: usize,
    /// Places where a selected wire crosses another wire without connecting to it.
    pub crossings: usize,
    pub length_nm: i64,
}

/// One wire whose route cleanup replaces, with both drawings for a before/after preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Reroute {
    #[serde(rename = "id", serialize_with = "wire_id")]
    pub wire: u64,
    pub before: Vec<Point>,
    pub after: Vec<Point>,
}

/// Publish the same `wire-N` identity that inspection and selections use.
fn wire_id<S: serde::Serializer>(ordinal: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&format!("wire-{ordinal}"))
}

/// Publish a list of wire ordinals as their `wire-N` identities.
fn wire_ids<S: serde::Serializer>(ordinals: &[u64], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(ordinals.iter().map(|ordinal| format!("wire-{ordinal}")))
}

/// The reviewed result of one cleanup: only rerouted wires are listed. Totals cover the
/// selected wires cleanup may redraw; skipped locked wires are listed but not counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Cleanup {
    pub before: Totals,
    pub after: Totals,
    pub wires: Vec<Reroute>,
    /// Selected wires left exactly as drawn because they are locked, in ID order.
    #[serde(rename = "skipped_locked_wires", serialize_with = "wire_ids")]
    pub skipped_locked: Vec<u64>,
    /// Selected wires that, after cleanup, still pass through or along a symbol body or over a
    /// pin they do not end on (see [`Project::wire_obstructions`]).
    pub obstructed: Vec<Obstruction>,
}

/// One selected wire that still runs through or along a symbol body, or over one of its pins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Obstruction {
    #[serde(rename = "id", serialize_with = "wire_id")]
    pub wire: u64,
    /// The `symbol-N` identity of the symbol in the way.
    pub symbol: String,
    /// The symbol's displayed reference, such as `R1`, when it belongs to a part.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The pin number the wire passes over; absent when the wire runs through or along the body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

/// Why a cleanup of only locked wires has nothing to do.
pub const ALL_LOCKED: &str = "Nothing to apply: all selected wires are locked. Unlock a wire to let cleanup redraw it.";

/// An axis-aligned box a route must not enter; touching its edge is allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Obstacle {
    pub(super) low: Point,
    pub(super) high: Point,
    /// The edges are drawn lines: a route may still meet one, but not run along it.
    outlined: bool,
}

impl Obstacle {
    /// Build from any two opposite corners.
    fn new(a: Point, b: Point) -> Self {
        Self {
            low: Point { x_nm: a.x_nm.min(b.x_nm), y_nm: a.y_nm.min(b.y_nm) },
            high: Point { x_nm: a.x_nm.max(b.x_nm), y_nm: a.y_nm.max(b.y_nm) },
            outlined: false,
        }
    }

    /// The same box with drawn edges, which a route may not run along.
    fn outlined(self) -> Self {
        Self { outlined: true, ..self }
    }

    /// The smallest box holding both, outlined like `self`.
    fn union(self, other: Self) -> Self {
        Self {
            outlined: self.outlined,
            low: Point { x_nm: self.low.x_nm.min(other.low.x_nm), y_nm: self.low.y_nm.min(other.low.y_nm) },
            high: Point { x_nm: self.high.x_nm.max(other.high.x_nm), y_nm: self.high.y_nm.max(other.high.y_nm) },
        }
    }

    /// Whether the point lies strictly inside the box.
    pub(super) fn contains(&self, at: Point) -> bool {
        self.low.x_nm < at.x_nm && at.x_nm < self.high.x_nm && self.low.y_nm < at.y_nm && at.y_nm < self.high.y_nm
    }

    /// Whether an orthogonal leg passes through the inside of the box or, for an outlined
    /// box, runs along one of its edges. A leg that only meets an edge at a point is clear.
    pub(super) fn blocks(&self, a: Point, b: Point) -> bool {
        let (low, high) =
            (Point { x_nm: a.x_nm.min(b.x_nm), y_nm: a.y_nm.min(b.y_nm) }, Point { x_nm: a.x_nm.max(b.x_nm), y_nm: a.y_nm.max(b.y_nm) });
        let within = |low: i64, at: i64, high: i64| if self.outlined { low <= at && at <= high } else { low < at && at < high };
        if a.y_nm == b.y_nm {
            within(self.low.y_nm, a.y_nm, self.high.y_nm) && low.x_nm < self.high.x_nm && high.x_nm > self.low.x_nm
        } else {
            within(self.low.x_nm, a.x_nm, self.high.x_nm) && low.y_nm < self.high.y_nm && high.y_nm > self.low.y_nm
        }
    }
}

/// The box of a label's drawn glyph alone, without its name: a bus label's stub and width
/// slash, two grid steps along its rotation, or a global label's flag, which extends from its
/// anchor along its rotation and is sized for the default name height. A local label has no
/// glyph. A hidden name leaves the glyph in place.
fn label_glyph(label: &Label) -> Option<Obstacle> {
    let turn = |x: i64, y: i64| match label.rotation {
        90 => (y, -x),
        180 => (-x, -y),
        270 => (-y, x),
        _ => (x, y),
    };
    let at = |(x, y): (i64, i64)| Point { x_nm: label.at.x_nm.saturating_add(x), y_nm: label.at.y_nm.saturating_add(y) };
    let width = label.name.chars().count() as i64 * GRID_NM * 6 / 10;
    match label.style {
        Style::Local => None,
        Style::Bus => Some(Obstacle::new(at(turn(0, -GRID_NM * 4 / 10)), at(turn(GRID_NM * 2, GRID_NM * 4 / 10)))),
        Style::Global => Some(Obstacle::new(at(turn(0, -GRID_NM * 9 / 10)), at(turn(width + GRID_NM * 14 / 10, GRID_NM * 9 / 10)))),
    }
}

/// The box of a label's drawn name without its glyph, or `None` for a hidden one and for a
/// global label without authored text, whose flag holds the name. Without authored text a local
/// or bus name sits one grid above the label's anchor and reads horizontally away from it. A
/// justified name uses the project clearance on both non-centred axes.
fn label_name(label: &Label, percent: u8) -> Option<Obstacle> {
    // shortcut: the name width is estimated at 0.6 of the text height per character; use real
    // metrics once the engine owns text layout.
    let wide = |height: i64, prefix: usize| (label.name.chars().count() + prefix) as i64 * height * 6 / 10;
    let turn = |x: i64, y: i64| match label.rotation {
        90 => (y, x.saturating_neg()),
        180 => (x.saturating_neg(), y.saturating_neg()),
        270 => (y.saturating_neg(), x),
        _ => (x, y),
    };
    let at = |(x, y): (i64, i64)| Point { x_nm: label.at.x_nm.saturating_add(x), y_nm: label.at.y_nm.saturating_add(y) };
    let width = wide(GRID_NM, 0);
    let spot = match label.style {
        Style::Local | Style::Bus => turn(GRID_NM * 4 / 10, -GRID_NM),
        Style::Global => turn(width / 2 + GRID_NM, 0),
    };
    match &label.text {
        Some(text) if !text.visible => None,
        // Middle alignment centres an authored name on its text anchor; any other alignment is
        // taken to reach its full width either way. It reads along its own rotation.
        Some(text) => {
            let Point { x_nm: x, y_nm: y } = at(spot);
            let width = wide(text.height_nm, if text.show_name { "Net name: ".len() } else { 0 });
            if let Some(row) = text.vertical_align {
                use crate::schematic::fields::VerticalAlign;
                let height = text.height_nm;
                let gap = height * i64::from(percent) / 100;
                let left = match text.align {
                    TextAlign::Start => gap,
                    TextAlign::Middle => -width / 2,
                    TextAlign::End => -gap - width,
                };
                let top = match row {
                    VerticalAlign::Top => gap,
                    VerticalAlign::Center => -height / 2,
                    VerticalAlign::Bottom => -gap - height,
                };
                let turns = (label.name_rotation_at(label.rotation) / 90) as u8;
                let corner = |x, y| at(crate::schematic::place(x, y, turns, false));
                return Some(Obstacle::new(corner(left, top), corner(left + width, top + height)));
            }
            let reach = if text.align == TextAlign::Middle { width / 2 } else { width };
            let (across, along) = if text.rotation % 180 == 0 { (reach, text.height_nm / 2) } else { (text.height_nm / 2, reach) };
            Some(Obstacle::new(
                Point { x_nm: x.saturating_sub(across), y_nm: y.saturating_sub(along) },
                Point { x_nm: x.saturating_add(across), y_nm: y.saturating_add(along) },
            ))
        }
        None if label.style == Style::Global => None,
        None => {
            let (x, y) = spot;
            let reach = if label.rotation == 180 { -width } else { width };
            Some(Obstacle::new(at((x, y - GRID_NM / 2)), at((x + reach, y + GRID_NM / 2))))
        }
    }
}

/// The one box a named-net label's glyph and name occupy, following the canvas layout: see
/// [`label_glyph`] and [`label_name`]. A local label with a hidden name has no box.
fn label_box(label: &Label, percent: u8) -> Option<Obstacle> {
    match (label_glyph(label), label_name(label, percent)) {
        (Some(glyph), Some(name)) => Some(glyph.union(name)),
        (glyph, name) => glyph.or(name),
    }
}

/// Separate glyph and name boxes for planners that keep text clear of labels.
pub(crate) fn label_extents(label: &Label, percent: u8) -> impl Iterator<Item = [Point; 2]> {
    [label_glyph(label), label_name(label, percent)].into_iter().flatten().map(|area| [area.low, area.high])
}

/// The box a symbol occupies, from its body extent and pin ends. An axis without extent, as
/// for a body of one straight stroke, is widened by one grid each way: a box without area
/// would block nothing. `None` without any point.
fn symbol_box(points: impl IntoIterator<Item = Point>) -> Option<Obstacle> {
    let (low, high) = bounds(points)?;
    let pad = |low: i64, high: i64| if low == high { GRID_NM } else { 0 };
    let (x, y) = (pad(low.x_nm, high.x_nm), pad(low.y_nm, high.y_nm));
    Some(Obstacle::new(
        Point { x_nm: low.x_nm.saturating_sub(x), y_nm: low.y_nm.saturating_sub(y) },
        Point { x_nm: high.x_nm.saturating_add(x), y_nm: high.y_nm.saturating_add(y) },
    ))
}

/// Count direction changes, including a doubled-back leg.
fn bends(path: &[Point]) -> usize {
    path.windows(3)
        .filter(|run| (run[0].x_nm == run[1].x_nm) != (run[1].x_nm == run[2].x_nm) || heal::overlap(&run[..2], &run[1..]).is_some())
        .count()
}

/// Sum the leg lengths of an orthogonal route.
fn length(path: &[Point]) -> i64 {
    path.windows(2).map(|leg| (leg[0].x_nm - leg[1].x_nm).abs() + (leg[0].y_nm - leg[1].y_nm).abs()).sum()
}

/// Count points where a leg of one route crosses the inside of a leg of the other. Shared
/// ends, corners touching a leg and collinear overlaps are contacts, not crossings. Neither
/// is a crossing on one of the `joined` named anchors, which connects both legs.
fn crossings(a: &[Point], b: &[Point], joined: &BTreeSet<(i64, i64)>) -> usize {
    let inside = |low: i64, at: i64, high: i64| low.min(high) < at && at < low.max(high);
    a.windows(2)
        .flat_map(|leg| b.windows(2).map(move |other| (leg, other)))
        .filter(|(leg, other)| {
            let (flat, upright) = if leg[0].y_nm == leg[1].y_nm { (leg, other) } else { (other, leg) };
            flat[0].y_nm == flat[1].y_nm
                && upright[0].x_nm == upright[1].x_nm
                && inside(flat[0].x_nm, upright[0].x_nm, flat[1].x_nm)
                && inside(upright[0].y_nm, flat[0].y_nm, upright[1].y_nm)
                && !joined.contains(&(upright[0].x_nm, flat[0].y_nm))
        })
        .count()
}

/// What a candidate route is compared on, best first: clear of obstacles and other wires'
/// contacts, then the lowest weighted cost of its crossings, bends and length. Equal costs
/// prefer fewer crossings, then fewer bends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Score {
    blocked: bool,
    cost_nm: i64,
    crossings: usize,
    bends: usize,
}

impl Score {
    /// Weigh crossings and bends as extra length; saturate instead of overflowing.
    fn new(blocked: bool, crossings: usize, bends: usize, length_nm: i64) -> Self {
        let weight = |count: usize, cost: i64| i64::try_from(count).unwrap_or(i64::MAX).saturating_mul(cost).saturating_mul(GRID_NM);
        Self {
            blocked,
            cost_nm: length_nm.saturating_add(weight(crossings, CROSSING_COST)).saturating_add(weight(bends, BEND_COST)),
            crossings,
            bends,
        }
    }
}

/// The fixed surroundings every candidate route of one cleanup is judged against.
pub(super) struct Scene {
    pub(super) obstacles: Vec<Obstacle>,
    /// The drawn shapes among `obstacles`: symbol boxes and bodies, sheet symbols and label
    /// glyphs. Label names are estimated text and are left out. Leaving one of these, or a pin
    /// in `contacts`, is worth a costlier route; see [`revert_costlier`].
    firm: Vec<Obstacle>,
    /// Pins and hierarchy anchors without a named-net contact: a route may end on one but
    /// never pass over it.
    pub(super) contacts: Vec<Point>,
    /// Single-net label and power terminal anchors: each connects every wire leg through it,
    /// so a wire must keep running through exactly the ones it ran through. Bus labels make no
    /// contact and are excluded here.
    pub(super) anchors: Vec<Point>,
    /// The positions of `anchors`, for lookup.
    joined: BTreeSet<(i64, i64)>,
    /// Bus entry wire ends. An entry reaches the net of any wire through its end, so a wire
    /// must keep running through exactly the ones it ran through. They join no wires, so
    /// crossings there still count.
    pub(super) tips: Vec<Point>,
}

/// Text labels, hierarchical labels and power terminals also connect a bare pin at the marker.
fn joined_pins(project: &Project) -> BTreeSet<(i64, i64)> {
    project.wire_markers().map(|(_, _, at, _)| (at.x_nm, at.y_nm)).collect()
}

impl Scene {
    /// Collect symbols, sheet symbols, named-net labels and connectable points once. A
    /// symbol's box spans its body and pin leads, so its pins sit on the edge of the box and a
    /// route may turn on a pin's end. The body extent and a sheet symbol are drawn outlines,
    /// which a route may not run along.
    pub(super) fn new(project: &Project) -> Self {
        let symbols = project.symbols.iter().flat_map(|symbol| {
            let body = crate::schematic_pdf::body_extent(symbol, &symbol.unit_definition().drawing);
            let reach = symbol_box(body.into_iter().flatten().chain(symbol.pins()));
            reach.into_iter().chain(body.map(|[low, high]| Obstacle::new(low, high).outlined()))
        });
        let sheets = project.subsheets.iter().map(|block| {
            let size = project.sheet_symbol_size(block);
            Obstacle::new(block.at, Point { x_nm: block.at.x_nm.saturating_add(size.x_nm), y_nm: block.at.y_nm.saturating_add(size.y_nm) }).outlined()
        });
        let drawn: Vec<Obstacle> = symbols.chain(sheets).collect();
        let firm = drawn.iter().copied().chain(project.net_labels.iter().filter_map(label_glyph)).collect();
        let obstacles =
            drawn.into_iter().chain(project.net_labels.iter().filter_map(|label| label_box(label, project.net_label_clearance_percent()))).collect();
        let anchors: Vec<Point> = project.wire_markers().map(|(_, _, at, _)| at).collect();
        // Named anchors are judged by `held` instead: a route through one may stay there.
        let joined: BTreeSet<(i64, i64)> = anchors.iter().map(|at| (at.x_nm, at.y_nm)).collect();
        let pins = joined_pins(project);
        let contacts = project
            .symbols
            .iter()
            .flat_map(|symbol| symbol.pins())
            .chain(project.hierarchy_endpoints().filter_map(|(end, at)| matches!(end, crate::WireEndpoint::SheetPin(_)).then_some(at)))
            .filter(|at| !pins.contains(&(at.x_nm, at.y_nm)))
            .collect();
        let tips = project.bus_entry_wire_ends().collect();
        Self { obstacles, firm, contacts, anchors, joined, tips }
    }

    /// The part of the scene a route inside the box `low..=high` can meet: obstacles reaching
    /// into the box, and contacts and anchors inside it. Scoring a route that stays inside the
    /// box against this part gives the same result as scoring it against the whole scene.
    fn within(&self, low: Point, high: Point) -> Self {
        let inside = |at: &Point| low.x_nm <= at.x_nm && at.x_nm <= high.x_nm && low.y_nm <= at.y_nm && at.y_nm <= high.y_nm;
        let reaches = |obstacle: &Obstacle| {
            obstacle.low.x_nm <= high.x_nm && obstacle.high.x_nm >= low.x_nm && obstacle.low.y_nm <= high.y_nm && obstacle.high.y_nm >= low.y_nm
        };
        let anchors: Vec<Point> = self.anchors.iter().copied().filter(inside).collect();
        Self {
            obstacles: self.obstacles.iter().copied().filter(reaches).collect(),
            firm: self.firm.iter().copied().filter(reaches).collect(),
            contacts: self.contacts.iter().copied().filter(inside).collect(),
            joined: anchors.iter().map(|at| (at.x_nm, at.y_nm)).collect(),
            anchors,
            tips: self.tips.iter().copied().filter(inside).collect(),
        }
    }

    /// The named anchors and bus entry wire ends a route runs through, in scene order.
    fn held(&self, path: &[Point]) -> Vec<Point> {
        self.anchors.iter().chain(&self.tips).copied().filter(|at| path_contains_point(path, *at)).collect()
    }

    /// Score one route of a wire between `a` and `b` against every other wire's route.
    /// A route is blocked when it enters an obstacle that does not hold one of its own ends,
    /// passes over a foreign pin, touches another route's end or corner, puts a bend on
    /// another route, or runs along one: healing would later join such contacts.
    fn score(&self, path: &[Point], others: &[&[Point]]) -> Score {
        let blocked = enters(&self.obstacles, path) || self.passes_contact(path) || others.iter().any(|other| touches(path, other));
        Score::new(blocked, others.iter().map(|other| crossings(path, other, &self.joined)).sum(), bends(path), length(path))
    }

    /// Whether a route enters a drawn shape ([`Self::firm`]) that does not hold one of its own
    /// ends, or passes over a pin or hierarchy anchor it does not end on.
    fn firmly_blocked(&self, path: &[Point]) -> bool {
        enters(&self.firm, path) || self.passes_contact(path)
    }

    /// Whether a route passes over a pin or hierarchy anchor other than at its own ends.
    pub(super) fn passes_contact(&self, path: &[Point]) -> bool {
        let (a, b) = (path[0], path[path.len() - 1]);
        self.contacts.iter().any(|at| *at != a && *at != b && path_contains_point(path, *at))
    }
}

/// Whether a route enters one of the boxes, skipping a box that holds one of the route's ends.
pub(super) fn enters(obstacles: &[Obstacle], path: &[Point]) -> bool {
    let (a, b) = (path[0], path[path.len() - 1]);
    obstacles.iter().any(|obstacle| !obstacle.contains(a) && !obstacle.contains(b) && path.windows(2).any(|leg| obstacle.blocks(leg[0], leg[1])))
}

/// Whether a route makes a contact with another route that healing would join: one of the
/// other's points lies on it away from its own ends, one of its corners lies on the other,
/// or a leg runs along one of the other's legs. Crossings are not contacts.
pub(super) fn touches(path: &[Point], other: &[Point]) -> bool {
    let (a, b) = (path[0], path[path.len() - 1]);
    other.iter().any(|at| *at != a && *at != b && path_contains_point(path, *at))
        || path[1..path.len() - 1].iter().any(|at| path_contains_point(other, *at))
        || path.windows(2).any(|leg| other.windows(2).any(|run| heal::overlap(leg, run).is_some()))
}

/// Whether two optional route boxes overlap or touch.
fn meets(a: Option<(Point, Point)>, b: Option<(Point, Point)>) -> bool {
    match (a, b) {
        (Some((low, high)), Some((min, max))) => min.x_nm <= high.x_nm && max.x_nm >= low.x_nm && min.y_nm <= high.y_nm && max.y_nm >= low.y_nm,
        _ => false,
    }
}

/// The weighted cost of one wire's `route` among the current `routes`: its length and bends
/// plus its crossings with every other wire whose box meets the route's, weighted as in
/// [`Score`]. Reverting or redrawing that wire changes the selection's weighted total by
/// exactly the change in this cost, because the totals count each of its crossings once.
/// Each comparison is charged to `budget`; `None` when the budget runs out.
fn wire_cost(
    scene: &Scene,
    routes: &[Vec<Point>],
    boxes: &[Option<(Point, Point)>],
    index: usize,
    route: &[Point],
    budget: &mut usize,
) -> Option<i64> {
    let frame = bounds(route.iter().copied());
    let mut crossed = 0;
    for (other, path) in routes.iter().enumerate() {
        if other != index && path.len() >= 2 && meets(frame, boxes[other]) {
            *budget = budget.checked_sub(route.len().saturating_mul(path.len()))?;
            crossed += crossings(route, path, &scene.joined);
        }
    }
    Some(Score::new(false, crossed, bends(route), length(route)).cost_nm)
}

/// One bounded pass after the rounds of redrawing: put back the original route of each
/// redrawn wire whose new route raises the selection's weighted cost, largest increase first.
/// A wire whose original route entered a drawn shape or passed over a pin ([`Scene::firmly_blocked`])
/// and whose new route leaves it keeps the new route whatever it costs; leaving such a shape
/// ranks ahead of cost. A new route that still enters one is weighed like any other. A revert
/// that would touch or run along another redrawn wire's current route is skipped, because
/// healing would join them. Each redrawn wire is weighed in at most two rounds, so the pass
/// stays linear in the selection. Returns whether any kept route left a drawn shape or pin. Refused with `dense`
/// when the work bound runs out.
fn revert_costlier(
    scene: &Scene,
    chosen: &[usize],
    original: &[Vec<Point>],
    routes: &mut [Vec<Point>],
    boxes: &mut [Option<(Point, Point)>],
    budget: &mut usize,
    dense: impl Fn() -> CommandError,
) -> Result<bool, CommandError> {
    let mut cleared = false;
    let mut suspects = Vec::new();
    for &index in chosen.iter().filter(|&&index| routes[index] != original[index]) {
        let path = &original[index];
        *budget = budget
            .checked_sub((path.len() + routes[index].len()).saturating_mul(scene.firm.len().saturating_add(scene.contacts.len())))
            .ok_or_else(&dense)?;
        if scene.firmly_blocked(path) && !scene.firmly_blocked(&routes[index]) {
            cleared = true;
            continue;
        }
        let now = wire_cost(scene, routes, boxes, index, &routes[index], budget).ok_or_else(&dense)?;
        let was = wire_cost(scene, routes, boxes, index, path, budget).ok_or_else(&dense)?;
        if now > was {
            suspects.push((now - was, index));
        }
    }
    // Largest increase first; equal increases in wire order.
    suspects.sort_by_key(|&(increase, index)| (std::cmp::Reverse(increase), index));
    for (_, index) in suspects {
        let path = &original[index];
        let frame = bounds(path.iter().copied());
        let mut clash = false;
        for (other, route) in routes.iter().enumerate() {
            if other != index && route.len() >= 2 && route != &original[other] && meets(frame, boxes[other]) {
                *budget = budget.checked_sub(path.len().saturating_mul(route.len())).ok_or_else(&dense)?;
                clash |= touches(path, route);
            }
        }
        if clash {
            continue;
        }
        // Earlier reverts may have changed this wire's crossings; weigh it again.
        let now = wire_cost(scene, routes, boxes, index, &routes[index], budget).ok_or_else(&dense)?;
        let was = wire_cost(scene, routes, boxes, index, path, budget).ok_or_else(&dense)?;
        if was < now {
            routes[index] = path.clone();
            boxes[index] = frame;
        }
    }
    Ok(cleared)
}

/// Grid lines within the margin around `low..=high`; when capped, those nearest the middle.
fn channels(low: i64, high: i64) -> impl Iterator<Item = i64> {
    let snap = |value: i64| value.div_euclid(GRID_NM);
    let (first, last) = (snap(low) - CHANNEL_MARGIN, snap(high) + CHANNEL_MARGIN);
    let middle = (first + last) / 2;
    let (first, last) = (first.max(middle - MAX_CHANNELS / 2), last.min(middle + MAX_CHANNELS / 2));
    (first..=last).map(|line| line.saturating_mul(GRID_NM))
}

/// Straight runs, elbows and one-channel detours between two points, in a fixed order.
/// Every candidate has nonzero legs that alternate between horizontal and vertical.
fn candidates(a: Point, b: Point, current: &[Point]) -> Vec<Vec<Point>> {
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    let mut routes = vec![vec![], vec![point(b.x_nm, a.y_nm)], vec![point(a.x_nm, b.y_nm)]];
    if let Some((low, high)) = bounds(current.iter().copied()) {
        routes.extend(channels(low.x_nm, high.x_nm).map(|x| vec![point(x, a.y_nm), point(x, b.y_nm)]));
        routes.extend(channels(low.y_nm, high.y_nm).map(|y| vec![point(a.x_nm, y), point(b.x_nm, y)]));
    }
    routes
        .into_iter()
        .filter(|inner| inner.iter().all(valid_point))
        .map(|inner| std::iter::once(a).chain(inner).chain(std::iter::once(b)).collect::<Vec<_>>())
        .filter(|path| {
            path.windows(2).all(|leg| leg[0] != leg[1] && (leg[0].x_nm == leg[1].x_nm || leg[0].y_nm == leg[1].y_nm))
                && path.windows(3).all(|run| (run[0].x_nm == run[1].x_nm) != (run[1].x_nm == run[2].x_nm))
        })
        .collect()
}

impl Project {
    /// Plan a cleanup of the selected wires on this sheet without changing anything. Each
    /// wire keeps its endpoints and takes the best route among its current one, a straight
    /// run, the two elbows and one-channel detours on the grid: clear of symbols, sheet
    /// symbols, labels and other wires' contacts first, then the lowest weighted cost of
    /// crossings, bends and length. A route must run through exactly the single-net label and
    /// power terminal anchors the wire already runs through, because those connect every leg
    /// through them, and through exactly the bus entry wire ends it already runs through, so no
    /// entry changes the net it reaches. Bus labels remain drawn obstacles but make no
    /// electrical contact. A wire
    /// with no better route keeps its drawing. After the rounds of redrawing,
    /// one bounded pass puts back original routes that make the selection's weighted cost
    /// higher, and when the total is still higher and no wire left a drawn shape or pin, every
    /// wire keeps its drawing. [`Cleanup::obstructed`] lists the selected wires still through a
    /// symbol body or over a pin after all that. Unselected
    /// wires are fixed. The selection must name one to [`MAX_WIRES`] existing wires and
    /// nothing else; a selection in a region too dense to compare within the work bound is
    /// refused as a whole. Selected locked wires are fixed like unselected ones and listed in
    /// [`Cleanup::skipped_locked`]; a selection of only locked wires is refused with
    /// [`ALL_LOCKED`].
    pub fn wire_cleanup(&self, items: &Selection) -> Result<Cleanup, CommandError> {
        if items.wires.is_empty() || items.len() != items.wires.len() {
            return Err(CommandError::InvalidParams("select one or more wires to clean up".into()));
        }
        if items.wires.len() > MAX_WIRES {
            return Err(CommandError::CapExceeded(format!("clean up at most {MAX_WIRES} wires at once")));
        }
        let mut selected = BTreeSet::new();
        let mut skipped_locked = BTreeSet::new();
        for id in &items.wires {
            let wire =
                self.wires.iter().find(|wire| wire.id() == *id).ok_or_else(|| CommandError::NotFound("selected wire does not exist".into()))?;
            if wire.locked {
                skipped_locked.insert(wire.ordinal);
            } else {
                selected.insert(wire.ordinal);
            }
        }
        if selected.is_empty() {
            return Err(CommandError::InvalidParams(ALL_LOCKED.into()));
        }
        let original: Vec<Vec<Point>> = self.wires.iter().map(|wire| self.wire_path(wire)).collect();
        let chosen: Vec<usize> = self.wires.iter().enumerate().filter(|(_, wire)| selected.contains(&wire.ordinal)).map(|(index, _)| index).collect();
        let scene = Scene::new(self);
        let mut routes = original.clone();
        // The box around each route, refreshed whenever that route changes.
        let frames: Vec<_> = original.iter().map(|route| bounds(route.iter().copied())).collect();
        let mut boxes = frames.clone();
        let mut budget = WORK_BUDGET;
        let dense = || CommandError::Unavailable("too many wires near this selection to clean up at once; select fewer wires".into());
        for _ in 0..PASSES {
            let mut changed = false;
            for &index in &chosen {
                let current = &routes[index];
                if current.len() < 2 || current[0] == current[current.len() - 1] {
                    continue;
                }
                // Every candidate stays inside this box, so only routes, obstacles, contacts
                // and anchors reaching into it can touch or cross one.
                let Some((low, high)) = boxes[index] else { continue };
                let margin = (CHANNEL_MARGIN + 1) * GRID_NM;
                let (min, max) = (
                    Point { x_nm: low.x_nm.saturating_sub(margin), y_nm: low.y_nm.saturating_sub(margin) },
                    Point { x_nm: high.x_nm.saturating_add(margin), y_nm: high.y_nm.saturating_add(margin) },
                );
                let near = |other: usize| {
                    boxes[other]
                        .is_some_and(|(low, high)| low.x_nm <= max.x_nm && high.x_nm >= min.x_nm && low.y_nm <= max.y_nm && high.y_nm >= min.y_nm)
                };
                let others: Vec<&[Point]> = routes
                    .iter()
                    .enumerate()
                    .filter(|(other, route)| *other != index && route.len() >= 2 && near(*other))
                    .map(|(_, route)| route.as_slice())
                    .collect();
                let local = scene.within(min, max);
                let candidates = candidates(current[0], current[current.len() - 1], current);
                // Charged before scoring: one scan of the scene for the box, then every leg
                // against every nearby wire point, obstacle, contact and anchor. A candidate
                // has at most three legs.
                let legs = candidates.len().saturating_mul(3).saturating_add(current.len());
                let around = others
                    .iter()
                    .map(|other| other.len())
                    .sum::<usize>()
                    .saturating_add(local.obstacles.len())
                    .saturating_add(local.contacts.len())
                    .saturating_add(local.anchors.len())
                    .saturating_add(local.tips.len());
                let scanned =
                    scene.obstacles.len().saturating_add(scene.contacts.len()).saturating_add(scene.anchors.len()).saturating_add(scene.tips.len());
                budget = budget.checked_sub(legs.saturating_mul(around).saturating_add(scanned)).ok_or_else(dense)?;
                let kept = local.score(current, &others);
                let held = local.held(current);
                // The current route wins ties, then the earliest candidate.
                let best = candidates
                    .into_iter()
                    .filter(|path| local.held(path) == held)
                    .map(|path| (local.score(&path, &others), path))
                    .filter(|(score, _)| !score.blocked && *score < kept)
                    .min_by_key(|(score, _)| *score);
                if let Some((_, path)) = best {
                    boxes[index] = bounds(path.iter().copied());
                    routes[index] = path;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let cleared = revert_costlier(&scene, &chosen, &original, &mut routes, &mut boxes, &mut budget, dense)?;
        // Only routes whose boxes meet can cross; those comparisons share the work bound.
        let mut totals = |routes: &[Vec<Point>], boxes: &[Option<(Point, Point)>]| -> Result<Totals, CommandError> {
            let mut totals = Totals::default();
            for &index in &chosen {
                totals.bends += bends(&routes[index]);
                totals.length_nm = totals.length_nm.saturating_add(length(&routes[index]));
                let Some((low, high)) = boxes[index] else { continue };
                for (other, route) in routes.iter().enumerate() {
                    // A crossing of two selected wires is counted once, from the later wire.
                    let counted = other != index && (other < index || !selected.contains(&self.wires[other].ordinal));
                    let meets = boxes[other]
                        .is_some_and(|(min, max)| min.x_nm <= high.x_nm && max.x_nm >= low.x_nm && min.y_nm <= high.y_nm && max.y_nm >= low.y_nm);
                    if counted && meets {
                        budget = budget.checked_sub(routes[index].len().saturating_mul(route.len())).ok_or_else(dense)?;
                        totals.crossings += crossings(&routes[index], route, &scene.joined);
                    }
                }
            }
            Ok(totals)
        };
        let before = totals(&original, &frames)?;
        let mut after = totals(&routes, &boxes)?;
        let weighted = |totals: &Totals| Score::new(false, totals.crossings, totals.bends, totals.length_nm).cost_nm;
        // Backstop for reverts the pass had to skip: unless a wire left a drawn shape or pin,
        // the selection never ends up costlier than it was drawn.
        if !cleared && weighted(&after) > weighted(&before) {
            routes.clone_from(&original);
            after = before;
        }
        let wires = chosen
            .iter()
            .filter(|&&index| routes[index] != original[index])
            .map(|&index| Reroute { wire: self.wires[index].ordinal, before: original[index].clone(), after: routes[index].clone() })
            .collect();
        let obstructed = self.obstructions(&chosen, &routes, &mut budget).ok_or_else(dense)?;
        Ok(Cleanup { before, after, wires, skipped_locked: skipped_locked.into_iter().collect(), obstructed })
    }

    /// List the selected wires that still pass through or along a symbol body as drawn now, or
    /// over a pin they do not end on, in wire order and then symbol order; a wire's body
    /// entry comes before its pins. A leg running along the body's outline counts only when
    /// neither of its ends is one of the wire's ends, so a wire leaving a pin on the outline is
    /// not listed. A pin on a local label, global label or power terminal is a
    /// connection and is not listed. Unlike routing, a body that holds one of the wire's ends is
    /// still listed. Locked wires, which cleanup skips, are not listed. The selection is checked
    /// as for [`Self::wire_cleanup`]. Refused when the
    /// work bound runs out, which cleanup of the same selection would also refuse.
    pub fn wire_obstructions(&self, items: &Selection) -> Result<Vec<Obstruction>, CommandError> {
        if items.wires.is_empty() || items.len() != items.wires.len() {
            return Err(CommandError::InvalidParams("select one or more wires to clean up".into()));
        }
        if items.wires.len() > MAX_WIRES {
            return Err(CommandError::CapExceeded(format!("clean up at most {MAX_WIRES} wires at once")));
        }
        let mut chosen = Vec::new();
        for id in &items.wires {
            let index =
                self.wires.iter().position(|wire| wire.id() == *id).ok_or_else(|| CommandError::NotFound("selected wire does not exist".into()))?;
            // Cleanup leaves locked wires as drawn and reports them as skipped instead.
            if !self.wires[index].locked {
                chosen.push(index);
            }
        }
        chosen.sort_unstable();
        chosen.dedup();
        let routes: Vec<Vec<Point>> = self.wires.iter().map(|wire| self.wire_path(wire)).collect();
        let mut budget = WORK_BUDGET;
        self.obstructions(&chosen, &routes, &mut budget)
            .ok_or_else(|| CommandError::Unavailable("too many wires near this selection to clean up at once; select fewer wires".into()))
    }

    /// The obstructions of the wires at `chosen` drawn along `routes` (see
    /// [`Self::wire_obstructions`]), skipping pins at the `joined` anchors. Each leg checked
    /// against a body and each point checked against a pin is charged to `budget`; `None` when
    /// it runs out.
    fn obstructions(&self, chosen: &[usize], routes: &[Vec<Point>], budget: &mut usize) -> Option<Vec<Obstruction>> {
        let joined = joined_pins(self);
        let symbols: Vec<_> = self
            .symbols
            .iter()
            .map(|symbol| {
                let body = crate::schematic_pdf::body_extent(symbol, &symbol.unit_definition().drawing);
                let pins: Vec<(Point, &str)> = symbol
                    .pins()
                    .into_iter()
                    .zip(symbol.unit_definition().pins())
                    .filter(|(at, _)| !joined.contains(&(at.x_nm, at.y_nm)))
                    .map(|(at, pin)| (at, pin.number.as_str()))
                    .collect();
                (symbol, body.map(|[low, high]| Obstacle::new(low, high).outlined()), pins)
            })
            .collect();
        let mut found = Vec::new();
        for &index in chosen {
            let path = &routes[index];
            if path.len() < 2 {
                continue;
            }
            let (a, b) = (path[0], path[path.len() - 1]);
            for (symbol, body, pins) in &symbols {
                *budget = budget.checked_sub(path.len().saturating_mul(pins.len().saturating_add(1)))?;
                let entry = |pin: Option<&str>| Obstruction {
                    wire: self.wires[index].ordinal,
                    symbol: symbol.id(),
                    reference: self.component(symbol).map(|part| symbol.display_reference(part.reference())),
                    pin: pin.map(str::to_owned),
                };
                let own = |at: Point| at == a || at == b;
                let crosses = |body: &Obstacle| {
                    let inside = Obstacle { outlined: false, ..*body };
                    path.windows(2).any(|leg| inside.blocks(leg[0], leg[1]) || (body.blocks(leg[0], leg[1]) && !own(leg[0]) && !own(leg[1])))
                };
                if body.as_ref().is_some_and(crosses) {
                    found.push(entry(None));
                }
                for (at, number) in pins {
                    if !own(*at) && path_contains_point(path, *at) {
                        found.push(entry(Some(*number)));
                    }
                }
            }
        }
        Some(found)
    }

    /// Apply a cleanup planned on this same project: each listed wire takes its new bends.
    /// Endpoints, identities, junctions and connectivity are untouched. A wire the plan
    /// names that no longer exists, or that is now locked, is refused.
    pub fn with_wire_cleanup(&self, cleanup: &Cleanup) -> Result<Project, CommandError> {
        let mut next = self.clone();
        let wires = std::sync::Arc::make_mut(&mut next.sheet_mut().wires);
        for reroute in &cleanup.wires {
            let wire: &mut Wire = wires
                .iter_mut()
                .find(|wire| wire.ordinal == reroute.wire)
                .ok_or_else(|| CommandError::NotFound("selected wire does not exist".into()))?;
            if wire.locked {
                return Err(CommandError::InvalidParams(format!("{} is locked; unlock it before cleaning it up", wire.id())));
            }
            wire.bends = Some(interior(&reroute.after)?);
        }
        Ok(next)
    }
}

impl Session {
    /// Report the cleanup of the selected wires at the current revision. Nothing is cached
    /// and nothing changes: revision, history and project documents stay as they were.
    pub(crate) fn preview_wire_cleanup(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_sheet(params.get("sheet").and_then(Value::as_str))?;
        let view = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
        let items = Selection::parse(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid wire selection".into()))?;
        Ok(json!({"revision": self.revision(), "wire_cleanup": view.wire_cleanup(&items)?}))
    }

    /// The `wire_cleanup` part of the [`CLEAN_UP`] reply, read after the cleanup was applied:
    /// `obstructed` lists the selected wires that still pass through or along a symbol body or
    /// over a pin, on the target sheet as drawn now. Because apply commits exactly the routes
    /// the preview reports, this equals the preview's `obstructed` list. `skipped_locked_wires`
    /// lists the selected locked wires as `wire-N` IDs in ID order; cleanup never changes a lock,
    /// so these are the wires the applied plan skipped, as in the preview.
    pub(crate) fn wire_cleanup_reply(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_sheet(params.get("sheet").and_then(Value::as_str))?;
        let view = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
        let items = Selection::parse(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid wire selection".into()))?;
        let skipped: Vec<String> = view.wires.iter().filter(|wire| wire.locked && items.wires.contains(&wire.id())).map(Wire::id).collect();
        Ok(json!({"obstructed": view.wire_obstructions(&items)?, "skipped_locked_wires": skipped}))
    }

    /// Reroute the selected wires exactly as [`PREVIEW`] reports at the caller's revision, as
    /// one undo step. A selection with nothing to improve leaves revision and history alone.
    pub(crate) fn clean_up_wires(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let items = Selection::parse(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid wire selection".into()))?;
        let project = self.open_project()?;
        let cleanup = project.wire_cleanup(&items)?;
        if cleanup.wires.is_empty() {
            return Ok(());
        }
        let next = project.with_wire_cleanup(&cleanup)?;
        self.change(next)
    }
}

#[cfg(test)]
mod tests;
