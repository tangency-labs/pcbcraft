//! Split, merge, subtract from and copy authored zone outlines.
//!
//! Every edit keeps the net and settings of the zone it starts from and publishes once. Outlines
//! are combined by the planar kernel and rounded back to whole nanometres; a corner that the
//! cut creates on a slanted edge can therefore lie up to a nanometre beside that edge, and
//! [`tidy`] removes it again when the pieces are merged. Fills are derived from the new outlines.
use super::{
    MAX_LAYERS, MAX_POINTS, MAX_ZONES, Zone, intersects, orient, projected_material, validate, validate_outline_edges, validate_simple_polygon,
};
use crate::{CommandError, Project, Session, schematic::Point};
use pcbcraft_geometry::planar::{Edge, Operation, Regions};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// Divide one zone along a drawn line, or into one zone for each of its copper layers.
pub const SPLIT_ZONE: &str = "pcb.split_zone";
/// Join touching or overlapping zones of one net into one outline.
pub const MERGE_ZONES: &str = "pcb.merge_zones";
/// Remove a shape from a zone's outline.
pub const SUBTRACT_FROM_ZONE: &str = "pcb.subtract_from_zone";
/// Add the same outline and settings on other copper layers, one zone for each layer.
pub const COPY_ZONE: &str = "pcb.copy_zone";
/// Most corners in a dividing line, its ends included.
pub const MAX_LINE_POINTS: usize = 64;
/// Distance from the zone and line to the box that closes a dividing line around one side.
const MARGIN_NM: i64 = 1_000_000;

/// Whether `id` is one of the commands in this module.
pub(crate) fn handles(id: &str) -> bool {
    matches!(id, SPLIT_ZONE | MERGE_ZONES | SUBTRACT_FROM_ZONE | COPY_ZONE)
}

/// The selector `pcb.split_zone` publishes: a line or the layers, never both.
pub(crate) fn split_selector() -> Value {
    json!([{"required":["line"],"not":{"required":["by_layer"]}}, {"required":["by_layer"],"properties":{"by_layer":{"const":true}},"not":{"required":["line"]}}])
}

/// One outline with its cutouts, before it belongs to a zone.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shape {
    points: Vec<Point>,
    holes: Vec<Vec<Point>>,
}

/// The zones an edit changed, added and removed, for its reply.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    changed: Vec<Uuid>,
    created: Vec<Uuid>,
    removed: Vec<Uuid>,
}

impl Changes {
    /// The `zones` field of the command's reply.
    pub(crate) fn report(&self) -> Value {
        json!({"changed":self.changed,"created":self.created,"removed":self.removed})
    }
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::InvalidParams(message.into())
}

/// Twice the signed area of a ring, exactly.
fn twice_area(ring: &[Point]) -> i128 {
    let next = ring.iter().cycle().skip(1);
    ring.iter().zip(next).map(|(a, b)| i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)).sum()
}

impl Shape {
    /// Twice the enclosed area, less the cutouts.
    fn twice_area(&self) -> i128 {
        twice_area(&self.points).abs() - self.holes.iter().map(|hole| twice_area(hole).abs()).sum::<i128>()
    }

    /// The zone's rings with its area on the left of every edge.
    fn rings(&self) -> impl Iterator<Item = Vec<Point>> + '_ {
        let turned = |ring: &Vec<Point>, outer: bool| {
            let mut ring = ring.clone();
            if (twice_area(&ring) > 0) != outer {
                ring.reverse();
            }
            ring
        };
        std::iter::once(turned(&self.points, true)).chain(self.holes.iter().map(move |hole| turned(hole, false)))
    }
}

/// Drop corners that bend an outline by no more than a nanometre, such as the ones a cut left on
/// a straight edge, and repeated points.
fn tidy(mut ring: Vec<Point>) -> Vec<Point> {
    ring.dedup();
    while ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    let mut index = 0;
    while index < ring.len() && ring.len() > 3 {
        let (a, b, c) = (ring[(index + ring.len() - 1) % ring.len()], ring[index], ring[(index + 1) % ring.len()]);
        let length = ((c.x_nm - a.x_nm) as f64).hypot((c.y_nm - a.y_nm) as f64);
        let between = i128::from(b.x_nm - a.x_nm) * i128::from(b.x_nm - c.x_nm) + i128::from(b.y_nm - a.y_nm) * i128::from(b.y_nm - c.y_nm) <= 0;
        if a == c || (between && orient(a, b, c).unsigned_abs() as f64 <= length) {
            ring.remove(index);
            index = index.saturating_sub(1);
        } else {
            index += 1;
        }
    }
    ring
}

/// Read kernel material back as whole-nanometre shapes. Pieces thinner than the rounding are
/// dropped. A ring with the same corners as one of `kept` is returned exactly as it was.
fn shapes(material: &Regions, kept: &[&Vec<Point>]) -> Result<Vec<Shape>, CommandError> {
    let ring = |edges: &[Edge]| -> Result<Vec<Point>, CommandError> {
        let points: Vec<_> = edges
            .iter()
            .map(|edge| match edge {
                Edge::Line { start_nm: [x, y] } => Ok(Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }),
                Edge::Arc { .. } => Err(invalid("The zone outline could not be calculated.")),
            })
            .collect::<Result<_, _>>()?;
        let same = |ring: &[Point]| {
            let corners: BTreeSet<_> = ring.iter().map(|point| (point.x_nm, point.y_nm)).collect();
            let old = kept.iter().find(|old| old.len() == ring.len() && old.iter().all(|point| corners.contains(&(point.x_nm, point.y_nm))));
            old.map(|old| (*old).clone())
        };
        // An untouched ring keeps its authored corners, also one `tidy` would drop.
        if let Some(old) = same(&points) {
            return Ok(old);
        }
        let ring = tidy(points);
        Ok(same(&ring).unwrap_or(ring))
    };
    let solid = |ring: &Vec<Point>| ring.len() >= 3 && twice_area(ring) != 0;
    let mut found = Vec::new();
    for boundary in material.boundaries().map_err(|error| invalid(error.to_string()))? {
        let points = ring(&boundary.outer)?;
        if solid(&points) {
            let holes = boundary.holes.iter().map(|hole| ring(hole)).collect::<Result<Vec<_>, _>>()?;
            found.push(Shape { points, holes: holes.into_iter().filter(solid).collect() });
        }
    }
    Ok(found)
}

/// Whether the straight way from `from` to `far` never enters or touches the zone, apart from
/// `from` itself when that lies on its boundary. `rings` keep the zone on their left.
fn leaves(rings: &[Vec<Point>], from: Point, far: Point) -> bool {
    let cross = |a: Point, b: Point| {
        let [ax, ay, bx, by] = [a.x_nm - from.x_nm, a.y_nm - from.y_nm, b.x_nm - from.x_nm, b.y_nm - from.y_nm].map(i128::from);
        ax * by - ay * bx
    };
    rings.iter().all(|ring| {
        let count = ring.len();
        (0..count).all(|index| {
            let (a, b) = (ring[index], ring[(index + 1) % count]);
            if b == from {
                return true;
            }
            if a == from {
                // At a corner: outside the angle between the next and the previous edge.
                let previous = ring[(index + count - 1) % count];
                return if cross(b, previous) >= 0 {
                    !(cross(b, far) >= 0 && cross(far, previous) >= 0)
                } else {
                    cross(previous, far) > 0 && cross(far, b) > 0
                };
            }
            if orient(a, b, from) == 0 && intersects(a, b, from, from) {
                // On an edge: away from the side the zone is on.
                return orient(a, b, far) < 0;
            }
            !intersects(from, far, a, b)
        })
    })
}

/// The box a dividing line is closed along, clear of the zone and the line.
struct Frame {
    left: i64,
    right: i64,
    top: i64,
    bottom: i64,
}

impl Frame {
    /// The box [`MARGIN_NM`] outside all `points`.
    fn around<'a>(points: impl Iterator<Item = &'a Point> + Clone) -> Self {
        let least = |axis: fn(&Point) -> i64| points.clone().map(axis).min().unwrap_or_default() - MARGIN_NM;
        let most = |axis: fn(&Point) -> i64| points.clone().map(axis).max().unwrap_or_default() + MARGIN_NM;
        Self { left: least(|p| p.x_nm), right: most(|p| p.x_nm), top: least(|p| p.y_nm), bottom: most(|p| p.y_nm) }
    }

    /// Where the way from `from`, inside the box, in the direction `(dx, dy)` meets the box.
    fn reached(&self, from: Point, (dx, dy): (f64, f64)) -> Point {
        let steps = |step: f64, at: i64, low: i64, high: i64| {
            let room = if step < 0. { at - low } else { high - at };
            if step == 0. { f64::INFINITY } else { room as f64 / step.abs() }
        };
        let (across, down) = (steps(dx, from.x_nm, self.left, self.right), steps(dy, from.y_nm, self.top, self.bottom));
        let side = |step: f64, low: i64, high: i64| if step < 0. { low } else { high };
        let moved = |at: i64, by: f64, low: i64, high: i64| (at + by.round() as i64).clamp(low, high);
        if across <= down {
            Point { x_nm: side(dx, self.left, self.right), y_nm: moved(from.y_nm, dy * across, self.top, self.bottom) }
        } else {
            Point { x_nm: moved(from.x_nm, dx * down, self.left, self.right), y_nm: side(dy, self.top, self.bottom) }
        }
    }
}

/// Points on `frame` that a straight way from `from` reaches without meeting the zone. The eight
/// main directions come first. When all of them meet the zone, such as in a narrow notch, the
/// middle of every gap between the directions to neighbouring corners is tried, which finds a
/// way wherever there is one.
fn exits(rings: &[Vec<Point>], frame: &Frame, from: Point) -> Vec<Point> {
    /// Ways out that are kept; each is combined with those of the line's other end.
    const KEPT: usize = 8;
    let open = |direction: (f64, f64)| Some(frame.reached(from, direction)).filter(|far| leaves(rings, from, *far));
    let main = [(1., 0.), (0., 1.), (-1., 0.), (0., -1.), (1., 1.), (-1., 1.), (-1., -1.), (1., -1.)];
    let found: Vec<_> = main.into_iter().filter_map(open).collect();
    if !found.is_empty() {
        return found;
    }
    let corners = rings.iter().flatten().filter(|corner| **corner != from);
    let mut angles: Vec<_> = corners.map(|corner| ((corner.y_nm - from.y_nm) as f64).atan2((corner.x_nm - from.x_nm) as f64)).collect();
    angles.sort_by(f64::total_cmp);
    let around = angles.first().map(|first| first + std::f64::consts::TAU);
    let next = angles.iter().copied().skip(1).chain(around);
    angles.iter().zip(next).map(|(angle, next)| f64::midpoint(*angle, next)).filter_map(|angle| open((angle.cos(), angle.sin()))).take(KEPT).collect()
}

/// A simple polygon on one side of `line`, closed by a box around everything. Both ends of the
/// line continue straight to the box without meeting the zone, so only the drawn line divides it.
/// The box may lie outside the coordinates a zone can have.
fn one_side(shape: &Shape, line: &[Point]) -> Result<Vec<Point>, CommandError> {
    let (Some(&first), Some(&last)) = (line.first(), line.last()) else { return Err(invalid("A dividing line needs two points.")) };
    let frame = Frame::around(shape.points.iter().chain(line));
    let rings: Vec<_> = shape.rings().collect();
    let (before, after) = (exits(&rings, &frame, first), exits(&rings, &frame, last));
    if before.is_empty() || after.is_empty() {
        return Err(invalid("Draw the line across the zone, from outside or on its edge to outside or on its edge."));
    }
    let Frame { left, right, top, bottom } = frame;
    let (width, height) = (right - left, bottom - top);
    let corners = [(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    // How far along the box a point on it lies, from the first corner.
    let along = |at: Point| match at {
        Point { x_nm, y_nm } if y_nm == top => x_nm - left,
        Point { x_nm, y_nm } if x_nm == right => width + y_nm - top,
        Point { x_nm, y_nm } if y_nm == bottom => width + height + right - x_nm,
        Point { y_nm, .. } => 2 * width + height + bottom - y_nm,
    };
    let turn = 2 * (width + height);
    for start in &before {
        for end in &after {
            let offset = |at: Point| (along(at) - along(*end)).rem_euclid(turn);
            let mut walked: Vec<_> = corners.into_iter().filter(|corner| (1..offset(*start)).contains(&offset(*corner))).collect();
            walked.sort_by_key(|corner| offset(*corner));
            let side: Vec<_> = std::iter::once(*start).chain(line.iter().copied()).chain([*end]).chain(walked).collect();
            if is_simple(&side) {
                return Ok(side);
            }
        }
    }
    Err(invalid("The dividing line cannot cross or touch itself."))
}

/// Whether a closed ring has distinct corners, an area and no edges that cross or touch. Its
/// corners may lie outside the coordinates a zone can have.
fn is_simple(ring: &[Point]) -> bool {
    let mut area = 0;
    let distinct: BTreeSet<_> = ring.iter().map(|point| (point.x_nm, point.y_nm)).collect();
    distinct.len() == ring.len() && validate_outline_edges(ring, 0, ring.len(), &mut area).is_ok() && area != 0
}

/// Build kernel material from one ring.
fn polygon(ring: &[Point]) -> Result<Regions, CommandError> {
    Regions::polygon(&ring.iter().map(|point| [point.x_nm, point.y_nm]).collect::<Vec<_>>()).map_err(|error| invalid(error.to_string()))
}

/// The pieces of `shape` on both sides of `line`, largest first.
fn divided(shape: &Shape, line: &[Point]) -> Result<Vec<Shape>, CommandError> {
    let whole = projected_material(&shape.points, &shape.holes).map_err(invalid)?;
    let side = polygon(&one_side(shape, line)?)?;
    let kept: Vec<_> = std::iter::once(&shape.points).chain(&shape.holes).collect();
    let mut pieces = Vec::new();
    for operation in [Operation::Intersection, Operation::Difference] {
        let part = whole.boolean(&side, operation).map_err(|error| invalid(error.to_string()))?;
        let part = shapes(&part, &kept)?;
        if part.is_empty() {
            return Err(invalid("The line does not divide the zone."));
        }
        pieces.extend(part);
    }
    pieces.sort_by_key(|piece| std::cmp::Reverse(piece.twice_area()));
    Ok(pieces)
}

/// What is left of `shape` without the area inside `cut`, largest piece first.
fn remainder(shape: &Shape, cut: &[Point]) -> Result<Vec<Shape>, CommandError> {
    validate_simple_polygon(cut).map_err(|_| invalid("The shape needs 3–256 distinct corners and an outline that does not cross itself."))?;
    let whole = projected_material(&shape.points, &shape.holes).map_err(invalid)?;
    let left = whole.boolean(&polygon(cut)?, Operation::Difference).map_err(|error| invalid(error.to_string()))?;
    let kept: Vec<_> = std::iter::once(&shape.points).chain(&shape.holes).collect();
    let mut pieces = shapes(&left, &kept)?;
    pieces.sort_by_key(|piece| std::cmp::Reverse(piece.twice_area()));
    match pieces.as_slice() {
        [] => Err(invalid("The shape covers the whole zone. Delete the zone instead.")),
        [only] if only.twice_area() == shape.twice_area() => Err(invalid("The shape does not overlap the zone.")),
        _ => Ok(pieces),
    }
}

/// The settings in which any of `zones` differs from the first, by their stored names.
/// [`MERGE_ZONES`] needs to be told which zone's settings to keep unless this is empty.
pub fn differing_settings(zones: &[&Zone]) -> BTreeSet<String> {
    let fields = |zone: &&Zone| serde_json::to_value(&zone.options).unwrap_or_default();
    let mut all = zones.iter().map(fields);
    let first = all.next().unwrap_or_default();
    let mut differing = BTreeSet::new();
    for other in all {
        let names = [&first, &other].into_iter().filter_map(Value::as_object).flat_map(|fields| fields.keys());
        differing.extend(names.filter(|name| first.get(name.as_str()) != other.get(name.as_str())).cloned());
    }
    differing
}

/// One outline over all `zones`, which must be on the same net and layers.
fn joined(zones: &[&Zone]) -> Result<Shape, CommandError> {
    let parts = zones.iter().map(|zone| projected_material(&zone.points, &zone.holes)).collect::<Result<Vec<_>, _>>().map_err(invalid)?;
    let whole = Regions::union_all(&parts).map_err(|error| invalid(error.to_string()))?;
    let mut found = shapes(&whole, &[])?;
    match (found.pop(), found.is_empty()) {
        (Some(shape), true) => Ok(shape),
        _ => Err(invalid("The zones do not all touch along an edge.")),
    }
}

/// Read a distinct, nonempty list of UUIDs from a parameter.
fn ids(params: &Value, name: &str, limit: usize) -> Result<Vec<Uuid>, CommandError> {
    let ids: Vec<Uuid> = serde_json::from_value(params[name].clone()).map_err(|error| invalid(error.to_string()))?;
    if ids.is_empty() || ids.len() > limit || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(invalid(format!("{name} must be a list of different IDs")));
    }
    Ok(ids)
}

impl Project {
    /// The addressed zone, or a refusal.
    fn reshaped_zone(&self, id: Uuid) -> Result<&Zone, CommandError> {
        self.board.zones.iter().find(|zone| zone.id == id).ok_or_else(|| invalid("Unknown zone."))
    }
}

impl Session {
    /// Run a command of this module and publish once. Refuses a stale revision, an unknown zone
    /// or layer, an outline the board cannot store and an edit that would change nothing, all
    /// before anything is published.
    pub(crate) fn reshape_zones(&mut self, command: &str, params: &Value) -> Result<Changes, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        project.resolve_board(params["board"].as_str())?;
        let one = || serde_json::from_value::<Uuid>(params["zone"].clone()).map_err(|error| invalid(error.to_string()));
        let points = |name: &str| serde_json::from_value::<Vec<Point>>(params[name].clone()).map_err(|error| invalid(error.to_string()));
        let mut changes = Changes::default();
        // The zones as they will be, with the first of each list keeping its zone's identity.
        let mut written: Vec<Zone> = Vec::new();
        let with = |zone: &Zone, shape: Shape| Zone { points: shape.points, holes: shape.holes, ..zone.clone() };
        match command {
            SPLIT_ZONE if params.get("line").is_some() == (params["by_layer"].as_bool() == Some(true)) => {
                return Err(invalid("Give either line or by_layer."));
            }
            SPLIT_ZONE if params.get("line").is_none() => {
                let zone = project.reshaped_zone(one()?)?;
                if zone.layers.len() < 2 {
                    return Err(invalid("The zone is on one copper layer already."));
                }
                let stack = project.board.setup.iter().flat_map(|setup| setup.copper_stack()).map(|copper| copper.layer);
                written.extend(stack.filter(|layer| zone.on_layer(*layer)).map(|layer| Zone { layers: vec![layer], ..zone.clone() }));
            }
            SPLIT_ZONE | SUBTRACT_FROM_ZONE => {
                let zone = project.reshaped_zone(one()?)?;
                if zone.outline_tie.is_some() {
                    return Err(invalid(format!(
                        "Zone {} is tied to the Board Outline. Break the outline tie in Properties before editing its outline or holes.",
                        zone.id
                    )));
                }
                let shape = Shape { points: zone.points.clone(), holes: zone.holes.clone() };
                let pieces = if command == SPLIT_ZONE {
                    let mut line = points("line")?;
                    line.dedup();
                    if !(2..=MAX_LINE_POINTS).contains(&line.len()) || !line.iter().all(crate::wire::valid_point) {
                        return Err(invalid("A dividing line needs 2–64 points inside the board coordinate range."));
                    }
                    divided(&shape, &line)?
                } else {
                    remainder(&shape, &points("points")?)?
                };
                written.extend(pieces.into_iter().map(|piece| with(zone, piece)));
            }
            MERGE_ZONES => {
                let ids = ids(params, "zones", MAX_ZONES)?;
                let zones = ids.iter().map(|id| project.reshaped_zone(*id)).collect::<Result<Vec<_>, _>>()?;
                if let Some(zone) = zones.iter().find(|zone| zone.outline_tie.is_some()) {
                    return Err(invalid(format!(
                        "Zone {} is tied to the Board Outline. Break the outline tie in Properties before merging it.",
                        zone.id
                    )));
                }
                let keep = params.get("keep").map(|_| serde_json::from_value::<Uuid>(params["keep"].clone())).transpose();
                let keep = keep.map_err(|error| invalid(error.to_string()))?;
                let [first, rest @ ..] = zones.as_slice() else { return Err(invalid("Choose zones to merge.")) };
                if rest.is_empty() {
                    return Err(invalid("Choose at least two zones to merge."));
                }
                if rest.iter().any(|zone| zone.net != first.net) {
                    return Err(invalid("Zones on different nets cannot be merged."));
                }
                if rest.iter().any(|zone| zone.layers != first.layers) {
                    return Err(invalid("Zones on different copper layers cannot be merged."));
                }
                let kept = match keep {
                    Some(id) => *zones.iter().find(|zone| zone.id == id).ok_or_else(|| invalid("keep must be one of the merged zones"))?,
                    None => {
                        let differing = differing_settings(&zones);
                        if !differing.is_empty() {
                            let names = differing.into_iter().collect::<Vec<_>>().join(", ");
                            return Err(invalid(format!("The zones have different settings ({names}). Choose the zone whose settings to keep.")));
                        }
                        first
                    }
                };
                written.push(with(kept, joined(&zones)?));
                changes.removed.extend(zones.iter().map(|zone| zone.id).filter(|id| *id != kept.id));
            }
            _ => {
                let zone = project.reshaped_zone(one()?)?;
                let layers = ids(params, "layers", MAX_LAYERS)?;
                if layers.iter().any(|layer| zone.on_layer(*layer)) {
                    return Err(invalid("The zone is on one of these layers already."));
                }
                written.push(zone.clone());
                written.extend(layers.into_iter().map(|layer| Zone { layers: vec![layer], ..zone.clone() }));
            }
        }
        // Refuse before allocating identities for more zones than the board holds.
        if written.len() > MAX_ZONES || written.iter().any(|zone| zone.points.len() + zone.holes.iter().map(Vec::len).sum::<usize>() > MAX_POINTS) {
            return Err(invalid("The result has more zones or corners than a board can hold."));
        }
        for zone in written.iter_mut().skip(1) {
            zone.id = crate::fresh_id()?;
            changes.created.push(zone.id);
        }
        let mut next = project.clone();
        let zones = &mut Arc::make_mut(&mut next.board).zones;
        zones.retain(|zone| !changes.removed.contains(&zone.id));
        for zone in written {
            match zones.iter_mut().find(|old| old.id == zone.id) {
                Some(old) if *old == zone => {}
                Some(old) => {
                    changes.changed.push(zone.id);
                    *old = zone;
                }
                None => zones.push(zone),
            }
        }
        zones.sort_by_key(|zone| zone.id);
        validate(&next).map_err(invalid)?;
        self.change(next)?;
        Ok(changes)
    }
}

#[cfg(test)]
mod tests;
