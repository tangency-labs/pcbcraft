//! What the pins of a dragged part will connect to when it is dropped, marked on the canvas.
use super::{Camera, wires};
use egui::{Painter, Rect, Stroke};
use pcbcraft_chrome::{Tokens, theme};
use pcbcraft_engine::{
    CommandError, Project,
    schematic::{Point, SymbolPlacement, Terminal, WireEndpoint},
    selection::Selection,
    wire::{Healing, Landing},
};
use std::collections::{HashMap, HashSet};

/// A drag's disposable result, with the marks for where it connects.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub(crate) project: Project,
    /// Pins that gain a connection.
    pub(crate) connects: Vec<Point>,
    /// Pins that would join two nets, each with the nets. Dropping the part there asks first.
    pub(crate) joins: Vec<(Point, String)>,
}

impl Candidate {
    /// A result whose connections have marks of their own.
    pub(super) fn plain(project: Project) -> Self {
        Self { project, connects: Vec::new(), joins: Vec::new() }
    }

    /// The result of `edit`, which takes the choices for wires and landing pins. An edit refused only
    /// because it joins nets is drawn as if it had been accepted. `None` for any other refusal.
    pub(super) fn build(base: &Project, auto_heal: bool, edit: impl Fn(Healing) -> Result<Project, CommandError>) -> Option<Self> {
        let landing = Landing::default();
        let (project, joins) = match edit(Healing { auto_heal, landing }) {
            Ok(project) => (project, Vec::new()),
            Err(error) => {
                let lines = crate::net_join::joins(&error)?;
                let details = error.details();
                let points = details["merges"].as_array()?.iter().filter_map(|merge| serde_json::from_value(merge["at"].clone()).ok());
                let joins = points.zip(lines).collect();
                (edit(Healing { auto_heal, landing: Landing { join_nets: true, ..landing } }).ok()?, joins)
            }
        };
        let connects = connections(base, &project);
        Some(Self { project, connects, joins })
    }
}

/// The pins that gain a connection in `after`: more wires end on them than in `before`, or a moved
/// part's pin now lies on a pin of a part that stays.
fn connections(before: &Project, after: &Project) -> Vec<Point> {
    let mut points = landed(before, after);
    if !std::ptr::eq(before.wires(), after.wires()) {
        points.extend(wired(before, after));
    }
    points.sort_unstable_by_key(|at| (at.x_nm, at.y_nm));
    points.dedup();
    points
}

/// Where a moved part's pin lies on a pin of a part that stays, and did not before. This also finds
/// pins that gain no wire, because a net label already joins them there, or that lose one as they land.
fn landed(before: &Project, after: &Project) -> Vec<Point> {
    let (before, after) = (before.symbols(), after.symbols());
    if before.len() != after.len() || std::ptr::eq(before, after) {
        return Vec::new();
    }
    let (moved, fixed): (Vec<_>, Vec<_>) = before.iter().zip(after).partition(|(old, new)| old != new);
    let new_places = moved.iter().flat_map(|(old, new)| old.pins().into_iter().zip(new.pins())).filter(|(old, new)| old != new);
    let places: HashSet<(i64, i64)> = new_places.map(|(_, new)| (new.x_nm, new.y_nm)).collect();
    if places.is_empty() {
        return Vec::new();
    }
    fixed.iter().flat_map(|(_, symbol)| symbol.pins()).filter(|at| places.contains(&(at.x_nm, at.y_nm))).collect()
}

/// The pins that more wires end on in `after` than in `before`.
fn wired(before: &Project, after: &Project) -> Vec<Point> {
    let ends = |project: &Project| {
        let mut ends: HashMap<Terminal, usize> = HashMap::new();
        for wire in project.wires() {
            for end in wire.endpoints() {
                if let WireEndpoint::Terminal(pin) = end {
                    *ends.entry(pin).or_default() += 1;
                }
            }
        }
        ends
    };
    let old = ends(before);
    let gained = ends(after).into_iter().filter(|(pin, count)| old.get(pin).is_none_or(|before| before < count));
    gained.filter_map(|(pin, _)| after.terminal_position(pin)).collect()
}

/// Drop the points of `found` at which the engine refuses a landing pin: those with a no-connect mark,
/// and those where pins of different parts lie on each other without being connected.
fn keep_open(project: &Project, mut found: Vec<Point>) -> Vec<Point> {
    if found.is_empty() {
        return found;
    }
    let marks = project.wire_attachment_policy();
    let nets = project.borrowed_electrical_connectivity();
    found.retain(|at| {
        let parts = project.symbols().iter().enumerate();
        let pins = parts.flat_map(|(part, symbol)| symbol.terminals().into_iter().zip(symbol.pins()).map(move |(pin, place)| (part, pin, place)));
        let mut stack = pins.filter(|(_, _, place)| place == at);
        let connected = stack.next().is_none_or(|(first, pin, _)| {
            let net = nets.net_index_for(pin);
            stack.all(|(part, pin, _)| part == first || net.is_some() && nets.net_index_for(pin) == net)
        });
        connected && marks.check(*at).is_ok()
    });
    found
}

/// The pins of a new part `symbol`, drawn with its center at `at`, that lie on another part's pin or on a
/// wire and can connect there. A new part has no nets of its own, so it joins none.
pub(super) fn landings(project: &Project, symbol: &SymbolPlacement, at: Point) -> Vec<Point> {
    let pins: Vec<Point> = symbol.pins().iter().map(|pin| Point { x_nm: at.x_nm + pin.x_nm, y_nm: at.y_nm + pin.y_nm }).collect();
    let bounds = |points: &[Point]| {
        let (x, y) = (points.iter().map(|at| at.x_nm), points.iter().map(|at| at.y_nm));
        Some(((x.clone().min()?, x.max()?), (y.clone().min()?, y.max()?)))
    };
    let Some(((left, right), (low, high))) = bounds(&pins) else { return Vec::new() };
    let mut found: Vec<Point> = project.symbols().iter().flat_map(SymbolPlacement::pins).filter(|pin| pins.contains(pin)).collect();
    for wire in project.wires() {
        let path = project.wire_path(wire);
        let near = bounds(&path).is_some_and(|((x0, x1), (y0, y1))| x0 <= right && left <= x1 && y0 <= high && low <= y1);
        if near {
            let on = |pin: &Point, a: Point, b: Point| {
                (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&pin.x_nm) && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&pin.y_nm)
            };
            found.extend(pins.iter().filter(|pin| path.windows(2).any(|leg| on(pin, leg[0], leg[1]))));
        }
    }
    found.sort_unstable_by_key(|at| (at.x_nm, at.y_nm));
    found.dedup();
    keep_open(project, found)
}

/// Ring the pins that a part being placed at `at` will connect.
pub(super) fn paint_placement(painter: &Painter, rect: Rect, camera: &Camera, project: &Project, symbol: &SymbolPlacement, at: Point) {
    for pin in landings(project, symbol, at) {
        wires::paint_pin(painter, camera.screen(pin, rect), Tokens::drawing().accent);
    }
}

/// Ring the pins of the parts in `pasted` that lie on pins of `before` and can connect to them.
pub(crate) fn paint_paste(painter: &Painter, rect: Rect, camera: &Camera, before: &Project, after: &Project, pasted: &Selection) {
    if pasted.symbols.is_empty() {
        return;
    }
    let fixed: HashSet<(i64, i64)> = before.symbols().iter().flat_map(SymbolPlacement::pins).map(|at| (at.x_nm, at.y_nm)).collect();
    let new = after.symbols().iter().filter(|symbol| pasted.symbols.contains(&symbol.id())).flat_map(SymbolPlacement::pins);
    for at in keep_open(before, new.filter(|at| fixed.contains(&(at.x_nm, at.y_nm))).collect()) {
        wires::paint_pin(painter, camera.screen(at, rect), Tokens::drawing().accent);
    }
}

/// Ring the pins that will connect, and those that would join nets in the error colour with the nets
/// beside them.
pub(super) fn paint(painter: &Painter, rect: Rect, camera: &Camera, candidate: &Candidate) {
    let tokens = Tokens::drawing();
    for &at in candidate.connects.iter().filter(|at| !candidate.joins.iter().any(|(join, _)| join == *at)) {
        wires::paint_pin(painter, camera.screen(at, rect), tokens.accent);
    }
    for (at, nets) in &candidate.joins {
        let center = camera.screen(*at, rect);
        wires::paint_pin(painter, center, tokens.error);
        let text = painter.layout_no_wrap(format!("Joins {nets}"), egui::FontId::proportional(12.0), tokens.error);
        let offset = egui::vec2(2.0 * theme::SCHEMATIC_PIN_RADIUS, 2.0 * theme::SCHEMATIC_PIN_RADIUS);
        let label = Rect::from_min_size(center + offset, text.size());
        painter.rect(label.expand(3.0), 2.0, tokens.canvas, Stroke::new(1.0, tokens.error), egui::StrokeKind::Outside);
        painter.galley(label.min, text, tokens.error);
    }
}
