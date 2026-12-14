//! Straighten existing routes: remove corners and detours between the points a route must keep.
//!
//! A route is one chain of same-width segments on one layer, as [`super::chains`] resolves it.
//! Its fixed points are its two ends and every pad, via, branch or locked track it touches in
//! between. Between two fixed points the planner joins two of the route's own corners with at
//! most one straight and one 45° leg, and keeps the result when it is shorter, or as short with
//! fewer corners, and clear of everything else. It repeats over all selected routes until none
//! can improve, so running the command again changes nothing.
//!
//! Other nets and parts never move. Locked tracks, differential pairs and length-matched nets
//! are left alone and reported.
use super::{
    chains::{Chain, Chains},
    merge::PreparedMerge,
    *,
};
use crate::board::{
    clearance::{ClearanceQuery, ObjectKind, index::Tree},
    drc::Outline,
    footprint_rule_area::Restriction,
    route::elbow,
    route_length::signal_path::PlacedFootprints,
    view::BoardTarget,
    work::yield_unit,
};
use crate::nets::ClassTarget;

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

/// The routes' surroundings: the board as saved, with the changed routes in their new shape.
struct Scene<'a> {
    query: &'a ClearanceQuery,
    chains: &'a Chains,
    outline: Outline,
    rules: crate::board::rules::Values,
    /// Outline edges of each copper zone, with its layers and net.
    zones: Vec<(Vec<Uuid>, usize, Vec<PadContour>)>,
    view: BoardView<'a>,
    placed: Placed,
}

/// The routes by layer and place, to find the few near a new leg. A new path stays within the box
/// of the two points it joins, so a route never leaves the box it is listed with.
#[derive(Default)]
struct Placed {
    layers: BTreeMap<Uuid, (Vec<usize>, Tree)>,
    /// The widest track and the largest clearance of any route.
    width_nm: i64,
    clearance_nm: i64,
}

impl Placed {
    fn new(routes: &[Route], chains: &Chains, query: &ClearanceQuery) -> Self {
        let mut placed = Self::default();
        let mut boxes: BTreeMap<Uuid, (Vec<usize>, Vec<[f64; 4]>)> = BTreeMap::new();
        for (index, route) in routes.iter().enumerate() {
            let Some(&Leg { source, .. }) = route.legs.first() else { continue };
            let track = &chains.tracks[&source];
            let nets = &query.objects()[source].intended_nets;
            placed.width_nm = placed.width_nm.max(track.width_nm);
            // The clearance between two nets is the larger of their own.
            placed.clearance_nm = placed.clearance_nm.max(query.membership_clearance(nets, nets));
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
            let keeps = match is_track {
                Some(other) => joined && joins_openly(route, leg, [other.start, other.end]),
                None => object.kind != ObjectKind::Track && contacts.contains(&object.name),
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
            let met = same && self.chains.contact(unit, other);
            for pair in routes[at].points.windows(2).filter(|pair| !apart(around, bounds(pair), wide)) {
                let gap = contour.gap(&PadContour::capsule(pair[0], pair[1], record.width_nm as f64 / 2.));
                if if same { gap <= 0. && !(met && joins_openly(route, leg, [pair[0], pair[1]])) } else { gap <= 0. || gap < clearance } {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Whether this copper touches the outline or the area of a zone of its own net. Copper of
    /// other nets can divide such a zone, and then this route can be what joins the parts.
    fn reaches_own_zone(&self, source: usize, points: &[Point]) -> bool {
        let track = &self.chains.tracks[&source];
        let nets = &self.query.objects()[source].intended_nets;
        let zones = self.view.zones();
        self.zones.iter().enumerate().filter(|(_, (layers, net, _))| layers.contains(&track.layer) && nets.contains(net)).any(
            |(index, (_, _, edges))| {
                points.iter().any(|&at| zones[index].contains(at))
                    || points.windows(2).any(|leg| {
                        let contour = PadContour::capsule(leg[0], leg[1], track.width_nm as f64 / 2.);
                        edges.iter().any(|edge| contour.gap(edge) <= 0.)
                    })
            },
        )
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
            // No turn sharper than 90° that the route did not have.
            let sharp = |points: &[Point]| points.windows(3).filter(|p| dot(p[0], p[1], p[1], p[2]) < 0.).count();
            if sharp(&points) > sharp(&route.points) || self.reaches_own_zone(source, &path) {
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
enum Skip {
    Locked,
    DifferentialPair,
    LengthMatched,
    /// The track touches a zone of its own net.
    OwnZone,
    /// The track is part of a loop or of a route too long to check.
    Unsupported,
}

impl Skip {
    /// The stable reason in the report.
    const fn reason(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::DifferentialPair => "differential_pair",
            Self::LengthMatched => "length_matched",
            Self::OwnZone => "own_zone",
            Self::Unsupported => "unsupported_route",
        }
    }
}

/// The nets a length rule or a pair depends on, by membership index.
#[derive(Default)]
struct Reserved {
    pairs: BTreeSet<usize>,
    matched: BTreeSet<usize>,
}

impl Reserved {
    /// Resolve the board's differential pairs and matching groups. A net that no longer exists
    /// has no copper to protect and is passed over.
    ///
    /// # Errors
    /// `Unavailable` naming the group when a signal path in it can no longer be followed, because an
    /// end pad is gone or no series parts join the pads. Its copper is then unknown, so nothing on
    /// the board can be straightened safely.
    fn new(project: &Project, view: BoardView<'_>, query: &ClearanceQuery) -> Result<Self, CommandError> {
        use crate::board::matching_groups::Member;
        let membership = |net: Uuid| {
            let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net };
            crate::board::power::resolve_net_membership(project, view, &target).ok().map(|(membership, _)| membership)
        };
        let mut reserved = Self::default();
        reserved.pairs.extend(project.differential_pairs().iter().flat_map(|pair| [pair.positive, pair.negative]).filter_map(membership));
        // Each distinct member once, with the name of the first group that holds it.
        let mut members: BTreeMap<Member, &str> = BTreeMap::new();
        for group in &project.board.matching_groups {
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
            }
        }
        Ok(reserved)
    }

    /// Why copper of these nets must keep its shape, if it must.
    fn skip(&self, object: &crate::board::clearance::Object) -> Option<Skip> {
        if object.intended_nets.iter().any(|net| self.pairs.contains(net)) {
            return Some(Skip::DifferentialPair);
        }
        object.intended_nets.iter().any(|net| self.matched.contains(net)).then_some(Skip::LengthMatched)
    }
}

/// The tracks a request addresses: an explicit list, or every track of one net.
fn addressed(
    project: &Project,
    view: BoardView<'_>,
    query: &ClearanceQuery,
    chains: &Chains,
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
            let (membership, _) = crate::board::power::resolve_net_membership(project, view, &ClassTarget::parse(target)?)?;
            let on_net = |index: &usize| query.objects()[*index].intended_nets.contains(&membership);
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

/// Plan the straightening of the addressed tracks on one board snapshot and, unless nothing
/// improves, build the board with the new tracks. A preview builds it too, so that it is refused
/// when applying it would be. Nothing is published here.
pub(super) async fn prepare(project: &Project, target: BoardTarget, query: &ClearanceQuery, params: &Value) -> Result<PreparedMerge, CommandError> {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let chains = super::chains::capture(query).await?;
    let mut zones = Vec::new();
    for zone in view.zones() {
        yield_unit().await;
        let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: zone.net };
        // A zone whose net is gone connects nothing.
        let net = crate::board::power::resolve_net_membership(project, view, &target).map_or(usize::MAX, |(net, _)| net);
        let rings = std::iter::once(&zone.points).chain(&zone.holes);
        let edges = rings.flat_map(|ring| ring.iter().zip(ring.iter().cycle().skip(1))).map(|(a, b)| PadContour::capsule(*a, *b, 0.));
        zones.push((zone.layers.clone(), net, edges.collect()));
    }
    let rules = query.authority().rules().values;
    let mut scene = Scene { query, chains: &chains, outline: view.outline_edges(), rules, zones, view, placed: Placed::default() };

    let mut skipped: BTreeMap<Skip, Vec<Uuid>> = BTreeMap::new();
    let mut selected = BTreeSet::new();
    let reserved = Reserved::new(project, view, query)?;
    for index in addressed(project, view, query, &chains, params)? {
        yield_unit().await;
        let track = &chains.tracks[&index];
        let skip = if track.locked { Some(Skip::Locked) } else { reserved.skip(&query.objects()[index]) };
        let unsupported = || chains.unsupported.contains(&index) || !chains.units.contains_key(&chains.owner[index]);
        let skip = skip.or_else(|| unsupported().then_some(Skip::Unsupported));
        let skip = skip.or_else(|| scene.reaches_own_zone(index, &[track.start, track.end]).then_some(Skip::OwnZone));
        match skip {
            Some(skip) => skipped.entry(skip).or_default().push(track.id),
            None => {
                selected.insert(index);
            }
        }
    }
    let units: BTreeSet<usize> = selected.iter().map(|&index| chains.owner[index]).collect();
    let mut routes: Vec<Route> = units.into_iter().filter_map(|unit| Route::new(&chains, unit, &selected)).collect();

    scene.placed = Placed::new(&routes, &chains, query);

    let net_of = |route: &Route| query.objects()[route.unit].net.clone();
    let stored = |route: &Route| chains.units[&route.unit].members.iter().map(|member| chains.tracks[&member.0].clone());
    let mut nets: BTreeMap<Option<String>, (Totals, Totals)> = BTreeMap::new();
    for route in &routes {
        nets.entry(net_of(route)).or_default().0.0.extend(stored(route));
    }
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

    let dry_run = params["dry_run"].as_bool() == Some(true);
    let (mut removed, mut kept, mut fresh) = (BTreeSet::new(), BTreeMap::new(), Vec::new());
    for route in &routes {
        yield_unit().await;
        let members = &chains.units[&route.unit].members;
        if !route.changed {
            nets.entry(net_of(route)).or_default().1.0.extend(stored(route));
            continue;
        }
        let records = records(&chains, route)?;
        nets.entry(net_of(route)).or_default().1.0.extend(records.kept.iter().chain(records.fresh.iter().map(|(track, _)| track)).cloned());
        removed.extend(members.iter().map(|member| chains.tracks[&member.0].id));
        for track in records.kept {
            removed.remove(&track.id);
            if view.tracks().binary_search_by_key(&track.id, |track| track.id).is_ok_and(|index| view.tracks()[index] != track) {
                kept.insert(track.id, track);
            }
        }
        fresh.extend(records.fresh);
    }
    let rows: Vec<Value> =
        nets.iter().map(|(name, (before, after))| json!({"name": name, "before": before.value(), "after": after.value()})).collect();
    let skipped: Vec<Value> = skipped.iter().map(|(skip, tracks)| json!({"reason": skip.reason(), "tracks": tracks})).collect();
    let mut after: Vec<Value> = kept.values().map(Track::inspect).collect();
    after.extend(fresh.iter().map(|(track, _)| {
        let mut record = track.inspect();
        if dry_run && let Some(fields) = record.as_object_mut() {
            // The ID is only chosen when the edit is applied.
            fields.remove("id");
        }
        record
    }));
    let report = json!({
        "board": target.board,
        "dry_run": dry_run,
        "changed": !changed.is_empty(),
        "nets": rows,
        "removed": removed,
        "reshaped": kept.keys().collect::<Vec<_>>(),
        "added": if dry_run { Vec::new() } else { fresh.iter().map(|(track, _)| track.id).collect::<Vec<_>>() },
        "after": after,
        "skipped": skipped,
    });
    if !super::merge::report_fits(&report, MERGE_REPORT_MAX_BYTES) {
        return Err(CommandError::CapExceeded(format!("the report would exceed {MERGE_REPORT_MAX_BYTES} bytes; straighten fewer tracks at a time")));
    }
    let mut envelope = serde_json::Map::with_capacity(2);
    envelope.insert("revision".into(), json!(query.authority().revision()));
    envelope.insert("straighten_tracks".into(), report);
    let report = Value::Object(envelope);
    if changed.is_empty() {
        return Ok(PreparedMerge { candidate: None, added: BTreeSet::new(), report });
    }

    let mut added: BTreeSet<Uuid> = kept.keys().copied().collect();
    let mut tracks = Vec::with_capacity(project.board.tracks.len());
    for track in &project.board.tracks {
        yield_unit().await;
        if !removed.contains(&track.id) {
            tracks.push(kept.remove(&track.id).unwrap_or_else(|| track.clone()));
        }
    }
    let origins: BTreeMap<Uuid, Uuid> = fresh.iter().map(|(track, original)| (track.id, *original)).collect();
    added.extend(origins.keys().copied());
    tracks.extend(fresh.into_iter().map(|(track, _)| track));
    let mut vias = project.board.vias.clone();
    validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = project.clone();
    let board = std::sync::Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    if let Some(nets) = board.local_nets.with_track_fragments(&origins) {
        board.local_nets = std::sync::Arc::new(nets);
    }
    protect_locked(project, &next)?;
    Ok(PreparedMerge { candidate: Some(next), added, report })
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
