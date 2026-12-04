//! Check for a foreign rail left behind inside the motion of a connected drag.
use super::*;
use crate::board::{
    clearance::ObjectKind,
    track::{Ends, Track},
};

/// Test the original-to-landing copper sweep of each linearly moving span
/// against the captured rails, then account for rail motion in the same plan.
/// The check starts from the gesture pickup even after earlier previews.
pub(super) async fn obstruction(
    query: &ClearanceQuery,
    tracks: &[Track],
    ends: &[Ends],
    dragged: &BTreeSet<Uuid>,
    replacements: &[Replacement],
    pickup: &Pickup,
) -> Result<Option<String>, CommandError> {
    let paths: BTreeMap<_, _> = replacements.iter().map(|path| (path.track, path.points.as_slice())).collect();
    let mut remaining = MAX_BUDGET;
    for row in ends {
        super::search::yield_unit().await;
        let track = crate::board::track::drag_source(tracks, row.track)?;
        let points = row.points();
        let points = paths.get(&row.track).copied().unwrap_or(&points);
        let leg = crate::board::track::dragged_span(track, points);
        let radius = track.width_nm as f64 / 2.;
        let Some(sweep) = span_sweep([track.start, track.end], [points[leg], points[leg + 1]], radius) else { continue };
        let original = Contour::capsule(track.start, track.end, radius);
        for index in query.candidates(&sweep, &[track.layer])? {
            super::search::yield_unit().await;
            remaining =
                remaining.checked_sub(1).ok_or_else(|| CommandError::CapExceeded("Too many potential crossings in the track drag.".into()))?;
            let obstacle = &query.objects()[index];
            if obstacle.kind != ObjectKind::Track || pickup.islands.contains(&obstacle.island) {
                continue;
            }
            if obstacle.contour.track_centerline().is_none() || !sweep.touches(&obstacle.contour) || original.touches(&obstacle.contour) {
                continue;
            }
            let Ok(id) = Uuid::parse_str(&obstacle.name) else { continue };
            if dragged.contains(&id) {
                continue;
            }
            let moved_clear = paths
                .get(&id)
                .is_some_and(|path| path.windows(2).all(|leg| !sweep.touches(&Contour::capsule(leg[0], leg[1], obstacle.contour.radius))));
            if !moved_clear {
                return Ok(Some(obstacle.name.clone()));
            }
        }
    }
    Ok(None)
}

/// A segment whose ends move linearly covers the convex area bounded by its
/// initial and final spans and its endpoint trajectories, expanded by the
/// trace radius. A fixed end gives a triangle, and collinear motion can extend
/// the original interval.
/// Skip folding trajectories, which do not have one simple swept boundary.
fn span_sweep([a, b]: [Point; 2], [c, d]: [Point; 2], radius: f64) -> Option<Contour> {
    let mut boundary = [a, b, d, c];
    let turn = |p: Point, q: Point, r: Point| {
        let (px, py) = (i128::from(p.x_nm), i128::from(p.y_nm));
        (i128::from(q.x_nm) - px) * (i128::from(r.y_nm) - py) - (i128::from(q.y_nm) - py) * (i128::from(r.x_nm) - px)
    };
    let turns = std::array::from_fn::<_, 4, _>(|i| turn(boundary[i], boundary[(i + 1) % 4], boundary[(i + 2) % 4]).signum());
    let Some(corner) = turns.iter().position(|&side| side != 0) else {
        let order = |point: &Point| (point.x_nm, point.y_nm);
        boundary.sort_unstable_by_key(order);
        let [first, _, _, last] = boundary;
        return (![a, b].contains(&first) || ![a, b].contains(&last)).then(|| Contour::capsule(first, last, radius));
    };
    let side = turns[corner];
    if turns.iter().any(|&turn| turn != 0 && turn != side) {
        return None;
    }
    // The inline contour uses its first corner to distinguish a polygon
    // from a line. Start at a nondegenerate corner of a pivot triangle.
    boundary.rotate_left((corner + 1) % 4);
    let mut contour = Contour::quadrilateral(boundary);
    contour.radius = radius;
    Some(contour)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stationary end pivots through a triangle, and a bearing change with
    /// two moving ends covers its convex quadrilateral.
    #[test]
    fn pivoted_and_rotated_spans_cover_their_linear_motion() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let touches = |area: &Contour, point| area.touches(&Contour::capsule(point, point, 0.));
        let baseline = [p(0, 0), p(10, 0)];
        let pivot = span_sweep(baseline, [p(0, 0), p(10, 10)], 0.).unwrap();
        assert!(touches(&pivot, p(8, 4)));
        assert!(!touches(&pivot, p(2, 4)));
        let pivot = span_sweep(baseline, [p(0, 10), p(10, 0)], 0.).unwrap();
        assert!(touches(&pivot, p(2, 4)));
        assert!(!touches(&pivot, p(8, 4)));
        let rotation = span_sweep(baseline, [p(0, 5), p(10, 10)], 0.).unwrap();
        assert!(touches(&rotation, p(4, 4)));
        assert!(!touches(&rotation, p(5, 8)));
        assert!(span_sweep(baseline, [p(0, 5), p(10, -5)], 0.).is_none());
        let along = span_sweep(baseline, [p(2, 0), p(12, 0)], 0.).unwrap();
        assert!(along.touches(&Contour::capsule(p(11, -5), p(11, 5), 0.)));
        assert!(!touches(&along, p(11, 1)));
        assert!(span_sweep(baseline, [p(2, 0), p(8, 0)], 0.).is_none());
    }
}
