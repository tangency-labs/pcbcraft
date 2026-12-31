//! Through-via moves and connected drag inputs for the ordinary track cascade.
use super::*;
use crate::board::{
    clearance::ObjectKind,
    track::{Ends, replacements::retained_joint},
};

/// A sparse set of source contours translated before the track cascade.
/// Every follower remains a single segment with the original identity.
#[derive(Default)]
pub(super) struct Motion {
    contours: BTreeMap<usize, Contour>,
    tracks: Vec<Replacement>,
    vias: Vec<ViaMove>,
}

/// Plane contacts for one immutable solve, yielding before each via's check.
#[derive(Default)]
struct ViaPours(crate::board::route::pours::PlaneContacts);

impl ViaPours {
    /// Pin vias that touch current filled copper of their own net, or its authored outline while
    /// that fill is unavailable. Foreign pours clear around displaced copper on refill.
    async fn contacts(&mut self, query: &ClearanceQuery, via: &Object) -> Result<bool, CommandError> {
        super::super::search::yield_unit().await;
        self.0.pins(query.authority(), via)
    }
}

impl Motion {
    /// Observe the tentative move before guide or cascade validation on the same snapshot.
    #[cfg(test)]
    pub(super) fn preview_for_test(query: &ClearanceQuery, request: &Request) -> Vec<ViaMove> {
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Poll, Waker},
        };
        let mut job = pin!(async {
            let chains = chains::capture(query).await.unwrap();
            let guide = super::super::posture::elbow(request.head, request.target, request.posture, request.flipped);
            let pickup = pickup(query, request).unwrap();
            let route = gesture_geometry(query, request, &pickup.nets, &guide).unwrap();
            let empty = BTreeSet::new();
            Self::vias(query, &route, &chains, &pickup, MAX_BUDGET, &AtomicUsize::new(0), PriorView::plain(&chains, &empty, &empty))
                .await
                .unwrap()
                .vias
        });
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..MAX_BUDGET {
            if let Poll::Ready(vias) = job.as_mut().poll(&mut cx) {
                return vias;
            }
        }
        panic!("tentative via search exceeded the test work bound")
    }

    /// Capture each via hit by the fixed prefix or preferred incoming elbow in source order.
    /// Unsupported contacts pin the via. The ordinary walkaround then sees it as fixed.
    async fn vias(
        query: &ClearanceQuery,
        route: &[(Contour, Vec<Uuid>)],
        chains: &Chains,
        pickup: &Pickup,
        budget: usize,
        progress: &AtomicUsize,
        prior: PriorView<'_>,
    ) -> Result<Self, CommandError> {
        let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Missing board.".into()))?;
        let mut result = Self::default();
        if view.vias().is_empty() {
            return Ok(result);
        }

        let mut pours = ViaPours::default();
        for (shape, layers) in route {
            super::super::search::yield_unit().await;
            let candidates = query.candidates(shape, layers)?;
            let eligible: BTreeMap<_, _> = candidates
                .iter()
                .filter_map(|&i| {
                    let item = &query.objects()[i];
                    if item.kind != ObjectKind::Via
                        || pickup.islands.contains(&item.island)
                        || prior.frozen.contains(&prior.owner[i])
                        || result.contours.contains_key(&i)
                        || (!pickup.nets.is_empty() && pickup.nets == item.intended_nets)
                    {
                        return None;
                    }
                    let id = Uuid::parse_str(&item.name).ok()?;
                    let via = view.vias().binary_search_by_key(&id, |v| v.id).ok()?;
                    (!view.vias()[via].locked).then_some((i, id))
                })
                .collect();
            if eligible.is_empty() {
                continue;
            }
            if !charge(progress, budget).await {
                break;
            }
            // Non-via contacts can affect the probe's net membership and pair clearances.
            for hit in query.probe_candidates(shape, &pickup.nets, candidates.into_iter())?.decisions {
                let i = hit.second;
                let Some(&id) = eligible.get(&i) else { continue };
                if !hit.touches && hit.gap_nm >= hit.clearance_nm as f64 {
                    continue;
                }
                let item = &query.objects()[i];
                if pours.contacts(query, item).await? {
                    continue;
                }
                let mut attached = Vec::new();
                let mut pinned = false;
                for j in query.candidates(&item.contour, &item.layers)? {
                    super::super::search::yield_unit().await;
                    if j == i || !item.contour.touches(&query.objects()[j].contour) {
                        continue;
                    }
                    if let Some(track) = chains.tracks.get(&j)
                        && !track.locked
                        && !prior.frozen.contains(&prior.owner[j])
                        && !prior.replaced_owners.contains(&prior.owner[j])
                        && [track.start, track.end].contains(&item.at)
                        && !result.contours.contains_key(&j)
                    {
                        attached.push(j);
                    } else {
                        pinned = true;
                        break;
                    }
                }
                if pinned {
                    continue;
                }
                let Some(hull) = super::super::hull::Hull::grown(
                    shape.vertices(),
                    shape.radius + item.contour.radius + hit.clearance_nm as f64 + 2.,
                    Posture::Diagonal,
                ) else {
                    continue;
                };
                for at in hull.exits(item.at) {
                    if progress.load(Ordering::Relaxed) >= budget {
                        return Ok(result);
                    }
                    let mut moved = BTreeMap::from([(i, Contour::capsule(at, at, item.contour.radius))]);
                    let mut paths = Vec::new();
                    for j in &attached {
                        let t = &chains.tracks[j];
                        let ends = [t.start, t.end].map(|p| if p == item.at { at } else { p });
                        if ends[0] == ends[1] {
                            break;
                        }
                        moved.insert(*j, Contour::capsule(ends[0], ends[1], t.width_nm as f64 / 2.));
                        paths.push(Replacement { track: t.id, points: ends.to_vec() });
                    }
                    if paths.len() != attached.len() || !result.legal(query, &moved, route, &pickup.nets, budget, progress).await? {
                        continue;
                    }
                    result.contours.extend(moved);
                    result.vias.push(ViaMove { via: id, at });
                    result.tracks.extend(paths);
                    break;
                }
            }
        }
        Ok(result)
    }

    /// Check every translated body on all occupied layers, with its original class and contacts.
    /// Approved motions are tested at their new locations and incoming copper stays reserved.
    async fn legal(
        &self,
        query: &ClearanceQuery,
        moved: &BTreeMap<usize, Contour>,
        route: &[(Contour, Vec<Uuid>)],
        nets: &[usize],
        budget: usize,
        progress: &AtomicUsize,
    ) -> Result<bool, CommandError> {
        let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Missing board.".into()))?;
        let outline = view.outline_edges();
        let baseline = query.authority().rules().values;
        for (&i, shape) in moved {
            if !charge(progress, budget).await {
                return Ok(false);
            }
            let old = &query.objects()[i];
            use crate::board::footprint_rule_area::Restriction;
            if let Some(rule) = Restriction::for_copper(old.kind)
                && query.authority().restricted_area(shape, &old.layers, rule, &old.intended_nets)?.is_some()
            {
                return Ok(false);
            }
            let probe = query
                .probe_membership_excluding(shape, &old.layers, &old.intended_nets, |j| moved.contains_key(&j) || self.contours.contains_key(&j))?;
            let rules = probe.probe_rules.as_ref().map_or(baseline, |p| p.hard_values(baseline));
            if !Uuid::parse_str(&old.name).is_ok_and(|id| crate::board::track::replacements::joint_sizes(view, id, shape, rules))
                || !outline.allows_copper(shape, rules.edge_clearance_nm)
            {
                return Ok(false);
            }
            for j in query.candidates(&old.contour, &old.layers)? {
                super::super::search::yield_unit().await;
                let other = &query.objects()[j];
                if i != j
                    && old.contour.touches(&other.contour)
                    && !retained_joint(old, other, shape, moved.get(&j).or(self.contours.get(&j)).unwrap_or(&other.contour), 0.)
                {
                    return Ok(false);
                }
            }
            for hit in probe.decisions {
                let other = &query.objects()[hit.second];
                if hit.conflicting_nets
                    || (hit.gap_nm < hit.clearance_nm as f64 || hit.touches)
                        && (other.mechanical || !retained_joint(old, other, shape, &other.contour, hit.clearance_nm as f64))
                {
                    return Ok(false);
                }
            }
            for (&j, other_shape) in self.contours.iter().chain(moved) {
                super::super::search::yield_unit().await;
                let other = &query.objects()[j];
                let clearance = query.obstacle_clearance(&old.intended_nets, other) as f64;
                if i != j
                    && old.layers.iter().any(|l| other.layers.contains(l))
                    && (shape.touches(other_shape) || shape.gap(other_shape) < clearance)
                    && !retained_joint(old, other, shape, other_shape, clearance)
                {
                    return Ok(false);
                }
            }
            for (other, layers) in route {
                super::super::search::yield_unit().await;
                if layers.iter().any(|l| old.layers.contains(l))
                    && (shape.touches(other) || shape.gap(other) < query.membership_clearance(&old.intended_nets, nets) as f64)
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Keep moved joints fixed throughout the subsequent track cascade.
    fn projection(&self, query: &ClearanceQuery, owner: &[usize]) -> Result<Option<(ClearanceQuery, BTreeSet<usize>)>, CommandError> {
        if self.vias.is_empty() {
            return Ok(None);
        }
        let mut items = query.objects().to_vec();
        let mut frozen = BTreeSet::new();
        for (&i, shape) in &self.contours {
            items[i].at = shape.core[0];
            items[i].contour = shape.clone();
            frozen.insert(owner[i]);
        }
        Ok(Some((query.with_objects(items)?, frozen)))
    }

    /// Try moving only vias obstructing the preferred path. If that exact guide fails,
    /// discard its moves before the ordinary solver considers a different incoming path.
    pub(super) async fn route(
        query: &ClearanceQuery,
        chains: &Chains,
        request: &Request,
        pickup: &Pickup,
        budget: usize,
        progress: Arc<AtomicUsize>,
        prior: PriorView<'_>,
    ) -> Result<Option<Plan>, CommandError> {
        let guide = super::super::posture::elbow(request.head, request.target, request.posture, request.flipped);
        let route = gesture_geometry(query, request, &pickup.nets, &guide)?;
        let motion = Self::vias(query, &route, chains, pickup, budget, &progress, prior).await?;
        let Some((projected, frozen)) = motion.projection(query, prior.owner)? else { return Ok(None) };
        let combined: BTreeSet<usize> = prior.frozen.iter().chain(&frozen).copied().collect();
        let search_prior = PriorView { frozen: &combined, ..prior };
        let search = Search::prepare(&projected, chains, request, budget, progress, pickup.clone(), search_prior).await?;
        // At a fixed vertex the open guide is a single point. The ordinary walker
        // certifies that point before the cascade rechecks the whole fixed prefix.
        let approach = if request.head == request.target { Approach::Walk(request.flipped) } else { Approach::Continue(guide) };
        let mut plan = search.solve_guides(request, std::iter::once(approach)).await?;
        if plan.outcome != Outcome::Reached {
            return Ok(None);
        }
        motion.finish(&mut plan);
        Ok(Some(plan))
    }

    /// Include accepted joint changes in the same placement and diagnostics as track changes.
    fn finish(self, plan: &mut Plan) {
        plan.via_moves = self.vias;
        plan.replacements.extend(self.tracks);
        plan.replacements.sort_by_key(|r| r.track);
        if let Some(stats) = &mut plan.shove {
            stats.displaced_tracks = plan.replacements.len();
        }
    }
}

/// Reserve the exact fixed pieces and open segment geometry used for this candidate.
fn gesture_geometry(query: &ClearanceQuery, request: &Request, nets: &[usize], points: &[Point]) -> Result<Vec<(Contour, Vec<Uuid>)>, CommandError> {
    let mut route: Vec<_> = request.fixed.iter().map(|p| p.geometry(query, nets)).collect::<Result<_, _>>()?;
    route.extend(points.windows(2).map(|p| (Contour::capsule(p[0], p[1], request.width_nm as f64 / 2.), vec![request.layer])));
    Ok(route)
}

/// Plan a connected drag against captured copper. The final reshape command validates all
/// original contacts and the exact geometry it will publish, independently of the planner.
pub(in crate::board::route) async fn drag(
    query: &ClearanceQuery,
    ends: Vec<Ends>,
    mode: Mode,
    cursor_drag: bool,
    merge_same_net: bool,
    budget: usize,
    progress: Arc<AtomicUsize>,
) -> Result<Plan, CommandError> {
    let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Missing board.".into()))?;
    // Bound the directly supplied geometry by the existing placement gesture budget.
    if ends.len() > crate::board::track::MAX_PATH_POINTS {
        return Err(CommandError::InvalidParams("A routing drag supports at most 256 directly moved tracks.".into()));
    }
    let first = ends.first().ok_or_else(|| CommandError::InvalidParams("Empty drag.".into()))?;
    let tracks = view.tracks();
    let primary = crate::board::track::drag_source(tracks, first.track)?;
    let first_points = first.points();
    let active_leg = crate::board::track::dragged_span(primary, &first_points);
    let (head, target) = (first_points[active_leg], first_points[active_leg + 1]);
    let primary_motion = if !first.bends.is_empty() {
        (midpoint(primary.start, primary.end), midpoint(head, target))
    } else if primary.start != first.start {
        (primary.start, first.start)
    } else {
        (primary.end, first.end)
    };
    let mut moved = BTreeSet::new();
    let mut fixed = Vec::new();
    let mut fixed_motion = Vec::new();
    let mut requested = Vec::new();
    for (k, row) in ends.iter().enumerate() {
        super::super::search::yield_unit().await;
        let track = crate::board::track::drag_source(tracks, row.track)?;
        let points = row.points();
        if track.locked || track.layer != primary.layer || !moved.insert(row.track) || points.windows(2).any(|leg| leg[0] == leg[1]) {
            return Err(CommandError::InvalidParams("Drag distinct unlocked segments on one layer without collapsing them.".into()));
        }
        if !row.bends.is_empty() {
            // A soft corner may move with its adjoining track. Keep an endpoint
            // captured on a pad or via fixed even when the return takes a new shape.
            for (source_end, proposed) in [(track.start, row.start), (track.end, row.end)] {
                if source_end != proposed {
                    let cap = Contour::capsule(source_end, source_end, track.width_nm as f64 / 2.);
                    for index in query.candidates(&cap, &[track.layer])? {
                        let object = &query.objects()[index];
                        if matches!(object.kind, ObjectKind::Pad | ObjectKind::Via) && object.contour.touches(&cap) {
                            return Err(CommandError::InvalidParams("The dragged track must retain its pad or via contact.".into()));
                        }
                    }
                }
            }
            requested.push(Replacement { track: row.track, points: points.clone() });
        }
        let motion = if track.start != row.start && track.end != row.end {
            (midpoint(track.start, track.end), midpoint(row.start, row.end))
        } else {
            primary_motion
        };
        for (leg, pair) in points.windows(2).enumerate() {
            if k != 0 || leg != active_leg {
                fixed.push(FixedCopper::Segment { start: pair[0], end: pair[1], layer: track.layer, width_nm: track.width_nm });
                fixed_motion.push(motion);
            }
        }
        if fixed.len() >= crate::board::track::MAX_PATH_POINTS {
            return Err(CommandError::InvalidParams("A routing drag supports at most 256 directly moved legs.".into()));
        }
    }
    let mut items = Vec::new();
    let mut membership = None;
    let mut originals = BTreeMap::new();
    for object in query.objects() {
        super::super::search::yield_unit().await;
        if let Ok(id) = Uuid::parse_str(&object.name)
            && moved.contains(&id)
        {
            if mode != Mode::Highlight {
                originals.insert(id, object);
            }
            let intent = (object.island, object.intended_nets.clone());
            if membership.replace(intent.clone()).is_some_and(|old| old != intent) {
                return Err(CommandError::InvalidParams("Dragged tracks must belong to one connected island.".into()));
            }
        } else {
            items.push(object.clone());
        }
    }
    let (island, nets) = membership.ok_or_else(|| CommandError::InvalidParams("Missing drag source.".into()))?;
    // A return faces the dragged island itself, not the board's widest class pair.
    let clearance = query.membership_clearance(&nets, &nets) as f64;
    for path in &requested {
        let track = crate::board::track::drag_source(tracks, path.track)?;
        let spacing = drag_return_spacing(&path.points, track.width_nm as f64 + clearance);
        if !chains::legal_stroke(&path.points, spacing).await {
            return Err(CommandError::InvalidParams("A dragged path cannot fold back or cross itself.".into()));
        }
    }
    if mode == Mode::Highlight {
        // The compound validator tests the exact requested legs against fixed obstacles.
        return Ok(fixed_drag_plan(requested, 0));
    }
    let origin = items.iter().position(|o| !o.mechanical && o.island == island);
    let projected = query.with_objects(items)?;
    if mode == Mode::Walkaround {
        return walk_drag(query, &projected, &ends, &originals, merge_same_net, budget, progress).await;
    }
    let chains = chains::capture(&projected).await?;
    let request = Request {
        head,
        target,
        width_nm: primary.width_nm,
        layer: primary.layer,
        origin: None,
        fixed,
        replacements: Vec::new(),
        via_moves: Vec::new(),
        merge_same_net,
        mode: Mode::Shove,
        posture: Posture::Diagonal,
        flipped: false,
        previous: Vec::new(),
    };
    let pickup = Pickup { source: origin, nets, islands: BTreeSet::from([island]) };
    let empty = BTreeSet::new();
    let motion = if mode == Mode::ShoveVias {
        let route = gesture_geometry(&projected, &request, &pickup.nets, &[head, target])?;
        Motion::vias(&projected, &route, &chains, &pickup, budget, &progress, PriorView::plain(&chains, &empty, &empty)).await?
    } else {
        Motion::default()
    };
    let projection = motion.projection(&projected, &chains.owner)?;
    let (geometry, frozen) = projection.as_ref().map_or((&projected, &empty), |(q, f)| (q, f));
    let mut search = Search::prepare(geometry, &chains, &request, budget, progress, pickup, PriorView::plain(&chains, frozen, &empty)).await?;
    // Track each moved leg's motion in the cascade's contour order. Followers
    // that pivot around a stationary endpoint keep the primary push direction.
    fixed_motion.push(primary_motion);
    search.drag_directions = Some(fixed_motion);
    let mut plan = search.solve_guides(&request, std::iter::once(Approach::Drag(vec![head, target]))).await?;
    if (mode == Mode::Shove || mode == Mode::ShoveVias && projection.is_none())
        && plan.outcome != Outcome::Reached
        && plan.blocker.as_ref().is_some_and(|blocker| {
            search.query.objects().iter().enumerate().any(|(i, object)| object.name == *blocker && !search.movable.contains(&i))
        })
        && let Some((detour, replacement)) = detour_drag(&mut search, query, &request, first, &first_points, active_leg, &originals).await?
    {
        requested.retain(|path| path.track != first.track);
        requested.push(replacement);
        plan = detour;
    }
    if plan.outcome == Outcome::Reached {
        motion.finish(&mut plan);
        plan.replacements.extend(requested);
        if cursor_drag && let Some(blocker) = super::sweep::obstruction(query, tracks, &ends, &moved, &plan.replacements, &search.pickup).await? {
            return Err(CommandError::CopperCollision { blockers: BTreeSet::from([blocker]) });
        }
    }
    Ok(plan)
}

/// Find a detour on the fixed-only projection, then run the normal cascade
/// against the original movable copper. The requested ends stay in place.
async fn detour_drag(
    search: &mut Search<'_>,
    query: &ClearanceQuery,
    request: &Request,
    source: &Ends,
    original: &[Point],
    active: usize,
    objects: &BTreeMap<Uuid, &Object>,
) -> Result<Option<(Plan, Replacement)>, CommandError> {
    let leg = Ends { track: source.track, start: request.head, end: request.target, bends: Vec::new() };
    let mut detour = match walk_drag(query, &search.geometry, &[leg], objects, request.merge_same_net, search.budget, search.progress.clone()).await {
        Ok(detour) => detour,
        Err(CommandError::CopperCollision { .. } | CommandError::InvalidParams(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(guide) = detour.replacements.pop() else { return Ok(None) };
    let mut points = original[..active].to_vec();
    points.extend(guide.points.iter().copied());
    points.extend(&original[active + 2..]);
    let clearance = query.membership_clearance(&search.pickup.nets, &search.pickup.nets) as f64;
    if points.len() > crate::board::track::MAX_PATH_POINTS || !chains::legal_stroke(&points, request.width_nm as f64 + clearance).await {
        return Ok(None);
    }
    if let Some(stitched) = stitch_detour(original, &guide.points, active)
        && chains::legal_stroke(&stitched, request.width_nm as f64 + clearance).await
        && let Some(candidate) = solve_stitched_drag(search, request, original.len() - 2, &stitched).await?
    {
        return Ok(Some((candidate, Replacement { track: source.track, points: stitched })));
    }
    let plan = search.solve_guides(request, std::iter::once(Approach::Drag(guide.points))).await?;
    Ok((plan.outcome == Outcome::Reached).then_some((plan, Replacement { track: source.track, points })))
}

/// A detour can bypass a requested shoulder if its adjacent inner leg meets
/// the original return before that shoulder. Keep the ends of the source path
/// and the attained lane fixed, changing at most the two joins to that lane.
fn stitch_detour(original: &[Point], guide: &[Point], active: usize) -> Option<Vec<Point>> {
    if guide.len() < 4 {
        return None;
    }
    let end = guide.len() - 1;
    let front = active.checked_sub(1).and_then(|i| seam_intersection(original[i], guide[0], [guide[1], guide[2]]));
    let back = original.get(active + 2).and_then(|&fixed| seam_intersection(fixed, guide[end], [guide[end - 1], guide[end - 2]]));
    if front.is_none() && back.is_none() {
        return None;
    }
    let mut points = original[..active].to_vec();
    points.extend(front);
    let first_kept = if front.is_some() { 2 } else { 0 };
    let past_kept = if back.is_some() { end - 1 } else { end + 1 };
    points.extend_from_slice(&guide[first_kept..past_kept]);
    points.extend(back);
    points.extend(&original[active + 2..]);
    points.dedup();
    Some(points)
}

/// Intersect the preserved return and the attained lane on the nanometre
/// lattice. A shortcut may trim the return and extend the lane toward it.
fn seam_intersection(fixed: Point, shoulder: Point, [near, inner]: [Point; 2]) -> Option<Point> {
    let join = local::intersection([fixed, shoulder], [near, inner])?;
    let dot = |a: Point, b: Point, c: Point, d: Point| {
        i128::from(b.x_nm - a.x_nm) * i128::from(d.x_nm - c.x_nm) + i128::from(b.y_nm - a.y_nm) * i128::from(d.y_nm - c.y_nm)
    };
    (join != shoulder && dot(fixed, shoulder, fixed, join) >= 0 && dot(fixed, shoulder, join, shoulder) > 0 && dot(near, inner, join, near) >= 0)
        .then_some(join)
}

/// Check the shortened stroke with the same fixed obstacles and cascade. Its
/// primary legs replace the existing reservation, and the other tracks keep
/// their inputs. Give the optional trial at most 512 probes and at most a
/// quarter of the remaining shared work so the original detour can still run.
async fn solve_stitched_drag(
    search: &mut Search<'_>,
    request: &Request,
    primary_fixed: usize,
    points: &[Point],
) -> Result<Option<Plan>, CommandError> {
    let used = search.progress.load(Ordering::Relaxed);
    let remaining = search.budget.saturating_sub(used);
    if remaining < 512 {
        return Ok(None);
    }
    let [head, .., target] = points else { return Ok(None) };
    let mut route = request.clone();
    route.fixed.drain(..primary_fixed);
    route.head = *head;
    route.target = *target;
    let fixed = search.fixed.split_off(primary_fixed);
    let mut old_fixed = std::mem::replace(&mut search.fixed, fixed);
    let old_directions = search.drag_directions.take();
    search.drag_directions = old_directions.as_ref().map(|directions| directions[primary_fixed..].to_vec());
    let old_budget = search.budget;
    search.budget = used + (remaining / 4).min(512);
    // An exact drag guide uses neither the incoming path overlay nor a new walk.
    let result = search.solve_guides(&route, std::iter::once(Approach::Drag(points.to_vec()))).await;
    search.budget = old_budget;
    search.drag_directions = old_directions;
    old_fixed.append(&mut search.fixed);
    search.fixed = old_fixed;
    let plan = result?;
    Ok((plan.outcome == Outcome::Reached).then_some(plan))
}

/// Represent the motion of a pivoted or translated non-primary drag leg.
fn midpoint(a: Point, b: Point) -> Point {
    Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: a.y_nm.midpoint(b.y_nm) }
}

/// The short octilinear detour just outside a 45-degree track's elbow has a
/// monotone projection along its source. Its nearby returns share one stroke,
/// with crossings and reversals still checked by the exact centerline test.
fn drag_return_spacing(points: &[Point], spacing: f64) -> f64 {
    let (Some(start), Some(end)) = (points.first(), points.last()) else { return spacing };
    let (dx, dy) = (end.x_nm - start.x_nm, end.y_nm - start.y_nm);
    if dx != 0
        && dx.abs() == dy.abs()
        && points.len() <= 6
        && points.windows(2).all(|leg| {
            Posture::Diagonal.allows(leg[0], leg[1]) && (leg[1].x_nm - leg[0].x_nm) * dx.signum() + (leg[1].y_nm - leg[0].y_nm) * dy.signum() >= 0
        })
    {
        0.
    } else {
        spacing
    }
}

/// Route each reshaped leg around fixed obstacles, retaining its source membership and
/// endpoints. Compound validation checks the resulting paths and all mutual contacts.
async fn walk_drag(
    query: &ClearanceQuery,
    projected: &ClearanceQuery,
    ends: &[Ends],
    originals: &BTreeMap<Uuid, &Object>,
    merge_same_net: bool,
    budget: usize,
    progress: Arc<AtomicUsize>,
) -> Result<Plan, CommandError> {
    use super::super::walkaround::{Stop, Walker};
    let mut paths = Vec::new();
    for row in ends {
        let old = originals.get(&row.track).ok_or_else(|| CommandError::InvalidParams("Missing drag source track.".into()))?;
        let mut contacts = BTreeSet::new();
        for index in query.candidates(&old.contour, &old.layers)? {
            super::super::search::yield_unit().await;
            let other = &query.objects()[index];
            if old.contour.touches(&other.contour) {
                contacts.insert(other.name.clone());
            }
        }
        let intended = row.points();
        let mut points = vec![row.start];
        for leg in intended.windows(2) {
            let request = Request {
                head: leg[0],
                target: leg[1],
                width_nm: (old.contour.radius * 2.) as i64,
                layer: old.layers[0],
                origin: None,
                fixed: Vec::new(),
                replacements: Vec::new(),
                via_moves: Vec::new(),
                merge_same_net,
                mode: Mode::Walkaround,
                posture: Posture::Diagonal,
                flipped: false,
                previous: Vec::new(),
            };
            let mut walker = Walker::new(projected, &request, budget, progress.clone())?;
            walker.inherit(old, (!merge_same_net).then(|| contacts.clone()));
            let result = async {
                if walker.clear_drag_leg(leg[0], leg[1]).await? {
                    return Ok(None);
                }
                walker.run(&request).await.map(Some)
            }
            .await;
            match result {
                Ok(None) => points.push(leg[1]),
                Ok(Some(plan)) if plan.outcome == Outcome::Reached => points.extend(plan.points.into_iter().skip(1)),
                Err(Stop::Failed(error)) => return Err(error),
                Err(Stop::Exhausted) => return Err(CommandError::InvalidParams("Segment drag ran out of walkaround work.".into())),
                Ok(Some(plan)) => {
                    if let Some(blocker) = plan.blocker {
                        return Err(CommandError::CopperCollision { blockers: BTreeSet::from([blocker]) });
                    }
                    return Err(CommandError::InvalidParams("Segment drag could not walk around the fixed copper.".into()));
                }
            }
            if points.len() > crate::board::track::MAX_PATH_POINTS {
                return Err(CommandError::InvalidParams("Segment drag detour has too many bends.".into()));
            }
        }
        if points != [row.start, row.end] {
            let clearance = query.membership_clearance(&old.intended_nets, &old.intended_nets) as f64;
            let spacing = old.contour.radius * 2. + clearance;
            let spacing = if row.bends.is_empty() { spacing } else { drag_return_spacing(&points, spacing) };
            if !chains::legal_stroke(&points, spacing).await {
                return Err(CommandError::InvalidParams("Segment drag detour overlaps or returns too close to itself.".into()));
            }
            paths.push(Replacement { track: row.track, points });
        }
    }
    Ok(fixed_drag_plan(paths, progress.load(Ordering::Relaxed)))
}

/// A fixed-obstacle drag reports only replacement paths for tracks being reshaped.
fn fixed_drag_plan(replacements: Vec<Replacement>, probes: usize) -> Plan {
    Plan {
        adjusted_target: None,
        start_blocked: false,
        start_blocker: None,
        replacements,
        via_moves: Vec::new(),
        shove: None,
        points: Vec::new(),
        narrowed: None,
        outcome: Outcome::Reached,
        blocker: None,
        collisions: Default::default(),
        probes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Poll, Waker};

    /// Several vias on one net share the same cached authored zone material.
    /// A via fully inside a cutout is clear, while a cap overlapping the outer
    /// edge still makes contact even with its center outside the zone.
    #[test]
    fn same_net_via_checks_reuse_authored_zone_material() {
        use crate::board::track::tests::{copper_layers, routed_fixture, view};
        let mut session = routed_fixture();
        let layer = copper_layers(&session)[0];
        let anchor = session.snapshot().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
        let target = json!({"kind":"derived","anchor":anchor});
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let (far, cutout, edge) = (p(45_000_000, 45_000_000), p(35_000_000, 35_000_000), p(40_100_000, 35_000_000));
        for at in [far, cutout, edge] {
            session.apply(crate::ADD_VIA, &json!({"at":at,"target":target,"expected_revision":session.revision()})).unwrap();
        }
        let exterior = [p(30_000_000, 30_000_000), p(40_000_000, 30_000_000), p(40_000_000, 40_000_000), p(30_000_000, 40_000_000)];
        let hole = [p(34_000_000, 34_000_000), p(34_000_000, 36_000_000), p(36_000_000, 36_000_000), p(36_000_000, 34_000_000)];
        session
            .apply(
                crate::board::zones::ADD_ZONE,
                &json!({"layer":layer,"target":target,"points":exterior,"holes":[hole],"expected_revision":session.revision()}),
            )
            .unwrap();
        let view = view(&session);
        let query = session.clearance_query_with_rules(view.target, &json!({})).unwrap();
        let mut pours = ViaPours::default();
        let mut context = Context::from_waker(Waker::noop());
        for (at, expected) in [(far, false), (cutout, false), (edge, true)] {
            let via = query.objects().iter().find(|object| object.kind == ObjectKind::Via && object.at == at).unwrap();
            {
                let mut probe = std::pin::pin!(pours.contacts(&query, via));
                assert!(matches!(probe.as_mut().poll(&mut context), Poll::Pending));
                assert_eq!(probe.as_mut().poll(&mut context).map(Result::unwrap), Poll::Ready(expected));
            }
            assert_eq!(pours.0.outlines.keys().copied().collect::<Vec<_>>(), [view.zones()[0].id]);
        }
    }

    /// A fixed via blocks the optional return shortcut. The fallback must keep
    /// both the primary return and the follower reservation in their old order.
    #[test]
    fn blocked_stitch_restores_fixed_copper_and_motion() {
        let mut session = crate::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let at = |x_nm, y_nm| Point { x_nm, y_nm };
        let via = at(36_000_000, 30_000_000);
        session.apply(crate::ADD_VIA, &json!({"at":via,"expected_revision":session.revision()})).unwrap();
        let board = crate::board::track::tests::view(&session);
        let layer = crate::board::track::tests::copper_layers(&session)[0];
        let query = session.clearance_query_with_rules(board.target, &json!({})).unwrap();
        let request = Request {
            head: at(30_000_000, 31_000_000),
            target: at(42_000_000, 31_000_000),
            origin: None,
            layer,
            width_nm: 250_000,
            posture: Posture::Diagonal,
            flipped: false,
            previous: Vec::new(),
            fixed: vec![
                FixedCopper::Segment { start: at(30_000_000, 30_000_000), end: at(30_000_000, 31_000_000), layer, width_nm: 250_000 },
                FixedCopper::Segment { start: at(42_000_000, 31_000_000), end: at(43_000_000, 32_000_000), layer, width_nm: 250_000 },
            ],
            replacements: Vec::new(),
            via_moves: Vec::new(),
            mode: Mode::Shove,
            merge_same_net: false,
        };
        let mut scenario = std::pin::pin!(async {
            let chains = chains::capture(&query).await.unwrap();
            let pickup = Pickup { source: None, nets: Vec::new(), islands: BTreeSet::new() };
            let progress = Arc::new(AtomicUsize::new(0));
            let empty = BTreeSet::new();
            let mut search =
                Search::prepare(&query, &chains, &request, 10_000, progress, pickup, PriorView::plain(&chains, &empty, &empty)).await.unwrap();
            let fixed = search.fixed.clone();
            let motion = vec![(at(0, 0), at(0, 1)), (at(1, 0), at(1, 1)), (at(2, 0), at(2, 1))];
            search.drag_directions = Some(motion.clone());

            let stitched = [at(30_000_000, 30_000_000), at(41_000_000, 30_000_000), request.target];
            assert!(solve_stitched_drag(&mut search, &request, 1, &stitched).await.unwrap().is_none());
            assert_eq!(search.fixed, fixed);
            assert_eq!(search.drag_directions, Some(motion));
            assert_eq!(search.budget, 10_000);
        });
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..10_000 {
            if let Poll::Ready(()) = scenario.as_mut().poll(&mut context) {
                return;
            }
        }
        panic!("blocked shortcut did not finish");
    }
}
