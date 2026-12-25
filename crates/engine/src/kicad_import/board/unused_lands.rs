//! Name the pad copper the import adds because KiCad leaves out a plated pad's unused lands
//! and native pads keep one on every layer they are on (#2006).
//!
//! Which lands KiCad leaves out was found by plotting boards written for this with KiCad 10.0.8:
//! a land stays on the layers of any copper that reaches the drilled hole, and on the layers
//! listed for zones. A pad that always keeps its first and last lands also keeps the others where
//! a via or through-hole pad touches one of those two. Other copper that only covers the land
//! beside the hole doesn't keep it, and neither does a pad that leaves out its own lands. A plated
//! pad counts as copper on every layer, whichever ones it lists.

use super::{SourceNet, local, routing, source_net};
use crate::{board::geometry::Contour, kicad_import::Report, schematic::Point};
use geo_index::rtree::{RTree, RTreeBuilder, RTreeIndex, sort::HilbertSort};
use pcbcraft_kicad::board::{
    Footprint, Pad, PadKind, PadStackLand, Pose, Route, RouteGeometry, StraightCorners,
    custom::{Anchor, Geometry, Primitive, Shape},
};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    f64::consts::TAU,
    sync::Arc,
};
use uuid::Uuid;

/// The most pads one report entry names; the rest are counted.
const NAMED_PADS: usize = 100;

/// The most work one import spends on this report, so a crafted board can't hold it: one step for
/// each piece of copper and each pad near it, one for each pair of outline corners a measurement
/// compares, and [`drawing_steps`]. Naming the pad in a refusal may take as much again.
pub(super) const MAX_STEPS: usize = 200_000_000;

/// The straight pieces a rounded corner beside a cut one is measured as. On a 1 mm radius they
/// stay within 2 um of the arc.
const ARC_PIECES: u32 = 16;

/// How far the straight pieces of a drawn arc may stay from it, in nanometres, and the most pieces
/// one arc gets.
const ARC_TOLERANCE_NM: f64 = 1_000.;
const MAX_ARC_PIECES: usize = 1_024;

/// Pads that get copper KiCad leaves out.
#[derive(Default)]
pub(super) struct AddedLands<'a> {
    /// Every pad KiCad may leave copper out of; those that keep it all have no layers left.
    lands: Vec<AddedLand<'a>>,
    /// The bounds of `lands` in the same order, absent when there are none.
    index: Option<RTree<f64>>,
    /// How many pads were not worked out because the board needs too much work.
    unmeasured: usize,
}

/// One pad with the copper layers, front to back, on which its land is added.
struct AddedLand<'a> {
    footprint: &'a str,
    pad: &'a Pad,
    center: Point,
    net: Option<SourceNet<'a>>,
    /// The land on every layer without a size of its own.
    contour: Contour,
    layers: Vec<usize>,
}

/// Copper that can keep another pad's land.
struct Piece {
    contour: Contour,
    layers: Vec<usize>,
    /// A via or through-hole pad, which can also keep a land by touching the pad's first or last.
    through: bool,
}

impl<'a> AddedLands<'a> {
    /// Find them on a board with these `copper` layers, ordered front to back. Records far outside
    /// native bounds are passed over, since they refuse the import anyway. A board that needs more
    /// than [`MAX_STEPS`] gets no layers, only a count of the pads that may gain copper.
    pub(super) fn find(footprints: &'a [Footprint], routes: &[Route], names: &'a BTreeMap<u32, String>, copper: &[String]) -> Self {
        Self::find_within(footprints, routes, names, copper, MAX_STEPS)
    }

    /// [`find`](Self::find) with its own limit on the work.
    fn find_within(footprints: &'a [Footprint], routes: &[Route], names: &'a BTreeMap<u32, String>, copper: &[String], limit: usize) -> Self {
        let mut lands = Vec::new();
        let mut holes = Vec::new();
        for footprint in footprints {
            for pad in &footprint.pads {
                let (PadKind::Plated, Some(unused), Some(drill)) = (pad.kind, &pad.unused_lands, pad.drill) else { continue };
                let Some(center) = placed(footprint.at, pad) else { continue };
                let (Some(contour), Some(hole)) = (default_land(pad, center), rounded(center, drill.size_nm, pad.at.angle_mdeg)) else { continue };
                let mut layers = copper_layers(&pad.layers, copper);
                layers.retain(|&layer| {
                    let end = layer == 0 || layer + 1 == copper.len();
                    !(end && unused.keep_ends) && !unused.zone_layers.contains(&copper[layer])
                });
                if !layers.is_empty() {
                    let net = source_net(pad.net.as_ref(), names).ok().flatten();
                    lands.push(AddedLand { footprint: &footprint.reference, pad, center, net, contour, layers });
                    holes.push(hole);
                }
            }
        }
        let Some(count) = u32::try_from(lands.len()).ok().filter(|&count| count > 0) else { return Self::default() };
        let mut builder = RTreeBuilder::<f64>::new(count);
        for (land, hole) in lands.iter().zip(&holes) {
            let own = land.pad.padstack.iter().flat_map(|stack| &stack.layers).filter_map(|entry| stack_land(land.pad, entry, land.center));
            let [left, top, right, bottom] = own.fold(union(land.contour.bounds(), hole.bounds()), |all, own| union(all, own.bounds()));
            builder.add(left, top, right, bottom);
        }
        let index = builder.finish::<HilbertSort>();
        let (steps, over) = (Cell::new(limit), Cell::new(false));
        let spend = |work: usize| match steps.get().checked_sub(work) {
            Some(rest) => {
                steps.set(rest);
                true
            }
            None => {
                over.set(true);
                false
            }
        };
        let pads = footprints.iter().flat_map(|footprint| footprint.pads.iter().map(|pad| (footprint.at, pad)));
        let pads = pads.flat_map(|(at, pad)| if spend(drawing_steps(pad)) { pad_pieces(at, pad, copper) } else { Vec::new() });
        for piece in pads.chain(routes.iter().filter_map(|route| route_piece(route, copper))) {
            if over.get() || !spend(1) {
                break;
            }
            let [left, top, right, bottom] = piece.contour.bounds();
            for found in index.search(left, top, right, bottom) {
                let (Some(land), Some(hole)) = (lands.get_mut(found as usize), holes.get(found as usize)) else { continue };
                let shared = land.layers.iter().any(|layer| piece.layers.contains(layer));
                // The hole and both end lands may be measured.
                if !spend(if shared { 1 + 3 * piece.contour.vertices().len() * land.contour.vertices().len() } else { 1 }) {
                    break;
                }
                if shared && land.kept_by(&piece, hole, copper) {
                    land.layers.retain(|layer| !piece.layers.contains(layer));
                }
            }
        }
        if over.get() {
            // Pads already found to keep all their copper gain none.
            return Self { unmeasured: lands.iter().filter(|land| !land.layers.is_empty()).count(), ..Self::default() };
        }
        Self { lands, index: Some(index), unmeasured: 0 }
    }

    /// Name each footprint's pads and the layers that got copper, one entry per set of layers. Pads
    /// that weren't worked out are only counted.
    pub(super) fn report(&self, copper: &[String], report: &mut Report) {
        report.add(
            "pads whose unused lands KiCad leaves out keep their copper on every layer; the board has too much copper near them to name where",
            self.unmeasured,
        );
        let mut groups = BTreeMap::<(&str, &[usize]), Vec<&str>>::new();
        for land in self.lands.iter().filter(|land| !land.layers.is_empty()) {
            groups.entry((land.footprint, land.layers.as_slice())).or_default().push(&land.pad.number);
        }
        for ((footprint, layers), pads) in groups {
            // Several holes can share one pad number.
            let mut seen = BTreeSet::new();
            let numbers: Vec<_> = pads.iter().copied().filter(|number| seen.insert(*number)).collect();
            let named: Vec<_> = numbers.iter().take(NAMED_PADS).map(|number| format!("{:?}", clipped(number))).collect();
            let more = numbers.len().saturating_sub(NAMED_PADS);
            let layers: Vec<_> = layers.iter().filter_map(|&layer| copper.get(layer)).map(String::as_str).collect();
            report.add(
                &format!(
                    "footprint {:?}, pad{} {}{}: copper added on {}, where KiCad leaves out the unused land",
                    clipped(footprint),
                    if numbers.len() == 1 { "" } else { "s" },
                    named.join(", "),
                    if more == 0 { String::new() } else { format!(" and {more} more") },
                    layers.join(", ")
                ),
                pads.len(),
            );
        }
    }

    /// The pad whose added land `route` of `net` touches, worded for a refusal. A pad of the same
    /// net doesn't count, but two records without one can still join other nets. The work is taken
    /// from `steps`, and once those are used up no pad is found.
    pub(super) fn touched_by(&self, route: &Route, net: Option<SourceNet<'_>>, copper: &[String], steps: &mut usize) -> Option<String> {
        let mut spend = |work: usize| {
            let rest = steps.checked_sub(work);
            *steps = rest.unwrap_or(0);
            rest
        };
        spend(1)?;
        let piece = route_piece(route, copper)?;
        let [left, top, right, bottom] = piece.contour.bounds();
        for found in self.index.as_ref()?.search(left, top, right, bottom) {
            spend(1)?;
            let Some(land) = self.lands.get(found as usize).filter(|land| net.is_none() || land.net != net) else { continue };
            let shared: Vec<_> = land.layers.iter().filter(|layer| piece.layers.contains(layer)).collect();
            spend(shared.len() * piece.contour.vertices().len() * land.contour.vertices().len())?;
            if shared.into_iter().filter_map(|&layer| land.on(layer, copper)).any(|contour| piece.contour.gap(&contour) <= 0.) {
                return Some(format!("footprint {:?}, pad {:?}", clipped(land.footprint), clipped(&land.pad.number)));
            }
        }
        None
    }
}

impl AddedLand<'_> {
    /// Whether `piece` keeps this land on the layers they share. It does by reaching the `hole`,
    /// and a via or through-hole pad also by touching a first or last land that is always there.
    fn kept_by(&self, piece: &Piece, hole: &Contour, copper: &[String]) -> bool {
        let ends = || [0, copper.len().saturating_sub(1)].into_iter().filter_map(|layer| self.on(layer, copper));
        piece.contour.gap(hole) <= 0.
            || piece.through
                && self.pad.unused_lands.as_ref().is_some_and(|unused| unused.keep_ends)
                && ends().any(|end| piece.contour.gap(&end) <= 0.)
    }

    /// The land the import puts on one copper layer: the pad's own for that layer, or its default.
    fn on(&self, layer: usize, copper: &[String]) -> Option<Contour> {
        let name = copper.get(layer)?;
        let inner = layer != 0 && layer + 1 != copper.len();
        let own = self.pad.padstack.as_ref().and_then(|stack| {
            stack.layers.iter().find(|entry| entry.layer == *name || inner && entry.layer == "Inner" && stack.mode == "front_inner_back")
        });
        match own {
            Some(entry) => stack_land(self.pad, entry, self.center),
            None => Some(self.contour.clone()),
        }
    }
}

/// The smallest bounds holding both.
fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// At most the 64 characters other import messages show of a source name.
fn clipped(name: &str) -> String {
    name.chars().take(64).collect()
}

/// The indices in `copper` of the layers the import puts a pad's land on.
fn copper_layers(names: &[String], copper: &[String]) -> Vec<usize> {
    let on = |layer: &String| names.iter().any(|name| name == "*.Cu" || name == layer);
    copper.iter().enumerate().filter(|(_, layer)| on(layer)).map(|(index, _)| index).collect()
}

/// The copper of a pad that can keep another pad's land, in the pieces it is drawn with. A pad that
/// leaves out its own unused lands has none here, and neither does a non-plated hole. A plated one
/// keeps lands on every layer.
fn pad_pieces(footprint: Pose, pad: &Pad, copper: &[String]) -> Vec<Piece> {
    let through = match pad.kind {
        PadKind::NonPlated => return Vec::new(),
        PadKind::Plated if pad.unused_lands.is_some() => return Vec::new(),
        PadKind::Plated => true,
        PadKind::Surface | PadKind::Connector => false,
    };
    let mut layers = copper_layers(&pad.layers, copper);
    let Some(center) = placed(footprint, pad).filter(|_| !layers.is_empty()) else { return Vec::new() };
    if through {
        layers = (0..copper.len()).collect();
    }
    // The import refuses any other drawn shape on a plated pad than the circle of its default land.
    let shapes = pad.custom.iter().filter(|_| !through).flat_map(|custom| &custom.primitives);
    let drawn = shapes.flat_map(|primitive| drawn_piece(primitive, center, pad.at.angle_mdeg));
    default_land(pad, center).into_iter().chain(drawn).map(|contour| Piece { contour, layers: layers.clone(), through }).collect()
}

/// The steps it takes to make a pad's pieces: a filled polygon is checked corner against corner.
fn drawing_steps(pad: &Pad) -> usize {
    let shapes = pad.custom.iter().flat_map(|custom| &custom.primitives);
    let steps = shapes.map(|primitive| match &primitive.shape {
        Shape::Polygon(points) => points.len() * points.len(),
        Shape::Arc { .. } | Shape::Circle { .. } => MAX_ARC_PIECES,
        Shape::Line { .. } => 1,
    });
    1 + steps.sum::<usize>()
}

/// The copper of one shape drawn in a custom pad. Arcs and rings are straight pieces within
/// [`ARC_TOLERANCE_NM`], and an open polygon is its sides.
fn drawn_piece(primitive: &Primitive, center: Point, angle_mdeg: i32) -> Vec<Contour> {
    let place = |points: Vec<[f64; 2]>| points.into_iter().map(|point| offset(center, point, angle_mdeg)).collect::<Option<Vec<_>>>();
    let half = primitive.stroke_nm as f64 / 2.;
    let stroke = |points: &[Point]| points.windows(2).map(|ends| Contour::capsule(ends[0], ends[1], half)).collect::<Vec<_>>();
    let flat = |point: &pcbcraft_kicad::Point| [point.x_nm as f64, point.y_nm as f64];
    let drawn = match &primitive.shape {
        Shape::Line { start, end } => place(vec![flat(start), flat(end)]).map(|points| stroke(&points)),
        Shape::Arc { start, mid, end } => place(arc_points(flat(start), flat(mid), flat(end))).map(|points| stroke(&points)),
        Shape::Circle { center: middle, end } => {
            let (middle, end) = (flat(middle), flat(end));
            let radius = (end[0] - middle[0]).hypot(end[1] - middle[1]);
            if primitive.filled {
                offset(center, middle, angle_mdeg).map(|middle| vec![Contour::capsule(middle, middle, radius + half)])
            } else {
                place(circle_points(middle, radius, 0., TAU)).map(|points| stroke(&points))
            }
        }
        Shape::Polygon(points) => place(points.iter().chain(points.first()).map(flat).collect()).map(|mut points| {
            let mut pieces = if primitive.filled && primitive.stroke_nm <= 0 { Vec::new() } else { stroke(&points) };
            points.pop();
            if primitive.filled && points.len() > 2 {
                pieces.push(Contour::polygon(points.into(), 0));
            }
            pieces
        }),
    };
    drawn.unwrap_or_default()
}

/// Points on the arc from `start` through `mid` to `end`, or its two ends when it is straight.
fn arc_points(start: [f64; 2], mid: [f64; 2], end: [f64; 2]) -> Vec<[f64; 2]> {
    let [a, b] = [mid, end].map(|point| [point[0] - start[0], point[1] - start[1]]);
    let cross = 2. * (a[0] * b[1] - a[1] * b[0]);
    if cross == 0. {
        return vec![start, end];
    }
    let [p, q] = [a, b].map(|side| side[0] * side[0] + side[1] * side[1]);
    let from_start = [(b[1] * p - a[1] * q) / cross, (a[0] * q - b[0] * p) / cross];
    let center = [start[0] + from_start[0], start[1] + from_start[1]];
    let [first, middle, last] = [start, mid, end].map(|point| (point[1] - center[1]).atan2(point[0] - center[0]));
    // Turning towards +y, unless that passes the end before the middle.
    let sweep = (last - first).rem_euclid(TAU);
    let sweep = if (middle - first).rem_euclid(TAU) <= sweep { sweep } else { sweep - TAU };
    let mut points = circle_points(center, from_start[0].hypot(from_start[1]), first, sweep);
    // The drawn ends are exact, however far away the centre is.
    if let [head, .., tail] = points.as_mut_slice() {
        (*head, *tail) = (start, end);
    }
    points
}

/// Points along a circle from the angle `first` over `sweep`, close enough together for the
/// straight pieces between them to stay within [`ARC_TOLERANCE_NM`].
fn circle_points([x, y]: [f64; 2], radius: f64, first: f64, sweep: f64) -> Vec<[f64; 2]> {
    let step = 2. * (1. - (ARC_TOLERANCE_NM / radius).min(1.)).acos();
    // The cast saturates, and the clamp takes what isn't a number to one piece.
    let pieces = ((sweep.abs() / step).ceil() as usize).clamp(1, MAX_ARC_PIECES);
    (0..=pieces)
        .map(|piece| {
            let (sin, cos) = (first + sweep * piece as f64 / pieces as f64).sin_cos();
            [x + radius * cos, y + radius * sin]
        })
        .collect()
}

/// The copper of a routing record, or `None` for one the import refuses.
fn route_piece(route: &Route, copper: &[String]) -> Option<Piece> {
    let bounded = |point| Some(local(point, false)).filter(crate::wire::valid_point);
    let on = |name: &String| copper.iter().position(|layer| layer == name).map(|layer| vec![layer]);
    Some(match &route.geometry {
        RouteGeometry::Track { layer, width_nm, start, end } => {
            Piece { contour: Contour::segment(bounded(*start)?, bounded(*end)?, *width_nm).ok()?, layers: on(layer)?, through: false }
        }
        RouteGeometry::Arc { layer, width_nm, start, mid, end } => {
            // The identities only have to be valid; this arc is measured and dropped.
            let id = Uuid::from_u128(1);
            let arc = routing::native_arc(id, id, *width_nm, [*start, *mid, *end].map(|point| local(point, false))).ok()?;
            Piece { contour: Contour::circular(&arc).ok()?, layers: on(layer)?, through: false }
        }
        // Any other span refuses the import.
        RouteGeometry::Via { layers, .. } if !["F.Cu", "B.Cu"].iter().all(|end| layers.iter().any(|layer| layer == end)) => return None,
        RouteGeometry::Via { at, diameter_nm, .. } => {
            Piece { contour: rounded(bounded(*at)?, [*diameter_nm; 2], 0)?, layers: (0..copper.len()).collect(), through: true }
        }
    })
}

/// Where a pad's hole and land are centred on the board. KiCad writes pad positions already
/// mirrored for the back, so only the footprint's rotation and position apply.
fn placed(footprint: Pose, pad: &Pad) -> Option<Point> {
    let origin = Some(local(footprint.position, false)).filter(crate::wire::valid_point)?;
    offset(origin, [pad.at.position.x_nm as f64, pad.at.position.y_nm as f64], footprint.angle_mdeg)
}

/// `center` moved by an offset turned counterclockwise. A pad can reach past the native limit for
/// a placement, so only a point beyond twice that is dropped.
fn offset(center: Point, [x, y]: [f64; 2], angle_mdeg: i32) -> Option<Point> {
    let (sin, cos) = (f64::from(angle_mdeg) / 1_000.).to_radians().sin_cos();
    let moved = Point {
        x_nm: center.x_nm.saturating_add((x * cos + y * sin).round() as i64),
        y_nm: center.y_nm.saturating_add((y * cos - x * sin).round() as i64),
    };
    let limit = 2 * crate::schematic::MAX_CENTER_NM;
    [moved.x_nm, moved.y_nm].iter().all(|part| (-limit..=limit).contains(part)).then_some(moved)
}

/// A circle or a stadium of this size, turned about its centre.
fn rounded(center: Point, [width, height]: [i64; 2], angle_mdeg: i32) -> Option<Contour> {
    let half = (width as f64 - height as f64) / 2.;
    let end = if half > 0. { [half, 0.] } else { [0., half] };
    let start = offset(center, end.map(|part| -part), angle_mdeg)?;
    Some(Contour::capsule(start, offset(center, end, angle_mdeg)?, width.min(height) as f64 / 2.))
}

/// The land a pad has on every layer without a size of its own, with cut corners, a trapezoid's
/// slant and a custom circle as the import draws them. Any other custom pad, which the import takes
/// only on a surface, has its anchor here and the rest in [`drawn_piece`].
fn default_land(pad: &Pad, center: Point) -> Option<Contour> {
    let angle = pad.at.angle_mdeg;
    if let Some(circle) = pad.custom.as_ref().and_then(Geometry::circle_land)
        && let Ok(moved) = super::custom_circle_offset(circle, pad.size_nm, 0, false)
    {
        return rounded(offset(center, [moved.x_nm as f64, moved.y_nm as f64], angle)?, [circle.diameter_nm; 2], 0);
    }
    let shape = if pad.custom.as_ref().is_some_and(|custom| custom.anchor == Anchor::Circle) { "circle" } else { pad.shape.as_str() };
    pad.straight_corners
        .and_then(|corners| cut_land(corners, pad.size_nm, center, angle))
        .or_else(|| land(shape, pad.size_nm, pad.roundrect_ratio, center, angle))
}

/// A land with slanted sides or cut corners, or `None` when nothing is left of it.
fn cut_land(corners: StraightCorners, size_nm: [i64; 2], center: Point, angle_mdeg: i32) -> Option<Contour> {
    let [width, height] = size_nm.map(|side| side as f64);
    let short = width.min(height);
    let outline = match corners {
        StraightCorners::Trapezoid { delta_nm } => {
            let [dx, dy] = delta_nm.map(|delta| delta as f64);
            [[-width + dy, -height - dx], [width - dy, -height + dx], [width + dy, height - dx], [-width - dy, height + dx]]
                .map(|corner| corner.map(|part| part / 2.))
                .to_vec()
        }
        StraightCorners::Chamfered { ratio, corners } => cut_corners([width, height], ratio * short, 0., corners),
        StraightCorners::ChamferedRounded { chamfer_ratio, rounding_ratio, corners } => {
            cut_corners([width, height], chamfer_ratio * short, rounding_ratio.min(0.5) * short, corners)
        }
    };
    let mut points = outline.into_iter().map(|point| offset(center, point, angle_mdeg)).collect::<Option<Vec<_>>>()?;
    points.dedup();
    if points.first() == points.last() {
        points.pop();
    }
    (points.len() > 2).then(|| Contour::polygon(points.into(), 0))
}

/// The outline of a rectangle whose `cut` corners lose `chamfer` and whose others have a radius
/// of `rounding`. Corners run from the top left clockwise, with the top at negative y.
fn cut_corners([width, height]: [f64; 2], chamfer: f64, rounding: f64, cut: [bool; 4]) -> Vec<[f64; 2]> {
    // The directions of the two sides that meet at each corner.
    let sides = [[[-1., 0.], [0., -1.]], [[0., -1.], [1., 0.]], [[1., 0.], [0., 1.]], [[0., 1.], [-1., 0.]]];
    let mut points = Vec::new();
    for ([from, to], cut) in sides.into_iter().zip(cut) {
        let (reach, pieces) = if cut { (chamfer, 1) } else { (rounding, ARC_PIECES) };
        for piece in 0..=pieces {
            let (sin, cos) = (std::f64::consts::FRAC_PI_2 * f64::from(piece) / f64::from(pieces)).sin_cos();
            let part = |half: f64, axis: usize| (from[axis] + to[axis]) * (half - reach) + reach * (cos * from[axis] + sin * to[axis]);
            points.push([part(width / 2., 0), part(height / 2., 1)]);
        }
    }
    points
}

/// The land a pad has on the layer of one of its stack entries.
fn stack_land(pad: &Pad, entry: &PadStackLand, center: Point) -> Option<Contour> {
    land(&entry.shape, entry.size_nm, entry.roundrect_ratio, center, pad.at.angle_mdeg)
}

/// A land of this shape and size, or its full rectangle for a shape with an outline of its own.
fn land(shape: &str, [width, height]: [i64; 2], ratio: Option<f64>, center: Point, angle_mdeg: i32) -> Option<Contour> {
    let radius = match (shape, ratio) {
        ("circle" | "oval", _) => width.min(height) as f64 / 2.,
        ("roundrect", Some(ratio)) => (width.min(height) as f64 * ratio).min(width.min(height) as f64 / 2.),
        _ => 0.,
    };
    let radius = radius.round() as i64;
    if 2 * radius >= width.min(height) {
        return rounded(center, [width, height], angle_mdeg);
    }
    let [x, y] = [width, height].map(|side| side as f64 / 2. - radius as f64);
    let corners = [[-x, -y], [x, -y], [x, y], [-x, y]].map(|corner| offset(center, corner, angle_mdeg));
    let corners: Arc<[Point]> = corners.into_iter().collect::<Option<Vec<_>>>()?.into();
    Some(Contour::polygon(corners, 2 * radius))
}

#[cfg(test)]
mod tests {
    use super::{super::import_standalone, AddedLands, Report};

    const REMOVE: &str = "(remove_unused_layers yes) (keep_end_layers yes)";
    const REMOVE_ALL: &str = "(remove_unused_layers yes) (keep_end_layers no)";
    /// A 3 mm land on the first inner layer only.
    const STACK: &str = r#"(padstack (mode custom) (layer "In1.Cu" (shape circle) (size 3 3)) (layer "In2.Cu" (shape circle) (size 2 2))
        (layer "B.Cu" (shape circle) (size 2 2)))"#;
    /// A 3 mm land on the back only.
    const BACK_STACK: &str = r#"(padstack (mode custom) (layer "In1.Cu" (shape circle) (size 2 2)) (layer "In2.Cu" (shape circle) (size 2 2))
        (layer "B.Cu" (shape circle) (size 3 3)))"#;

    /// A four-layer board with one plated 2 mm pad on a 1 mm hole at (110, 110) mm, and `extra`.
    fn board(settings: &str, extra: &str) -> String {
        format!(
            r#"(kicad_pcb (version 20241229)
            (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))
            (net 1 "A") (net 2 "B")
            (footprint "T:P" (layer "F.Cu") (at 110 110) (property "Reference" "J1")
              (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu") {settings} (net 1 "A")))
            {extra})"#
        )
    }

    /// The report's entries about added copper.
    fn added(text: &str) -> Vec<String> {
        let imported = import_standalone("Lands", text, &mut |_| None).unwrap();
        imported.report.notes().map(|(note, _)| note.to_owned()).filter(|note| note.contains("copper added")).collect()
    }

    fn track(start: &str, end: &str, layer: &str) -> String {
        format!(r#"(segment (start {start}) (end {end}) (width 0.25) (layer "{layer}") (net 1))"#)
    }

    /// Each case was plotted with KiCad 10.0.8; `expected` lists the layers its plots left out.
    #[test]
    fn the_report_names_the_layers_kicad_leaves_out() {
        let via = |x: f64| format!(r#"(via (at {x} 110) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#);
        let pad =
            |x: f64, kind: &str| format!(r#"(footprint "T:Q" (layer "F.Cu") (at {x} 110) (property "Reference" "J2") (pad "1" {kind} (net 1 "A")))"#);
        let plated = r#"thru_hole circle (at 0 0) (size 1.5 1.5) (drill 0.5) (layers "*.Cu")"#;
        let surface = r#"smd circle (at 0 0) (size 4 4) (layers "F.Cu")"#;
        let zones = |layers: &str| format!("{REMOVE} (zone_layer_connections {layers})");
        for (settings, extra, expected) in [
            (String::new(), String::new(), ""),
            ("(remove_unused_layers no)".into(), String::new(), ""),
            (REMOVE.into(), String::new(), "In1.Cu, In2.Cu"),
            ("(keep_end_layers yes)".into(), String::new(), "In1.Cu, In2.Cu"),
            ("(remove_unused_layers) (keep_end_layers)".into(), String::new(), "In1.Cu, In2.Cu"),
            (REMOVE_ALL.into(), String::new(), "F.Cu, In1.Cu, In2.Cu, B.Cu"),
            (REMOVE_ALL.into(), track("110 110", "120 110", "F.Cu"), "In1.Cu, In2.Cu, B.Cu"),
            // A track keeps the land once it reaches the hole, not when it only covers the land.
            (REMOVE.into(), track("110 110", "120 110", "In1.Cu"), "In2.Cu"),
            (REMOVE.into(), track("110.62 110", "120 110", "In1.Cu"), "In2.Cu"),
            (REMOVE.into(), track("110.63 110", "120 110", "In1.Cu"), "In1.Cu, In2.Cu"),
            (REMOVE.into(), track("100 110.62", "120 110.62", "In1.Cu"), "In2.Cu"),
            (REMOVE.into(), track("100 110.63", "120 110.63", "In1.Cu"), "In1.Cu, In2.Cu"),
            (REMOVE.into(), r#"(arc (start 110 110) (mid 112 111) (end 114 110) (width 0.25) (layer "In1.Cu") (net 1))"#.into(), "In2.Cu"),
            (REMOVE.into(), via(111.28), ""),
            (REMOVE.into(), via(111.32), "In1.Cu, In2.Cu"),
            (REMOVE.into(), pad(111.6, plated), ""),
            (REMOVE.into(), pad(111.8, plated), "In1.Cu, In2.Cu"),
            (REMOVE.into(), pad(111.6, &plated.replace("*.Cu", "In1.Cu")), ""),
            (REMOVE.into(), pad(111.6, &format!("{plated} {REMOVE}")), "In1.Cu, In2.Cu"),
            // With no land that is always there, a via or pad has to reach the hole as well.
            (REMOVE_ALL.into(), via(110.75), ""),
            (REMOVE_ALL.into(), via(111.2), "F.Cu, In1.Cu, In2.Cu, B.Cu"),
            (REMOVE_ALL.into(), pad(111.2, plated), ""),
            (REMOVE_ALL.into(), pad(111.6, plated), "F.Cu, In1.Cu, In2.Cu, B.Cu"),
            (REMOVE_ALL.into(), pad(111.2, &format!("{plated} {REMOVE}")), "F.Cu, In1.Cu, In2.Cu, B.Cu"),
            (format!("{REMOVE_ALL} (zone_layer_connections \"F.Cu\")"), via(111.2), "In1.Cu, In2.Cu, B.Cu"),
            (REMOVE_ALL.into(), pad(112.4, surface), "In1.Cu, In2.Cu, B.Cu"),
            (REMOVE_ALL.into(), pad(112.6, surface), "F.Cu, In1.Cu, In2.Cu, B.Cu"),
            (format!("{REMOVE} {STACK}"), via(111.28), ""),
            (format!("{REMOVE} {STACK}"), via(111.6), "In1.Cu, In2.Cu"),
            (format!("{REMOVE} {BACK_STACK}"), via(111.6), ""),
            (zones(r#""In1.Cu""#), String::new(), "In2.Cu"),
            (zones(r#""F.Cu" "In1.Cu" "In2.Cu""#), String::new(), ""),
        ] {
            // A second pad that leaves out its own lands has an entry too.
            let found: Vec<_> = added(&board(&settings, &extra)).into_iter().filter(|note| note.contains("\"J1\"")).collect();
            let expected: Vec<_> = Some(expected)
                .filter(|layers| !layers.is_empty())
                .map(|layers| format!("footprint \"J1\", pad \"1\": copper added on {layers}, where KiCad leaves out the unused land"))
                .into_iter()
                .collect();
            assert_eq!(found, expected, "{settings} {extra}");
        }
    }

    /// A via beside a rounded corner touches the land or not by the corner's own radius.
    #[test]
    fn rounded_corners_are_measured_as_drawn() {
        for (ratio, at, kept) in [(0.5, 111.0, false), (0.5, 110.9, true), (0.25, 111.05, true), (0.25, 111.1, false)] {
            let via = format!(r#"(via (at {at} {at}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#);
            let text = board(REMOVE, &via)
                .replace("thru_hole circle", "thru_hole roundrect")
                .replace("(drill 1)", &format!("(drill 1) (roundrect_rratio {ratio})"));
            assert_eq!(added(&text).is_empty(), kept, "{ratio} at {at}");
        }
    }

    /// Cut corners, slanted sides and custom circles are measured as the import draws them, on either
    /// side of the board and turned with the pad. KiCad 10.0.8 was plotted with each shape, except the
    /// rounded one.
    #[test]
    fn altered_outlines_are_measured_as_drawn() {
        let cut = |angle: u32, rounding: f64, corners: &str| {
            format!(
                "thru_hole roundrect (at 0 0 {angle}) (size 2 2) (drill 1) (roundrect_rratio {rounding}) (chamfer_ratio 0.25) (chamfer {corners})"
            )
        };
        let all = "top_left top_right bottom_left bottom_right";
        let circle = |angle: u32, x: f64| {
            format!(
                r#"thru_hole custom (at 0 0 {angle}) (size 0.4 0.4) (drill 0.3) (options (clearance outline) (anchor circle))
                (primitives (gr_circle (center {x} 0) (end {} 0) (width 0) (fill yes)))"#,
                x + 1.
            )
        };
        let slanted = "thru_hole trapezoid (at 0 0) (size 2 2) (rect_delta 0 1) (drill 0.6)";
        let original = "thru_hole circle (at 0 0) (size 2 2) (drill 1)";
        for (shape, [x, y], size, kept) in [
            ("thru_hole rect (at 0 0) (size 2 2) (drill 1)".to_owned(), [111.15, 111.15], 0.6, true),
            (cut(0, 0., all), [111.15, 111.15], 0.6, false),
            (cut(0, 0., all), [111.2, 110.], 0.6, true),
            (cut(0, 0., "bottom_right"), [111.15, 111.15], 0.6, false),
            (cut(0, 0., "bottom_right"), [111.15, 108.85], 0.6, true),
            (cut(90, 0., "bottom_right"), [111.15, 111.15], 0.6, true),
            (cut(90, 0., "bottom_right"), [111.15, 108.85], 0.6, false),
            // A 0.5 mm radius beside the cut corner leaves 0.21 mm of the square's corner bare.
            (cut(0, 0.25, "bottom_right"), [111.05, 108.95], 0.6, true),
            (cut(0, 0.25, "bottom_right"), [111.1, 108.9], 0.6, false),
            (slanted.to_owned(), [108.9, 109.], 0.4, false),
            (slanted.to_owned(), [108.9, 111.], 0.4, true),
            (circle(0, 0.), [111.2, 110.], 0.6, true),
            (circle(0, 0.), [111.4, 110.], 0.6, false),
            (circle(0, 0.5), [111.7, 110.], 0.6, true),
            (circle(0, 0.5), [109.1, 110.], 0.6, false),
            (circle(90, 0.5), [110., 108.3], 0.6, true),
            (circle(90, 0.5), [111.7, 110.], 0.6, false),
        ] {
            let via = format!(r#"(via (at {x} {y}) (size {size}) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#);
            for side in ["F.Cu", "B.Cu"] {
                let text = board(REMOVE, &via).replace(original, &shape).replace(r#""T:P" (layer "F.Cu")"#, &format!(r#""T:P" (layer "{side}")"#));
                assert!(text.contains(&shape) && text.contains(&format!(r#""T:P" (layer "{side}")"#)));
                assert_eq!(added(&text).is_empty(), kept, "{shape} on {side} at {x}, {y}");
            }
        }
        // A track of another net that meets only the circle, not its small anchor, names the pad.
        let track = r#"(segment (start 100 110.9) (end 120 110.9) (width 0.25) (layer "In1.Cu") (net 2))"#;
        let refused = import_standalone("Lands", &board(REMOVE, track).replace(original, &circle(0, 0.)), &mut |_| None).unwrap_err().to_string();
        assert!(refused.contains("the import adds copper to footprint \"J1\", pad \"1\""), "{refused}");
    }

    /// The shapes drawn in a surface pad count one by one, each reaching the hole or stopping just
    /// short. KiCad 10.0.8 was plotted with each, except the last three.
    #[test]
    fn drawn_surface_pads_are_measured_as_drawn() {
        let polygon = |x: f64| format!("(gr_poly (pts (xy {x} -0.1) (xy 0 -0.1) (xy 0 0.1) (xy {x} 0.1)) (width 0) (fill yes))");
        let line = |x: f64| format!("(gr_line (start 0 0) (end {x} 0) (width 0.2))");
        let ring = |radius: f64, width: f64| {
            format!("(gr_circle (center 0 0) (end {radius} 0) (width {width}) (fill no)) (gr_line (start 0 0) (end {radius} 0) (width 0.1))")
        };
        let arc = |mid: f64, width: f64| format!("(gr_arc (start 0 0) (mid -1.3 {mid}) (end -2.6 0) (width {width}))");
        for (shapes, at, side, kept) in [
            (polygon(-2.6), "113 110", "F.Cu", true),
            (polygon(-2.4), "113 110", "F.Cu", false),
            (polygon(-2.6), "110 113", "F.Cu", false),
            (polygon(-2.6), "110 113 270", "F.Cu", true),
            (polygon(-2.6), "113 110", "B.Cu", true),
            (line(-2.45), "113 110", "F.Cu", true),
            (line(-2.35), "113 110", "F.Cu", false),
            (ring(2.6, 0.1), "113 110", "F.Cu", true),
            // This one runs around the hole.
            (ring(2.8, 0.1), "112 110", "F.Cu", false),
            (arc(0.4, 0.2), "113 110", "F.Cu", true),
            // Thinner than a track can be, and an arc whose centre is far off the board.
            (ring(2.6, 0.005), "113 110", "F.Cu", true),
            (arc(0.4, 0.005), "113 110", "F.Cu", true),
            (arc(0.0005, 0.2), "113 110", "F.Cu", true),
        ] {
            let (place, angle) = at.split_at(7);
            let drawn = format!(
                r#"(footprint "T:Q" (layer "{side}") (at {place}) (property "Reference" "J2") (pad "1" smd custom (at 0 0{angle}) (size 0.4 0.4)
                (layers "{side}") (options (clearance outline) (anchor circle)) (primitives {shapes}) (net 1 "A")))"#
            );
            let layers = ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"].into_iter().filter(|layer| !kept || *layer != side).collect::<Vec<_>>().join(", ");
            let expected = format!("footprint \"J1\", pad \"1\": copper added on {layers}, where KiCad leaves out the unused land");
            assert_eq!(added(&board(REMOVE_ALL, &drawn)), [expected], "{shapes} at {at} on {side}");
        }
    }

    /// A board that needs more work than the limit gets a count of its pads and no layers. Copper on
    /// a layer the pad keeps anyway is passed over at one step.
    #[test]
    fn too_much_work_is_reported() {
        let copper = ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"].map(str::to_owned);
        // One step for the pad, one for the track, and as both have four corners 1 + 3 * 4 * 4.
        for (layer, limit, expected) in [
            ("In1.Cu", 50, "to name where"),
            ("In1.Cu", 51, "copper added on In2.Cu"),
            ("F.Cu", 2, "to name where"),
            ("F.Cu", 3, "copper added on In1.Cu, In2.Cu"),
        ] {
            let source = pcbcraft_kicad::board::read_board(&board(REMOVE, &track("110 110", "120 110", layer))).unwrap();
            let found = AddedLands::find_within(&source.footprints, &source.routes, &source.net_names, &copper, limit);
            let mut report = Report::default();
            found.report(&copper, &mut report);
            let notes: Vec<_> = report.notes().collect();
            assert!(matches!(notes[..], [(note, 1)] if note.contains(expected)), "{layer} {limit}: {notes:?}");
        }
        // A pad found to keep all its copper before the work runs out isn't counted. Both pads take a
        // step, the two tracks that keep J1's lands 50 each, and the last track goes past the limit.
        let second = format!(
            r#"(footprint "T:P" (layer "F.Cu") (at 150 150) (property "Reference" "J2")
            (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu") {REMOVE} (net 1 "A")))"#
        );
        let tracks = [("110 110", "120 110", "In1.Cu"), ("110 110", "120 110", "In2.Cu"), ("130 130", "140 130", "In1.Cu")]
            .map(|(start, end, layer)| track(start, end, layer));
        let source = pcbcraft_kicad::board::read_board(&board(REMOVE, &(second + &tracks.concat()))).unwrap();
        for (limit, count) in [(101, 2), (102, 1)] {
            let found = AddedLands::find_within(&source.footprints, &source.routes, &source.net_names, &copper, limit);
            assert_eq!(found.unmeasured, count, "{limit}");
        }
        // Naming the pad a track touches takes one step for each and 4 * 4 to measure them.
        let near = r#"(segment (start 100 110.9) (end 120 110.9) (width 0.25) (layer "In1.Cu") (net 2))"#;
        let source = pcbcraft_kicad::board::read_board(&board(REMOVE, near)).unwrap();
        let found = AddedLands::find(&source.footprints, &source.routes, &source.net_names, &copper);
        for (mut steps, named) in [(17, false), (18, true)] {
            assert_eq!(found.touched_by(&source.routes[0], None, &copper, &mut steps).is_some(), named);
        }
    }

    /// Pads of one footprint share an entry when they share layers, and holes are found through
    /// the footprint's rotation on either side of the board.
    #[test]
    fn pads_are_grouped_and_found_on_rotated_footprints() {
        for side in ["F.Cu", "B.Cu"] {
            let pads: String = (1..=3)
                .map(|number| {
                    let x = 3 * number;
                    format!(r#"(pad "{number}" thru_hole oval (at {x} 1 90) (size 2 1.6) (drill oval 1.2 0.8) (layers "*.Cu") {REMOVE} (net 1 "A"))"#)
                })
                .collect();
            // A quarter turn puts pad 1 at (111, 107) mm, with the long axis of its hole along y.
            let turned = format!(r#"(footprint "T:R" (layer "{side}") (at 110 110 90) (property "Reference" "J3") {pads})"#);
            let text = board("", &turned).replace(r#"(at 110 110) (property "Reference" "J1")"#, r#"(at 150 150) (property "Reference" "J1")"#);
            assert_eq!(
                added(&text),
                ["footprint \"J3\", pads \"1\", \"2\", \"3\": copper added on In1.Cu, In2.Cu, where KiCad leaves out the unused land"]
            );
            let connected =
                text.replace("(net 1 \"A\") (net 2 \"B\")", &format!("(net 1 \"A\") (net 2 \"B\") {}", track("111 107.7", "111 109", "In1.Cu")));
            assert_ne!(connected, text);
            assert_eq!(
                added(&connected),
                [
                    "footprint \"J3\", pad \"1\": copper added on In2.Cu, where KiCad leaves out the unused land",
                    "footprint \"J3\", pads \"2\", \"3\": copper added on In1.Cu, In2.Cu, where KiCad leaves out the unused land"
                ],
                "{side}"
            );
            let beside =
                text.replace("(net 1 \"A\") (net 2 \"B\")", &format!("(net 1 \"A\") (net 2 \"B\") {}", track("111.7 107", "120 107", "In1.Cu")));
            assert_ne!(beside, text);
            assert_eq!(added(&beside), added(&text), "{side}");
        }
    }

    /// A track of another net can pass the hole where KiCad leaves out the land. The import
    /// refuses it, and says which pad's added copper it runs into.
    #[test]
    fn a_track_through_added_copper_names_the_pad() {
        let near = r#"(segment (start 100 110.9) (end 120 110.9) (width 0.25) (layer "In1.Cu") (net 2))"#;
        let refused = import_standalone("Lands", &board(REMOVE, near), &mut |_| None).unwrap_err().to_string();
        assert!(
            refused.contains("disagrees with KiCad net membership: the import adds copper to footprint \"J1\", pad \"1\", where KiCad leaves out"),
            "{refused}"
        );
        // The larger land of one layer counts there.
        let further = near.replace("110.9", "111.4");
        let refused = import_standalone("Lands", &board(&format!("{REMOVE} {STACK}"), &further), &mut |_| None).unwrap_err().to_string();
        assert!(refused.contains("the import adds copper to footprint \"J1\", pad \"1\""), "{refused}");
        // The same track through a land KiCad keeps is a short in the source.
        let refused = import_standalone("Lands", &board("", near), &mut |_| None).unwrap_err().to_string();
        assert!(refused.contains("disagrees with KiCad net membership") && !refused.contains("adds copper"), "{refused}");
    }
}
