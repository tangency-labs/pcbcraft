//! Display-only recovery of missing STEP face trims. SolidCore still checks the
//! completed loops. Exact modelling and export never ask for these fits.

use std::cell::Cell;

use solidcore::eval::SurfaceEval;
use solidcore_ops::pcurve::{EdgePointEval, TrimEdge, TrimFace, Trims};
use solidcore_record::brep::Curve2;

/// Bound projection work across all solids, even for faces that fail to close.
#[derive(Default)]
pub(super) struct Preview {
    projections: Cell<usize>,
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
                        self.fit(&eval, edge, centre, face.tolerance.max(edge.tolerance))?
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
    fn fit(&self, surface: &SurfaceEval, edge: &TrimEdge<'_>, centre: [f64; 2], tolerance: f64) -> Result<Curve2, String> {
        let curve = EdgePointEval::new(edge.nurbs.unwrap_or(edge.curve)).ok_or("invalid STEP edge curve")?;
        let [a, b] = edge.interval;
        for power in 0..=9 {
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
                [0.0, 0.25, 0.5, 0.75, 1.0].into_iter().all(|f| {
                    let at = std::array::from_fn(|i| uv[0][i] + f * (uv[1][i] - uv[0][i]));
                    let Some(q) = surface.point(at) else { return false };
                    let t = if f == 1.0 { ts[1] } else { ts[0] + f * (ts[1] - ts[0]) };
                    curve.point(t).is_some_and(|p| (q - solidcore::Vec3::from(p)).length() <= tolerance)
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
