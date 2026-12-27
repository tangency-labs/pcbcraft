//! What the tools that route several tracks along one centerline share: finding pads under the
//! pointer, drawing the centerline up to it, and reading rounded corners from a command's report.
use super::planning::Bend;
use super::*;
use pcbcraft_engine::board::{
    track::{MIN_WIDTH_NM, SidewaysStep, pair_centerline, run_direction, step_ahead_exact},
    view::{FootprintView, PadView},
};
use serde_json::Value;

/// A pointer this near the route's line goes straight on instead of stepping sideways: one
/// micrometre, for exact targets such as end pads.
const SMALLEST_STEP_NM: f64 = 1_000.;

/// Which fraction of the pitch a free pointer may lie beside the route's line and still go
/// straight on: a quarter, about half a track width. A step that small is barely visible, and a
/// snapped pointer often lies that far off a centerline that left the grid at the join.
const SETTLE_PITCH_FRACTION: f64 = 0.25;

/// One pad a track runs from or to: its `{footprint, pad}` address and where a track meets it.
#[derive(Clone, Debug)]
pub(super) struct Pad {
    pub(super) footprint: String,
    pub(super) number: String,
    pub(super) center: Point,
    /// Whether the footprint has more lands with this number on the route's layer, so that the
    /// address needs the point to name this one.
    pub(super) repeated: bool,
    /// The middle of the pad itself, which with its number tells the drawn pad.
    pub(super) middle: Point,
    /// Where the pad was clicked, when another land with its number has the same `center`, so that
    /// only this point can tell them apart.
    pub(super) clicked: Option<Point>,
}

/// The same land, wherever on it the click was.
impl PartialEq for Pad {
    fn eq(&self, other: &Self) -> bool {
        (&self.footprint, &self.number, self.center, self.middle) == (&other.footprint, &other.number, other.center, other.middle)
    }
}

impl Eq for Pad {}

impl Pad {
    /// The address for `pcb.route_bundle`, which takes the footprint and number only.
    pub(super) fn number_address(&self) -> Value {
        json!({"footprint": self.footprint, "pad": self.number})
    }

    /// The address for `pcb.route_pair`, with a point on this land where the number is repeated.
    pub(super) fn address(&self) -> Value {
        let mut address = self.number_address();
        if self.repeated {
            address["at"] = json!(self.clicked.unwrap_or(self.center));
        }
        address
    }
}

/// The lands of `footprint` that a track on `layer` can end on.
pub(super) fn lands<'a>(footprint: &'a FootprintView<'_>, layer: Uuid) -> impl Iterator<Item = (&'a PadView, Pad)> {
    let contacts: Vec<_> = footprint.pads.iter().filter_map(|pad| Some((pad, pad.contact_on(layer)?))).collect();
    let mut counts = std::collections::BTreeMap::new();
    for (pad, _) in &contacts {
        *counts.entry(pad.number.as_str()).or_insert(0usize) += 1;
    }
    contacts.into_iter().map(move |(pad, center)| {
        let repeated = counts.get(pad.number.as_str()).is_some_and(|count| *count > 1);
        (pad, Pad { footprint: footprint.id.to_string(), number: pad.number.clone(), center, repeated, middle: pad.center, clicked: None })
    })
}

/// A pad under the pointer, with its board net membership.
pub(super) struct Hit {
    pub(super) pad: Pad,
    pub(super) membership: Option<usize>,
    /// The pointer is on the pad's copper, not just near its centre.
    pub(super) over: bool,
}

impl Hit {
    /// Why a route cannot go to this pad of another net, for a pointer on its copper; `None` beside
    /// it, where the route may well pass. `route` is what the tool routes: `pair`, say.
    pub(super) fn off_route(&self, view: BoardView<'_>, route: &str) -> Option<String> {
        let number = &self.pad.number;
        self.over.then(|| match self.membership.and_then(|membership| view.net_membership_name(membership)) {
            Some(net) => format!("Pad {number} is on {net}, not on this {route}"),
            None => format!("Pad {number} has no net"),
        })
    }
}

/// Why a click at the pointer is refused.
pub(super) enum Refusal {
    /// The pad is on the route, but the other ends cannot be found. Nothing is previewed.
    NoEnds(String),
    /// The pad is not on the route. The preview goes on, since the pointer may only pass.
    OffRoute(String),
    /// The route cannot end here, for the reason shown at the pointer.
    Blocked(String),
}

impl Refusal {
    /// What a click reports in the status bar.
    pub(super) fn message(self) -> String {
        match self {
            Self::NoEnds(message) | Self::Blocked(message) => message,
            Self::OffRoute(reason) => format!("{reason}. Click an outlined pad to finish there."),
        }
    }
}

/// The pads with copper on one layer that tracks of a route can end on, with their board nets.
pub(super) struct Candidates {
    pads: Vec<(usize, Pad)>,
}

/// Why no pad of a net can be chosen.
pub(super) enum NoEnd {
    /// The net has no pad.
    None,
    /// The two pads with these numbers are nearest and equally near.
    Tie(String, String),
}

impl Candidates {
    /// The lands on `layer` with a net that `allowed` accepts, also those that share a number:
    /// `pcb.route_pair` takes a point that names one of them.
    pub(super) fn new(view: BoardView<'_>, layer: Uuid, allowed: impl Fn(usize, &Pad) -> bool) -> Self {
        Self::collect(view, layer, allowed)
    }

    /// As [`Self::new`], without lands that share a number: `pcb.route_bundle` takes no such point.
    pub(super) fn group(view: BoardView<'_>, layer: Uuid, allowed: impl Fn(usize, &Pad) -> bool) -> Self {
        Self::collect(view, layer, |net, pad| !pad.repeated && allowed(net, pad))
    }

    /// The lands that a track on `layer` can end on and whose net and pad `allowed` accepts, in the
    /// order of their net membership, as [`Self::nearest`] needs.
    fn collect(view: BoardView<'_>, layer: Uuid, allowed: impl Fn(usize, &Pad) -> bool) -> Self {
        let mut pads = Vec::new();
        for footprint in view.footprints() {
            pads.extend(
                lands(&footprint, layer).filter_map(|(land, pad)| land.net_membership.filter(|net| allowed(*net, &pad)).map(|net| (net, pad))),
            );
        }
        pads.sort_by_key(|(net, _)| *net);
        Self { pads }
    }

    /// The pads on board net `net`.
    pub(super) fn on(&self, net: usize) -> impl Iterator<Item = &Pad> {
        self.pads.iter().filter(move |(on, _)| *on == net).map(|(_, pad)| pad)
    }

    /// The pad on board net `net` nearest to `from`: one of the same footprint if it has any.
    pub(super) fn nearest(&self, net: usize, from: &Pad) -> Result<&Pad, NoEnd> {
        let mut best: Option<((bool, i128), &Pad)> = None;
        let mut tied = None;
        let start = self.pads.partition_point(|(on, _)| *on < net);
        for (_, pad) in self.pads[start..].iter().take_while(|(on, _)| *on == net) {
            let rank = (pad.footprint != from.footprint, distance2(from.center, pad.center));
            match best {
                Some((nearest, _)) if rank > nearest => {}
                Some((nearest, _)) if rank == nearest => tied = tied.or(Some(pad)),
                _ => (best, tied) = (Some((rank, pad)), None),
            }
        }
        match (best, tied) {
            (None, _) => Err(NoEnd::None),
            (Some((_, pad)), Some(other)) => Err(NoEnd::Tie(pad.number.clone(), other.number.clone())),
            (Some((_, pad)), None) => Ok(pad),
        }
    }
}

/// The pads a route in progress can end on while it is on one layer, by footprint, with their number
/// and middle.
#[derive(Clone, Debug)]
pub(crate) struct EndPads {
    pub(super) layer: Uuid,
    pads: std::collections::BTreeMap<String, Vec<(String, Point)>>,
}

impl EndPads {
    /// The `pads` on `layer` where a click would end the route, as `ends` tells by board net and pad.
    pub(super) fn new(layer: Uuid, pads: &Candidates, ends: impl Fn(usize, &Pad) -> bool) -> Self {
        let chosen = pads.pads.iter().filter(|(net, pad)| ends(*net, pad));
        let mut result = Self { layer, pads: Default::default() };
        for (_, pad) in chosen {
            result.pads.entry(pad.footprint.clone()).or_default().push((pad.number.clone(), pad.middle));
        }
        result
    }

    /// Whether `footprint`'s pad `number`, whose middle `is_middle` accepts, is one of them. Other
    /// lands with the same number may not be.
    pub(crate) fn contains(&self, footprint: &str, number: &str, is_middle: impl Fn(Point) -> bool) -> bool {
        self.pads.get(footprint).is_some_and(|pads| pads.iter().any(|(name, middle)| name == number && is_middle(*middle)))
    }
}

/// A rounded corner in the report of `pcb.route_pair` or `pcb.route_bundle`.
pub(super) struct CornerArc {
    layer: String,
    /// Where the corner would be without the arc.
    corner: Point,
    arc: ArcGeometry,
}

/// Read one row of a report's `arcs`; `None` when it lacks a field.
pub(super) fn corner_arc(value: &Value) -> Option<CornerArc> {
    let point = |key: &str| serde_json::from_value::<Point>(value[key].clone()).ok();
    let direction = match value["direction"].as_str()? {
        "clockwise" => Direction::Clockwise,
        "counterclockwise" => Direction::Counterclockwise,
        _ => return None,
    };
    let arc = ArcGeometry::from_stroke(point("center")?, point("start")?, point("end")?, direction, MIN_WIDTH_NM).ok()?;
    Some(CornerArc { layer: value["layer"].as_str()?.to_owned(), corner: point("corner")?, arc })
}

/// `points`, which are on `layer`, with each corner that an arc on the same layer rounds replaced by
/// short lines along the arc.
pub(super) fn with_arcs(points: &[Point], layer: &str, arcs: &[CornerArc]) -> Vec<Point> {
    let mut path = Vec::with_capacity(points.len());
    for point in points {
        let Some(CornerArc { arc, .. }) = arcs.iter().find(|arc| arc.corner == *point && arc.layer == layer) else {
            path.push(*point);
            continue;
        };
        path.extend(rounded::arc_points(arc));
    }
    path
}

/// Whether a dry run and the command that commits a route ask for the same tracks.
pub(super) fn same_route(preview: &Value, finished: &Value) -> bool {
    let asked = |params: &Value| {
        let mut params = params.clone();
        if let Some(fields) = params.as_object_mut() {
            fields.remove("dry_run");
        }
        params
    };
    asked(preview) == asked(finished)
}

/// The dimensions that decide where a centerline can bend.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sizes {
    /// Centre to centre of two neighbouring tracks.
    pub(super) pitch_nm: i64,
    /// Centre to centre of the two outermost tracks: for a pair the same as the pitch.
    pub(super) span_nm: i64,
    /// Corner radius of the innermost track; zero keeps sharp corners.
    pub(super) radius_nm: i64,
}

/// How the next leg of the centerline is drawn.
#[derive(Clone, Copy, Debug)]
pub(super) struct Style {
    /// 45° or 90° corners, and which leg comes first. A step sideways is taken early when the bend
    /// is flipped.
    pub(super) bend: Bend,
    /// Step sideways and keep the direction instead of turning towards the pointer.
    pub(super) offset: bool,
    pub(super) sizes: Sizes,
}

/// The pointer's free centerline point: the nearest point of the view's snap grid laid from
/// `origin`, the middle of the start pads, so every leg from the start spans whole grid steps even
/// when that midpoint is off the board grid. As for single-track routing, the exact pointer
/// position is used with Ctrl held (`snap_to_grid` false), with snapping off, or when the grid
/// point is more than [`GRID_SNAP_PX`] away on screen.
pub(super) fn grid_from(pointer: Pos2, camera: &Camera, rect: Rect, origin: Point, snap_to_grid: bool) -> Point {
    let free = camera.unsnapped(pointer, rect);
    if !snap_to_grid || !camera.snap_enabled() {
        return free;
    }
    let step = camera.snap_nm().max(1);
    let snap = |value: i64, origin: i64| origin + ((value - origin) as f64 / step as f64).round() as i64 * step;
    let grid = Point { x_nm: snap(free.x_nm, origin.x_nm), y_nm: snap(free.y_nm, origin.y_nm) };
    if camera.screen(grid, rect).distance(pointer) <= GRID_SNAP_PX { grid } else { free }
}

/// Move `to` so the posture leg from `from` has no part shorter than `tolerance_nm`: a 45° part
/// that short is dropped by moving `to` onto the straight line from `from`, and a straight part
/// that short by moving it onto the 45° line. Otherwise, or when the leg is already a single
/// straight or 45° segment, `to` is returned unchanged. `to` moves by less than `tolerance_nm`
/// along one axis, so a near-miss of the start or end midpoint never becomes a sliver leg that
/// reverses the centerline or is too short to offset. With 90° corners only a horizontal or
/// vertical part can be that short.
fn settled(from: Point, to: Point, corners: Posture, tolerance_nm: i64) -> Point {
    let (dx, dy) = (to.x_nm - from.x_nm, to.y_nm - from.y_nm);
    let (adx, ady) = (dx.abs(), dy.abs());
    if adx == 0 || ady == 0 || (corners == Posture::Diagonal && adx == ady) {
        return to;
    }
    let diagonal = adx.min(ady);
    if diagonal < tolerance_nm {
        return if adx > ady { Point { x_nm: to.x_nm, y_nm: from.y_nm } } else { Point { x_nm: from.x_nm, y_nm: to.y_nm } };
    }
    if corners == Posture::Diagonal && adx.max(ady) - diagonal < tolerance_nm {
        return Point { x_nm: from.x_nm + dx.signum() * diagonal, y_nm: from.y_nm + dy.signum() * diagonal };
    }
    to
}

/// The fixed vertices extended in the chosen posture to `to`, settled (see [`settled`]) against
/// half the pitch. The fixed vertices themselves are unchanged.
/// With a corner radius, a posture that would bend at the last fixed vertex where the arcs have no
/// room (see [`bend_fits`]) gives way to the other one, if that runs straight on from there. So does
/// one that would turn back there by more than 90°, which tracks side by side can not, if the other does not.
pub(super) fn centerline_to(points: &[Point], to: Point, bend: Bend, sizes: Sizes) -> Vec<Point> {
    let to = points.last().map_or(to, |&last| settled(last, to, bend.posture, sizes.pitch_nm / 2));
    let chosen = extended(points, to, bend);
    let at = points.len().saturating_sub(1);
    let other = extended(points, to, Bend { flipped: !bend.flipped, ..bend });
    if turns_back(&chosen, at) {
        return if turns_back(&other, at) { chosen } else { other };
    }
    if sizes.radius_nm <= 0 || bend_fits(&chosen, at, (sizes.radius_nm + sizes.span_nm / 2) as f64) {
        return chosen;
    }
    if straight_through(&other, at) { other } else { chosen }
}

/// The fixed vertices and sideways steps extended to `to` in `style`: an angle as
/// [`centerline_to`] draws it, or a step sideways (see [`stepped_to`]). A point that does not lie
/// ahead can not be reached by a step, so it gets an angle. `free` is a pointer's free point rather
/// than end pads: the route may then stop short of it, on its own line, but never runs past it.
pub(super) fn course_to(points: &[Point], steps: &[SidewaysStep], to: Point, style: Style, free: bool) -> (Vec<Point>, Vec<SidewaysStep>) {
    course_along(points, steps, to, style, free, None)
}

/// As [`course_to`]; a step keeps to `along` instead of the run's direction when given, as after a
/// via pair, where the route must leave along the leg it arrived on.
fn course_along(
    points: &[Point],
    steps: &[SidewaysStep],
    to: Point,
    style: Style,
    free: bool,
    along: Option<(f64, f64)>,
) -> (Vec<Point>, Vec<SidewaysStep>) {
    if style.offset
        && let Some(course) = stepped_to(points, steps, to, style, free, along)
    {
        return course;
    }
    // The bends of the steps so far, so a new bend finds the room they leave.
    let drawn = pair_centerline(points, steps, style.sizes.span_nm, style.sizes.radius_nm).unwrap_or_else(|_| points.to_vec());
    let line = centerline_to(&drawn, to, style.bend, style.sizes);
    (points.iter().copied().chain(line[drawn.len()..].iter().copied()).collect(), steps.to_vec())
}

/// The final drawn leg may be the diagonal part of a sideways step.
pub(super) fn incoming(points: &[Point], steps: &[SidewaysStep], sizes: Sizes) -> Option<(f64, f64)> {
    let drawn = pair_centerline(points, steps, sizes.span_nm, sizes.radius_nm).ok()?;
    run_direction(&drawn, &[], drawn.len().checked_sub(2)?)
}

/// As [`course_to`], from a last vertex that has a via pair. A route runs straight on or straight
/// back from one, so the other leg order is taken when only that runs straight on, and a free point
/// (`free`) beside the line, ahead of the via pair or behind it, moves onto it: to its projection on
/// the line, never past it. End pads stay where they are; the command explains why a turn there is
/// refused.
pub(super) fn course_from_via(points: &[Point], steps: &[SidewaysStep], to: Point, style: Style, free: bool) -> (Vec<Point>, Vec<SidewaysStep>) {
    let Some(d) = incoming(points, steps, style.sizes) else { return course_to(points, steps, to, style, free) };
    let chosen = course_along(points, steps, to, style, free, Some(d));
    let at = points.len().saturating_sub(1);
    let straight_on = |(line, steps): &(Vec<Point>, Vec<SidewaysStep>)| {
        // An early step with sharp corners bends at its own start, so the drawn line decides.
        let drawn = pair_centerline(line, steps, style.sizes.span_nm, style.sizes.radius_nm).unwrap_or_else(|_| line.clone());
        let next = drawn.iter().rposition(|point| *point == points[at]).and_then(|start| drawn.get(start + 1));
        next.is_none_or(|next| {
            let (x, y) = ((next.x_nm - points[at].x_nm) as f64, (next.y_nm - points[at].y_nm) as f64);
            (x * d.1 - y * d.0).abs() < 1. && (x * d.0 + y * d.1).abs() > 0.
        })
    };
    if straight_on(&chosen) {
        return chosen;
    }
    let flipped = Style { bend: Bend { flipped: !style.bend.flipped, ..style.bend }, ..style };
    let other = course_along(points, steps, to, flipped, free, Some(d));
    if straight_on(&other) {
        return other;
    }
    let (unit, last) = ((d.0.round() as i64, d.1.round() as i64), points[at]);
    let ahead = ((to.x_nm - last.x_nm) * unit.0 + (to.y_nm - last.y_nm) * unit.1) / (unit.0.abs() + unit.1.abs());
    if !free || ahead == 0 {
        return chosen;
    }
    let on_line = Point { x_nm: last.x_nm + unit.0 * ahead, y_nm: last.y_nm + unit.1 * ahead };
    (points.iter().copied().chain([on_line]).collect(), steps.to_vec())
}

/// The fixed vertices extended to `to` without a change of direction: straight on, with one step
/// sideways when `to` lies beside that line. `None` when `to` is not ahead of the last vertex.
/// `along`, when given, is the direction to keep instead of the run's own.
///
/// The new vertex never lies farther along the run than `to`. For a `free` point (not end pads):
/// - one less than [`SETTLE_PITCH_FRACTION`] of the pitch beside the line goes straight on;
/// - one whose step has no room for its bends before it also goes straight on, to its projection
///   on the line, so the step comes once the pointer is far enough ahead.
///
/// End pads stay where they are, so a step to them is planned even where its bends do not fit, and
/// the command explains why it is refused.
fn stepped_to(
    points: &[Point],
    steps: &[SidewaysStep],
    to: Point,
    style: Style,
    free: bool,
    along: Option<(f64, f64)>,
) -> Option<(Vec<Point>, Vec<SidewaysStep>)> {
    let last = *points.last()?;
    let delta = (to.x_nm - last.x_nm, to.y_nm - last.y_nm);
    let direction = if let Some(along) = along {
        along
    } else if points.len() > 1 {
        run_direction(points, steps, points.len() - 2)?
    } else {
        // At the pads the route sets off along the axis on which the pointer is farther away.
        run_direction(&[last, to], &[SidewaysStep { at: 0, early: false }], 0)?
    };
    let sign = |component: f64| if component.abs() < 1e-9 { 0 } else { component.signum() as i64 };
    let unit = (sign(direction.0), sign(direction.1));
    let length = ((unit.0 * unit.0 + unit.1 * unit.1) as f64).sqrt();
    let ahead = (delta.0 * unit.0 + delta.1 * unit.1) as f64 / length;
    let beside = (delta.0 * unit.1 - delta.1 * unit.0) as f64 / length;
    if ahead <= 0. {
        return None;
    }
    let settle = if free { SMALLEST_STEP_NM.max(style.sizes.pitch_nm as f64 * SETTLE_PITCH_FRACTION) } else { SMALLEST_STEP_NM };
    let fits = || ahead >= step_ahead_exact(beside, style.sizes.span_nm, style.sizes.radius_nm) as f64 + 2.;
    let (mut points, mut steps) = (points.to_vec(), steps.to_vec());
    let end = if beside.abs() < settle || (free && !fits()) {
        // Straight on, exactly in the direction of the route, to the pointer's projection on it
        // rounded back towards the last vertex. The allowance keeps an exact projection on a 45°
        // run, which the square root leaves a hair short, from losing a nanometre.
        let whole = (ahead / length + 1e-6).floor() as i64;
        Point { x_nm: last.x_nm + unit.0 * whole, y_nm: last.y_nm + unit.1 * whole }
    } else {
        steps.push(SidewaysStep { at: points.len() - 1, early: style.bend.flipped });
        to
    };
    if end != last {
        points.push(end);
    }
    Some((points, steps))
}

/// How much of both its legs an arc of `radius_nm` takes up at the interior point `at` of `line`:
/// the radius times the tangent of half the turn. Zero where the line runs straight on.
fn bend_length(line: &[Point], at: usize, radius_nm: f64) -> f64 {
    let vector = |a: Point, b: Point| ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let (from, to) = (vector(line[at - 1], line[at]), vector(line[at], line[at + 1]));
    let cross = (from.0 * to.1 - from.1 * to.0).abs();
    let dot = from.0 * to.0 + from.1 * to.1;
    (cross.atan2(dot) / 2.).tan() * radius_nm
}

/// Whether `at` is an interior point of `line` where it turns by more than 90°.
fn turns_back(line: &[Point], at: usize) -> bool {
    if at == 0 || at + 1 >= line.len() {
        return false;
    }
    let vector = |a: Point, b: Point| (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
    let (from, to) = (vector(line[at - 1], line[at]), vector(line[at], line[at + 1]));
    from.0 * to.0 + from.1 * to.1 < 0
}

/// Whether `at` is an interior point of `line` that it runs straight through.
fn straight_through(line: &[Point], at: usize) -> bool {
    at > 0 && at + 1 < line.len() && bend_length(line, at, 1.) < 1e-9
}

/// Whether the straight run that ends at point `at` of `line` is long enough for an arc of
/// `radius_nm` there besides the arc at the run's other end. True at the line's ends, which have no
/// bend.
fn bend_fits(line: &[Point], at: usize, radius_nm: f64) -> bool {
    if at == 0 || at + 1 >= line.len() {
        return true;
    }
    let mut start = at - 1;
    while straight_through(line, start) {
        start -= 1;
    }
    let before = if start > 0 { bend_length(line, start, radius_nm) } else { 0. };
    let length = (distance2(line[start], line[at]) as f64).sqrt();
    bend_length(line, at, radius_nm) == 0. || before + bend_length(line, at, radius_nm) <= length
}

/// The squared distance between two board points, exact for any board coordinates.
pub(super) fn distance2(a: Point, b: Point) -> i128 {
    let (dx, dy) = (i128::from(a.x_nm - b.x_nm), i128::from(a.y_nm - b.y_nm));
    dx * dx + dy * dy
}

/// The pad with copper on `layer` under the pointer, or else the pad whose contact point is nearest within the
/// snap radius. Pad copper actually under the pointer wins, as for single-track routing, and where
/// lands overlap, the one whose contact point is nearest.
pub(super) fn pad_at(pointer: Pos2, camera: &Camera, rect: Rect, view: BoardView<'_>, layer: Uuid) -> Option<Hit> {
    pad_among(pointer, camera, rect, view.footprints(), layer)
}

/// As [`pad_at`], among `footprints`. A click on a land that shares its contact point with another
/// land of its number keeps the clicked point, which is all that can tell them apart.
fn pad_among<'a>(pointer: Pos2, camera: &Camera, rect: Rect, footprints: impl Iterator<Item = FootprintView<'a>>, layer: Uuid) -> Option<Hit> {
    let free = camera.unsnapped(pointer, rect);
    let mut best: Option<((bool, f32), Hit)> = None;
    for footprint in footprints {
        for (land, mut pad) in lands(&footprint, layer) {
            let over = land.copper_land_on(layer).is_some_and(|land| {
                let corners = land.bounds_points().map(|corner| camera.screen(corner, rect));
                egui::Rect::from_points(&corners).expand(1.).contains(pointer) && land.contains_point(free)
            });
            let distance = camera.screen(pad.center, rect).distance(pointer);
            let rank = (!over, distance);
            if (over || distance <= SNAP_PX) && best.as_ref().is_none_or(|(nearest, _)| rank < *nearest) {
                let shared = || lands(&footprint, layer).filter(|(_, other)| other.number == pad.number && other.center == pad.center).count() > 1;
                if over && pad.repeated && shared() {
                    pad.clicked = Some(free);
                }
                let hit = Hit { pad, membership: land.net_membership, over };
                best = Some((rank, hit));
            }
        }
    }
    best.map(|(_, hit)| hit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::board::track::step_ahead;

    /// A point in whole nanometres.
    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// The sizes of a pair with 0.2 mm tracks and a gap of 0.2 mm.
    fn sizes(radius_nm: i64) -> Sizes {
        Sizes { pitch_nm: 400_000, span_nm: 400_000, radius_nm }
    }

    /// Of two lands with one number, only the one a route can end on is outlined. Lands that also
    /// share their contact point are addressed by the clicked point, and stay the same land.
    #[test]
    fn lands_with_the_same_number_are_told_apart() {
        let h = crate::tests::board_pair_route::pair_board(true);
        let project = h.state().session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let layer = Uuid::parse_str(h.state().views.active.board.active_layer.as_ref().unwrap()).unwrap();
        let mut footprint = view.footprints().next().unwrap();
        let original = footprint.pads[0].clone();
        assert!(lands(&footprint, layer).all(|(_, pad)| !pad.repeated));

        let mut sibling = original.clone();
        sibling.center.x_nm += 5_000_000;
        footprint.pads.push(sibling.clone());
        let candidates = Candidates { pads: vec![(0, lands(&footprint, layer).next().unwrap().1)] };
        let ends = EndPads::new(layer, &candidates, |_, _| true);
        assert!(ends.contains(&footprint.id, &original.number, |middle| middle == original.center));
        assert!(!ends.contains(&footprint.id, &original.number, |middle| middle == sibling.center));

        footprint.pads.pop();
        footprint.pads.push(original.clone());
        let camera = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.));
        let contact = original.contact_on(layer).unwrap();
        let pointer = camera.screen(p(contact.x_nm + 100_000, contact.y_nm), rect);
        let hit = pad_among(pointer, &camera, rect, std::iter::once(footprint), layer).unwrap().pad;
        assert_eq!(hit.address()["at"], json!(camera.unsnapped(pointer, rect)));
        assert_ne!(hit.address()["at"], json!(contact));
        assert_eq!(hit, Pad { clicked: None, ..hit.clone() });
        assert!(hit.number_address().get("at").is_none(), "a group route takes the number only");
    }

    /// A rounded corner is drawn along its arc, from where the arc leaves one line to where it
    /// meets the other, on its own layer only.
    #[test]
    fn a_rounded_corner_is_drawn_as_its_arc() {
        let arc = json!({"layer":"front","corner":p(10_000, 0),"center":p(6_000, 4_000),"start":p(6_000, 0),"end":p(10_000, 4_000),"direction":"clockwise"});
        let (corner, arcs) = ([p(0, 0), p(10_000, 0), p(10_000, 10_000)], [corner_arc(&arc).unwrap()]);
        assert_eq!(with_arcs(&corner, "back", &arcs), corner, "an arc on another layer is not this corner's");
        let path = with_arcs(&corner, "front", &arcs);
        assert_eq!((path[0], path[1]), (p(0, 0), p(6_000, 0)));
        assert_eq!(path[path.len() - 2..], [p(10_000, 4_000), p(10_000, 10_000)]);
        for point in &path[1..path.len() - 1] {
            let radius = ((point.x_nm - 6_000) as f64).hypot((point.y_nm - 4_000) as f64);
            assert!((radius - 4_000.).abs() < 1., "{point:?}");
            assert!(point.x_nm >= 6_000 && point.y_nm <= 4_000, "{point:?} is on the far side");
        }
    }

    /// A leg whose 45° or straight part is under the tolerance loses that part; a whole leg,
    /// a single straight or 45° segment and a coincident point are unchanged.
    #[test]
    fn settled_drops_sliver_parts_of_a_leg() {
        let from = p(0, 0);
        assert_eq!(settled(from, p(30_000, -2_540_000), Posture::Diagonal, 225_000), p(0, -2_540_000), "a 30 µm sideways step runs straight");
        assert_eq!(settled(from, p(-2_540_000, 30_000), Posture::Diagonal, 225_000), p(-2_540_000, 0));
        assert_eq!(
            settled(from, p(1_000_000, -1_030_000), Posture::Diagonal, 225_000),
            p(1_000_000, -1_000_000),
            "a 30 µm straight step stays on the 45° line"
        );
        assert_eq!(settled(from, p(500_000, -2_540_000), Posture::Diagonal, 225_000), p(500_000, -2_540_000), "a real jog is kept");
        assert_eq!(settled(from, p(100_000, 100_000), Posture::Diagonal, 200_000), p(100_000, 100_000), "one 45° segment");
        assert_eq!(settled(from, p(100_000, 100_000), Posture::Orthogonal, 200_000), p(0, 100_000), "two legs too short for the pair");
        for to in [p(0, -2_540_000), p(1_000_000, -1_000_000), from] {
            assert_eq!(settled(from, to, Posture::Diagonal, 225_000), to);
        }
    }

    /// A vertex fixed where an arc ends leaves no room for another bend there, so the next leg runs
    /// straight on and bends later, whichever posture is chosen. With room, or without a radius, the
    /// chosen posture stays.
    #[test]
    fn a_leg_runs_on_from_a_vertex_without_room_for_a_bend() {
        let sizes = sizes(500_000);
        // The arc at (2, 0) takes tan(22.5°) × 0.7 mm ≈ 0.29 mm, of the 0.42 mm up to the fixed vertex.
        let fixed = [p(0, 0), p(2_000_000, 0), p(2_300_000, 300_000)];
        let on = centerline_to(&fixed, p(5_300_000, 1_300_000), Bend::default(), sizes);
        assert_eq!(on[2..], [p(2_300_000, 300_000), p(3_300_000, 1_300_000), p(5_300_000, 1_300_000)]);
        let sharp = centerline_to(&fixed, p(5_300_000, 1_300_000), Bend::default(), super::tests::sizes(0));
        assert_eq!(sharp[3], p(4_300_000, 300_000), "without a radius the bend is at the vertex");
        let far = [p(0, 0), p(2_000_000, 0), p(3_000_000, 1_000_000)];
        assert_eq!(centerline_to(&far, p(6_000_000, 2_000_000), Bend::default(), sizes)[3], p(5_000_000, 1_000_000), "there is room for both bends");
        // A second vertex on the same straight run counts the whole run.
        let split = [p(0, 0), p(2_000_000, 0), p(2_900_000, 900_000), p(3_000_000, 1_000_000)];
        assert_eq!(centerline_to(&split, p(6_000_000, 2_000_000), Bend::default(), sizes)[4], p(5_000_000, 1_000_000));
    }

    /// With 90° corners a leg runs horizontally, then vertically, or the other way round. It goes the
    /// way that does not turn back on the route, and a near miss of the line runs straight on.
    #[test]
    fn right_angle_legs_do_not_turn_back_on_the_route() {
        let sizes = sizes(500_000);
        let across = Bend { posture: Posture::Orthogonal, flipped: false };
        let fixed = [p(0, 0), p(5_000_000, 0)];
        let line = centerline_to(&fixed, p(9_000_000, 4_000_000), across, sizes);
        assert_eq!(line[2..], [p(9_000_000, 0), p(9_000_000, 4_000_000)]);
        let line = centerline_to(&fixed, p(9_000_000, 4_000_000), Bend { flipped: true, ..across }, sizes);
        assert_eq!(line[2..], [p(5_000_000, 4_000_000), p(9_000_000, 4_000_000)]);
        let line = centerline_to(&fixed, p(1_000_000, 4_000_000), across, sizes);
        assert_eq!(line[2..], [p(5_000_000, 4_000_000), p(1_000_000, 4_000_000)], "left of the last vertex it goes down first");
        assert_eq!(centerline_to(&fixed, p(9_000_000, 100_000), across, sizes)[2..], [p(9_000_000, 0)]);
        assert_eq!(centerline_to(&fixed, p(9_000_000, 3_900_000), across, sizes).len(), 4, "a leg near 45° keeps its corner");
    }

    /// A step keeps the direction and leaves the next leg going the same way; until the pointer is
    /// far enough ahead for its bends, the route runs straight on to the pointer's projection on its
    /// line instead of past the pointer. Behind the route and without `offset` the leg is an angle.
    #[test]
    fn a_step_sideways_keeps_the_direction_of_the_route() {
        let style = Style { bend: Bend::default(), offset: true, sizes: sizes(500_000) };
        let fixed = [p(0, 0), p(2_000_000, 0)];
        let (short, steps) = course_to(&fixed, &[], p(2_100_000, 100_000), style, true);
        assert_eq!((short[2..].to_vec(), steps), (vec![p(2_100_000, 0)], vec![]), "no room for the step's bends: straight on to the pointer");
        let needed = step_ahead(100_000, 400_000, 500_000);
        let far = p(2_000_000 + needed + 10, 100_000);
        let (points, steps) = course_to(&fixed, &[], far, style, true);
        assert_eq!((points[2], steps.as_slice()), (far, [SidewaysStep { at: 1, early: false }].as_slice()), "the step ends at the pointer");
        assert!(pair_centerline(&points, &steps, 400_000, 500_000).is_ok());
        let (pads, steps_to_pads) = course_to(&fixed, &[], p(2_100_000, 100_000), style, false);
        assert_eq!((pads[2], steps_to_pads.len()), (p(2_100_000, 100_000), 1), "end pads stay where they are");

        let (on, steps) = course_to(&points, &steps, p(9_000_000, 100_200), style, true);
        assert_eq!((on[3], steps.len()), (p(9_000_000, 100_000), 1), "straight on along the new line");
        let (turned, _) = course_to(&on, &steps, p(8_000_000, 3_000_000), style, true);
        assert!(turned.len() > 4, "a point behind is reached with an angle: {turned:?}");
        let angle = Style { offset: false, ..style };
        assert_eq!(
            course_to(&fixed, &[], p(6_000_000, 1_000_000), angle, true).0,
            centerline_to(&fixed, p(6_000_000, 1_000_000), Bend::default(), style.sizes)
        );

        // A route may start with a step. A 45° leg after it does not change the step's direction.
        let (first, steps) = course_to(&[p(0, 0)], &[], p(5_000_000, 700_000), style, true);
        assert_eq!((first.as_slice(), steps.len()), ([p(0, 0), p(5_000_000, 700_000)].as_slice(), 1));
        let next = Style { offset: false, bend: Bend { flipped: true, ..Bend::default() }, ..style };
        let (line, _) = course_to(&first, &steps, p(9_000_000, 2_000_000), next, true);
        assert!(line.len() > 3, "{line:?}");
        let drawn = pair_centerline(&line, &steps, 400_000, 500_000).unwrap();
        assert!(drawn[1].y_nm == 0 && drawn[1].x_nm > 0, "the step still leaves the pads horizontally: {drawn:?}");

        let diagonal = [p(0, 0), p(2_000_000, 2_000_000)];
        let (points, steps) = course_to(&diagonal, &[], p(4_000_000, 3_500_000), style, true);
        assert_eq!((points[2], steps.len()), (p(4_000_000, 3_500_000), 1));
        // 71 µm beside a 45° run is less than a quarter pitch: straight on, short of the pointer.
        let (points, steps) = course_to(&diagonal, &[], p(4_000_000, 3_900_000), style, true);
        assert_eq!((points[2], steps.len()), (p(3_950_000, 3_950_000), 0));
    }

    /// How far `point` lies along the run that leaves `from` in `direction`, in nanometres.
    fn along(from: Point, direction: (i64, i64), point: Point) -> f64 {
        let length = ((direction.0 * direction.0 + direction.1 * direction.1) as f64).sqrt();
        ((point.x_nm - from.x_nm) * direction.0 + (point.y_nm - from.y_nm) * direction.1) as f64 / length
    }

    /// User report on 0.3.0: with a sideways step planned for a pointer a few micrometres beside
    /// the pair's line, the route ran on until the step's rounded bends fitted, millimetres past
    /// the pointer. The planned end and every point of the drawn centerline now stay at or before
    /// the pointer along the run, for straight and 45° runs, either step order and any radius;
    /// a pointer that close goes straight on.
    #[test]
    fn a_route_never_runs_past_a_free_pointer() {
        let runs = [([p(0, 0), p(2_000_000, 0)], (1, 0)), ([p(0, 0), p(-2_000_000, -2_000_000)], (-1, -1))];
        for (fixed, direction) in runs {
            let last = fixed[1];
            for radius in [0, 100_000, 500_000, 1_000_000] {
                for flipped in [false, true] {
                    let style = Style { bend: Bend { flipped, ..Bend::default() }, offset: true, sizes: sizes(radius) };
                    for ahead in [10_000, 200_000, 1_000_000, 5_000_000] {
                        for beside in [3_000, -3_000, 37_000, 99_000, 150_000, -400_000, 1_200_000] {
                            // `ahead` along the run and `beside` square to it, on the 45° run per axis.
                            let to = Point {
                                x_nm: last.x_nm + direction.0 * ahead - direction.1 * beside,
                                y_nm: last.y_nm + direction.1 * ahead + direction.0 * beside,
                            };
                            let case = format!("radius {radius}, flipped {flipped}, ahead {ahead}, beside {beside}");
                            let (points, steps) = course_to(&fixed, &[], to, style, true);
                            let limit = along(last, direction, to) + 1e-6;
                            let end = *points.last().unwrap();
                            assert!(along(last, direction, end) <= limit, "{case}: the end {end:?} lies past the pointer {to:?}");
                            // Per axis on the 45° run, so √2 times farther from the line there.
                            let scale = ((direction.0 * direction.0 + direction.1 * direction.1) as f64).sqrt();
                            if (beside.abs() as f64) * scale < 100_000. {
                                assert!(steps.is_empty(), "{case}: a pointer that close goes straight on: {points:?}");
                            }
                            let drawn = pair_centerline(&points, &steps, 400_000, radius);
                            let drawn = drawn.unwrap_or_else(|error| panic!("{case}: {error}: {points:?} {steps:?}"));
                            for point in drawn {
                                assert!(along(last, direction, point) <= limit, "{case}: {point:?} is drawn past the pointer {to:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// The same rule for a bundle of three tracks, whose outermost tracks are two pitches apart:
    /// a pointer a few micrometres beside its line, or too close ahead for a step's bends, ends the
    /// route on its line at the pointer.
    #[test]
    fn a_track_group_never_runs_past_a_free_pointer() {
        let sizes = Sizes { pitch_nm: 400_000, span_nm: 800_000, radius_nm: 500_000 };
        let style = Style { bend: Bend::default(), offset: true, sizes };
        let fixed = [p(0, 0), p(0, -2_540_000)];
        for (to, end) in
            [(p(3_000, -3_810_000), p(0, -3_810_000)), (p(-5_000, -2_600_000), p(0, -2_600_000)), (p(635_000, -3_000_000), p(0, -3_000_000))]
        {
            let (points, steps) = course_to(&fixed, &[], to, style, true);
            assert_eq!((points[2..].to_vec(), steps), (vec![end], vec![]), "pointer {to:?}");
        }
        let needed = step_ahead(635_000, sizes.span_nm, sizes.radius_nm);
        let to = p(635_000, -2_540_000 - needed - 10);
        let (points, steps) = course_to(&fixed, &[], to, style, true);
        assert_eq!((points[2], steps.len()), (to, 1), "with room the step ends at the pointer");
        let drawn = pair_centerline(&points, &steps, sizes.span_nm, sizes.radius_nm).unwrap();
        assert!(drawn.iter().all(|point| point.y_nm >= to.y_nm), "{drawn:?}");
    }

    /// GUI regression (#85): the start midpoint 37 µm off a 0.127 mm grid with a vertex clicked
    /// on the board grid above it. The old construction left a 37 µm 45° sliver at that vertex,
    /// so turning 90° to the right reversed the centerline. Settled, it runs straight up, then
    /// right, and passes the command's turn check.
    #[test]
    fn a_near_miss_vertex_does_not_reverse_the_centerline() {
        let start = p(37_000, 21_000);
        let sizes = Sizes { pitch_nm: 450_000, span_nm: 450_000, radius_nm: 0 };
        let fixed = centerline_to(&[start], p(0, -2_519_000), Bend::default(), sizes);
        assert_eq!(fixed, vec![start, p(37_000, -2_519_000)]);
        let line = centerline_to(&fixed, p(5_080_000, -2_519_000), Bend::default(), sizes);
        assert_eq!(line, vec![start, p(37_000, -2_519_000), p(5_080_000, -2_519_000)]);
        for triple in line.windows(3) {
            let (a, b) = (
                (triple[1].x_nm - triple[0].x_nm, triple[1].y_nm - triple[0].y_nm),
                (triple[2].x_nm - triple[1].x_nm, triple[2].y_nm - triple[1].y_nm),
            );
            assert!(a.0 * b.0 + a.1 * b.1 >= 0, "no turn sharper than 90°: {line:?}");
        }
    }

    /// After a via pair the route runs straight on: a point beside the line moves onto it, also with
    /// sharp corners, while a bend farther on is taken in the leg order that allows it.
    #[test]
    fn a_route_runs_straight_on_from_a_via_pair() {
        let fixed = [p(0, 0), p(5_000_000, 0)];
        let style = Style { bend: Bend::default(), offset: false, sizes: sizes(0) };
        let south = p(5_400_000, 3_000_000);
        assert_eq!(course_to(&fixed, &[], south, style, true).0.last(), Some(&south), "without a via pair any turn is free");
        for flipped in [false, true] {
            let style = Style { bend: Bend { flipped, ..style.bend }, ..style };
            let points = course_from_via(&fixed, &[], p(9_000_000, 2_000_000), style, true).0;
            assert_eq!(points[1..], [p(5_000_000, 0), p(7_000_000, 0), p(9_000_000, 2_000_000)], "flipped {flipped}");
            assert_eq!(course_from_via(&fixed, &[], south, style, true).0[1..], [p(5_000_000, 0), p(5_400_000, 0)], "flipped {flipped}");
        }
        assert_eq!(course_from_via(&fixed, &[], south, style, false).0.last(), Some(&south), "end pads stay where they are");
        // A step that would bend at the via pair bends at its far end instead.
        for flipped in [false, true] {
            let style = Style { bend: Bend { flipped, ..style.bend }, offset: true, ..style };
            let steps = course_from_via(&fixed, &[], p(9_000_000, 1_000_000), style, true).1;
            assert_eq!(steps, [SidewaysStep { at: 1, early: false }], "flipped {flipped}");
        }
    }

    #[test]
    fn late_sharp_step_enters_the_vias_diagonally() {
        let line = [p(0, 0), p(5_000_000, 0), p(9_000_000, 1_000_000)];
        let (x, y) = incoming(&line, &[SidewaysStep { at: 1, early: false }], sizes(0)).unwrap();
        assert!(x > 0. && (x - y).abs() < 1e-9);
    }

    /// With offset on, the route leaves a via pair entered diagonally by a late sharp step along that
    /// diagonal, not along the run before the step: the command refuses a turn at the vias.
    #[test]
    fn an_offset_route_leaves_the_vias_along_the_diagonal_it_arrived_on() {
        let line = [p(0, 0), p(5_000_000, 0), p(9_000_000, 1_000_000)];
        let arrived = [SidewaysStep { at: 1, early: false }];
        for flipped in [false, true] {
            let style = Style { bend: Bend { flipped, ..Bend::default() }, offset: true, sizes: sizes(0) };
            let (points, steps) = course_from_via(&line, &arrived, p(14_000_000, 5_000_000), style, true);
            let drawn = pair_centerline(&points, &steps, style.sizes.span_nm, 0).unwrap();
            let at = drawn.iter().position(|point| *point == line[2]).unwrap();
            let next = drawn[at + 1];
            let (x, y) = (next.x_nm - line[2].x_nm, next.y_nm - line[2].y_nm);
            assert!(x > 0 && x == y, "flipped {flipped}: leaves towards {next:?}");
        }
    }
}
