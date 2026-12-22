//! Exact proof that a circular path stays within a whole number of nanometres of a courtyard
//! where its nearest boundary changes. Rounding alone cannot settle that when the distance
//! there is exactly an integer.
use super::*;

type Pt = (f64, f64);
type Vector = (i128, i128);

/// One condition on a point, in half-nanometre integer coordinates.
#[derive(Clone, Copy)]
enum Within {
    /// `normal . p <= offset + depth * |normal|`
    HalfPlane { normal: Vector, offset: i128, depth: i128 },
    /// `|p - center| <= radius`
    Disk { center: Vector, radius: i128 },
}

/// A coordinate in half nanometres, when it is exact.
fn doubled(value: f64) -> Option<i128> {
    let value = 2. * value;
    (value.abs() <= 2e9 && value.fract() == 0.).then_some(value as i128)
}

fn doubled_point(point: Pt) -> Option<Vector> {
    Some((doubled(point.0)?, doubled(point.1)?))
}

fn dot(a: Vector, b: Vector) -> Option<i128> {
    a.0.checked_mul(b.0)?.checked_add(a.1.checked_mul(b.1)?)
}

fn wide_mul(a: u128, b: u128) -> (u128, u128) {
    const LOW: u128 = u64::MAX as u128;
    let (a1, a0, b1, b0) = (a >> 64, a & LOW, b >> 64, b & LOW);
    let low = a0 * b0;
    let left = a1 * b0 + (low >> 64);
    let right = a0 * b1 + (left & LOW);
    (a1 * b1 + (left >> 64) + (right >> 64), (right << 64) | (low & LOW))
}

impl Within {
    /// Approximate signed excess of `p`; nonpositive when the condition holds.
    fn excess(self, p: Pt) -> f64 {
        match self {
            Self::HalfPlane { normal, offset, depth } => {
                let (x, y) = (normal.0 as f64, normal.1 as f64);
                (x * p.0 + y * p.1 - offset as f64) / x.hypot(y) - depth as f64
            }
            Self::Disk { center, radius } => (p.0 - center.0 as f64).hypot(p.1 - center.1 as f64) - radius as f64,
        }
    }

    /// Slack that covers rounding and the bulge of an arc of `radius` nm and `width` radians
    /// between two evaluated points.
    fn slack(self, radius: f64, width: f64) -> f64 {
        let bend = match self {
            Self::HalfPlane { .. } => 1.,
            Self::Disk { radius: disk, .. } => 1. + radius / disk as f64,
        };
        1e-5 + radius * width * width * bend
    }

    /// The same condition on `q = p - center` for points with `|q| = radius`, as `n . q <= m`.
    fn on_circle(self, center: Vector, radius: i128) -> Option<(Vector, i128)> {
        match self {
            Self::HalfPlane { normal, offset, depth } => {
                let mut limit = offset.checked_sub(dot(normal, center)?)?;
                if depth != 0 {
                    let square = dot(normal, normal)?;
                    let length = square.isqrt();
                    if length * length != square {
                        return None;
                    }
                    limit = limit.checked_add(depth.checked_mul(length)?)?;
                }
                Some((normal, limit))
            }
            Self::Disk { center: disk, radius: reach } => {
                let e = (disk.0 - center.0, disk.1 - center.1);
                Some(((-2 * e.0, -2 * e.1), reach * reach - radius * radius - dot(e, e)?))
            }
        }
    }
}

/// Whether `next` holds from the point where a counterclockwise path leaves `last`.
///
/// `path` is the circle's doubled center and radius when they are exact. Opposite half-planes
/// that overlap or touch cover every point, so they need no path. Otherwise the exit point is
/// `(m n - s perp(n)) / |n|^2` with `s^2 = r^2 |n|^2 - m^2`, and squaring decides the sign of
/// `next` there. `None` means the integers cannot decide it.
fn meets(last: Within, next: Within, path: Option<(Vector, i128)>) -> Option<bool> {
    if let (Within::HalfPlane { normal: a, offset: u, depth: d }, Within::HalfPlane { normal: b, offset: v, depth: e }) = (last, next)
        && a == (-b.0, -b.1)
    {
        let (sum, reach) = (u.checked_add(v)?, d + e);
        return Some(sum >= 0 || sum.checked_mul(sum)? <= reach.checked_mul(reach)?.checked_mul(dot(a, a)?)?);
    }
    let (center, radius) = path?;
    let (a, m) = last.on_circle(center, radius)?;
    let (b, k) = next.on_circle(center, radius)?;
    let square = dot(a, a)?;
    let s2 = (radius * radius).checked_mul(square)?.checked_sub(m.checked_mul(m)?)?;
    if s2 < 0 {
        return None;
    }
    let det = a.0.checked_mul(b.1)?.checked_sub(a.1.checked_mul(b.0)?)?;
    let gap = k.checked_mul(square)?.checked_sub(m.checked_mul(dot(a, b)?)?)?;
    let det2 = det.unsigned_abs().checked_mul(det.unsigned_abs())?;
    let left = wide_mul(det2, s2.unsigned_abs());
    let right = wide_mul(gap.unsigned_abs(), gap.unsigned_abs());
    // The condition is `-det * s <= gap`.
    Some(if det >= 0 { gap >= 0 || left >= right } else { gap >= 0 && left <= right })
}

impl OutsideMarginTerm {
    /// Regions whose points are all within `depth` half nanometres of this term. Each region is
    /// the intersection of its conditions. Empty when the term has no exact coordinates.
    fn reach(self, depth: i128) -> Vec<Vec<Within>> {
        self.exact_reach(depth).unwrap_or_default()
    }

    fn exact_reach(self, depth: i128) -> Option<Vec<Vec<Within>>> {
        let half_plane = |normal: Vector, offset, depth| Within::HalfPlane { normal, offset, depth };
        match self {
            Self::Circle { center, radius } => Some(vec![vec![Within::Disk { center: doubled_point(center)?, radius: doubled(radius)? + depth }]]),
            Self::Rect { center, half_w, half_h, rotation } => {
                if !rotation.is_multiple_of(90) {
                    return None;
                }
                let (x, y) = doubled_point(center)?;
                let (mut w, mut h) = doubled_point((half_w, half_h))?;
                if !rotation.is_multiple_of(180) {
                    (w, h) = (h, w);
                }
                Some(vec![vec![
                    half_plane((1, 0), x + w + depth, 0),
                    half_plane((-1, 0), w + depth - x, 0),
                    half_plane((0, 1), y + h + depth, 0),
                    half_plane((0, -1), h + depth - y, 0),
                ]])
            }
            Self::Edge((a, b)) => {
                let (a, b) = (doubled_point(a)?, doubled_point(b)?);
                let mut regions = vec![vec![Within::Disk { center: a, radius: depth }], vec![Within::Disk { center: b, radius: depth }]];
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let (mut gcd, mut rem) = (dx.abs(), dy.abs());
                while rem != 0 {
                    (gcd, rem) = (rem, gcd % rem);
                }
                if gcd > 0 {
                    let (along, back) = ((dx / gcd, dy / gcd), (-dx / gcd, -dy / gcd));
                    let (left, right) = ((back.1, along.0), (along.1, back.0));
                    regions.push(vec![
                        half_plane(left, dot(left, a)?, depth),
                        half_plane(right, dot(right, a)?, depth),
                        half_plane(along, dot(along, b)?, 0),
                        half_plane(back, dot(back, a)?, 0),
                    ]);
                }
                Some(regions)
            }
        }
    }
}

/// Prove that the circle's points between angles `lo` and `hi` are all within `depth_nm` of
/// `terms`: up to the point where the path leaves the region nearest to its start, and from
/// there on within the region nearest to its end. `false` means the proof did not succeed.
///
/// The proof runs on a slightly wider arc, so both ends are clear of rounding even when the
/// handoff is at `lo` or `hi`.
pub(super) fn arc_stays_within(
    terms: &[OutsideMarginTerm],
    center: Pt,
    radius: f64,
    (lo, hi): (f64, f64),
    depth_nm: f64,
    work: &mut Budget,
) -> Result<bool, CheckError> {
    let Some(depth) = doubled(depth_nm) else { return Ok(false) };
    let path = doubled_point(center).zip(doubled(radius));
    for widen in [1e-3, 1e-5, 1e-7] {
        if hi - lo > widen {
            continue;
        }
        // Two scans of the terms, then at most three regions of four conditions on each side.
        work.charge(terms.len().saturating_mul(2).saturating_add(256))?;
        let [start, end] = [lo - widen, hi + widen].map(|angle| (center.0 + radius * angle.cos(), center.1 + radius * angle.sin()));
        let nearest = |p: Pt| terms.iter().max_by(|a, b| a.eval(p).total_cmp(&b.eval(p))).map_or_else(Vec::new, |term| term.reach(depth));
        let (first, second) = (nearest(start), nearest(end));
        let (start, end) = ((2. * start.0, 2. * start.1), (2. * end.0, 2. * end.1));
        let slack = |c: &Within| c.slack(radius, hi - lo + 2. * widen);
        // Conditions of a region that holds at `near` but may fail towards `far`.
        let changing = |region: &[Within], near: Pt, far: Pt| -> Option<Vec<Within>> {
            if region.iter().any(|c| c.excess(near) > -slack(c)) {
                return None;
            }
            let open: Vec<Within> = region.iter().copied().filter(|c| c.excess(far) > -slack(c)).collect();
            open.iter().all(|c| c.excess(far) >= slack(c)).then_some(open)
        };
        let leaving: Vec<_> = first.iter().filter_map(|region| changing(region, start, end)).collect();
        let entering: Vec<_> = second.iter().filter_map(|region| changing(region, end, start)).collect();
        let joined = |last: &[Within], next: &[Within]| last.iter().all(|&a| next.iter().all(|&b| meets(a, b, path) == Some(true)));
        if leaving.iter().any(|last| last.is_empty() || entering.iter().any(|next| joined(last, next))) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISTANT: f64 = 1_000_000.;

    /// Two edges that meet at the origin and enclose the notch `x > 0, y > 0`.
    fn notch() -> [OutsideMarginTerm; 2] {
        [OutsideMarginTerm::Edge(((0., 0.), (0., DISTANT))), OutsideMarginTerm::Edge(((0., 0.), (DISTANT, 0.)))]
    }

    fn proves(terms: &[OutsideMarginTerm], center: Pt, radius: f64, handoff: Pt, depth_nm: f64) -> bool {
        let angle = (handoff.1 - center.1).atan2(handoff.0 - center.0);
        arc_stays_within(terms, center, radius, (angle - 1e-10, angle + 1e-10), depth_nm, &mut Budget::work(MAX_WORK)).unwrap()
    }

    #[test]
    fn exact_handoffs_are_proved_and_a_nanometre_less_is_not() {
        // A 3-4-5 circle passes through (50000, 50000), 50000 nm from both edges.
        let notch = notch();
        assert!(proves(&notch, (80_000., 90_000.), 50_000., (50_000., 50_000.), 50_000.));
        assert!(!proves(&notch, (80_000., 90_000.), 50_000., (50_000., 50_000.), 49_999.));
        // Half a nanometre deeper into the notch crosses the integer.
        assert!(!proves(&notch, (80_000.5, 90_000.5), 50_000., (50_000.5, 50_000.5), 50_000.));
        assert!(proves(&notch, (79_999.5, 89_999.5), 50_000., (49_999.5, 49_999.5), 50_000.));

        // Rectangles with a parallel gap need no exact path.
        let sides = |right: f64| {
            [
                OutsideMarginTerm::Rect { center: (-DISTANT, 0.), half_w: DISTANT, half_h: 2. * DISTANT, rotation: 0 },
                OutsideMarginTerm::Rect { center: (DISTANT + right, 0.), half_w: 2. * DISTANT, half_h: DISTANT, rotation: 270 },
            ]
        };
        let y = (500_000_f64.powi(2) - 50_000_f64.powi(2)).sqrt();
        assert!(proves(&sides(100_000.), (0., 0.), 500_000., (50_000., y), 50_000.));
        assert!(proves(&sides(100_000.), (0.1, 0.1), 500_000., (50_000., y), 50_000.));
        assert!(!proves(&sides(100_001.), (0., 0.), 500_000., (50_000., y), 50_000.));

        // Circles 150000 nm from (0, 250000), which the path crosses.
        let circles = [-600_000., 600_000.].map(|x| OutsideMarginTerm::Circle { center: (x, 0.), radius: 500_000. });
        assert!(proves(&circles, (300_000., 650_000.), 500_000., (0., 250_000.), 150_000.));
        assert!(!proves(&circles, (300_000., 650_000.), 500_000., (0., 250_000.), 149_999.));
    }

    #[test]
    fn handoff_proof_refuses_inexact_paths_and_respects_the_budget() {
        let notch = notch();
        assert!(!proves(&notch, (80_000.25, 90_000.), 50_000., (50_000.25, 50_000.), 50_000.));
        let span = (0., 1e-10);
        assert!(matches!(arc_stays_within(&notch, (0., 0.), 1_000., span, 10., &mut Budget::work(1)), Err(CheckError::TooLarge { .. })));
    }

    #[test]
    fn wide_products_carry() {
        assert_eq!(wide_mul(u128::MAX, u128::MAX), (u128::MAX - 1, 1));
        assert_eq!(wide_mul(1 << 100, 1 << 100), (1 << 72, 0));
        assert_eq!(wide_mul(u128::from(u64::MAX), 3), (0, 3 * u128::from(u64::MAX)));
    }
}
