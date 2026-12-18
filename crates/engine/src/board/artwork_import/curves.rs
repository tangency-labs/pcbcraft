//! Curve flattening shared by the SVG and DXF readers. Each routine appends the points after a
//! start point the caller already holds, up to and including the end point, so that no point
//! lies further than the chord tolerance from the true curve. Coordinates and tolerance share
//! one unit; the readers work in millimetres or in the file's own drawing units.

/// A point in the artwork's own frame.
pub(super) type P = [f64; 2];
/// The contours traced from one element, each with whether it is closed.
pub(super) type Traced = Vec<(Vec<P>, bool)>;

/// How finely to flatten curves, and how many more points one file's curves may add. Every curve
/// of a file draws on the same allowance, so a file is refused before its points are held in
/// memory rather than after.
pub(super) struct Detail {
    /// The chord tolerance, in the unit the curves are flattened in.
    tolerance: f64,
    left: usize,
    spent: bool,
}

impl Detail {
    /// Flatten within `tolerance`, adding at most `points` points over all curves.
    pub fn new(tolerance: f64, points: usize) -> Self {
        Self { tolerance, left: points, spent: false }
    }

    /// Whether some curve needed more points than were left. Its result is too coarse, so the
    /// reader refuses the file.
    pub fn spent(&self) -> bool {
        self.spent
    }

    /// Take `points` from the allowance, or record that it ran out.
    fn take(&mut self, points: usize) -> bool {
        match self.left.checked_sub(points) {
            Some(left) => self.left = left,
            None => self.spent = true,
        }
        !self.spent
    }

    /// The `wanted` pieces when the allowance covers them, otherwise one.
    fn pieces(&mut self, wanted: usize) -> usize {
        if self.take(wanted) { wanted } else { 1 }
    }
}

/// The largest step a circular piece may turn, so that even a tiny circle keeps its shape.
const MAX_STEP: f64 = std::f64::consts::FRAC_PI_4;

/// Pieces needed so that a circular arc of `radius` sweeping `sweep` radians stays within
/// `tolerance` of its chords, at least one per 45 degrees. The count isn't capped: the caller's
/// [`Detail`] refuses a curve that needs more points than are left.
pub(super) fn arc_pieces(radius: f64, sweep: f64, tolerance: f64) -> usize {
    let sweep = sweep.abs();
    let radius = radius.abs();
    let step = if radius > tolerance { 2. * (1. - tolerance / radius).acos() } else { MAX_STEP };
    let step = step.min(MAX_STEP);
    whole_pieces(sweep / step)
}

/// Round a piece count up to at least one. A count that can't be represented becomes the
/// largest, which no allowance covers.
fn whole_pieces(pieces: f64) -> usize {
    if pieces.is_nan() { usize::MAX } else { (pieces.ceil() as usize).max(1) }
}

/// Uniform pieces for a polynomial curve whose second derivative is bounded by `bound`: the
/// chord error of `n` pieces is at most `bound / (8 n²)`.
fn polynomial_pieces(bound: f64, tolerance: f64) -> usize {
    whole_pieces((bound / (8. * tolerance)).sqrt())
}

/// Length of `a - 2b + c`, the second difference of three control points.
fn second_difference(a: P, b: P, c: P) -> f64 {
    (a[0] - 2. * b[0] + c[0]).hypot(a[1] - 2. * b[1] + c[1])
}

/// Flatten a cubic Bézier from `p0` (already emitted) to `p3`. The last point is `p3` exactly.
pub(super) fn cubic(p0: P, p1: P, p2: P, p3: P, detail: &mut Detail, out: &mut Vec<P>) {
    let bound = 6. * second_difference(p0, p1, p2).max(second_difference(p1, p2, p3));
    let n = detail.pieces(polynomial_pieces(bound, detail.tolerance));
    for i in 1..n {
        let t = i as f64 / n as f64;
        let u = 1. - t;
        let (a, b, c, d) = (u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t);
        out.push([a * p0[0] + b * p1[0] + c * p2[0] + d * p3[0], a * p0[1] + b * p1[1] + c * p2[1] + d * p3[1]]);
    }
    out.push(p3);
}

/// Flatten a quadratic Bézier from `p0` (already emitted) to `p2`. The last point is `p2` exactly.
pub(super) fn quadratic(p0: P, p1: P, p2: P, detail: &mut Detail, out: &mut Vec<P>) {
    let n = detail.pieces(polynomial_pieces(2. * second_difference(p0, p1, p2), detail.tolerance));
    for i in 1..n {
        let t = i as f64 / n as f64;
        let u = 1. - t;
        let (a, b, c) = (u * u, 2. * u * t, t * t);
        out.push([a * p0[0] + b * p1[0] + c * p2[0], a * p0[1] + b * p1[1] + c * p2[1]]);
    }
    out.push(p2);
}

/// An elliptical arc in a local frame: centre, radii, the x-axis rotation `phi`, the start angle
/// and the signed sweep, all angles in radians.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ellipse {
    pub center: P,
    pub rx: f64,
    pub ry: f64,
    pub phi: f64,
    pub start: f64,
    pub sweep: f64,
}

impl Ellipse {
    /// The local point at parameter angle `t`.
    pub fn at(&self, t: f64) -> P {
        let (sin_phi, cos_phi) = self.phi.sin_cos();
        let (sin, cos) = t.sin_cos();
        let (x, y) = (self.rx * cos, self.ry * sin);
        [self.center[0] + x * cos_phi - y * sin_phi, self.center[1] + x * sin_phi + y * cos_phi]
    }

    /// Append the arc's points after its start, mapped through `map` into the output frame.
    /// `scale` is the largest factor by which `map` stretches lengths, so the tolerance holds in
    /// the output frame.
    pub fn flatten(&self, scale: f64, detail: &mut Detail, map: &dyn Fn(P) -> P, out: &mut Vec<P>) {
        let n = detail.pieces(arc_pieces(self.rx.abs().max(self.ry.abs()) * scale, self.sweep, detail.tolerance));
        for i in 1..=n {
            out.push(map(self.at(self.start + self.sweep * i as f64 / n as f64)));
        }
    }
}

/// Flatten a DXF bulge segment from `p0` (already emitted) to `p1` in a Y-up frame. The bulge is
/// the tangent of a quarter of the included angle, positive counterclockwise; zero is a line.
pub(super) fn bulge(p0: P, p1: P, bulge: f64, detail: &mut Detail, out: &mut Vec<P>) {
    let chord = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
    if bulge == 0. || !bulge.is_finite() || chord == 0. {
        out.push(p1);
        return;
    }
    let half = chord / 2.;
    let sagitta = bulge * half;
    let radius = (half * half + sagitta * sagitta) / (2. * sagitta);
    let direction = [(p1[0] - p0[0]) / chord, (p1[1] - p0[1]) / chord];
    let left = [-direction[1], direction[0]];
    let middle = [(p0[0] + p1[0]) / 2., (p0[1] + p1[1]) / 2.];
    let offset = radius - sagitta;
    let center = [middle[0] + left[0] * offset, middle[1] + left[1] * offset];
    let start = (p0[1] - center[1]).atan2(p0[0] - center[0]);
    let sweep = 4. * bulge.atan();
    let radius = radius.abs();
    let arc = Ellipse { center, rx: radius, ry: radius, phi: 0., start, sweep };
    arc.flatten(1., detail, &|p| p, out);
    if let Some(last) = out.last_mut() {
        *last = p1;
    }
}

/// The homogeneous Bézier control points of one nonempty knot interval of a (rational) B-spline,
/// by de Boor's recurrence with each step evaluated at either end of the interval. `span` runs
/// from `degree` up to the last control point. `control` holds homogeneous points
/// `[x·w, y·w, w]`; the knot vector has `control.len() + degree + 1` entries. Positive weights
/// stay positive, as every step is a weighted mean.
fn bezier(degree: usize, knots: &[f64], control: &[[f64; 3]], span: usize) -> Vec<[f64; 3]> {
    (0..=degree)
        .map(|index| {
            let mut d: Vec<[f64; 3]> = (0..=degree).map(|j| control[j + span - degree]).collect();
            for r in 1..=degree {
                let t = if r <= index { knots[span + 1] } else { knots[span] };
                for j in (r..=degree).rev() {
                    let i = j + span - degree;
                    let alpha = (t - knots[i]) / (knots[i + degree + 1 - r] - knots[i]);
                    let before = d[j - 1];
                    for (value, before) in d[j].iter_mut().zip(before) {
                        *value = (1. - alpha) * before + alpha * *value;
                    }
                }
            }
            d[degree]
        })
        .collect()
}

/// The deepest halving of one spline interval. Each halving quarters the distance from the
/// chord, so a curve that still isn't flat has no representable result.
const MAX_DEPTH: u32 = 40;

/// Flatten a NURBS curve over its whole domain, appending every point including the first.
/// `weights` is empty for a non-rational curve. Stops early once `detail` is spent.
///
/// # Errors
/// Returns why the definition is inconsistent: too few control points for the degree, a knot
/// vector of the wrong length or decreasing, or weights that are missing or not positive.
/// A curve with a gap, where a repeated knot lets two spans end apart, is refused as well.
pub(super) fn nurbs(degree: usize, knots: &[f64], control: &[P], weights: &[f64], detail: &mut Detail, out: &mut Vec<P>) -> Result<(), String> {
    if !(1..=11).contains(&degree) || control.len() <= degree {
        return Err(format!("degree {degree} isn't 1 to 11, or there are too few control points for it"));
    }
    if knots.len() != control.len() + degree + 1 || knots.windows(2).any(|pair| pair[1] < pair[0]) || knots.iter().any(|k| !k.is_finite()) {
        return Err("the knot vector doesn't match the control points".into());
    }
    if !(weights.is_empty() || weights.len() == control.len()) || weights.iter().any(|w| !(w.is_finite() && *w > 0.)) {
        return Err("the weights don't match the control points".into());
    }
    let homogeneous: Vec<[f64; 3]> = control
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let w = weights.get(i).copied().unwrap_or(1.);
            [p[0] * w, p[1] * w, w]
        })
        .collect();
    let (first, last) = (knots[degree], knots[control.len()]);
    if last <= first {
        return Err("the knot vector has an empty domain".into());
    }
    let mut begun = false;
    for span in degree..control.len() {
        if knots[span + 1] <= knots[span] {
            continue;
        }
        if !detail.take(1) {
            return Ok(());
        }
        let curve = bezier(degree, knots, &homogeneous, span);
        let start = project(curve[0]);
        if !begun {
            out.push(start);
            begun = true;
        } else if let Some(&[x, y]) = out.last()
            && (start[0] - x).hypot(start[1] - y) > 1e-9 * (1. + x.abs().max(y.abs()))
        {
            return Err(format!("it has a gap between ({x}, {y}) and ({}, {})", start[0], start[1]));
        }
        flatten_bezier(&curve, detail, MAX_DEPTH, out);
    }
    Ok(())
}

/// The plane point of a homogeneous one.
fn project([x, y, w]: [f64; 3]) -> P {
    [x / w, y / w]
}

/// Append the points after the start of a rational Bézier curve, halving it until all its
/// control points lie within the tolerance of its chord. The curve lies inside the hull of its
/// control points, so then no part of it is further away. Marks `detail` as spent, and stops,
/// when the allowance or `depth` runs out first.
fn flatten_bezier(curve: &[[f64; 3]], detail: &mut Detail, depth: u32, out: &mut Vec<P>) {
    let last = curve.len() - 1;
    let (start, end) = (project(curve[0]), project(curve[last]));
    if curve[1..last].iter().all(|&point| distance_to_chord(project(point), start, end) <= detail.tolerance) {
        out.push(end);
        return;
    }
    if depth == 0 {
        detail.spent = true;
    }
    if detail.spent || !detail.take(1) {
        return;
    }
    // De Casteljau at the middle: the left half collects the first point of every round, the
    // right half the last.
    let (mut left, mut right) = (vec![curve[0]], curve.to_vec());
    for round in 1..=last {
        for i in 0..=last - round {
            let (a, b) = (right[i], right[i + 1]);
            right[i] = std::array::from_fn(|axis| (a[axis] + b[axis]) / 2.);
        }
        left.push(right[0]);
    }
    flatten_bezier(&left, detail, depth - 1, out);
    if !detail.spent {
        flatten_bezier(&right, detail, depth - 1, out);
    }
}

/// Distance from `p` to the segment `a`–`b`.
fn distance_to_chord(p: P, a: P, b: P) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx * dx + dy * dy;
    let t = if length == 0. { 0. } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length).clamp(0., 1.) };
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}
