//! Verify an offset against its generating geometry.
use super::{Arc, BoundaryEdge, Regions, TAU, edge_gap, norm, roundoff};
use crate::planar::{TOLERANCE_MM, arrangement, bounds};
use solidcore_record::Seg2;

impl Regions {
    /// Every offset edge must stay at least the requested distance from all
    /// input edges and within that distance of one generating edge, to a
    /// tenth of the profile tolerance. An arc may instead follow several
    /// edges, each part between their joints within that distance of one.
    /// Check whole curves, including joins.
    pub(in crate::planar) fn check_offset(&self, result: &Regions, r: f64) -> Option<()> {
        if result.is_empty() {
            return None;
        }
        let a = self.boundary_edges().ok()?;
        let c = result.boundary_edges().ok()?;
        let eps = roundoff(a, c);
        let index = arrangement::make_index(a.iter().map(|e| e.envelope()))?;
        let mut budget = super::MAX_PAIR_COMPARISONS;
        let tol = TOLERANCE_MM * 0.1;
        for e in c {
            let [x, y, u, v] = e.envelope();
            let g = r + tol;
            let mut matched = false;
            let near = index.query(x - g, y - g, u + g, v + g);
            budget = budget.checked_sub(near.len())?;
            for &j in &near {
                if edge_gap(*e, a[j], eps) < r - tol {
                    return None;
                }
                matched = matched || e.covered(a[j], g, 6);
            }
            // One arc can follow a source arc that is stored in several parts. Each part of it
            // between their joints must then follow one of them.
            if !matched {
                let near: Vec<_> = near.iter().map(|&j| a[j]).collect();
                let parts = e.split_at_joints(&near);
                budget = budget.checked_sub(parts.len().checked_mul(near.len())?)?;
                if parts.len() < 2 || !parts.iter().all(|part| near.iter().any(|source| part.covered(*source, g, 6))) {
                    return None;
                }
            }
        }
        Some(())
    }
}
impl BoundaryEdge {
    /// This arc cut where the ends of the source arcs lie in direction from its centre; a line
    /// stays whole.
    fn split_at_joints(self, sources: &[Self]) -> Vec<Self> {
        let Self::Arc(arc) = self else { return vec![self] };
        // Shorter parts than this come from two sources that meet at the same joint.
        let least = TOLERANCE_MM / arc.radius;
        let mut cuts: Vec<f64> = sources
            .iter()
            .filter(|source| matches!(source, Self::Arc(_)))
            .flat_map(|source| source.endpoints())
            .map(|end| {
                let radial = end - arc.center;
                ((radial.y.atan2(radial.x) - arc.start) * arc.sweep.signum()).rem_euclid(TAU)
            })
            .filter(|turn| (least..arc.sweep.abs() - least).contains(turn))
            .collect();
        cuts.push(arc.sweep.abs());
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|next, kept| *next - *kept < least);
        let mut from = 0.;
        cuts.into_iter()
            .map(|to| {
                let part = Arc { start: arc.start + from * arc.sweep.signum(), sweep: (to - from) * arc.sweep.signum(), ..arc };
                from = to;
                Self::Arc(part)
            })
            .collect()
    }
    /// For short arcs whose reconstructed centres differ, bound the distance
    /// between corresponding chords by their endpoint gaps plus both sagittas.
    /// Subdivide only for this proof. The output retains the analytic arc.
    fn covered(self, source: Self, d: f64, level: u32) -> bool {
        if self.follows(source, d) {
            return true;
        }
        let Self::Arc(arc) = self else {
            let [a, b] = self.endpoints();
            return source.point_gap(a) + norm(a - b) <= d;
        };
        let [a, b] = self.endpoints();
        let x = source.nearest(a);
        let y = source.nearest(b);
        let m = norm(a - x).max(norm(b - y));
        if m > d {
            return false;
        }
        let s = match source {
            Self::Line(..) => 0.,
            Self::Arc(other) if other.sweep.abs() <= std::f64::consts::PI => norm(x - y).powi(2) / (4. * other.radius),
            _ => return false,
        };
        if m + s + arc.radius * arc.sweep.powi(2) / 8. <= d {
            return true;
        }
        if level == 0 {
            return false;
        }
        let sweep = arc.sweep * 0.5;
        [arc.start, arc.start + sweep].into_iter().all(|start| Self::Arc(Arc { start, sweep, ..arc }).covered(source, d, level - 1))
    }
    /// A line capsule is convex. For arcs, bound the radial error and the
    /// excess angle beyond either end of the generating arc. Corner fillets
    /// can instead lie wholly in the disk around a source endpoint.
    fn follows(self, source: Self, d: f64) -> bool {
        let [a, b] = self.endpoints();
        if source.endpoints().iter().any(|p| match self {
            Self::Line(..) => norm(a - *p).max(norm(b - *p)) <= d,
            Self::Arc(arc) => norm(arc.center - *p) + arc.radius <= d,
        }) {
            return true;
        }
        match (self, source) {
            (Self::Line(..), Self::Line(..)) => source.point_gap(a).max(source.point_gap(b)) <= d,
            (Self::Arc(x), Self::Arc(y)) => {
                let delta = ((x.start - y.start) * y.sweep.signum()).rem_euclid(TAU);
                let delta = if TAU - delta < 1e-8 { delta - TAU } else { delta };
                x.sweep.signum() == y.sweep.signum()
                    && norm(x.center - y.center)
                        + (x.radius - y.radius).abs()
                        + if y.sweep.abs() >= TAU { 0. } else { y.radius * ((-delta).max(0.) + (delta + x.sweep.abs() - y.sweep.abs()).max(0.)) }
                        <= d
            }
            _ => false,
        }
    }
    /// Include arc extrema so the proximity query covers the entire edge.
    fn envelope(self) -> bounds::Bounds {
        match self {
            Self::Line(a, b) => bounds::points(&[a, b]),
            Self::Arc(Arc { center, radius, start, sweep }) => bounds::segment(&Seg2::Arc { center, radius, start, sweep }),
        }
    }
}
