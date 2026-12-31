//! Keep the original trace directions when a short connected drag moves neighboring bends.
use super::*;
use crate::board::route::walkaround::{Stop, Walker};

/// Find the clearance boundary for a parallel collision with overlapping spans.
/// Try nearest lattice rounding first, then round away from the colliding leg.
pub(super) fn parallel_offsets(incoming: &Contour, hit: &Contour, clearance: i64, from: Point, toward: Point) -> Option<[Point; 2]> {
    let (dx, dy) = direction(hit.core[0], hit.core[1]);
    let (ux, uy) = direction(incoming.core[0], incoming.core[1]);
    if (dx, dy) == (0, 0) || (ux, uy) == (0, 0) || dx * uy != dy * ux {
        return None;
    }
    let project = |point| {
        let (x, y) = direction(hit.core[0], point);
        dx * x + dy * y
    };
    let (a, b) = (project(incoming.core[0]), project(incoming.core[1]));
    if a.max(b) <= 0 || a.min(b) >= dx * dx + dy * dy {
        return None;
    }
    let cross = |a, b| {
        let (x, y) = direction(a, b);
        dx * y - dy * x
    };
    let side = cross(from, toward).signum();
    let separation = cross(hit.core[0], incoming.core[0]);
    if side == 0 || separation.signum() == side {
        return None;
    }
    let (dx, dy) = (dx as f64, dy as f64);
    let span = dx.hypot(dy);
    let distance = clearance as f64 + incoming.radius + hit.radius - separation.abs() as f64 / span;
    if distance <= 0. {
        return None;
    }
    let scale = side as f64 * distance / span;
    let (x, y) = (-dy * scale, dx * scale);
    let outward = |value: f64| value.abs().ceil().copysign(value) as i64;
    Some([Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }, Point { x_nm: outward(x), y_nm: outward(y) }])
}

/// Try translating up to three adjacent legs, intersecting their shifted centerlines
/// with the original entry and exit. All other original and protected stations stay fixed.
pub(super) async fn path(
    search: &Search<'_>,
    obstacles: RouteObstacles<'_>,
    request: &Request,
    source: usize,
    push: Push,
) -> Result<Option<Vec<Point>>, Stop> {
    let chain = &search.chains.units[&source];
    let track = &search.chains.tracks[&source];
    let shift = Point { x_nm: push.toward.x_nm - push.from.x_nm, y_nm: push.toward.y_nm - push.from.y_nm };
    let offsets = [100, 102, 104, 50, 150, 200].map(|percent| Point { x_nm: shift.x_nm * percent / 100, y_nm: shift.y_nm * percent / 100 });
    let local = Request { layer: track.layer, width_nm: track.width_nm, ..request.clone() };
    let mut walker = Walker::new(obstacles, &local, search.budget, search.progress.clone()).map_err(Stop::Failed)?;
    walker.inherit(&search.query.objects()[source], (!request.merge_same_net).then(|| chain.contacts.clone()));
    let original: Vec<_> = chain.anchors.iter().map(|anchor| anchor.point).collect();

    for (hit, offsets) in std::iter::once((push.hit, offsets.as_slice())).chain(push.lateral.iter().map(|(hit, offsets)| (*hit, offsets.as_slice())))
    {
        let hit_source = search.source_of(hit);
        let Some(member) = chain.members.iter().position(|&(index, _)| index == hit_source) else { continue };
        let Some(center) = chain.anchors.iter().position(|anchor| anchor.order == member as f64) else { continue };
        if chain.anchors.get(center + 1).is_none_or(|anchor| anchor.order != member as f64 + 1.) {
            continue;
        }
        for extent in 1..=3 {
            // A short anchored return can clear by following the adjacent shifted line.
            for first in center.saturating_sub(extent)..=center + 1 {
                let last = first + extent;
                if first == 0 || last + 1 >= original.len() || chain.anchors[first..=last].iter().any(|anchor| anchor.protected) {
                    continue;
                }
                for &offset in offsets {
                    let Some(candidate) = translate(&original, first, last, offset) else { continue };
                    let mut legal = true;
                    for (leg, before) in candidate[first - 1..=last + 1].windows(2).zip(original[first - 1..=last + 1].windows(2)) {
                        if !walker.displacement_leg(leg[0], leg[1], [before[0], before[1]]).await? {
                            legal = false;
                            break;
                        }
                    }
                    if !legal {
                        continue;
                    }
                    if let Some(parts) = split_chain(search.chains, source, &candidate)
                        && !parts.is_empty()
                        && search.chains.legal_replacements(search.query, chain, &parts, request.merge_same_net).await.map_err(Stop::Failed)?
                    {
                        return Ok(Some(candidate));
                    }
                }
            }
        }
    }
    Ok(None)
}

/// Translate a centerline window. Returns must stay on their original lines, each
/// changed leg must head in its original direction, and every joint must be on-grid.
fn translate(original: &[Point], first: usize, last: usize, offset: Point) -> Option<Vec<Point>> {
    let mut candidate = original.to_vec();
    for p in &mut candidate[first..=last] {
        p.x_nm += offset.x_nm;
        p.y_nm += offset.y_nm;
    }
    let left = intersection([original[first - 1], original[first]], [candidate[first], candidate[first + 1]])?;
    let right = intersection([original[last], original[last + 1]], [candidate[last - 1], candidate[last]])?;
    candidate[first] = left;
    candidate[last] = right;
    if candidate[first..=last].iter().any(|p| !crate::wire::valid_point(p))
        || original[first - 1..=last + 1].windows(2).zip(candidate[first - 1..=last + 1].windows(2)).any(|(before, after)| {
            let before = direction(before[0], before[1]);
            let after = direction(after[0], after[1]);
            before.0 * after.0 + before.1 * after.1 <= 0
        })
    {
        return None;
    }
    Some(candidate)
}

/// Compute an exact lattice intersection in widened integer coordinates.
pub(super) fn intersection([a, b]: [Point; 2], [c, d]: [Point; 2]) -> Option<Point> {
    let (u, v) = (direction(a, b), direction(c, d));
    let cross = |(x, y), (i, j)| x * j - y * i;
    let denominator = cross(u, v);
    if denominator == 0 {
        return None;
    }
    let t = cross(direction(a, c), v);
    let x = i128::from(a.x_nm) * denominator + t * u.0;
    let y = i128::from(a.y_nm) * denominator + t * u.1;
    if x % denominator != 0 || y % denominator != 0 {
        return None;
    }
    Some(Point { x_nm: (x / denominator).try_into().ok()?, y_nm: (y / denominator).try_into().ok()? })
}

/// Widen before taking differences for exact line intersections and direction checks.
fn direction(a: Point, b: Point) -> (i128, i128) {
    (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm))
}
