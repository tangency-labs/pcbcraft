//! Continuous clearance checks between prepared Stop poses.
use super::*;
use crate::board::{clearance::Object, track::drag_source, work::yield_unit};
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

pub(super) struct Sweep(Pin<Box<dyn Future<Output = Result<(), CommandError>> + Send>>);

impl Sweep {
    /// Keep the current span and obstacle across worker batches.
    pub(super) fn new(query: Arc<ClearanceQuery>, from: Vec<replacements::Replacement>, to: Vec<replacements::Replacement>) -> Self {
        Self(Box::pin(async move { check(&query, &from, &to).await }))
    }

    /// Test at most one suspension boundary for each unit of budget.
    pub(super) fn step(&mut self, budget: usize) -> Option<Result<(), CommandError>> {
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let Poll::Ready(result) = self.0.as_mut().poll(&mut cx) {
                return Some(result);
            }
        }
        None
    }
}

/// Check the continuous deformation from the verified pose to the requested pose.
/// Each matched pair of legs moves linearly and stays inside its rounded convex hull.
async fn check(query: &ClearanceQuery, from: &[replacements::Replacement], to: &[replacements::Replacement]) -> Result<(), CommandError> {
    let authority = query.authority();
    let view = authority.view().ok_or_else(|| CommandError::Unavailable("Missing Stop sweep board.".into()))?;
    let outline = view.outline_edges();
    let baseline = authority.rules().values;
    let start: BTreeMap<_, _> = from.iter().map(|p| (p.track, p.points.as_slice())).collect();
    let end: BTreeMap<_, _> = to.iter().map(|p| (p.track, p.points.as_slice())).collect();
    let moved: BTreeSet<_> = start.keys().chain(end.keys()).map(Uuid::to_string).collect();
    for id in start.keys().chain(end.keys().filter(|id| !start.contains_key(id))) {
        yield_unit().await;
        let track = drag_source(view.tracks(), *id)?;
        let original_points = [track.start, track.end];
        let from = start.get(id).copied().unwrap_or(&original_points);
        let to = end.get(id).copied().unwrap_or(&original_points);
        let radius = track.width_nm as f64 / 2.;
        let name = id.to_string();
        let layers = [track.layer];
        let original = Contour::capsule(track.start, track.end, radius);
        let source = query
            .candidates(&original, &layers)?
            .into_iter()
            .map(|i| &query.objects()[i])
            .find(|object| object.name == name)
            .ok_or_else(|| CommandError::Unavailable("Missing Stop sweep source track.".into()))?;
        let rules = authority.class_rules().map_or(baseline, |rules| rules.limits_for(&name, baseline));
        let (from, to, guard) = match_vertices(from, to);
        for (a, b) in from.windows(2).zip(to.windows(2)) {
            yield_unit().await;
            if a == b {
                continue;
            }
            let sweep = hull([a[0], a[1], b[0], b[1]], radius + guard);
            if !outline.allows_copper(&sweep, rules.edge_clearance_nm) {
                return Err(collision("Board Outline".to_owned()));
            }
            if let Some(area) = authority.restricted_area(&sweep, &layers, Restriction::Tracks, &source.intended_nets)? {
                return Err(collision(area));
            }
            for i in query.candidates(&sweep, &layers)? {
                yield_unit().await;
                let obstacle = &query.objects()[i];
                if moved.contains(&obstacle.name) {
                    continue;
                }
                if obstructs(query, source, obstacle, &sweep, [a[0], a[1]], [b[0], b[1]]) {
                    return Err(collision(obstacle.name.clone()));
                }
            }
        }
    }
    Ok(())
}

/// Route a denied interval through the same refinement as a denied landing.
fn collision(blocker: String) -> CommandError {
    CommandError::CopperCollision { blockers: BTreeSet::from([blocker]) }
}

/// Match stored bends when their counts agree. At a topology transition, split
/// both paths at their combined fractional lengths so both shapes are preserved.
/// Rounding split points moves a centerline by at most a nanometer.
fn match_vertices(from: &[Point], to: &[Point]) -> (Vec<Point>, Vec<Point>, f64) {
    if from.len() == to.len() {
        return (from.to_vec(), to.to_vec(), 0.);
    }
    let a = stations(from);
    let b = stations(to);
    let mut stops: Vec<_> = a.iter().chain(&b).copied().collect();
    stops.sort_unstable_by(f64::total_cmp);
    stops.dedup();
    (split_at(from, &a, &stops), split_at(to, &b, &stops), 1.)
}

/// Fractional length at each authored point, including both ends.
fn stations(points: &[Point]) -> Vec<f64> {
    let mut length = 0.;
    let mut out = vec![0.];
    for leg in points.windows(2) {
        length += ((leg[1].x_nm - leg[0].x_nm) as f64).hypot((leg[1].y_nm - leg[0].y_nm) as f64);
        out.push(length);
    }
    if length > 0. {
        for t in &mut out {
            *t /= length;
        }
    }
    out
}

/// Split at the combined stations, keeping authored points and the original path order.
fn split_at(points: &[Point], stations: &[f64], stops: &[f64]) -> Vec<Point> {
    let mut i = 0;
    stops
        .iter()
        .map(|&stop| {
            while i + 1 < points.len() - 1 && stations[i + 1] < stop {
                i += 1;
            }
            let (a, b) = (points[i], points[i + 1]);
            let span = stations[i + 1] - stations[i];
            let t = if span > 0. { (stop - stations[i]) / span } else { 0. };
            Point { x_nm: a.x_nm + ((b.x_nm - a.x_nm) as f64 * t).round() as i64, y_nm: a.y_nm + ((b.y_nm - a.y_nm) as f64 * t).round() as i64 }
        })
        .collect()
}

/// The hull of four leg endpoints encloses every point of their linear motion,
/// including pivots, collinear motion, and legs that collapse or turn over.
fn hull(mut points: [Point; 4], radius: f64) -> Contour {
    points.sort_unstable_by_key(|p| (p.x_nm, p.y_nm));
    let mut core = Vec::with_capacity(6);
    let turn = |a: Point, b: Point, c: Point| {
        i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - a.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(c.x_nm - a.x_nm)
    };
    for reverse in [false, true] {
        let lower = core.len();
        for j in 0..points.len() {
            let p = points[if reverse { points.len() - 1 - j } else { j }];
            while core.len() >= lower + 2 && turn(core[core.len() - 2], core[core.len() - 1], p) <= 0 {
                core.pop();
            }
            core.push(p);
        }
        core.pop();
    }
    match core.as_slice() {
        [a, b, c, d] => {
            let mut contour = Contour::quadrilateral([*a, *b, *c, *d]);
            contour.radius = radius;
            contour
        }
        [a, b, c] => {
            let mut contour = Contour::quadrilateral([*a, *b, *c, *c]);
            contour.radius = radius;
            contour
        }
        _ => Contour::capsule(points[0], points[3], radius),
    }
}

/// Apply pair-specific spacing, allowing a positive tight gap already present in
/// the source to open. Continued original contact is checked as a retained joint.
fn obstructs(query: &ClearanceQuery, source: &Object, obstacle: &Object, sweep: &Contour, from: [Point; 2], to: [Point; 2]) -> bool {
    let required = query.obstacle_clearance(&source.intended_nets, obstacle) as f64;
    let original = source.contour.gap(&obstacle.contour);
    let floor = if !obstacle.mechanical && original > f64::MIN_POSITIVE { required.min(original) } else { required };
    let gap = sweep.clearance_gap(&obstacle.contour, sweep.gap(&obstacle.contour), floor);
    if gap >= floor && gap > 0. {
        return false;
    }
    if !obstacle.mechanical && original <= 0. {
        let [before, after] = [from, to].map(|[a, b]| Contour::capsule(a, b, source.contour.radius));
        if replacements::retains_swept_contact(source, obstacle, sweep, &before, &after, required) {
            return false;
        }
    }
    true
}
