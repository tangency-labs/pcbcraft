//! Snapshot trace chains shared by shove and its independent compound validator.
use super::{Track, replacements::Replacement};
use crate::{
    CommandError,
    board::{
        clearance::ClearanceQuery,
        geometry::{Contour, segment_distance},
        work::yield_unit,
    },
    schematic::Point,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

/// Longer or closed components keep their original per-segment anchors in this slice.
const MAX_MEMBERS: usize = MAX_POINTS - 1;
/// Same bound on fixed contact scans as the per-segment shove implementation.
const MAX_CONTACTS: usize = 128;
/// A chain candidate must fit the ordinary bounded route-path representation.
pub(crate) const MAX_POINTS: usize = 256;

/// An original point along a trace; only actual graph contacts are mandatory.
#[derive(Clone, Copy)]
pub(crate) struct Anchor {
    pub order: f64,
    pub point: Point,
    pub protected: bool,
    /// Whether an end of the trace touches the same copper, so the contact survives without
    /// this point.
    held_by_end: bool,
}

/// Uniform open trace, oriented from one stable end to the other.
#[derive(Default)]
pub(crate) struct Chain {
    pub members: Vec<(usize, bool)>,
    pub anchors: Vec<Anchor>,
    pub contacts: BTreeSet<String>,
    /// Consecutive lattice points bracketing non-integral protected crossings.
    protected_spans: Vec<ProtectedSpan>,
}

/// Two lattice points that a trace must keep on one leg.
#[derive(Clone, Copy)]
struct ProtectedSpan {
    ends: [Point; 2],
    /// As [`Anchor::held_by_end`].
    held_by_end: bool,
}

impl Chain {
    /// This trace without the contact points that its own ends already hold. A trace that ends
    /// on a pad also has a point where it enters the pad, which a straighter path may leave.
    pub(super) fn held_by_ends(&self) -> Self {
        Self {
            members: self.members.clone(),
            anchors: self.anchors.iter().filter(|anchor| !anchor.held_by_end).copied().collect(),
            contacts: self.contacts.clone(),
            protected_spans: self.protected_spans.iter().filter(|span| !span.held_by_end).copied().collect(),
        }
    }

    /// Whether a protected contact lies between whole nanometres on this leg, so that only a leg
    /// on the same line keeps it.
    pub(super) fn pins_leg(&self, a: Point, b: Point) -> bool {
        self.protected_spans.iter().any(|span| span.ends.iter().all(|&end| on_leg(end, a, b)))
    }
}

/// Query indices remain snapshot-local; saved track UUIDs are retained independently.
pub(crate) struct Chains {
    pub owner: Vec<usize>,
    pub units: BTreeMap<usize, Chain>,
    pub tracks: BTreeMap<usize, Track>,
    /// Tracks of a closed loop or of a run over [`MAX_MEMBERS`], which stand as units of their own.
    pub unsupported: BTreeSet<usize>,
    touching: BTreeSet<(usize, usize)>,
}

/// Prepared topology belongs to one captured query, including any immutable failure.
type PreparedChains = Result<Arc<Chains>, CommandError>;
type ChainFuture = Pin<Box<dyn Future<Output = PreparedChains> + Send>>;

/// Small constant-work batches avoid making one UI frame necessary for every
/// metadata item or internal segment pair. Dense scans still suspend predictably.
#[derive(Default)]
struct Work(usize);
impl Work {
    /// Yield after sixteen graph/contact/pair operations; no unbounded loop drains here.
    async fn tick(&mut self) {
        self.0 += 1;
        if self.0.is_multiple_of(16) {
            yield_unit().await;
        }
    }
}

/// Resumable topology shared by all requests against one immutable query. Incomplete
/// pointer jobs leave their scan here, so coalescing cannot restart preparation forever.
#[derive(Default)]
pub(crate) struct Cache {
    future: Option<ChainFuture>,
    result: Option<PreparedChains>,
}
impl Cache {
    /// Advance a bounded number of graph/contact units while holding only this private
    /// cache. The owned source copy has an empty cache, preventing a reference cycle.
    fn step(&mut self, query: &ClearanceQuery, budget: usize) -> Option<PreparedChains> {
        if let Some(result) = &self.result {
            return Some(result.clone());
        }
        if self.future.is_none() {
            let source = query.chain_source();
            self.future = Some(Box::pin(async move { build(source).await.map(Arc::new) }));
        }
        let mut cx = Context::from_waker(Waker::noop());
        if let Some(future) = &mut self.future {
            for _ in 0..budget {
                if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
                    self.result = Some(result.clone());
                    self.future = None;
                    return Some(result);
                }
            }
        }
        None
    }
}

/// Nonblocking shared preparation. Cancellation drops only this waiter's continuation;
/// cached progress/results belong to the captured query and expire with it.
pub(crate) async fn capture(query: &ClearanceQuery) -> Result<Arc<Chains>, CommandError> {
    loop {
        yield_unit().await;
        let result = match query.trace_chains.try_lock() {
            Ok(mut cache) => cache.step(query, 8),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Trace topology preparation failed.".into())),
        };
        if let Some(result) = result {
            return result;
        }
    }
}

/// Resolve only unambiguous endpoint joins. Pad/via/lock contacts, width/layer/net
/// transitions, branch junctions and overlapping returns cannot become flexible degree-two bends.
/// Keep contact indices through validation so separate layers of a pad stay distinct.
async fn build(query: ClearanceQuery) -> Result<Chains, CommandError> {
    let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let mut work = Work::default();
    let mut names = BTreeMap::new();
    for (i, o) in query.objects().iter().enumerate() {
        work.tick().await;
        names.insert(o.name.as_str(), i);
    }
    let mut tracks = BTreeMap::new();
    let mut ends = BTreeMap::<(Uuid, i64, i64), Vec<(usize, bool)>>::new();
    for track in view.tracks() {
        work.tick().await;
        let Some(&index) = names.get(track.id.to_string().as_str()) else { continue };
        tracks.insert(index, track.clone());
        if !track.locked {
            for (end, p) in [(false, track.start), (true, track.end)] {
                ends.entry((track.layer, p.x_nm, p.y_nm)).or_default().push((index, end));
            }
        }
    }
    let mut joins = BTreeMap::new();
    for (key, pair) in ends {
        work.tick().await;
        let [(a, ae), (b, be)] = pair.as_slice() else { continue };
        let (ta, tb) = (&tracks[a], &tracks[b]);
        if ta.width_nm != tb.width_nm || query.objects()[*a].intended_nets != query.objects()[*b].intended_nets {
            continue;
        }
        let p = Point { x_nm: key.1, y_nm: key.2 };
        let far_end = |track: &Track, at_end| if at_end { track.start } else { track.end };
        if backtracks(far_end(ta, *ae), p, far_end(tb, *be)) {
            continue;
        }
        let cap = Contour::capsule(p, p, ta.width_nm as f64 / 2.);
        let mut clear = true;
        for i in query.candidates(&cap, &[ta.layer])? {
            work.tick().await;
            if i != *a && i != *b && cap.touches(&query.objects()[i].contour) {
                clear = false;
                break;
            }
        }
        if clear {
            joins.insert((*a, *ae), (*b, *be));
            joins.insert((*b, *be), (*a, *ae));
        }
    }
    let mut owner: Vec<_> = (0..query.objects().len()).collect();
    let mut unsupported = BTreeSet::new();
    let mut units = BTreeMap::new();
    let mut contact_nodes = Vec::new();
    let mut seen = BTreeSet::<usize>::new();
    for &source in tracks.keys() {
        if seen.contains(&source) {
            continue;
        }
        let mut component = BTreeSet::new();
        let mut todo = vec![source];
        while let Some(index) = todo.pop() {
            work.tick().await;
            if !component.insert(index) {
                continue;
            }
            for end in [false, true] {
                if let Some((next, _)) = joins.get(&(index, end)) {
                    todo.push(*next);
                }
            }
        }
        seen.extend(component.iter().copied());
        let start = component.iter().flat_map(|i| [(*i, false), (*i, true)]).filter(|key| !joins.contains_key(key)).min();
        let groups = if component.len() > MAX_MEMBERS || start.is_none() {
            unsupported.extend(component.iter().copied());
            component.into_iter().map(|i| vec![(i, false)]).collect::<Vec<_>>()
        } else {
            let mut members = Vec::new();
            let mut next = start;
            while let Some((index, entry)) = next {
                work.tick().await;
                members.push((index, entry));
                next = joins.get(&(index, !entry)).copied();
            }
            vec![members]
        };
        for members in groups {
            for members in split_at_junctions(&query, &tracks, members, &mut work).await? {
                let Some(root) = members.iter().map(|p| p.0).min() else { continue };
                for (i, _) in &members {
                    owner[*i] = root;
                }
                if let Some((chain, nodes)) = contacts(&query, &tracks, members).await? {
                    units.insert(root, chain);
                    contact_nodes.push((root, nodes));
                }
            }
        }
    }
    let mut touching = BTreeSet::new();
    for (root, nodes) in contact_nodes {
        for index in nodes {
            work.tick().await;
            let other = owner[index];
            touching.insert((root.min(other), root.max(other)));
        }
    }
    let mut neighbors = BTreeMap::<usize, BTreeSet<usize>>::new();
    for &(a, b) in &touching {
        neighbors.entry(a).or_default().insert(b);
        neighbors.entry(b).or_default().insert(a);
    }
    let mut member_names = BTreeMap::<usize, Vec<String>>::new();
    for (&i, track) in &tracks {
        member_names.entry(owner[i]).or_default().push(track.id.to_string());
    }
    for (&root, chain) in &mut units {
        if let Some(neighbors) = neighbors.get(&root) {
            for other in neighbors {
                work.tick().await;
                if let Some(names) = member_names.get(other) {
                    chain.contacts.extend(names.iter().cloned());
                }
            }
        }
    }
    Ok(Chains { owner, units, tracks, unsupported, touching })
}

/// An endpoint walk can come back into contact with its own copper. Isolate both
/// incident legs, so a returning trace contact turns into protected stations of
/// separate runs. Overlapping copper across an ordinary corner is still one stroke.
async fn split_at_junctions(
    query: &ClearanceQuery,
    tracks: &BTreeMap<usize, Track>,
    members: Vec<(usize, bool)>,
    work: &mut Work,
) -> Result<Vec<Vec<(usize, bool)>>, CommandError> {
    if members.len() < 3 {
        return Ok(vec![members]);
    }
    let positions: BTreeMap<_, _> = members.iter().enumerate().map(|(position, &(index, _))| (index, position)).collect();
    let directed = |(index, reverse): (usize, bool)| {
        let track = &tracks[&index];
        if reverse { (track.end, track.start) } else { (track.start, track.end) }
    };
    let mut cuts = BTreeSet::new();
    for (position, &member) in members.iter().enumerate() {
        work.tick().await;
        let object = &query.objects()[member.0];
        let (a, b) = directed(member);
        for other in query.candidates(&object.contour, &object.layers)? {
            work.tick().await;
            let Some(&later) = positions.get(&other).filter(|&&later| later > position + 1) else { continue };
            if !object.contour.touches(&query.objects()[other].contour) {
                continue;
            }
            let (c, d) = directed(members[later]);
            let meet = interior_crossing(a, b, c, d).is_some() || on_leg(a, c, d) || on_leg(b, c, d) || on_leg(c, a, b) || on_leg(d, a, b);
            let mut cone = Cone::new(a, b);
            for &part in &members[position + 1..=later] {
                work.tick().await;
                let (c, d) = directed(part);
                cone.extend(c, d);
                if !cone.corner {
                    break;
                }
            }
            if meet || !cone.corner {
                cuts.extend([position, position + 1, later, later + 1]);
            }
        }
    }
    cuts.insert(members.len());
    let mut start = 0;
    Ok(cuts
        .into_iter()
        .filter_map(|end| {
            let next = &members[start..end];
            start = end;
            (!next.is_empty()).then(|| next.to_vec())
        })
        .collect())
}

/// Keep contact stations fixed and retain ordinary bends as soft hints. Return exact
/// contact indices for validation and keep the display addresses for the shove planner.
/// Unrepresentable chains stay as fixed copper.
async fn contacts(
    query: &ClearanceQuery,
    tracks: &BTreeMap<usize, Track>,
    members: Vec<(usize, bool)>,
) -> Result<Option<(Chain, BTreeSet<usize>)>, CommandError> {
    let mut work = Work::default();
    let own: BTreeSet<_> = members.iter().map(|p| p.0).collect();
    let mut contacts = own.iter().map(|i| query.objects()[*i].name.clone()).collect::<BTreeSet<_>>();
    let mut contact_nodes = own.clone();
    let mut anchors = Vec::new();
    let mut protected_spans = Vec::new();
    let mut protected = 2;
    let directed = |&(index, reverse): &(usize, bool)| {
        let track = &tracks[&index];
        if reverse { (track.end, track.start) } else { (track.start, track.end) }
    };
    let ends: Vec<Point> =
        members.first().map(|member| directed(member).0).into_iter().chain(members.last().map(|member| directed(member).1)).collect();
    for (position, &(i, reverse)) in members.iter().enumerate() {
        work.tick().await;
        let object = &query.objects()[i];
        let (a, b) = directed(&(i, reverse));
        anchors.push(Anchor { order: position as f64, point: a, protected: position == 0, held_by_end: false });
        anchors.push(Anchor { order: (position + 1) as f64, point: b, protected: position + 1 == members.len(), held_by_end: false });
        let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
        let span = dx * dx + dy * dy;
        for candidate in query.candidates(&object.contour, &object.layers)? {
            work.tick().await;
            if own.contains(&candidate) {
                continue;
            }
            let other = &query.objects()[candidate];
            if !object.contour.touches(&other.contour) {
                continue;
            }
            protected += 1;
            if protected > MAX_CONTACTS {
                return Ok(None);
            }
            contact_nodes.insert(candidate);
            contacts.insert(other.name.clone());
            let held_by_end = ends.iter().any(|&end| other.contour.touches(&Contour::capsule(end, end, object.contour.radius)));
            let on_source = |t: f64| (t, Point { x_nm: (a.x_nm as f64 + t * dx).round() as i64, y_nm: (a.y_nm as f64 + t * dy).round() as i64 });
            let touches = |(_, p): &(f64, Point)| other.contour.touches(&Contour::capsule(*p, *p, object.contour.radius));
            let core = other.contour.vertices();
            if let [c, d, end, start] = core
                && c == start
                && d == end
                && let Some((numerator, denominator)) = interior_crossing(a, b, *c, *d)
            {
                let bracket = bracket_crossing(a, b, numerator, denominator);
                for (t, point) in bracket {
                    anchors.push(Anchor { order: position as f64 + t, point, protected: true, held_by_end });
                }
                if bracket[0].1 != bracket[1].1 {
                    protected += 1;
                    if protected > MAX_CONTACTS {
                        return Ok(None);
                    }
                    protected_spans.push(ProtectedSpan { ends: [bracket[0].1, bracket[1].1], held_by_end });
                }
                continue;
            }
            if other.contour.compact_core().is_none() && other.contour.arc_geometry().is_none() {
                let Some(stations) = polygon_contact_stations(a, b, other.at, &other.contour, object.contour.radius) else {
                    return Ok(None);
                };
                for (t, point) in stations {
                    anchors.push(Anchor { order: position as f64 + t, point, protected: true, held_by_end });
                }
                if stations[0].1 != stations[1].1 {
                    protected += 1;
                    if protected > MAX_CONTACTS {
                        return Ok(None);
                    }
                    protected_spans.push(ProtectedSpan { ends: [stations[0].1, stations[1].1], held_by_end });
                }
                continue;
            }
            let best = core
                .iter()
                .copied()
                .chain([other.at])
                .map(|p| on_source((((p.x_nm - a.x_nm) as f64 * dx + (p.y_nm - a.y_nm) as f64 * dy) / span).clamp(0., 1.)))
                .filter(touches)
                .min_by(|(a, _), (b, _)| a.total_cmp(b));
            let best = best.or_else(|| {
                other.contour.edges().filter_map(|(c, d)| interior_crossing(a, b, c, d)).map(|(n, d)| on_source(n as f64 / d as f64)).find(touches)
            });
            let Some((t, point)) = best else {
                return Ok(None);
            };
            anchors.push(Anchor { order: position as f64 + t, point, protected: true, held_by_end });
        }
    }
    anchors.sort_by(|a, b| a.order.total_cmp(&b.order).then(b.protected.cmp(&a.protected)));
    anchors.dedup_by(|a, b| {
        let same = a.point == b.point;
        if same && a.protected {
            // Two contacts share the point: it stays unless an end holds both.
            b.held_by_end &= a.held_by_end;
        }
        same
    });
    Ok(Some((Chain { members, anchors, contacts, protected_spans }, contact_nodes)))
}

/// Use a touching lattice station when available. If the contact falls between two stations,
/// keep the intervening span so the exact pad contact survives a proposed route edit.
fn polygon_contact_stations(a: Point, b: Point, at: Point, polygon: &Contour, radius: f64) -> Option<[(f64, Point); 2]> {
    let dx = i128::from(b.x_nm - a.x_nm);
    let dy = i128::from(b.y_nm - a.y_nm);
    let span = dx * dx + dy * dy;
    let projection = |p: Point| {
        let dot = i128::from(p.x_nm - a.x_nm) * dx + i128::from(p.y_nm - a.y_nm) * dy;
        (dot.clamp(0, span), span)
    };
    polygon
        .vertices()
        .iter()
        .copied()
        .chain([at, a, b])
        .map(projection)
        .chain(polygon.edges().filter_map(|(c, d)| interior_crossing(a, b, c, d)))
        .filter_map(|(n, d)| {
            let stations = bracket_crossing(a, b, n, d);
            for station in stations {
                if polygon.touches(&Contour::capsule(station.1, station.1, radius)) {
                    return Some([station; 2]);
                }
            }
            polygon.touches(&Contour::capsule(stations[0].1, stations[1].1, radius)).then_some(stations)
        })
        .min_by(|a, b| (a[0].1 != a[1].1).cmp(&(b[0].1 != b[1].1)).then(a[0].0.total_cmp(&b[0].0)))
}

/// Find a proper centerline crossing using integer predicates even for off-angle segments.
/// Endpoint and collinear contacts continue through the ordinary station projection.
fn interior_crossing(a: Point, b: Point, c: Point, d: Point) -> Option<(i128, i128)> {
    let delta = |a: Point, b: Point| (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
    let cross = |(ax, ay), (bx, by)| ax * by - ay * bx;
    let (u, v, w) = (delta(a, b), delta(c, d), delta(a, c));
    let denominator = cross(u, v);
    let sign = denominator.signum();
    let (t, s, total) = (cross(w, v) * sign, cross(w, u) * sign, denominator.abs());
    (0 < t && t < total && 0 < s && s < total).then_some((t, total))
}

/// Convert an exact crossing to the consecutive integer stations on its source
/// line. A fractional crossing protects their entire span, not a rounded point.
fn bracket_crossing(a: Point, b: Point, numerator: i128, denominator: i128) -> [(f64, Point); 2] {
    let (dx, dy) = (b.x_nm - a.x_nm, b.y_nm - a.y_nm);
    let (mut steps, mut rest) = (dx.abs(), dy.abs());
    while rest != 0 {
        (steps, rest) = (rest, steps % rest);
    }
    let scaled = numerator * i128::from(steps);
    let low = scaled / denominator;
    let high = low + i128::from(scaled % denominator != 0);
    [low, high].map(|step| {
        let step = step as i64;
        (step as f64 / steps as f64, Point { x_nm: a.x_nm + dx / steps * step, y_nm: a.y_nm + dy / steps * step })
    })
}

impl Chains {
    /// Contiguous source members are already checked as one stroke.
    pub fn same_run(&self, a: usize, b: usize) -> bool {
        self.owner[a] == self.owner[b]
    }

    /// Close legs on the same forward-going bend have overlapping clearance
    /// envelopes. Follow the ordered source run through each proposed stroke
    /// so a folded return or a separate branch still needs clearance.
    pub(super) fn same_corner<'a>(&self, a: usize, b: usize, path: impl Fn(usize) -> Option<([Point; 2], &'a [Point])>) -> bool {
        if !self.same_run(a, b) {
            return false;
        }
        let Some(chain) = self.units.get(&self.owner[a]) else { return false };
        let position = |i| chain.members.iter().position(|m| m.0 == i);
        let (Some(from), Some(to)) = (position(a), position(b)) else { return false };
        let mut cone: Option<Cone> = None;
        let mut previous = None;
        let mut legs = 0;
        for &(member, reverse) in &chain.members[from.min(to)..=from.max(to)] {
            let Some((mut ends, bends)) = path(member) else { return false };
            if reverse {
                ends.reverse();
            }
            if previous.is_some_and(|end| end != ends[0]) {
                return false;
            }
            legs += bends.len() + 1;
            if legs >= MAX_POINTS {
                return false;
            }
            let mut start = ends[0];
            for end in (0..bends.len()).map(|i| bends[if reverse { bends.len() - 1 - i } else { i }]).chain(std::iter::once(ends[1])) {
                if let Some(cone) = &mut cone {
                    cone.extend(start, end);
                    if !cone.corner {
                        return false;
                    }
                } else {
                    cone = Some(Cone::new(start, end));
                }
                start = end;
            }
            previous = Some(ends[1]);
        }
        true
    }

    /// Same trace or an existing external trace contact. Internal candidate geometry
    /// must pass `validate_paths` before this permission can authorize a transaction.
    pub fn contact(&self, a: usize, b: usize) -> bool {
        let (a, b) = (self.owner[a], self.owner[b]);
        a == b || self.touching.contains(&(a.min(b), a.max(b)))
    }

    /// Independently reconstruct submitted chains in source order, preserving all
    /// protected stations and refusing crossings or folded runs that lose spacing.
    async fn validate_paths(&self, query: &ClearanceQuery, replacements: &[Replacement], merge: bool) -> Result<(), CommandError> {
        let paths: BTreeMap<_, _> = replacements.iter().map(|r| (r.track, r.points.as_slice())).collect();
        let mut work = Work::default();
        for (index, track) in &self.tracks {
            work.tick().await;
            if paths.contains_key(&track.id) && !self.units.contains_key(&self.owner[*index]) {
                return Err(invalid("A replacement trace has contacts that cannot be preserved by bounded displacement."));
            }
        }
        for chain in self.units.values() {
            yield_unit().await;
            if !chain.members.iter().any(|(i, _)| paths.contains_key(&self.tracks[i].id)) {
                continue;
            }
            if !self.legal_paths(query, chain, &paths, merge).await {
                return Err(invalid("A replacement trace moves a protected contact, crosses itself or collapses a returning run."));
            }
        }
        Ok(())
    }
    /// Rebuild each candidate chain in source order without trusting a solver's
    /// partition. Missing records retain their original geometry and must still join.
    pub(crate) async fn legal_replacements(
        &self,
        query: &ClearanceQuery,
        chain: &Chain,
        replacements: &[Replacement],
        merge: bool,
    ) -> Result<bool, CommandError> {
        let paths: BTreeMap<_, _> = replacements.iter().map(|r| (r.track, r.points.as_slice())).collect();
        Ok(self.legal_paths(query, chain, &paths, merge).await)
    }

    /// Reuse the request's lookup across independent chains during compound validation.
    async fn legal_paths(&self, query: &ClearanceQuery, chain: &Chain, paths: &BTreeMap<Uuid, &[Point]>, merge: bool) -> bool {
        let mut points = Vec::new();
        for (i, reverse) in &chain.members {
            yield_unit().await;
            let track = &self.tracks[i];
            let original = [track.start, track.end];
            let path = paths.get(&track.id).copied().unwrap_or(&original);
            let path: Vec<_> = if *reverse { path.iter().rev().copied().collect() } else { path.to_vec() };
            if !points.is_empty() && points.last() != path.first() {
                return false;
            }
            points.extend(path.into_iter().skip(usize::from(!points.is_empty())));
            if points.len() > MAX_POINTS {
                return false;
            }
        }
        self.legal_path(query, chain, &points, merge).await
    }

    /// Shared exact topology/self-spacing oracle for a proposed whole-chain path.
    /// Ordinary non-returning corners form one stroke; separated return runs keep spacing.
    pub(super) async fn legal_path(&self, query: &ClearanceQuery, chain: &Chain, points: &[Point], merge: bool) -> bool {
        let mut work = Work::default();
        let (Some(first), Some(last)) = (chain.anchors.first(), chain.anchors.last()) else {
            return false;
        };
        if points.first() != Some(&first.point) || points.last() != Some(&last.point) || points.len() > MAX_POINTS {
            return false;
        }
        let mut previous = 0.;
        for anchor in chain.anchors.iter().filter(|a| a.protected) {
            work.tick().await;
            let station = points
                .windows(2)
                .enumerate()
                .filter(|(_, p)| on_leg(anchor.point, p[0], p[1]))
                .map(|(i, p)| {
                    let (dx, dy) = (p[1].x_nm as f64 - p[0].x_nm as f64, p[1].y_nm as f64 - p[0].y_nm as f64);
                    i as f64 + (((anchor.point.x_nm - p[0].x_nm) as f64 * dx + (anchor.point.y_nm - p[0].y_nm) as f64 * dy) / (dx * dx + dy * dy))
                })
                .find(|s| *s >= previous);
            let Some(station) = station else {
                return false;
            };
            previous = station;
        }
        for ProtectedSpan { ends: [a, b], .. } in &chain.protected_spans {
            work.tick().await;
            if !points.windows(2).any(|leg| on_leg(*a, leg[0], leg[1]) && on_leg(*b, leg[0], leg[1])) {
                return false;
            }
        }
        let Some((i, _)) = chain.members.first() else {
            return false;
        };
        let track = &self.tracks[i];
        let clearance = query.membership_clearance(&query.objects()[*i].intended_nets, &query.objects()[*i].intended_nets) as f64;
        let spacing = if merge { 0. } else { track.width_nm as f64 + clearance };
        legal_stroke(points, spacing).await
    }
}

/// Reject overlapping legs and close returns on an open copper run. Ordinary
/// bends share their local copper, while distant legs must keep centerline spacing.
pub(crate) async fn legal_stroke(points: &[Point], return_spacing: f64) -> bool {
    legal_stroke_with_spacing(points, |_, _| return_spacing).await
}

/// Validate a stroke whose minimum centerline spacing depends on the two leg indices.
pub(crate) async fn legal_stroke_with_spacing(points: &[Point], return_spacing: impl Fn(usize, usize) -> f64) -> bool {
    if points.windows(3).any(|p| backtracks(p[0], p[1], p[2])) {
        return false;
    }
    let mut work = Work::default();
    for a in 0..points.len().saturating_sub(1) {
        let mut cone = Cone::new(points[a], points[a + 1]);
        for b in a + 1..points.len().saturating_sub(1) {
            work.tick().await;
            cone.extend(points[b], points[b + 1]);
            if b == a + 1 {
                continue;
            }
            let gap = segment_distance(points[a], points[a + 1], points[b], points[b + 1]);
            let contact = gap == 0.
                || on_leg(points[a], points[b], points[b + 1])
                || on_leg(points[a + 1], points[b], points[b + 1])
                || on_leg(points[b], points[a], points[a + 1])
                || on_leg(points[b + 1], points[a], points[a + 1]);
            if contact || (!cone.corner && gap < return_spacing(a, b)) {
                return false;
            }
        }
    }
    true
}

/// Two nonzero legs overlap when they leave their common vertex on the same ray.
pub(super) fn backtracks(a: Point, joint: Point, b: Point) -> bool {
    let (ax, ay) = (i128::from(joint.x_nm) - i128::from(a.x_nm), i128::from(joint.y_nm) - i128::from(a.y_nm));
    let (bx, by) = (i128::from(b.x_nm) - i128::from(joint.x_nm), i128::from(b.y_nm) - i128::from(joint.y_nm));
    ax * by - ay * bx == 0 && ax * bx + ay * by < 0
}

/// Exact integer containment for protected stations, independent of floating
/// distance projection and of which collinear vertices survived simplification.
pub(in crate::board) fn on_leg(p: Point, a: Point, b: Point) -> bool {
    (b.x_nm as i128 - a.x_nm as i128) * (p.y_nm as i128 - a.y_nm as i128) == (b.y_nm as i128 - a.y_nm as i128) * (p.x_nm as i128 - a.x_nm as i128)
        && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm)
        && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm)
}

/// A non-returning corner has all leg directions in a 90-degree cone. Keeping
/// the two extreme integer directions makes every range extension constant work.
struct Cone {
    low: (i128, i128),
    high: (i128, i128),
    corner: bool,
}
impl Cone {
    /// Start with one nonzero direction from bounded native coordinates.
    fn new(a: Point, b: Point) -> Self {
        let d = (b.x_nm as i128 - a.x_nm as i128, b.y_nm as i128 - a.y_nm as i128);
        Self { low: d, high: d, corner: true }
    }
    /// Once the range contains a return, later legs cannot make it a local corner.
    fn extend(&mut self, a: Point, b: Point) {
        if !self.corner {
            return;
        }
        let d = (b.x_nm as i128 - a.x_nm as i128, b.y_nm as i128 - a.y_nm as i128);
        let cross = |a: (i128, i128), b: (i128, i128)| a.0 * b.1 - a.1 * b.0;
        let dot = |a: (i128, i128), b: (i128, i128)| a.0 * b.0 + a.1 * b.1;
        if (cross(self.low, d) == 0 && dot(self.low, d) < 0) || (cross(self.high, d) == 0 && dot(self.high, d) < 0) {
            self.corner = false;
            return;
        }
        if cross(self.low, d) >= 0 && cross(d, self.high) >= 0 {
            return;
        }
        if cross(d, self.high) > 0 && cross(d, self.low) >= 0 {
            self.low = d;
        } else if cross(self.low, d) > 0 && cross(self.high, d) >= 0 {
            self.high = d;
        } else {
            self.corner = false;
        }
        self.corner &= dot(self.low, self.high) >= 0;
    }
}

/// Ordinary command rejection, before any live state/history publication.
fn invalid(message: &str) -> CommandError {
    CommandError::InvalidParams(message.into())
}

/// Owned continuation for independent command-side topology and self-spacing checks.
pub(crate) struct Validation {
    future: ChainFuture,
}
impl Validation {
    /// Capture immutable source authority and submitted paths only; no solver state is trusted.
    pub fn new(query: Arc<ClearanceQuery>, replacements: Vec<Replacement>, merge: bool) -> Self {
        Self {
            future: Box::pin(async move {
                let chains = capture(&query).await?;
                if !replacements.is_empty() {
                    chains.validate_paths(&query, &replacements, merge).await?;
                }
                Ok(chains)
            }),
        }
    }
    /// Each poll advances at most one contact, graph or self-spacing boundary.
    pub fn step(&mut self, budget: usize) -> Option<PreparedChains> {
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let Poll::Ready(result) = self.future.as_mut().poll(&mut cx) {
                return Some(result);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Coalesced/canceled waiters preserve bounded preparation, warm requests reuse
    /// one result, contended locks never wait, and source/overlay lifetimes stay separate.
    #[test]
    fn topology_preparation_survives_coalescing_without_retaining_its_query() {
        use crate::{
            ADD_TRACKS, INITIALIZE_BOARD_SETUP, Session,
            board::track::tests::{copper_layers, view},
        };
        let mut s = Session::default();
        s.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
        s.apply(INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        for i in 0..20 {
            s.apply(ADD_TRACKS,&serde_json::json!({"layer":copper_layers(&s)[0],"points":[Point{x_nm:i*1_000_000,y_nm:0},Point{x_nm:i*1_000_000,y_nm:4_000_000}],"expected_revision":s.revision()})).unwrap();
        }
        let source = Arc::downgrade(&s.snapshot().unwrap());
        let q = Arc::new(s.clearance_query_with_rules(view(&s).target, &serde_json::json!({})).unwrap());
        let weak = Arc::downgrade(&q);
        let mut cx = Context::from_waker(Waker::noop());
        let guard = q.trace_chains.lock().unwrap();
        let mut blocked = Box::pin(capture(&q));
        assert!(blocked.as_mut().poll(&mut cx).is_pending());
        assert!(blocked.as_mut().poll(&mut cx).is_pending());
        drop(blocked);
        drop(guard);
        let mut result = None;
        for _ in 0..128 {
            let mut waiter = std::pin::pin!(capture(&q));
            for _ in 0..2 {
                if let Poll::Ready(done) = waiter.as_mut().poll(&mut cx) {
                    result = Some(done.unwrap());
                    break;
                }
            }
            if result.is_some() {
                break;
            }
        }
        let result = result.expect("bounded coalesced requests must finish the shared preparation");
        let mut warm = Box::pin(capture(&q));
        assert!(warm.as_mut().poll(&mut cx).is_pending());
        let Poll::Ready(Ok(again)) = warm.as_mut().poll(&mut cx) else { panic!("warm topology must be ready") };
        assert!(Arc::ptr_eq(&result, &again));
        drop(warm);
        let overlay = q.with_objects(q.objects().to_vec()).unwrap();
        assert!(overlay.trace_chains.lock().unwrap().result.is_none());
        drop(overlay);
        drop(q);
        drop(s);
        assert!(weak.upgrade().is_none());
        assert!(source.upgrade().is_none());
    }

    /// Exact integer cone updates agree with an independent separating-axis oracle
    /// across every four-leg sequence in the routing posture, including reversals.
    #[test]
    fn constant_work_cone_matches_separating_axis_oracle() {
        let directions = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
        for code in 0..4096 {
            let mut n = code;
            let mut sequence = Vec::new();
            let p = Point { x_nm: 0, y_nm: 0 };
            let mut cone = None;
            for _ in 0..4 {
                let (x, y) = directions[n % 8];
                n /= 8;
                sequence.push((x, y));
                let end = Point { x_nm: x, y_nm: y };
                match &mut cone {
                    None => cone = Some(Cone::new(p, end)),
                    Some(cone) => cone.extend(p, end),
                }
                let expected = (0..8).any(|i| sequence.iter().all(|d| (0..=2).any(|offset| directions[(i + offset) % 8] == *d)));
                assert_eq!(cone.as_ref().unwrap().corner, expected, "{sequence:?}");
            }
        }
    }
}

#[cfg(test)]
mod polygon_contact_tests {
    use super::*;

    /// A coprime diagonal has no interior lattice station, so preserve its span through the pad.
    #[test]
    fn off_grid_polygon_contact_protects_a_span_on_the_source() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let (a, b) = (p(0, 0), p(101, 47));
        let pad = Contour::polygon([p(48, 20), p(55, 20), p(55, 27), p(48, 27)].into(), 0);
        let stations = polygon_contact_stations(a, b, p(51, 23), &pad, 1.).unwrap();
        assert_eq!(stations, [(0., a), (1., b)]);
        assert!(stations.iter().all(|(_, station)| on_leg(*station, a, b)));

        let (a, b) = (p(0, 0), p(100, 50));
        let stations = polygon_contact_stations(a, b, p(51, 23), &pad, 1.).unwrap();
        assert_eq!(stations[0], stations[1]);
        assert!(on_leg(stations[0].1, a, b));
    }
}
