//! Display-only recovery of missing STEP face trims. SolidCore still checks the
//! completed loops. Exact modelling and export never ask for these fits.

use std::cell::Cell;

use solidcore::eval::SurfaceEval;
use solidcore_ops::pcurve::{EdgePointEval, TrimEdge, TrimFace, Trims};
use solidcore_record::brep::{Curve, Curve2, Surface};

/// Bound projection work across all solids, even for faces that fail to close.
#[derive(Default)]
pub(super) struct Preview {
    projections: Cell<usize>,
    checks: Cell<usize>,
}

impl Trims for Preview {
    fn trims(&self, face: &TrimFace<'_>) -> Result<Vec<Vec<Curve2>>, String> {
        // The reader uses the form's parameters where a NURBS form accompanies a label.
        let surface = solidcore_convert::surface(face.nurbs.unwrap_or(face.surface)).map_err(|_| "invalid STEP surface")?;
        let eval = SurfaceEval::new(&surface).map_err(|_| "invalid STEP surface evaluator")?;
        let centre = face.domain.map(|[lo, hi]| (lo + hi) * 0.5);
        let mut loops = Vec::with_capacity(face.loops.len());
        for boundary in &face.loops {
            let mut trims = Vec::with_capacity(boundary.len());
            for item in boundary {
                let trim = match &item.pcurve {
                    Some(exact) => exact.clone(),
                    None => {
                        let edge = face.edges.get(item.edge as usize).ok_or("missing STEP edge")?;
                        self.fit(&eval, face.nurbs.unwrap_or(face.surface), edge, centre, face.tolerance.max(edge.tolerance))?
                    }
                };
                trims.push(trim);
            }
            loops.push(trims);
        }
        Ok(loops)
    }
}

impl Preview {
    /// Refine a degree-one spline in surface coordinates until the lifted samples
    /// agree with the edge. Preserve the edge's parameter direction even for reversed uses.
    fn fit(&self, surface: &SurfaceEval, form: &Surface, edge: &TrimEdge<'_>, centre: [f64; 2], tolerance: f64) -> Result<Curve2, String> {
        let curve = EdgePointEval::new(edge.nurbs.unwrap_or(edge.curve)).ok_or("invalid STEP edge curve")?;
        let [a, b] = edge.interval;
        let bound = Bound::new(form, edge.nurbs.unwrap_or(edge.curve)).ok_or("unsupported STEP preview trim form")?;
        for power in 0..=10 {
            let spans = 1usize << power;
            let total = self.projections.get() + spans + 1;
            if total > 100_000 {
                return Err("STEP preview trim projection limit exceeded".into());
            }
            self.projections.set(total);
            let mut points = Vec::with_capacity(spans + 1);
            let mut knots = vec![a];
            let mut near = centre;
            for i in 0..=spans {
                let t = if i == spans { b } else { a + (b - a) * i as f64 / spans as f64 };
                let p = curve.point(t).ok_or("invalid STEP edge parameter")?;
                near = surface.project(p.into(), Some(near), tolerance).ok_or("cannot project STEP edge onto its face")?;
                points.push(near);
                knots.push(t);
            }
            if points.windows(2).zip(knots[1..].windows(2)).all(|(uv, ts)| {
                bound.check(&self.checks, [ts[0], uv[0][0], uv[0][1]], [ts[1], uv[1][0], uv[1][1]], |f, margin| {
                    let at = std::array::from_fn(|i| uv[0][i] + f * (uv[1][i] - uv[0][i]));
                    let Some(q) = surface.point(at) else { return false };
                    let t = if f == 1.0 { ts[1] } else { ts[0] + f * (ts[1] - ts[0]) };
                    curve.point(t).is_some_and(|p| (q - solidcore::Vec3::from(p)).length() <= tolerance * margin)
                })
            }) {
                // Linear splines repeat the end knots twice.
                knots.push(b);
                return Ok(Curve2::Spline { points, knots });
            }
        }
        Err("STEP preview trim exceeds face tolerance".into())
    }
}

// On a linear UV span the lifted residual is piecewise rational. Split where
// any parameter crosses a knot so its numerator has a known degree bound.
struct Bound<'a> {
    degree: usize,
    knots: [&'a [f64]; 3],
    weight_ratio: f64,
    cylinder: bool,
}

fn ratio<'a>(points: impl Iterator<Item = &'a [f64; 4]>) -> Option<f64> {
    let (mut lo, mut hi) = (f64::INFINITY, 0_f64);
    for p in points {
        if !p[3].is_finite() || p[3] <= 0.0 {
            return None;
        }
        lo = lo.min(p[3]);
        hi = hi.max(p[3]);
    }
    Some(lo / hi)
}

impl<'a> Bound<'a> {
    fn new(surface: &'a Surface, curve: &'a Curve) -> Option<Self> {
        let mut bound = Self { degree: 0, knots: [&[]; 3], weight_ratio: 1., cylinder: false };
        let degree = |k: &[f64], count: usize| k.len().checked_sub(count + 1);
        match curve {
            Curve::Line { .. } => bound.degree = 1,
            Curve::Spline { knots, points } => {
                bound.degree = degree(knots, points.len())?;
                bound.knots[0] = knots;
            }
            Curve::RationalSpline { knots, homogeneous: h } => {
                bound.degree = degree(knots, h.len())?;
                bound.knots[0] = knots;
                bound.weight_ratio = ratio(h.iter())?;
            }
            _ => return None,
        }
        match surface {
            Surface::Plane { .. } | Surface::PlaneThrough { .. } => bound.degree += 1,
            Surface::Cylinder { .. } => {
                bound.degree += 1;
                bound.cylinder = true;
            }
            Surface::Spline { u_knots: u, v_knots: v, points: p } => {
                bound.degree += degree(u, p.len())? + degree(v, p.first()?.len())?;
                bound.knots[1] = u;
                bound.knots[2] = v;
            }
            Surface::RationalSpline { u_knots: u, v_knots: v, homogeneous: h } => {
                bound.degree += degree(u, h.len())? + degree(v, h.first()?.len())?;
                bound.knots[1] = u;
                bound.knots[2] = v;
                bound.weight_ratio *= ratio(h.iter().flatten())?;
            }
            _ => return None,
        }
        (bound.degree <= 64).then_some(bound)
    }

    fn check(&self, checks: &Cell<usize>, a: [f64; 3], b: [f64; 3], mut agrees: impl FnMut(f64, f64) -> bool) -> bool {
        // A cylinder generator is linear only at constant angle.
        if self.cylinder && a[1] != b[1] {
            return false;
        }
        let mut cuts = vec![0., 1.];
        for (i, k) in self.knots.iter().enumerate() {
            if a[i] == b[i] {
                continue;
            }
            let begin = k.partition_point(|x| *x <= a[i].min(b[i]));
            for &x in &k[begin..] {
                if x >= a[i].max(b[i]) {
                    break;
                }
                if cuts.len() > 4096 {
                    return false;
                }
                cuts.push((x - a[i]) / (b[i] - a[i]));
            }
        }
        cuts.sort_by(f64::total_cmp);
        cuts.dedup();
        // Substituting cos(theta) makes the numerator a trigonometric polynomial.
        // Bernstein's inequality bounds the second derivative by degree² * max norm.
        // At a maximum the first derivative along the peak direction is zero.
        // Taylor bound to the nearest sample, at most pi/(8*degree) away. Positive spline
        // weights bound the denominator between the control weight extrema.
        let n = 4 * self.degree;
        let margin = (1. - (std::f64::consts::PI / 8.).powi(2) / 2.) * self.weight_ratio;
        cuts.windows(2).all(|pair| {
            let total = checks.get() + n + 1;
            if total > 2_000_000 {
                return false;
            }
            checks.set(total);
            (0..=n).all(|i| {
                let f = 0.5 * (1. - (std::f64::consts::PI * i as f64 / n as f64).cos());
                agrees(pair[0] + f * (pair[1] - pair[0]), margin)
            })
        })
    }
}

#[test]
fn quintic_cannot_hide_between_quarter_points() {
    let bound = Bound { degree: 6, knots: [&[]; 3], weight_ratio: 1., cylinder: false };
    let error = |t: f64| (t * (t - 0.25) * (t - 0.5) * (t - 0.75) * (t - 1.)).abs();
    assert!((0..=4).all(|i| error(f64::from(i) / 4.) == 0.));
    assert!(!bound.check(&Cell::default(), [0.; 3], [1.; 3], |t, margin| error(t) <= 1e-6 * margin));
}
