//! Straighten existing routes: remove corners and detours between the points a route must keep.
//!
//! A route is one chain of same-width segments on one layer, as [`super::chains`] resolves it.
//! Its fixed points are its two ends and every pad, via, branch, locked track or circular track
//! it touches in between. Between two fixed points the planner joins two of the route's own corners with at
//! most one straight and one 45° leg, and keeps the result when it is shorter, or as short with
//! fewer corners, and clear of everything else. It repeats over all selected routes until none
//! can improve, or for at most [`MAX_ROUNDS`] passes. Running the command again then changes
//! nothing, unless the cap stopped a long chain of routes that each waited for the next to move.
//!
//! Other nets and parts never move. When new copper crosses a zone, the zones are filled with it
//! and a route that would separate pads or vias the copper joined before stays as it is. Locked tracks, differential pairs and length-matched nets
//! are left alone and reported.
use super::{
    chains::{Chain, Chains},
    host_fill::HostFill,
    merge::PreparedMerge,
    *,
};
use crate::board::local_nets::LocalNets;
use crate::board::{
    arc::Direction,
    class_rules::{PairRules, zone_clearance_rules},
    clearance::{ClearanceQuery, ObjectKind, index::Tree},
    drc::Outline,
    fill::Fill,
    footprint_rule_area::Restriction,
    route::elbow,
    route_length::signal_path::PlacedFootprints,
    view::BoardTarget,
    work::yield_unit,
};
use crate::nets::ClassTarget;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Remove needless corners and detours of selected tracks or of one net, in one undo step.
pub const STRAIGHTEN_TRACKS: &str = "pcb.straighten_tracks";

/// A straighten has no relation review, so it cannot accept a relation loss or remap.
pub(super) const WOULD_LOSE: &str = "Straightening these tracks would lose board relation references. \
    Delete the relations listed in the details, straighten the tracks, then add them again.";
pub(super) const REMAP_REQUIRED: &str = "Straightening these tracks changes references that board relations pin. \
    Delete the relations listed in the details, straighten the tracks, then add them again.";

/// Lengths closer than this count as equal, so a rounded 45° corner is not a detour.
const SAME_LENGTH_NM: f64 = 2.;
/// Rounds over all selected routes. Each round only shortens routes or drops corners, and a
/// later round is only needed where one route made room for another.
const MAX_ROUNDS: usize = 16;
/// Added to a zone's clearance when asking whether a path changes its fill; more than the fill
/// itself adds. A larger value only fills zones that did not change.
const FILL_RESERVE_NM: i64 = 1_000;

/// One segment of a route's current shape.
#[derive(Clone, Copy, Debug)]
struct Leg {
    /// The original segment this leg is part of, or that a new leg takes its record from.
    source: usize,
    /// Whether the leg differs from the copper on the board.
    new: bool,
    /// Whether the leg may be replaced: its segment was selected and holds no contact that only
    /// this exact leg keeps.
    free: bool,
}

/// One route while it is being straightened. `points` has one more entry than `legs`.
struct Route {
    /// The chain's key in [`Chains::units`].
    unit: usize,
    /// The chain without the contact points that its ends already hold.
    chain: Chain,
    points: Vec<Point>,
    /// Points that must stay: ends and contacts.
    fixed: Vec<bool>,
    legs: Vec<Leg>,
    changed: bool,
    /// The box around `points`, for a quick look at whether other copper is near.
    bounds: [Point; 2],
}

impl Route {
    /// Lay out a chain from end to end, with a point at every contact partway along a segment.
    fn new(chains: &Chains, unit: usize, selected: &BTreeSet<usize>) -> Option<Self> {
        let chain = chains.units.get(&unit)?.held_by_ends();
        let mut route =
            Self { unit, chain, points: Vec::new(), fixed: Vec::new(), legs: Vec::new(), changed: false, bounds: [Point { x_nm: 0, y_nm: 0 }; 2] };
        let chain = &route.chain;
        for (position, &(source, reverse)) in chain.members.iter().enumerate() {
            let track = &chains.tracks[&source];
            let (a, b) = if reverse { (track.end, track.start) } else { (track.start, track.end) };
            let mut free = selected.contains(&source) && !chain.pins_leg(a, b);
            let start = position as f64;
            let mut contacts: Vec<_> =
                chain.anchors.iter().filter(|anchor| anchor.protected && anchor.order > start && anchor.order < start + 1.).collect();
            contacts.sort_by(|a, b| a.order.total_cmp(&b.order));
            // A contact between whole nanometres cannot become a point of the route.
            free &= contacts.iter().all(|anchor| cross(a, b, anchor.point) == 0);
            if route.points.is_empty() {
                route.points.push(a);
                route.fixed.push(true);
            }
            let between = if free { contacts.iter().map(|anchor| anchor.point).filter(|&at| at != a && at != b).collect() } else { Vec::new() };
            for (at, fixed) in between.into_iter().map(|at| (at, true)).chain([(b, false)]) {
                if route.points.last() == Some(&at) {
                    continue;
                }
                route.points.push(at);
                route.fixed.push(fixed);
                route.legs.push(Leg { source, new: false, free });
            }
        }
        for anchor in chain.anchors.iter().filter(|anchor| anchor.protected) {
            for (at, fixed) in route.points.iter().zip(&mut route.fixed) {
                *fixed |= *at == anchor.point;
            }
        }
        if let Some(last) = route.fixed.last_mut() {
            *last = true;
        }
        route.bounds = bounds(&route.points);
        (!route.legs.is_empty()).then_some(route)
    }

    /// Whether a contact or the end of the route holds this point. Nothing moved there, so other
    /// copper that touches the route at it already did so before.
    fn holds(&self, at: Point) -> bool {
        self.points.iter().zip(&self.fixed).any(|(&point, &fixed)| fixed && point == at)
    }
}

/// Twice the signed area of `a`, `b`, `c`; zero when they lie on one line.
fn cross(a: Point, b: Point, c: Point) -> i128 {
    let d = |p: Point, q: Point| (i128::from(q.x_nm) - i128::from(p.x_nm), i128::from(q.y_nm) - i128::from(p.y_nm));
    let ((ux, uy), (vx, vy)) = (d(a, b), d(a, c));
    ux * vy - uy * vx
}

/// The scalar product of the directions `a` to `b` and `c` to `d`.
fn dot(a: Point, b: Point, c: Point, d: Point) -> f64 {
    (b.x_nm - a.x_nm) as f64 * (d.x_nm - c.x_nm) as f64 + (b.y_nm - a.y_nm) as f64 * (d.y_nm - c.y_nm) as f64
}

/// The length of a path in nanometres.
fn length(points: &[Point]) -> f64 {
    points.windows(2).map(|p| ((p[1].x_nm - p[0].x_nm) as f64).hypot((p[1].y_nm - p[0].y_nm) as f64)).sum()
}

/// The smallest box around `points`, as its least and greatest coordinates.
fn bounds(points: &[Point]) -> [Point; 2] {
    let first = points.first().copied().unwrap_or(Point { x_nm: 0, y_nm: 0 });
    points.iter().fold([first; 2], |[low, high], at| {
        [Point { x_nm: low.x_nm.min(at.x_nm), y_nm: low.y_nm.min(at.y_nm) }, Point { x_nm: high.x_nm.max(at.x_nm), y_nm: high.y_nm.max(at.y_nm) }]
    })
}

/// Whether two boxes are farther apart than `reach` along either axis.
fn apart(a: [Point; 2], b: [Point; 2], reach: f64) -> bool {
    let gap = |low: i64, high: i64| (low - high) as f64 > reach;
    gap(a[0].x_nm, b[1].x_nm) || gap(b[0].x_nm, a[1].x_nm) || gap(a[0].y_nm, b[1].y_nm) || gap(b[0].y_nm, a[1].y_nm)
}

/// Whether two segments of one net may touch: they share a point that ends `leg` and was already
/// part of the route, and leave it at 45° or more, so neither runs along the other.
fn joins_openly(route: &Route, leg: [Point; 2], other: [Point; 2]) -> bool {
    [(leg[0], leg[1]), (leg[1], leg[0])].into_iter().filter(|&(at, _)| route.holds(at)).any(|(at, away)| {
        let on = cross(other[0], other[1], at) == 0 && dot(at, other[0], at, other[1]) <= 0.;
        on && other.into_iter().filter(|&end| end != at).all(|end| {
            let reach = length(&[at, away]) * length(&[at, end]);
            dot(at, away, at, end) <= reach * (std::f64::consts::FRAC_1_SQRT_2 + 1e-6)
        })
    })
}

/// Whether a new leg of half-width `radius` may touch a circular track of its net. As
/// [`joins_openly`] asks for a straight track, the leg ends on a point that was already part of
/// the route, here the start or the end of the arc, and leaves it at 45° or more from the arc.
/// The leg stays out of reach of the arc's other end, and past the joint it stays off the arc's
/// copper, so it cannot reach a small arc's far end, cross the arc farther along or move the
/// contact along it.
fn joins_arc_end(route: &Route, leg: [Point; 2], arc: &ArcGeometry, radius: f64) -> bool {
    let (center_x, center_y) = arc.center();
    [(leg[0], leg[1]), (leg[1], leg[0])].into_iter().filter(|&(at, _)| route.holds(at)).any(|(at, away)| {
        let (radial_x, radial_y) = (at.x_nm as f64 - center_x, at.y_nm as f64 - center_y);
        // The way the arc runs at this point, from its start to its end.
        let forward = if arc.direction() == Direction::Clockwise { (-radial_y, radial_x) } else { (radial_y, -radial_x) };
        let (into_x, into_y) = if at == arc.start_point() {
            forward
        } else if at == arc.end_point() {
            (-forward.0, -forward.1)
        } else {
            return false;
        };
        let (dx, dy) = ((away.x_nm - at.x_nm) as f64, (away.y_nm - at.y_nm) as f64);
        let span = dx.hypot(dy);
        if dx * into_x + dy * into_y > span * into_x.hypot(into_y) * (std::f64::consts::FRAC_1_SQRT_2 + 1e-6) {
            return false;
        }
        // An arc that is small against the track widths can end within reach of the leg next to
        // the joint. That is a second contact, which the check past the joint does not see.
        let far = if at == arc.start_point() { arc.end_point() } else { arc.start_point() };
        if crate::board::geometry::point_distance(far, at, away) <= arc.half_width() + radius {
            return false;
        }
        // Two straight tracks that part at 45° or more are clear of each other past this length.
        // Whatever the leg touches of the arc beyond it is a second contact.
        let past = (arc.half_width() + radius) * std::f64::consts::SQRT_2 + 1.;
        let from = Point { x_nm: (at.x_nm as f64 + dx * past / span).round() as i64, y_nm: (at.y_nm as f64 + dy * past / span).round() as i64 };
        span <= past || !arc.touches_segment_radius(from, away, radius)
    })
}

/// A copper zone that its net's state lets fill.
struct Area {
    /// Its position in [`BoardView::zones`].
    zone: usize,
    /// The accepted nets its copper belongs to; none when no accepted net is left of its net.
    nets: Vec<usize>,
    /// The outline and the holes, as lines without width.
    edges: Vec<PadContour>,
    /// Persistent clearance floor and class IDs from the zone's net, matching refill. `None` when
    /// those rules could not be resolved, so [`Scene::changes_a_fill`] conservatively compares fills.
    spacing: Option<(i64, Vec<Uuid>)>,
}

/// The routes' surroundings: the board as saved, with the changed routes in their new shape.
struct Scene<'a> {
    query: &'a ClearanceQuery,
    chains: &'a Chains,
    outline: Outline,
    rules: crate::board::rules::Values,
    pairs: PairRules,
    zones: Vec<Area>,
    view: BoardView<'a>,
    placed: Placed,
}

/// The routes by layer and place, to find the few near a new leg. A new path stays within the box
/// of the two points it joins, so a route never leaves the box it is listed with.
#[derive(Default)]
struct Placed {
    layers: BTreeMap<Uuid, (Vec<usize>, Tree)>,
    /// The widest track and the board query's conservative clearance bound.
    width_nm: i64,
    clearance_nm: i64,
}

impl Placed {
    /// Index each route by its layer and the box around its original points, and record the
    /// widest track and the query's clearance bound. [`Self::near`] widens its search by
    /// those two, so the index holds while every new path stays within the box of the points it
    /// joins; a change that lets a shortcut leave that box, or widen a track, needs a new index.
    fn new(routes: &[Route], chains: &Chains, query: &ClearanceQuery) -> Self {
        // A class pair can require more space than either route alone. Scene::allows checks
        // the exact pair after the index has returned every potentially close route.
        let mut placed = Self { clearance_nm: query.authority().clearance_nm(), ..Self::default() };
        let mut boxes: BTreeMap<Uuid, (Vec<usize>, Vec<[f64; 4]>)> = BTreeMap::new();
        for (index, route) in routes.iter().enumerate() {
            let Some(&Leg { source, .. }) = route.legs.first() else { continue };
            let track = &chains.tracks[&source];
            placed.width_nm = placed.width_nm.max(track.width_nm);
            let (indices, bounds) = boxes.entry(track.layer).or_default();
            indices.push(index);
            bounds.push(flat(route.bounds));
        }
        placed.layers = boxes.into_iter().map(|(layer, (indices, bounds))| (layer, (indices, Tree::new(bounds)))).collect();
        placed
    }

    /// The routes on `layer` whose copper can come within clearance of a track of `width_nm`
    /// along the diagonal of `around`, and possibly others.
    fn near(&self, layer: Uuid, around: [Point; 2], width_nm: i64) -> Vec<usize> {
        let Some((indices, tree)) = self.layers.get(&layer) else { return Vec::new() };
        let reach = (width_nm + self.width_nm) as f64 / 2. + self.clearance_nm as f64;
        tree.candidates(flat(around), reach).into_iter().map(|at| indices[at]).collect()
    }
}

/// A box as the coordinates that [`Tree`] takes.
fn flat([low, high]: [Point; 2]) -> [f64; 4] {
    [low.x_nm as f64, low.y_nm as f64, high.x_nm as f64, high.y_nm as f64]
}

impl Scene<'_> {
    /// Whether a new leg of `routes[index]` keeps its clearances and joins no copper that the
    /// route did not touch before.
    async fn allows(
        &self,
        routes: &[Route],
        changed: &BTreeMap<usize, usize>,
        index: usize,
        source: usize,
        leg: [Point; 2],
    ) -> Result<bool, CommandError> {
        yield_unit().await;
        let track = &self.chains.tracks[&source];
        let contour = PadContour::capsule(leg[0], leg[1], track.width_nm as f64 / 2.);
        let layers = [track.layer];
        if self.query.authority().restricted_area(&contour, &layers, Restriction::Tracks, &self.query.objects()[source].intended_nets)?.is_some() {
            return Ok(false);
        }
        let route = &routes[index];
        let unit = route.unit;
        let contacts = &self.chains.units[&unit].contacts;
        let nets = &self.query.objects()[source].intended_nets;
        // Routes that already changed are no longer where the board query has them. They are left
        // out before the probe combines the nets it touches, so they cannot look like a short.
        let moved = |index: usize| {
            let owner = self.chains.owner[index];
            self.chains.tracks.contains_key(&index) && (owner == unit || changed.contains_key(&owner))
        };
        let probe = self.query.probe_membership_excluding(&contour, &layers, nets, moved)?;
        // The edge clearance is the net class's when it has one, as in DRC.
        let edge_clearance = probe.probe_rules.as_ref().map_or(self.rules, |applied| applied.hard_values(self.rules)).edge_clearance_nm;
        if !self.outline.allows_copper(&contour, edge_clearance) {
            return Ok(false);
        }
        for decision in probe.decisions {
            let is_track = self.chains.tracks.get(&decision.second);
            let object = &self.query.objects()[decision.second];
            // Copper without a net is never exempt from clearance, not even to the copper it
            // already joins; that contact may stay.
            let joined = decision.touches && contacts.contains(&object.name);
            if decision.conflicting_nets || (decision.clearance_violation && !joined) {
                return Ok(false);
            }
            let keeps = match (is_track, object.contour.arc_geometry()) {
                (Some(other), _) => joined && joins_openly(route, leg, [other.start, other.end]),
                (None, Some(arc)) if object.kind == ObjectKind::Track => joined && joins_arc_end(route, leg, arc, track.width_nm as f64 / 2.),
                (None, _) => object.kind != ObjectKind::Track && contacts.contains(&object.name),
            };
            if decision.touches && !keeps {
                return Ok(false);
            }
        }
        // The changed routes count where they are now.
        let reach = track.width_nm as f64 / 2.;
        let around = bounds(&leg);
        for (count, at) in self.placed.near(track.layer, around, track.width_nm).into_iter().enumerate() {
            if count % 256 == 255 {
                yield_unit().await;
            }
            let other = routes[at].unit;
            if other == unit || !routes[at].changed {
                continue;
            }
            let Some(&(member, _)) = self.chains.units[&other].members.first() else { continue };
            let record = &self.chains.tracks[&member];
            let theirs = &self.query.objects()[member].intended_nets;
            let clearance = self.query.membership_clearance(nets, theirs) as f64;
            let wide = reach + record.width_nm as f64 / 2. + clearance;
            if apart(around, routes[at].bounds, wide) {
                continue;
            }
            let same = !nets.is_empty() && nets == theirs;
            // As for stationary copper: a contact from before may stay, also without a net.
            let met = nets == theirs && self.chains.contact(unit, other);
            for pair in routes[at].points.windows(2).filter(|pair| !apart(around, bounds(pair), wide)) {
                let gap = contour.gap(&PadContour::capsule(pair[0], pair[1], record.width_nm as f64 / 2.));
                let close = gap <= 0. || (!same && gap < clearance);
                if close && !(gap <= 0. && met && joins_openly(route, leg, [pair[0], pair[1]])) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Whether this copper touches the outline or the area of a zone of its own net. Copper of
    /// other nets can divide such a zone, and then this route can be what joins the parts.
    fn reaches_own_zone(&self, source: usize, points: &[Point]) -> bool {
        let nets = &self.query.objects()[source].intended_nets;
        self.zones.iter().filter(|area| area.nets.iter().any(|net| nets.contains(net))).any(|area| self.reaches(area, source, points, 0))
    }

    /// Whether a path in the layer and width of `source` comes within `margin_nm` of a zone's area.
    fn reaches(&self, area: &Area, source: usize, points: &[Point], margin_nm: i64) -> bool {
        let track = &self.chains.tracks[&source];
        let zone = &self.view.zones()[area.zone];
        zone.layers.contains(&track.layer)
            && (points.iter().any(|&at| zone.contains(at))
                || points.windows(2).any(|leg| {
                    let contour = PadContour::capsule(leg[0], leg[1], track.width_nm as f64 / 2. + margin_nm as f64);
                    area.edges.iter().any(|edge| contour.gap(edge) <= 0.)
                }))
    }

    /// Whether a changed route can change the fill of any zone, with its new legs or with the copper
    /// that they replace: a zone that the old route held back can grow and cut a lower-priority one.
    fn changes_a_fill(&self, route: &Route) -> bool {
        let reaches_any = |source: usize, ends: &[Point]| {
            let object = &self.query.objects()[source];
            let nets = &object.intended_nets;
            let track_classes = self.query.membership_classes(nets);
            let track_clearance = self.query.membership_clearance(nets, &[]).max(object.local_clearance_nm);
            self.zones.iter().any(|area| {
                let Some((clearance_nm, zone_classes)) = &area.spacing else { return true };
                let margin = (*clearance_nm)
                    .max(self.pairs.between(zone_classes, &track_classes, track_clearance))
                    .max(self.query.membership_clearance(nets, &area.nets))
                    + FILL_RESERVE_NM;
                self.reaches(area, source, ends, margin)
            })
        };
        let mut kept: BTreeMap<usize, f64> = BTreeMap::new();
        for (leg, ends) in route.legs.iter().zip(route.points.windows(2)) {
            if !leg.new {
                *kept.entry(leg.source).or_default() += length(ends);
            } else if reaches_any(leg.source, ends) {
                return true;
            }
        }
        route.chain.members.iter().any(|(source, _)| {
            let track = &self.chains.tracks[source];
            let ends = [track.start, track.end];
            length(&ends) > kept.get(source).copied().unwrap_or(0.) + SAME_LENGTH_NM && reaches_any(*source, &ends)
        })
    }

    /// Try to replace the points `from..=to` of one route with a shorter or plainer path.
    async fn improve(
        &self,
        routes: &[Route],
        changed: &BTreeMap<usize, usize>,
        index: usize,
        (from, to): (usize, usize),
    ) -> Result<Option<Vec<Point>>, CommandError> {
        let route = &routes[index];
        let old = &route.points[from..=to];
        let old_length = length(old);
        let source = route.legs[from].source;
        for flipped in [false, true] {
            let path = elbow(old[0], old[old.len() - 1], crate::board::route::Posture::Diagonal, flipped);
            let saved = old_length - length(&path);
            if path.len() < 2 || path == old || saved < -SAME_LENGTH_NM || (saved <= SAME_LENGTH_NM && path.len() >= old.len()) {
                continue;
            }
            let mut points = route.points[..from].to_vec();
            points.extend_from_slice(&path);
            points.extend_from_slice(&route.points[to + 1..]);
            // No turn sharper than 90° where the new path meets the rest, unless it was there
            // already. The new path itself turns by 45° at most.
            let sharp =
                |points: &[Point], at: usize| at > 0 && at + 1 < points.len() && dot(points[at - 1], points[at], points[at], points[at + 1]) < 0.;
            let end = from + path.len() - 1;
            let sharper = (sharp(&points, from) && !sharp(&route.points, from)) || (sharp(&points, end) && !sharp(&route.points, to));
            if sharper || self.reaches_own_zone(source, &path) {
                continue;
            }
            let mut clear = true;
            for leg in path.windows(2) {
                clear = self.allows(routes, changed, index, source, [leg[0], leg[1]]).await?;
                if !clear {
                    break;
                }
            }
            if clear && self.chains.legal_path(self.query, &route.chain, &points, false).await {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }
}

/// Improve one route until no pair of its corners can be joined better. Returns whether it changed.
async fn straighten(scene: &Scene<'_>, routes: &mut [Route], changed: &mut BTreeMap<usize, usize>, index: usize) -> Result<bool, CommandError> {
    let mut any = false;
    let mut from = 0;
    while from + 2 < routes[index].points.len() {
        let route = &routes[index];
        // Only free legs, and no fixed point between the two ends.
        let mut reach = from;
        while reach < route.legs.len() && route.legs[reach].free && (reach == from || !route.fixed[reach]) {
            reach += 1;
        }
        let mut found = None;
        for to in (from + 2..=reach).rev() {
            // Most pairs are refused before any check that yields, so a long route stays cancellable.
            yield_unit().await;
            if let Some(path) = scene.improve(routes, changed, index, (from, to)).await? {
                found = Some((to, path));
                break;
            }
        }
        let Some((to, path)) = found else {
            from += 1;
            continue;
        };
        let route = &mut routes[index];
        let source = route.legs[from].source;
        let (inner, legs) = (path.len() - 2, path.len() - 1);
        route.points.splice(from + 1..to, path[1..=inner].iter().copied());
        route.fixed.splice(from + 1..to, std::iter::repeat_n(false, inner));
        route.legs.splice(from..to, std::iter::repeat_n(Leg { source, new: true, free: true }, legs));
        route.changed = true;
        route.bounds = bounds(&route.points);
        changed.insert(route.unit, index);
        any = true;
        // An earlier corner may now reach farther.
        from = 0;
    }
    Ok(any)
}

/// Why a selected track stays as it is. The name is stable for command callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Skip {
    Locked,
    DifferentialPair,
    LengthMatched,
    /// The track touches a zone of its own net.
    OwnZone,
    /// With the shorter route, the zones would no longer join what they joined before.
    DividesZone,
    /// The track is part of a loop or of a route too long to check.
    Unsupported,
    /// The route's segments carry different board-local net assignments, which one shorter
    /// route could not all keep.
    LocalNets,
}

impl Skip {
    /// The stable reason in the report.
    const fn reason(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::DifferentialPair => "differential_pair",
            Self::LengthMatched => "length_matched",
            Self::OwnZone => "own_zone",
            Self::DividesZone => "divides_zone",
            Self::Unsupported => "unsupported_route",
            Self::LocalNets => "local_nets",
        }
    }
}

/// The accepted board nets that hold copper of each persistent net.
pub(super) struct Accepted(BTreeMap<Uuid, BTreeSet<usize>>);

impl Accepted {
    /// Match nets by the pins they share, so a net stays known while a schematic change to it waits
    /// for Update PCB. A net can then have several accepted nets, or none.
    pub(super) fn new(project: &Project) -> Result<Self, CommandError> {
        let mut nets: BTreeMap<Uuid, BTreeSet<usize>> = BTreeMap::new();
        if let Some(baseline) = &project.board.baseline {
            let current = project.persistent_terminal_nets()?;
            for ((component, pin), index) in baseline.terminal_net_index() {
                if let Some(&net) = current.get(&(component, pin.to_owned())) {
                    nets.entry(net).or_default().insert(index);
                }
            }
        }
        for (net, index) in project.board_intent_memberships().ids {
            nets.entry(net).or_default().insert(index);
        }
        Ok(Self(nets))
    }

    /// Every accepted net index of `net`; empty when it has no copper on the board.
    pub(super) fn of(&self, project: &Project, view: BoardView<'_>, net: Uuid) -> Vec<usize> {
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
        let resolved = crate::board::power::resolve_net_membership(project, view, &target).ok().map(|(membership, _)| membership);
        let mut nets = self.0.get(&net).cloned().unwrap_or_default();
        nets.extend(resolved);
        nets.into_iter().collect()
    }
}

/// The nets a length rule or a pair depends on, by membership index.
#[derive(Default)]
pub(super) struct Reserved {
    pairs: BTreeSet<usize>,
    matched: BTreeSet<usize>,
}

impl Reserved {
    /// Protect the same pair and length constraints during track cleanup edits.
    pub(super) fn for_cleanup(project: &Project, view: BoardView<'_>, query: &ClearanceQuery) -> Result<Self, CommandError> {
        if project.differential_pairs().is_empty() && project.board.matching_groups.is_empty() {
            return Ok(Self::default());
        }
        Self::new(project, view, query, &Accepted::new(project)?)
    }

    /// Stable exclusion reason for a protected track.
    pub(super) fn reason(&self, object: &crate::board::clearance::Object) -> Option<&'static str> {
        self.skip(object).map(Skip::reason)
    }

    /// Resolve the board's differential pairs and matching groups. A net that no longer exists
    /// has no copper to protect and is passed over.
    ///
    /// # Errors
    /// `Unavailable` naming the group when a signal path in it can no longer be followed, because an
    /// end pad is gone or no series parts join the pads. Its copper is then unknown, so nothing on
    /// the board can be straightened safely.
    pub(super) fn new(project: &Project, view: BoardView<'_>, query: &ClearanceQuery, accepted: &Accepted) -> Result<Self, CommandError> {
        use crate::board::matching_groups::Member;
        let membership = |net: Uuid| accepted.of(project, view, net);
        let mut reserved = Self::default();
        reserved.pairs.extend(project.differential_pairs().iter().flat_map(|pair| [pair.positive, pair.negative]).flat_map(membership));
        // Each distinct member once, with the name of the first group that holds it.
        let mut members: BTreeMap<Member, &str> = BTreeMap::new();
        for group in project.board.matching_groups.iter() {
            for member in &group.members {
                members.entry(*member).or_insert(&group.name);
            }
        }
        let paths = members.keys().any(|member| matches!(member, Member::Path { .. }));
        let footprints = paths.then(|| PlacedFootprints::new(view));
        for (member, group) in members {
            match member {
                Member::Net { net } => reserved.matched.extend(membership(net)),
                Member::Path { from, to } => {
                    let (from, to) = (from.geometry_name(), to.geometry_name());
                    let ends = query.objects().iter().filter(|object| object.name == from || object.name == to);
                    reserved.matched.extend(ends.flat_map(|object| object.intended_nets.iter().copied()));
                    // Also when the board no longer settles which chain the path takes.
                    let Some(placed) = &footprints else { continue };
                    reserved.matched.extend(placed.chain_nets(&from, &to).map_err(|error| {
                        CommandError::Unavailable(format!(
                            "Matching group {group} has a signal path from {from} to {to} that can no longer be followed, so its tracks can't be protected. Update or remove the group first. {error}"
                        ))
                    })?);
                }
                // A pair's nets are already kept as differential-pair copper above.
                Member::Pair { .. } => {}
            }
        }
        Ok(reserved)
    }

    /// Why copper of these nets must keep its shape, if it must.
    pub(super) fn skip(&self, object: &crate::board::clearance::Object) -> Option<Skip> {
        if object.intended_nets.iter().any(|net| self.pairs.contains(net)) {
            return Some(Skip::DifferentialPair);
        }
        object.intended_nets.iter().any(|net| self.matched.contains(net)).then_some(Skip::LengthMatched)
    }
}

/// The tracks a request addresses: an explicit list, or every track of one net.
///
/// A persistent net `target` of this project takes the board copper accepted for it, so a net
/// whose schematic change waits for Update PCB is addressed as its selected tracks would be.
/// A target that resolves to no copper fails as [`crate::board::power::resolve_net_membership`] does.
fn addressed(
    project: &Project,
    view: BoardView<'_>,
    query: &ClearanceQuery,
    chains: &Chains,
    accepted: &Accepted,
    params: &Value,
) -> Result<BTreeSet<usize>, CommandError> {
    match (params.get("tracks"), params.get("target")) {
        (Some(_), None) => {
            let known = |id: &Uuid| view.tracks().binary_search_by_key(id, |track| track.id).is_ok();
            let listed = ids(params, "tracks", known)?;
            if listed.is_empty() {
                return Err(CommandError::InvalidParams("name at least one track to straighten".into()));
            }
            Ok(chains.tracks.iter().filter(|(_, track)| listed.contains(&track.id)).map(|(&index, _)| index).collect())
        }
        (None, Some(target)) => {
            let target = ClassTarget::parse(target)?;
            let resolved = crate::board::power::resolve_net_membership(project, view, &target);
            let memberships = match &target {
                ClassTarget::Persistent { project: owner, scope, net } if *owner == project.id && *scope == project.net_scope() => {
                    // Includes the resolved membership when the net resolves.
                    let accepted = accepted.of(project, view, *net);
                    if accepted.is_empty() { vec![resolved?.0] } else { accepted }
                }
                _ => vec![resolved?.0],
            };
            let on_net = |index: &usize| query.objects()[*index].intended_nets.iter().any(|net| memberships.contains(net));
            Ok(chains.tracks.keys().copied().filter(on_net).collect())
        }
        _ => Err(CommandError::InvalidParams("give either tracks or target".into())),
    }
}

/// The segments of one net's straightened routes. They are measured as they are stored, so one
/// run's result reads the same as the next run's start.
#[derive(Default)]
struct Totals(Vec<Track>);

impl Totals {
    /// Points where exactly two segments of one layer end and the direction changes. A point
    /// with more segments is a branch, not a corner.
    fn corners(&self) -> usize {
        let mut ends: BTreeMap<(Uuid, i64, i64), Vec<Point>> = BTreeMap::new();
        for track in &self.0 {
            for (at, away) in [(track.start, track.end), (track.end, track.start)] {
                ends.entry((track.layer, at.x_nm, at.y_nm)).or_default().push(away);
            }
        }
        ends.iter().filter(|&(&(_, x_nm, y_nm), away)| matches!(away[..], [a, b] if cross(a, Point { x_nm, y_nm }, b) != 0)).count()
    }

    /// The report's `before` or `after` object.
    fn value(&self) -> Value {
        let length_nm: f64 = self.0.iter().map(|track| length(&[track.start, track.end])).sum();
        json!({"length_nm": length_nm.round() as i64, "corners": self.corners(), "segments": self.0.len()})
    }
}

/// A changed route's final segments: the records that keep an original ID, and the new ones with
/// the original whose net they inherit. Originals not listed are deleted.
#[derive(Default)]
struct Records {
    kept: Vec<Track>,
    fresh: Vec<(Track, Uuid)>,
}

/// Turn a route's legs back into tracks. Untouched segments keep their record; a new leg takes
/// the ID of a segment that is gone, and a fresh ID when none is left.
fn records(chains: &Chains, route: &Route) -> Result<Records, CommandError> {
    // Join the parts of a segment that was only divided to mark a contact on it.
    let mut spans: Vec<(Leg, Point, Point)> = Vec::new();
    for (leg, ends) in route.legs.iter().zip(route.points.windows(2)) {
        match spans.last_mut() {
            Some((previous, _, end)) if !previous.new && !leg.new && previous.source == leg.source => *end = ends[1],
            _ => spans.push((*leg, ends[0], ends[1])),
        }
    }
    let members: Vec<usize> = chains.units[&route.unit].members.iter().map(|member| member.0).collect();
    let mut used: BTreeSet<usize> = spans.iter().filter(|(leg, ..)| !leg.new).map(|(leg, ..)| leg.source).collect();
    let mut claimed = BTreeSet::new();
    let mut result = Records::default();
    for (leg, start, end) in spans {
        let original = &chains.tracks[&leg.source];
        if !leg.new && claimed.insert(leg.source) {
            let reverse = dot(original.start, original.end, start, end) < 0.;
            let (start, end) = if reverse { (end, start) } else { (start, end) };
            result.kept.push(Track { start, end, ..original.clone() });
        } else if let Some(&member) = members.iter().find(|member| !used.contains(member)) {
            used.insert(member);
            result.kept.push(Track { start, end, ..chains.tracks[&member].clone() });
        } else {
            result.fresh.push((Track { id: crate::fresh_id()?, start, end, ..original.clone() }, original.id));
        }
    }
    Ok(result)
}

/// The records a plan changes, and the net totals before and after it.
struct Edit {
    /// Totals before and after for each net, keyed by its display name and then by the
    /// memberships it resolves to, so two nets of one name stay apart. Copper without a
    /// membership shares one row.
    nets: BTreeMap<(Option<String>, Vec<usize>), (Totals, Totals)>,
    removed: BTreeSet<Uuid>,
    kept: BTreeMap<Uuid, Track>,
    /// New tracks, each with the original whose net it inherits.
    fresh: Vec<(Track, Uuid)>,
    /// Kept records that take the board-local net of a removed original, because no record of
    /// their route keeps an assigned ID.
    carried: BTreeMap<Uuid, Uuid>,
}

impl Edit {
    /// Compare the planned routes with the tracks they come from.
    ///
    /// A changed route whose board-local net assignment was held only by removed segments passes
    /// it on: every new record without an assignment of its own takes it from such a segment, so
    /// the copper keeps its authored net. Routes with more than one assignment were left out when
    /// the tracks were chosen ([`Skip::LocalNets`]).
    async fn new(view: BoardView<'_>, query: &ClearanceQuery, chains: &Chains, routes: &[Route], local: &LocalNets) -> Result<Self, CommandError> {
        let mut edit = Self { nets: BTreeMap::new(), removed: BTreeSet::new(), kept: BTreeMap::new(), fresh: Vec::new(), carried: BTreeMap::new() };
        for route in routes {
            yield_unit().await;
            let members = &chains.units[&route.unit].members;
            let stored = || members.iter().map(|member| chains.tracks[&member.0].clone());
            let object = &query.objects()[route.unit];
            let (before, after) = edit.nets.entry((object.net.clone(), object.intended_nets.clone())).or_default();
            before.0.extend(stored());
            if !route.changed {
                after.0.extend(stored());
                continue;
            }
            let mut records = records(chains, route)?;
            after.0.extend(records.kept.iter().chain(records.fresh.iter().map(|(track, _)| track)).cloned());
            let carrier = members.iter().map(|member| chains.tracks[&member.0].id).find(|&id| local.copper(id).is_some());
            if let Some(carrier) = carrier
                && records.kept.iter().all(|track| local.copper(track.id).is_none())
            {
                edit.carried.extend(records.kept.iter().map(|track| (track.id, carrier)));
                for (_, original) in &mut records.fresh {
                    *original = carrier;
                }
            }
            edit.removed.extend(members.iter().map(|member| chains.tracks[&member.0].id));
            for track in records.kept {
                edit.removed.remove(&track.id);
                if view.tracks().binary_search_by_key(&track.id, |track| track.id).is_ok_and(|index| view.tracks()[index] != track) {
                    edit.kept.insert(track.id, track);
                }
            }
            edit.fresh.extend(records.fresh);
        }
        Ok(edit)
    }

    /// The project with this edit, checked as a saved board is.
    async fn applied(&self, project: &Project) -> Result<Project, CommandError> {
        let mut tracks = Vec::with_capacity(project.board.tracks.len());
        for track in &project.board.tracks {
            yield_unit().await;
            if !self.removed.contains(&track.id) {
                tracks.push(self.kept.get(&track.id).unwrap_or(track).clone());
            }
        }
        let mut origins: BTreeMap<Uuid, Uuid> = self.fresh.iter().map(|(track, original)| (track.id, *original)).collect();
        origins.extend(&self.carried);
        tracks.extend(self.fresh.iter().map(|(track, _)| track.clone()));
        let mut vias = project.board.vias.clone();
        validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
        let mut next = project.clone();
        let board = Arc::make_mut(&mut next.board);
        board.tracks = tracks;
        board.vias = vias;
        if let Some(nets) = board.local_nets.with_track_fragments(&origins) {
            board.local_nets = Arc::new(nets);
        }
        protect_locked(project, &next)?;
        Ok(next)
    }
}

/// Whether all pads and vias that `before` joins are still joined in `after`.
pub(super) fn still_joined(before: &Copper, after: &Copper) -> bool {
    let mut islands = BTreeMap::new();
    let mut keeps = |island: usize, now: Option<&usize>| now.is_some_and(|now| islands.entry(island).or_insert(*now) == now);
    before.pads.iter().all(|(pad, &island)| keeps(island, after.pads.get(pad)))
        && before.vias.iter().all(|(via, &island)| keeps(island, after.vias.get(via)))
}

/// Whether the board carries at least one zone whose net is active and therefore fills.
pub(super) fn has_active_zones(project: &Project, target: BoardTarget) -> bool {
    project.board_view(target).is_some_and(|view| view.zones().iter().any(|zone| project.zone_net_state(zone.net) == "active"))
}

/// Whether `after` joins exactly the pads and vias that `before` joins: none come apart, and no
/// two islands of `before` become one, so the change makes no new connection through a zone.
pub(super) fn same_islands(before: &Copper, after: &Copper) -> bool {
    let (mut forward, mut backward) = (BTreeMap::new(), BTreeMap::new());
    let mut keeps = |island: usize, now: Option<&usize>| {
        now.is_some_and(|&now| *forward.entry(island).or_insert(now) == now && *backward.entry(now).or_insert(island) == island)
    };
    before.pads.iter().all(|(pad, &island)| keeps(island, after.pads.get(pad)))
        && before.vias.iter().all(|(via, &island)| keeps(island, after.vias.get(via)))
}

/// The zones filled around the copper of `next`, or `None` when they cannot be filled now or then.
/// `before` keeps the current fill for the next call. `host` calculates the fills in the browser.
///
/// # Errors
/// `Unavailable` when the job is canceled, which the fill samples while it runs.
pub(super) async fn fill_before_and_after(
    project: &Arc<Project>,
    target: BoardTarget,
    next: &Arc<Project>,
    before: &mut Option<Arc<Fill>>,
    canceled: &AtomicBool,
    host: &HostFill,
    canceled_message: &str,
) -> Result<Option<Arc<Fill>>, CommandError> {
    let fill = async |board: &Arc<Project>| match host.request(board).await {
        Some(fill) => fill.ok(),
        None => crate::board::fill::compute_cancellable(board.board_view(target)?, Some(canceled), &mut |_| {}).ok(),
    };
    if before.is_none() {
        *before = match project.board_view(target).and_then(BoardView::filled_zones) {
            Some(Ok(current)) => Some(current),
            _ => fill(project).await,
        };
    }
    let after = if before.is_some() { fill(next).await } else { None };
    if canceled.load(Ordering::Acquire) {
        return Err(CommandError::Unavailable(canceled_message.into()));
    }
    Ok(after)
}

/// Whether the zones, filled around the copper of `next`, join everything they join now. A board
/// whose zones cannot be filled shows nothing, so it counts as a loss. `before` keeps the current
/// fill for the next call. `host` calculates the fills in the browser.
///
/// # Errors
/// `Unavailable` when the job is canceled, which the fill samples while it runs.
pub(super) async fn zones_still_join(
    project: &Arc<Project>,
    target: BoardTarget,
    next: &Arc<Project>,
    before: &mut Option<Arc<Fill>>,
    canceled: &AtomicBool,
    host: &HostFill,
    canceled_message: &str,
) -> Result<bool, CommandError> {
    let after = fill_before_and_after(project, target, next, before, canceled, host, canceled_message).await?;
    Ok(before.as_ref().zip(after.as_ref()).is_some_and(|(before, after)| still_joined(&before.copper, &after.copper)))
}

/// Plan the straightening of the addressed tracks on one board snapshot and, unless nothing
/// improves, build the board with the new tracks. A preview builds it too, so that it is refused
/// when applying it would be. Nothing is published here.
///
/// When new or replaced copper reaches a zone and the filled zones no longer join what they joined,
/// the routes that reach one are left alone and the rest is planned again.
///
/// # Errors
/// `InvalidParams` for a selection that names no track, `Unavailable` when protected copper can't be
/// resolved or the job is canceled, and `CapExceeded` when the report is too large.
pub(super) async fn prepare(
    project: &Arc<Project>,
    target: BoardTarget,
    query: &ClearanceQuery,
    params: &Value,
    canceled: &AtomicBool,
    host: &HostFill,
) -> Result<PreparedMerge, CommandError> {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let chains = super::chains::capture(query).await?;
    let rules = query.authority().rules().values;
    let accepted = Accepted::new(project)?;
    let pairs = PairRules::new(project);
    let mut zone_rules: BTreeMap<Uuid, Option<(i64, Vec<Uuid>)>> = BTreeMap::new();
    let mut zones = Vec::new();
    for (index, zone) in view.zones().iter().enumerate() {
        yield_unit().await;
        // A zone whose net is gone is not filled, so it connects nothing.
        if project.zone_net_state(zone.net) != "active" {
            continue;
        }
        let rings = std::iter::once(&zone.points).chain(&zone.holes);
        let edges = rings.flat_map(|ring| ring.iter().zip(ring.iter().cycle().skip(1))).map(|(a, b)| PadContour::capsule(*a, *b, 0.));
        let spacing = zone_rules
            .entry(zone.net)
            .or_insert_with(|| zone_clearance_rules(view, zone.net).ok())
            .as_ref()
            .map(|(minimum, classes)| (zone.options.clearance_nm.unwrap_or_default().max(*minimum).max(rules.clearance_nm), classes.clone()));
        zones.push(Area { zone: index, nets: accepted.of(project, view, zone.net), edges: edges.collect(), spacing });
    }
    let mut scene = Scene { query, chains: &chains, outline: view.outline_edges(), rules, pairs, zones, view, placed: Placed::default() };

    let mut skipped: BTreeMap<Skip, Vec<Uuid>> = BTreeMap::new();
    let mut selected = BTreeSet::new();
    // Whether the route `unit` holds segments assigned to different board-local nets.
    let mixed_local_nets = |unit: usize| {
        let members = chains.units.get(&unit).map_or(&[][..], |chain| &chain.members[..]);
        let local = &project.board.local_nets;
        members.iter().filter_map(|member| local.copper(chains.tracks[&member.0].id)).collect::<BTreeSet<_>>().len() > 1
    };
    let reserved = Reserved::new(project, view, query, &accepted)?;
    for index in addressed(project, view, query, &chains, &accepted, params)? {
        yield_unit().await;
        let track = &chains.tracks[&index];
        let skip = if track.locked { Some(Skip::Locked) } else { reserved.skip(&query.objects()[index]) };
        let unsupported = || chains.unsupported.contains(&index) || !chains.units.contains_key(&chains.owner[index]);
        let skip = skip.or_else(|| unsupported().then_some(Skip::Unsupported));
        let skip = skip.or_else(|| mixed_local_nets(chains.owner[index]).then_some(Skip::LocalNets));
        let skip = skip.or_else(|| scene.reaches_own_zone(index, &[track.start, track.end]).then_some(Skip::OwnZone));
        match skip {
            Some(skip) => skipped.entry(skip).or_default().push(track.id),
            None => {
                selected.insert(index);
            }
        }
    }

    let mut before = None;
    // Every pass leaves out at least one more route than the last.
    let (edit, candidate) = loop {
        let units: BTreeSet<usize> = selected.iter().map(|&index| chains.owner[index]).collect();
        let mut routes: Vec<Route> = units.into_iter().filter_map(|unit| Route::new(&chains, unit, &selected)).collect();
        scene.placed = Placed::new(&routes, &chains, query);
        let mut changed = BTreeMap::new();
        for _ in 0..MAX_ROUNDS {
            let mut any = false;
            for index in 0..routes.len() {
                any |= straighten(&scene, &mut routes, &mut changed, index).await?;
            }
            if !any {
                break;
            }
        }
        let edit = Edit::new(view, query, &chains, &routes, &project.board.local_nets).await?;
        if changed.is_empty() {
            break (edit, None);
        }
        let next = Arc::new(edit.applied(project).await?);
        let mut cutting = BTreeSet::new();
        for &index in changed.values() {
            yield_unit().await;
            if scene.changes_a_fill(&routes[index]) {
                cutting.insert(routes[index].unit);
            }
        }
        if cutting.is_empty() || zones_still_join(project, target, &next, &mut before, canceled, host, "Straightening was canceled.").await? {
            break (edit, Some(next));
        }
        let (held, left): (BTreeSet<usize>, _) = selected.into_iter().partition(|&index| cutting.contains(&chains.owner[index]));
        skipped.entry(Skip::DividesZone).or_default().extend(held.iter().map(|index| chains.tracks[index].id));
        selected = left;
    };

    let dry_run = params["dry_run"].as_bool() == Some(true);
    let rows: Vec<Value> =
        edit.nets.iter().map(|((name, _), (before, after))| json!({"name": name, "before": before.value(), "after": after.value()})).collect();
    let skipped: Vec<Value> = skipped.iter().map(|(skip, tracks)| json!({"reason": skip.reason(), "tracks": tracks})).collect();
    let mut after: Vec<Value> = edit.kept.values().map(Track::inspect).collect();
    after.extend(edit.fresh.iter().map(|(track, _)| {
        let mut record = track.inspect();
        if dry_run && let Some(fields) = record.as_object_mut() {
            // The ID is only chosen when the edit is applied.
            fields.remove("id");
        }
        record
    }));
    let fresh: Vec<Uuid> = edit.fresh.iter().map(|(track, _)| track.id).collect();
    let report = json!({
        "board": target.board,
        "dry_run": dry_run,
        "changed": candidate.is_some(),
        "nets": rows,
        "removed": edit.removed,
        "reshaped": edit.kept.keys().collect::<Vec<_>>(),
        "added": if dry_run { &[][..] } else { &fresh[..] },
        "after": after,
        "skipped": skipped,
    });
    if !super::merge::report_fits(&report, MERGE_REPORT_MAX_BYTES) {
        return Err(CommandError::CapExceeded(format!("the report would exceed {MERGE_REPORT_MAX_BYTES} bytes; straighten fewer tracks at a time")));
    }
    let mut envelope = serde_json::Map::with_capacity(2);
    envelope.insert("revision".into(), json!(query.authority().revision()));
    envelope.insert("straighten_tracks".into(), report);
    let added = if candidate.is_some() { edit.kept.keys().copied().chain(fresh).collect() } else { BTreeSet::new() };
    let candidate = candidate.map(Arc::unwrap_or_clone);
    Ok(PreparedMerge { candidate, added, report: Value::Object(envelope) })
}

impl Session {
    /// Straighten the listed tracks, or every track of the `target` net, or only report what
    /// would change on a dry run; see the module documentation. The reply carries `revision` and
    /// `straighten_tracks` with each net's length, corners and segments before and after, the
    /// changed records and the tracks left alone with the reason. With nothing to improve,
    /// revision and history stay unchanged.
    pub(crate) fn straighten_tracks(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(STRAIGHTEN_TRACKS, params)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Straightening returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Straightening returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
