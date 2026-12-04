//! Keep the original trace directions when a short connected drag moves neighboring bends.
use super::*;
use crate::board::route::walkaround::{Stop, Walker};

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
    let Some(member) = chain.members.iter().position(|&(index, _)| index == push.hit) else { return Ok(None) };
    let Some(center) = chain.anchors.iter().position(|anchor| anchor.order == member as f64) else { return Ok(None) };
    if chain.anchors.get(center + 1).is_none_or(|anchor| anchor.order != member as f64 + 1.) {
        return Ok(None);
    }
    let shift = Point { x_nm: push.toward.x_nm - push.from.x_nm, y_nm: push.toward.y_nm - push.from.y_nm };
    let local = Request { layer: track.layer, width_nm: track.width_nm, ..request.clone() };
    let mut walker = Walker::new(obstacles, &local, search.budget, search.progress.clone()).map_err(Stop::Failed)?;
    walker.inherit(&search.query.objects()[source], (!request.merge_same_net).then(|| chain.contacts.clone()));
    let original: Vec<_> = chain.anchors.iter().map(|anchor| anchor.point).collect();

    for extent in 1..=3 {
        // A short anchored return can clear by following the adjacent shifted line.
        for first in center.saturating_sub(extent)..=center + 1 {
            let last = first + extent;
            if first == 0 || last + 1 >= original.len() || chain.anchors[first..=last].iter().any(|anchor| anchor.protected) {
                continue;
            }
            // Include slightly more than one drag increment so integer rounding and
            // the angle between the incoming and displaced traces don't make it stop short.
            for percent in [100, 102, 104, 50, 150, 200] {
                let offset = Point { x_nm: shift.x_nm * percent / 100, y_nm: shift.y_nm * percent / 100 };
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
fn intersection([a, b]: [Point; 2], [c, d]: [Point; 2]) -> Option<Point> {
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
