//! Steps sideways in a pair's centerline (#1500): the route shifts and keeps its direction. The
//! caller marks a centerline segment as a step; its two bends are worked out here, as two opposite
//! arcs that meet where the step is small, so a small shift needs no smaller radius.
use super::geometry::{self, Vector};
use crate::schematic::Point;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A centerline segment that steps sideways: it leaves its first point and reaches its second one
/// in the same direction, with two opposite bends between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidewaysStep {
    /// Index of the centerline point where the segment starts.
    pub at: usize,
    /// Whether the step is taken right after that point instead of right before the next one.
    #[serde(default)]
    pub early: bool,
}

/// Describe the steps of a pair route for command clients.
pub(crate) fn schema() -> Value {
    let last = super::MAX_PATH_POINTS - 2;
    json!({"type":"array","maxItems":last + 1,"items":{"type":"object","properties":{
        "at":{"type":"integer","minimum":0,"maximum":last},
        "early":{"type":"boolean"}
    },"required":["at"],"additionalProperties":false}})
}

/// Accept a list of steps in increasing order. Whether their points exist is checked with the route.
pub(crate) fn validate(value: &Value) -> Result<(), &'static str> {
    serde_json::from_value::<Vec<SidewaysStep>>(value.clone())
        .ok()
        .filter(|steps| steps.windows(2).all(|pair| pair[0].at < pair[1].at) && steps.last().is_none_or(|step| step.at < super::MAX_PATH_POINTS - 1))
        .map(drop)
        .ok_or("must list steps in increasing order, each with the index of its first centerline point and an optional early flag")
}

/// A centerline with the bends of its steps filled in.
pub(in crate::board::track) struct Expanded {
    pub points: Vec<Point>,
    /// The index in the request of each point. A bend of a step has the index of the step's first point,
    /// unless it falls on the step's second point, which keeps its own.
    pub numbers: Vec<usize>,
}

/// The unit direction in which the centerline runs along `segment`. A step keeps the direction that
/// the route arrives in. At the route's start it runs along the axis on which it moves most, whatever
/// follows, so a route under construction never changes the steps it has. `None` when there is no
/// such segment or its points coincide.
pub fn run_direction(points: &[Point], steps: &[SidewaysStep], segment: usize) -> Option<Vector> {
    let stepped = |segment: usize| steps.iter().any(|step| step.at == segment);
    let direction = |segment: usize| Some(geometry::direction(*points.get(segment)?, *points.get(segment + 1)?)).filter(|d| *d != (0., 0.));
    if segment >= points.len().saturating_sub(1) {
        return None;
    }
    if let Some(straight) = (0..=segment).rev().find(|segment| !stepped(*segment)) {
        return direction(straight);
    }
    let (x, y) = direction(0)?;
    Some(if x.abs() >= y.abs() { (x.signum(), 0.) } else { (0., y.signum()) })
}

/// Fill in the bends of `steps`, each with `radius_nm` on the centerline; zero gives 45° corners. A
/// step that moves nothing sideways is a straight run. Refused when a step has no segment, or when its
/// second point is not far enough ahead for its bends, with the distance that it needs. The points
/// are checked with [`geometry::check_segments`] first.
pub(in crate::board::track) fn expand(points: &[Point], steps: &[SidewaysStep], radius_nm: f64) -> Result<Expanded, String> {
    if steps.windows(2).any(|pair| pair[0].at >= pair[1].at) {
        return Err("sideways steps must have strictly increasing segment indices".into());
    }
    let mut out = Expanded { points: Vec::with_capacity(points.len() + 2 * steps.len()), numbers: Vec::new() };
    if let Some(step) = steps.iter().find(|step| step.at >= points.len().saturating_sub(1)) {
        return Err(format!("the sideways step at centerline point {} has no point after it", step.at));
    }
    // A bend can fall on a point of the request when the corners are sharp. The point keeps the
    // number of the request's point then, so a layer change there still finds it.
    let push = |out: &mut Expanded, point: Point, number: usize| match out.numbers.last_mut().filter(|_| out.points.last() == Some(&point)) {
        Some(last) => *last = number,
        None => {
            out.points.push(point);
            out.numbers.push(number);
        }
    };
    let mut ordered = steps.iter().peekable();
    let mut heading = None;
    for (at, &point) in points.iter().enumerate() {
        push(&mut out, point, at);
        let Some(step) = ordered.next_if(|step| step.at == at) else {
            heading = run_direction(points, &[], at);
            continue;
        };
        if at == 0 {
            heading = run_direction(points, steps, 0);
        }
        let (to, d) = (points[at + 1], heading.ok_or("a sideways step needs two different points")?);
        let (_, beside) = geometry::ahead_and_beside(point, to, d);
        // Between whole nanometres the least shift, beside a diagonal, is 0.7 nm.
        if beside < if radius_nm > 0. { 1. } else { 0.5 } {
            continue;
        }
        let [first, second] = geometry::sideways_step(point, to, d, radius_nm, step.early).map_err(|(needed, ahead)| {
            format!(
                "the step of {beside:.0} nm sideways after centerline point {at} needs {needed} nm ahead, but the next point is {ahead} nm ahead; move it farther ahead, step less or use a smaller radius"
            )
        })?;
        push(&mut out, first, at);
        push(&mut out, second, at);
    }
    Ok(out)
}

/// The centerline that `pcb.route_pair` follows for these points and steps, with both bends of each
/// step, for a pair of `pitch_nm` centre to centre, or `pcb.route_bundle` for a bundle with that
/// distance between its outermost tracks (see `bundle_span_nm`), and the command's `corner_radius_nm`
/// (zero for sharp corners). Steps must be strictly ordered, each with a segment and
/// room for its bends. The commands also refuse segments and turns that the tracks cannot follow.
pub fn pair_centerline(points: &[Point], steps: &[SidewaysStep], pitch_nm: i64, corner_radius_nm: i64) -> Result<Vec<Point>, String> {
    expand(points, steps, centre_radius(pitch_nm, corner_radius_nm)).map(|line| line.points)
}

/// How far ahead a step of `sideways_nm` needs, for the same pair as in [`pair_centerline`].
pub fn step_ahead(sideways_nm: i64, pitch_nm: i64, corner_radius_nm: i64) -> i64 {
    step_ahead_exact(sideways_nm as f64, pitch_nm, corner_radius_nm)
}

/// [`step_ahead`] for a sideways distance that is not a whole number of nanometres, such as one
/// measured diagonally, so a caller tests the same value the step check does.
pub fn step_ahead_exact(sideways_nm: f64, pitch_nm: i64, corner_radius_nm: i64) -> i64 {
    geometry::step_ahead(sideways_nm.abs(), centre_radius(pitch_nm, corner_radius_nm))
}

/// The radius on the centerline of a bend whose inner track has `corner_radius_nm`, with `pitch_nm`
/// between the centres of the outermost tracks; zero stays zero.
pub(in crate::board::track) fn centre_radius(pitch_nm: i64, corner_radius_nm: i64) -> f64 {
    if corner_radius_nm > 0 { corner_radius_nm as f64 + pitch_nm as f64 / 2. + super::ARC_ROUNDING_NM } else { 0. }
}

/// The public preview helper must reject the same ambiguous step orders as the command.
#[test]
fn preview_requires_ordered_unique_steps() {
    let points = [(0, 0), (10, 0), (20, 2), (30, 4)].map(|(x, y)| Point { x_nm: x * 1_000_000_i64, y_nm: y * 1_000_000_i64 });
    let preview = |indices: [usize; 2]| pair_centerline(&points, &indices.map(|at| SidewaysStep { at, early: false }), 400_000, 0);
    assert!(preview([1, 2]).unwrap().len() > points.len());
    assert!(preview([2, 1]).is_err());
    assert!(preview([1, 1]).is_err());
}
