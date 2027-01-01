//! Round the corners of one new route while it is added (#910). Every corner gets the requested
//! radius, or the largest clear radius found; a corner without room for any stays sharp. So a
//! corner radius never refuses a route that is accepted with sharp corners.

use super::{Corner, Planned, Radius, Remainders, check_radius, comes_nearer, dot, norm, off_line, plan_arc, rounded, shorten, vector};
use crate::{
    CommandError, Project,
    board::{
        arc::ArcTrack,
        clearance::{ClearanceQuery, ObjectKind, index::Tree},
        drc::{Outline, edge_gap},
        footprint_rule_area::{CopperKeepouts, Restriction},
        geometry::Contour,
        rules::Values,
        track::Track,
        work::Source,
    },
    schematic::Point,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Sample across the full radius range before refining the highest clear sample.
/// This bounds the work per blocked bend even on a board with many obstacles.
const RADIUS_BANDS: i64 = 16;
/// Eight more halvings give a resolution of about 1/4096 of the original range.
const SEARCH_STEPS: usize = 8;
/// How near to the start of an arc a pad, a via or a track end may lie and still meet it there.
const JOINT_NM: f64 = 4.;

/// What rounding did to the new route.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::board) struct RouteCorners {
    /// The new arcs in path order, each with the segment that arrives at its corner.
    pub(in crate::board) arcs: Vec<(Uuid, Uuid)>,
    /// Segments that the arcs at both their ends use up.
    pub(in crate::board) removed: BTreeSet<Uuid>,
    /// Corners that did not get the requested radius, in path order: vertex index,
    /// position and applied radius, with 0 for a corner that stays sharp.
    pub(in crate::board) reduced: Vec<(usize, Point, i64)>,
    /// The arcs among `arcs` at a joint with a track that the route continues: the route vertex
    /// it replaces, 0 or the last one, the arc, and that track.
    pub(in crate::board) joints: Vec<(usize, Uuid, Uuid)>,
}

/// The board around the route, for judging one corner's arc.
struct Surroundings<'a> {
    query: Arc<ClearanceQuery>,
    keepouts: CopperKeepouts,
    outline: Outline,
    rules: Values,
    /// The route's own segments, which no arc of it has to keep away from.
    own: &'a BTreeSet<String>,
    /// Intended nets and copper island of each segment, by its name.
    joined: BTreeMap<String, (Vec<usize>, usize)>,
    /// Where other copper is joined to a track's centerline, by layer; a via is on every layer.
    joints: Vec<(Point, Option<Uuid>)>,
    joint_index: Tree,
}

/// Round the corners of `route`, the segments that a new path added to `candidate`, in path
/// order. `source` is the board the candidate was made from. Returns `None` when no corner can be
/// rounded, with the corners that stay sharp in either case.
///
/// A corner between segments of different widths or layers, one that doubles back, and one where
/// a via, a pad or another track ends stay sharp. Two corners that share a segment too short for
/// both get the same part of their radii. An arc may not come nearer to other copper, the board edge or
/// an area that forbids tracks than the rules allow, unless the sharp corner already did, and it
/// keeps every contact the sharp corner had.
///
/// # Errors
/// When the board's copper, rules or rule areas cannot be resolved.
pub(in crate::board) fn round_route(
    source: &Source,
    candidate: &Project,
    route: &[Uuid],
    radius_nm: i64,
    reserve_guide: bool,
    query: Option<Arc<ClearanceQuery>>,
) -> Result<(Option<Project>, RouteCorners), CommandError> {
    round_segments(source, candidate, &route_segments(candidate, route), radius_nm, reserve_guide, query)
}

/// [`round_route`] for `segments` of `candidate` in path order. A segment may run against the
/// direction it is stored in; the stored direction stays.
fn round_segments(
    source: &Source,
    candidate: &Project,
    segments: &[Track],
    radius_nm: i64,
    reserve_guide: bool,
    query: Option<Arc<ClearanceQuery>>,
) -> Result<(Option<Project>, RouteCorners), CommandError> {
    let mut result = RouteCorners::default();
    let mut corners = corners(segments, &mut result.reduced);

    corners.retain(|c| {
        if check_radius(c.width_nm, radius_nm as f64, Some(c.at)).is_ok() {
            return true;
        }
        result.reduced.push((c.outgoing.0, c.at, 0));
        false
    });
    if corners.is_empty() {
        result.reduced.sort_unstable_by_key(|entry| entry.0);
        return Ok((None, result));
    }
    if !candidate.board.teardrops.is_empty() {
        return Err(CommandError::Unavailable(crate::board::teardrop::UNSUPPORTED.into()));
    }
    let own: BTreeSet<String> = segments.iter().map(|track| track.id.to_string()).collect();
    let query = query.ok_or_else(|| CommandError::Unavailable("Missing rounded route contacts".into()))?;
    let surroundings = Surroundings::new(source, candidate, &own, query)?;
    // Held corners consume no tangent length. Release their share before fitting neighbors.
    corners.retain(|corner| {
        if surroundings.held(corner) {
            result.reduced.push((corner.outgoing.0, corner.at, 0));
            false
        } else {
            true
        }
    });
    // A branch along a shared leg can rule out even the smallest arc. Release
    // that bend's share before sizing its neighbors, as for held vertices.
    let mut largest = fitting_radii(segments, &corners, radius_nm);
    let mut blocked = BTreeSet::new();
    for (corner, &limit) in corners.iter().zip(&largest) {
        if limit > 0 && limit < radius_nm && surroundings.largest_arc(corner, segments, limit)?.is_none() {
            blocked.insert(corner.outgoing.0);
            result.reduced.push((corner.outgoing.0, corner.at, 0));
        }
    }
    if !blocked.is_empty() {
        corners.retain(|c| !blocked.contains(&c.outgoing.0));
        largest = fitting_radii(segments, &corners, radius_nm);
    }
    let capacity = crate::board::arc::MAX_ARCS.saturating_sub(candidate.board.arcs.len() + usize::from(reserve_guide));
    let mut planned: Vec<Planned> = Vec::new();
    for (corner, largest) in corners.iter().zip(largest) {
        let plan = if planned.len() < capacity { surroundings.largest_arc(corner, segments, largest)? } else { None };
        let radius = plan.as_ref().map_or(0, |plan| plan.radius_nm as i64);
        if radius < radius_nm {
            result.reduced.push((corner.outgoing.0, corner.at, radius));
        }
        planned.extend(plan);
    }
    result.reduced.sort_unstable_by_key(|(vertex, _, _)| *vertex);
    if planned.is_empty() {
        return Ok((None, result));
    }
    let (left, dropped) = shorten(segments, &planned, Radius::Nm(radius_nm), Remainders::Preserve, |track| format!("track {}", track.id))?;
    result.removed = dropped.keys().map(|&index| segments[index].id).collect();
    result.arcs = planned.iter().map(|plan| (plan.arc.id, segments[plan.corner.incoming.0].id)).collect();
    let mut next = candidate.clone();
    let board = Arc::make_mut(&mut next.board);
    board.tracks.retain(|track| !result.removed.contains(&track.id));
    let reversed: BTreeSet<Uuid> = segments
        .iter()
        .filter(|segment| {
            candidate.board.tracks.iter().any(|track| track.id == segment.id && track.start == segment.end && track.end == segment.start)
        })
        .map(|segment| segment.id)
        .collect();
    for mut track in left {
        if reversed.contains(&track.id) {
            std::mem::swap(&mut track.start, &mut track.end);
        }
        if let Ok(index) = board.tracks.binary_search_by_key(&track.id, |track| track.id) {
            board.tracks[index] = track;
        }
    }
    board.arcs.extend(planned.into_iter().map(|plan| plan.arc));
    board.arcs.sort_by_key(|arc| arc.id);
    crate::board::arc::validate(&next, &next.board.arcs).map_err(CommandError::InvalidParams)?;
    Ok((Some(next), result))
}

/// A joint between a new route and the straight track that it continues, with the segments to
/// round it on, in path order.
struct Joint {
    segments: Vec<Track>,
    /// The track before the route's first segment, when it is part of `segments`.
    before: Option<Uuid>,
}

/// The joints at the ends of `route` that an arc of `radius_nm` could replace. A joint counts when
/// exactly one track outside the route ends there, and that track is straight, unlocked, as wide
/// as the route's segment and not in `fixed`. A route of one segment has both its joints in one
/// entry, since the two arcs share that segment.
fn joints(candidate: &Project, route: &[Uuid], fixed: &BTreeSet<Uuid>, radius_nm: i64) -> Vec<Joint> {
    let segments = route_segments(candidate, route);
    let (Some(first), Some(last)) = (segments.first(), segments.last()) else { return Vec::new() };
    let own: BTreeSet<Uuid> = route.iter().copied().collect();
    // The one track that ends at `at`, running away from it.
    let neighbor = |at: Point, segment: &Track| -> Option<Track> {
        let ends_here = |layer: Uuid, start: Point, end: Point| layer == segment.layer && (start == at || end == at);
        if candidate.board.arcs.iter().any(|arc| ends_here(arc.layer, arc.start, arc.end)) {
            return None;
        }
        let mut found = candidate.board.tracks.iter().filter(|track| !own.contains(&track.id) && ends_here(track.layer, track.start, track.end));
        let (Some(track), None) = (found.next(), found.next()) else { return None };
        if track.locked || track.width_nm != segment.width_nm || fixed.contains(&track.id) {
            return None;
        }
        let mut track = track.clone();
        if track.start != at {
            std::mem::swap(&mut track.start, &mut track.end);
        }
        Some(track)
    };
    let before = neighbor(first.start, first).map(|mut track| {
        std::mem::swap(&mut track.start, &mut track.end);
        track
    });
    let after = neighbor(last.end, last).filter(|track| before.as_ref().is_none_or(|before| before.id != track.id));
    let id = before.as_ref().map(|track| track.id);
    let mut found = Vec::new();
    if segments.len() == 1 {
        found.push(Joint { segments: before.into_iter().chain([first.clone()]).chain(after).collect(), before: id });
    } else {
        found.extend(before.map(|track| Joint { segments: vec![track, first.clone()], before: id }));
        found.extend(after.map(|track| Joint { segments: vec![last.clone(), track], before: None }));
    }
    found.retain(|joint| {
        corners(&joint.segments, &mut Vec::new()).iter().any(|corner| check_radius(corner.width_nm, radius_nm as f64, Some(corner.at)).is_ok())
    });
    found
}

/// Whether [`round_joints`] has a joint to look at.
pub(in crate::board) fn has_joint(candidate: &Project, route: &[Uuid], fixed: &BTreeSet<Uuid>, radius_nm: i64) -> bool {
    candidate.board.teardrops.is_empty() && !joints(candidate, route, fixed, radius_nm).is_empty()
}

/// Round the joints between `route` and the tracks it continues on `candidate`, by the rules of
/// [`round_route`], and add the arcs to `result`. `last_vertex` is the index of the route's last
/// vertex. Tracks in `fixed` keep their shape. A joint that cannot take an arc stays as it is and
/// is not reported. Returns `None` when no joint was rounded.
///
/// # Errors
/// When the board's copper, rules or rule areas cannot be resolved.
pub(in crate::board) fn round_joints(
    source: &Source,
    candidate: &Project,
    route: &[Uuid],
    fixed: &BTreeSet<Uuid>,
    (radius_nm, last_vertex): (i64, usize),
    query: &Arc<ClearanceQuery>,
    result: &mut RouteCorners,
) -> Result<Option<Project>, CommandError> {
    let mut next: Option<Project> = None;
    for joint in joints(candidate, route, fixed, radius_nm) {
        let (rounded, found) = round_segments(source, next.as_ref().unwrap_or(candidate), &joint.segments, radius_nm, false, Some(query.clone()))?;
        let Some(rounded) = rounded else { continue };
        // Two arcs can use up the only segment of a route.
        result.removed.extend(found.removed);
        let is_before = |id: Option<Uuid>| id.is_some() && id == joint.before;
        for (arc, arriving) in found.arcs {
            if is_before(Some(arriving)) {
                result.arcs.insert(0, (arc, arriving));
                result.joints.push((0, arc, arriving));
            } else {
                result.arcs.push((arc, arriving));
                result.joints.extend(joint.segments.last().map(|track| (last_vertex, arc, track.id)));
            }
        }
        for (corner, at, radius) in found.reduced.into_iter().filter(|(_, _, radius)| *radius > 0) {
            let vertex = if is_before(joint.segments.get(corner.wrapping_sub(1)).map(|track| track.id)) { 0 } else { last_vertex };
            result.reduced.push((vertex, at, radius));
        }
        next = Some(rounded);
    }
    result.reduced.sort_unstable_by_key(|entry| entry.0);
    Ok(next)
}

/// A route as it is drawn before the board is asked: each segment as far as it stays straight, or
/// `None` where arcs use it up, and the arc at each rounded vertex by the index of that vertex.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutePreview {
    pub segments: Vec<Option<Track>>,
    pub arcs: Vec<(usize, ArcTrack)>,
}

/// Draw the corners of a path with `radius_nm`, or with the largest radius that its own segments
/// have room for. Other copper is not looked at: `known` gives the corners that an answer of
/// `pcb.add_tracks` for the same radius listed in `reduced_corners`, as zero-based vertex indices with the radius each got, in any order.
pub fn preview(segments: &[Track], radius_nm: i64, known: &[(usize, i64)]) -> RoutePreview {
    let known_radius = |corner: &Corner| known.iter().find(|(vertex, _)| *vertex == corner.outgoing.0).map(|(_, r)| *r);
    let mut corners = corners(segments, &mut Vec::new());
    corners.retain(|corner| known_radius(corner) != Some(0));
    let largest = fitting_radii(segments, &corners, radius_nm);
    let planned: Vec<Planned> = corners
        .iter()
        .zip(largest)
        .filter_map(|(corner, largest)| {
            let radius = known_radius(corner).map_or(largest, |known| largest.min(known)) as f64;
            check_radius(corner.width_nm, radius, Some(corner.at)).ok()?;
            let centre = corner.centre(radius);
            plan_arc(corner, centre, rounded(centre), (radius, 0.), crate::fresh_id().ok()?).ok()
        })
        .collect();
    let Ok((left, dropped)) = shorten(segments, &planned, Radius::Nm(radius_nm), Remainders::Preserve, |_| String::new()) else {
        return RoutePreview { segments: segments.iter().cloned().map(Some).collect(), arcs: Vec::new() };
    };
    let mut left = left.into_iter();
    RoutePreview {
        segments: (0..segments.len()).map(|index| if dropped.contains_key(&index) { None } else { left.next() }).collect(),
        arcs: planned.into_iter().map(|plan| (plan.corner.outgoing.0, plan.arc)).collect(),
    }
}

/// The segments of `route` on `candidate`, in path order; an identity that is not on the board is
/// skipped.
fn route_segments(candidate: &Project, route: &[Uuid]) -> Vec<Track> {
    let all = &candidate.board.tracks;
    route.iter().filter_map(|id| all.binary_search_by_key(id, |track| track.id).ok().map(|index| all[index].clone())).collect()
}

/// Whether `route` on `candidate` has a corner that [`round_route`] could round: a straight path,
/// a straight joint and a change of layer have none, so a radius has nothing to change there.
pub(in crate::board) fn has_corner(candidate: &Project, route: &[Uuid]) -> bool {
    !corners(&route_segments(candidate, route), &mut Vec::new()).is_empty()
}

/// The corners of a path that can be rounded, with those that cannot added to `sharp`. A straight
/// joint and a change of layer are not corners.
fn corners(segments: &[Track], sharp: &mut Vec<(usize, Point, i64)>) -> Vec<Corner> {
    let mut corners = Vec::new();
    for (index, pair) in segments.windows(2).enumerate() {
        let (incoming, outgoing) = (&pair[0], &pair[1]);
        if incoming.layer != outgoing.layer || incoming.end != outgoing.start {
            continue;
        }
        match Corner::new(incoming.end, incoming.layer, incoming.width_nm, (index, incoming.start), (index + 1, outgoing.end)) {
            Ok(corner) if incoming.width_nm == outgoing.width_nm => corners.push(corner),
            Ok(_) | Err(Some(_)) => sharp.push((index + 1, incoming.end, 0)),
            Err(None) => {}
        }
    }
    corners
}

/// The largest radius up to `radius_nm` that fits each corner's segments, when two corners that
/// share a segment too short for both give up the same part of their radii. The first and the
/// last segment keep half a track width, so the route leaves a pad in the direction it was drawn.
fn fitting_radii(segments: &[Track], corners: &[Corner], radius_nm: i64) -> Vec<i64> {
    let cut = |corner: &Corner| radius_nm as f64 * (corner.deflection() / 2.).tan();
    let available = |index: usize| {
        let track = &segments[index];
        let kept = if index == 0 || index + 1 == segments.len() { track.width_nm as f64 / 2. } else { 0. };
        (norm(vector(track.start, track.end)) - kept).max(0.)
    };
    // A corner that cannot take even its minimum radius alone needs no share of either leg.
    let fits = |corner: &Corner| {
        let least = ((corner.width_nm + 1) / 2) as f64 * (corner.deflection() / 2.).tan();
        available(corner.incoming.0).min(available(corner.outgoing.0)) >= least
    };
    let mut wanted = vec![0.; segments.len()];
    for corner in corners.iter().filter(|c| fits(c)) {
        wanted[corner.incoming.0] += cut(corner);
        wanted[corner.outgoing.0] += cut(corner);
    }
    let share = |index: usize| (available(index) / wanted[index]).min(1.);
    corners
        .iter()
        .map(|corner| if !fits(corner) { 0 } else { (radius_nm as f64 * share(corner.incoming.0).min(share(corner.outgoing.0))).floor() as i64 })
        .collect()
}

impl<'a> Surroundings<'a> {
    /// Capture what the arcs of the route `own` have to respect on `candidate`.
    fn new(source: &Source, candidate: &Project, own: &'a BTreeSet<String>, query: Arc<ClearanceQuery>) -> Result<Self, CommandError> {
        let view = candidate.board_view(source.target()).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let keepouts = CopperKeepouts::forbidding(view, &[Restriction::Tracks]).map_err(CommandError::Unavailable)?;
        let joined = query
            .objects()
            .iter()
            .filter(|object| own.contains(&object.name))
            .map(|object| (object.name.clone(), (object.intended_nets.clone(), object.island)))
            .collect();
        let mut joints: Vec<_> = view.vias().iter().map(|via| (via.at, None)).collect();
        joints.extend(view.tracks().iter().flat_map(|track| [track.start, track.end].map(|at| (at, Some(track.layer)))));
        joints.extend(view.arc_tracks().iter().flat_map(|arc| [arc.start, arc.end].map(|at| (at, Some(arc.layer)))));
        for object in query.objects().iter().filter(|object| object.kind == ObjectKind::Pad) {
            joints.extend(object.layers.iter().map(|layer| (object.at, Some(*layer))));
        }
        let joint_index = Tree::new(
            joints
                .iter()
                .map(|(p, _)| {
                    let (x, y) = (p.x_nm as f64, p.y_nm as f64);
                    [x, y, x, y]
                })
                .collect(),
        );
        Ok(Self { outline: view.outline_edges(), rules: source.effective.values, query, keepouts, own, joined, joints, joint_index })
    }

    /// Only joints near the removed portion can be lost when a turn is rounded.
    fn nearby(&self, a: Point, b: Point) -> impl Iterator<Item = &(Point, Option<Uuid>)> {
        let bounds = [a.x_nm.min(b.x_nm) as f64, a.y_nm.min(b.y_nm) as f64, a.x_nm.max(b.x_nm) as f64, a.y_nm.max(b.y_nm) as f64];
        self.joint_index.candidates(bounds, JOINT_NM + 2.).into_iter().map(|i| &self.joints[i])
    }

    /// A third endpoint holds this corner on its own layer. Layerless vias count on every layer.
    /// Held corners stay sharp and leave the tangent budget available to adjacent bends.
    fn held(&self, corner: &Corner) -> bool {
        // The corner's own two segments end here; anything else that does holds the corner.
        let held = |(at, layer): &&(Point, Option<Uuid>)| *at == corner.at && layer.is_none_or(|layer| layer == corner.layer);
        self.nearby(corner.at, corner.at).filter(held).take(3).count() > 2
    }

    /// The arc of the largest radius up to `largest` that `corner` can take, or `None` when it
    /// has to stay sharp.
    fn largest_arc(&self, corner: &Corner, segments: &[Track], largest: i64) -> Result<Option<Planned>, CommandError> {
        let plan = |radius: i64| -> Result<Option<Planned>, CommandError> {
            let r = radius as f64;
            if radius < 1 || check_radius(corner.width_nm, r, Some(corner.at)).is_err() {
                return Ok(None);
            }
            let centre = corner.centre(r);
            // A corner that turns too little for an arc of this radius takes none.
            let Ok(plan) = plan_arc(corner, centre, rounded(centre), (r, 0.), crate::fresh_id()?) else { return Ok(None) };
            Ok(self.accepts(&plan, segments)?.then_some(plan))
        };
        if let Some(plan) = plan(largest)? {
            return Ok(Some(plan));
        }
        // Clearance does not shrink steadily with the radius: copper can block a middle radius
        // while a larger arc passes beside it. So the radius steps down from the largest by a
        // fixed interval, then refines the first fit toward the previous sample.
        let chord = super::super::fabrication::MIN_ARC_CHORD_NM as f64;
        let minimum = (chord / (2. * (corner.deflection() / 2.).sin())).ceil() as i64;
        let smallest = minimum.max((corner.width_nm + 1) / 2);
        // Obstacles can block disjoint ranges. Search from large to small so a blocked
        // midpoint cannot rule out every larger arc. Always include the minimum legal radius.
        if smallest >= largest {
            return Ok(None);
        }
        let step = (largest - smallest - 1) / RADIUS_BANDS + 1;
        let mut high = largest;
        while high > smallest {
            // Shallow turns can fail the minimum export chord at the width limit but
            // touch a branch by the next uniform sample. Subdivide this last band.
            let mut low = if high - smallest <= step && high - smallest > 1 && plan(smallest)?.is_none() {
                smallest + (high - smallest) / 2
            } else {
                (high - step).max(smallest)
            };
            if let Some(mut best) = plan(low)? {
                for _ in 0..SEARCH_STEPS {
                    if high - low < 2 {
                        break;
                    }
                    let middle = low + (high - low) / 2;
                    if let Some(found) = plan(middle)? {
                        low = middle;
                        best = found;
                    } else {
                        high = middle;
                    }
                }
                return Ok(Some(best));
            }
            high = low;
        }
        Ok(None)
    }

    /// Whether an arc keeps what its sharp corner had: every joint and contact, and the distance
    /// to other copper, to the board edge and from areas that forbid tracks, each unless the
    /// corner already fell short of it. The distances are measured on the arc and shortened legs
    /// as they will be stored, with integer ends, so an accepted arc passes the design check.
    fn accepts(&self, plan: &Planned, segments: &[Track]) -> Result<bool, CommandError> {
        let corner = &plan.corner;
        let (incoming, outgoing) = (&segments[corner.incoming.0], &segments[corner.outgoing.0]);
        let cuts = [(plan.arc.start, plan.consumed.0), (plan.arc.end, plan.consumed.1)];
        for (tangent, length) in cuts {
            let toward = vector(tangent, corner.at);
            let holds = |(at, layer): &(Point, Option<Uuid>)| {
                let from = vector(tangent, *at);
                let along = dot(from, toward) / length.max(1.);
                *at != corner.at
                    && layer.is_none_or(|layer| layer == corner.layer)
                    && along > JOINT_NM
                    && along < length
                    && (norm(from).powi(2) - along * along).max(0.).sqrt() <= JOINT_NM
            };
            if self.nearby(tangent, corner.at).any(holds) {
                return Ok(false);
            }
        }
        let layers = [corner.layer];
        let arc = Contour::circular(&plan.arc)?;
        let legs = [incoming, outgoing].map(|track| Contour::segment(track.start, track.end, track.width_nm));
        let [first, second] = legs;
        let legs = [first?, second?];
        let cut: Vec<Contour> = cuts.iter().map(|(tangent, _)| Contour::segment(*tangent, corner.at, corner.width_nm)).collect::<Result<_, _>>()?;
        let (nets, island) = self.joined.get(&incoming.id.to_string()).cloned().unwrap_or_default();
        let objects = self.query.objects();
        for piece in &cut {
            for index in self.query.candidates(piece, &layers)? {
                let object = &objects[index];
                let lost = !object.mechanical
                    && object.island == island
                    && !self.own.contains(&object.name)
                    && object.contour.touches(piece)
                    && !object.contour.touches(&arc);
                if lost {
                    return Ok(false);
                }
            }
        }
        // The arc, and each remaining leg whose new integer end left the segment's line, as
        // they will be stored.
        let mut pieces = vec![arc.clone()];
        for (track, from, to, tangent) in
            [(incoming, incoming.start, plan.arc.start, plan.arc.start), (outgoing, plan.arc.end, outgoing.end, plan.arc.end)]
        {
            if from != to && off_line(track, tangent) {
                pieces.push(Contour::segment(from, to, track.width_nm)?);
            }
        }
        for piece in &pieces {
            let probe = self.query.probe_membership_excluding(piece, &layers, &nets, |index| self.own.contains(&objects[index].name))?;
            let edge = probe.probe_rules.as_ref().map_or(self.rules, |applied| applied.hard_values(self.rules)).edge_clearance_nm;
            let nearer = probe.decisions.iter().any(|decision| {
                let before = legs.iter().map(|leg| leg.gap(&objects[decision.second].contour)).fold(f64::INFINITY, f64::min);
                (decision.clearance_violation || decision.conflicting_nets) && comes_nearer(before, decision.gap_nm, decision.clearance_nm as f64)
            });
            if nearer {
                return Ok(false);
            }
            if !self.outline.allows_copper(piece, edge) {
                let worse = self.outline.edges.iter().map(std::slice::from_ref).any(|line| {
                    let (gap, crosses) = edge_gap(line, piece);
                    let [(a, over_a), (b, over_b)] = [0, 1].map(|leg| edge_gap(line, &legs[leg]));
                    (crosses && !over_a && !over_b) || gap < edge as f64 && comes_nearer(a.min(b), gap, edge as f64)
                });
                if worse {
                    return Ok(false);
                }
            }
        }
        // An area the sharp corner enters refuses the route by itself.
        match self.keepouts.matches(&arc, &layers, Restriction::Tracks, &nets, None).next() {
            Some(Ok(_)) => Ok(false),
            Some(Err(error)) => Err(CommandError::Unavailable(error)),
            None => Ok(true),
        }
    }
}

#[cfg(test)]
mod tests;
