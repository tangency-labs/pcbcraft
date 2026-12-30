//! Predicates for simple copper outlines that can have re-entrant corners.

use crate::schematic::Point;

/// Every edge must put all nonincident vertices on the same strict side.
pub(crate) fn strictly_convex(points: &[Point]) -> bool {
    let Some(&a) = points.first() else { return false };
    let (Some(&b), Some(&c)) = (points.get(1), points.get(2)) else { return false };
    let side = cross(a, b, c).signum();
    side != 0
        && edges(points).enumerate().all(|(i, (a, b))| {
            points.iter().copied().enumerate().all(|(j, p)| j == i || j == (i + 1) % points.len() || cross(a, b, p).signum() == side)
        })
}

/// Corners of the convex hull, in the order that gives a positive area. Repeated and collinear
/// points are left out, so fewer than three corners remain when the points have no area.
pub(crate) fn convex_hull(points: &[Point]) -> Vec<Point> {
    let mut sorted = points.to_vec();
    sorted.sort_unstable_by_key(|point| (point.x_nm, point.y_nm));
    sorted.dedup();
    if sorted.len() < 3 {
        return sorted;
    }
    let mut hull: Vec<Point> = Vec::with_capacity(sorted.len() + 1);
    // One pass builds the chain from the first point to the last, the other the chain back.
    for _ in 0..2 {
        let start = hull.len();
        for &point in &sorted {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], point) <= 0 {
                hull.pop();
            }
            hull.push(point);
        }
        hull.pop();
        sorted.reverse();
    }
    hull
}

/// Require a nonzero area and a single ring whose nonadjacent edges are disjoint.
pub(crate) fn simple(points: &[Point]) -> bool {
    let count = points.len();
    if count < 3 || points.iter().enumerate().any(|(i, p)| points[..i].contains(p)) {
        return false;
    }
    let area: i128 = edges(points).map(|(a, b)| i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)).sum();
    area != 0
        && edges(points).enumerate().all(|(i, (a, b))| {
            let c = points[(i + 2) % count];
            // Collinear consecutive edges may continue forward but cannot retrace copper.
            if cross(a, b, c) == 0 && (!between(b, a, c) || a == c) {
                return false;
            }
            edges(points).enumerate().skip(i + 2).all(|(j, (c, d))| (i == 0 && j == count - 1) || !intersect(a, b, c, d))
        })
}

/// Point in the closed authored ring with exact integer boundary and crossing tests.
pub(super) fn contains_closed(points: &[Point], point: Point) -> bool {
    let mut inside = false;
    for (a, b) in edges(points) {
        let oriented = cross(a, b, point);
        if oriented == 0 && between(point, a, b) {
            return true;
        }
        if (a.y_nm > point.y_nm) != (b.y_nm > point.y_nm) && (oriented > 0) == (b.y_nm > a.y_nm) {
            inside = !inside;
        }
    }
    inside
}

/// Interior crossing of a segment. Break at every edge intersection and classify open
/// intervals, so an edge skimming a corner or lying on the boundary does not penetrate.
pub(super) fn penetrates(points: &[Point], start: Point, end: Point) -> bool {
    let (sx, sy) = (start.x_nm as f64, start.y_nm as f64);
    let (dx, dy) = ((end.x_nm - start.x_nm) as f64, (end.y_nm - start.y_nm) as f64);
    if start == end {
        return inside_open(points, sx, sy);
    }
    let mut breaks = vec![0., 1.];
    let (ux, uy) = (i128::from(end.x_nm - start.x_nm), i128::from(end.y_nm - start.y_nm));
    for (a, b) in edges(points) {
        let (vx, vy) = (i128::from(b.x_nm - a.x_nm), i128::from(b.y_nm - a.y_nm));
        let (ax, ay) = (i128::from(a.x_nm - start.x_nm), i128::from(a.y_nm - start.y_nm));
        let denominator = ux * vy - uy * vx;
        if denominator != 0 {
            let u = ((ax * uy - ay * ux) as f64) / denominator as f64;
            if (0. ..=1.).contains(&u) {
                let t = ((ax * vy - ay * vx) as f64) / denominator as f64;
                if (0. ..=1.).contains(&t) {
                    breaks.push(t);
                }
            }
        } else if ux * ay - uy * ax == 0 {
            for vertex in [a, b] {
                let numerator = (vertex.x_nm as f64 - sx) * dx + (vertex.y_nm as f64 - sy) * dy;
                breaks.push((numerator / (dx * dx + dy * dy)).clamp(0., 1.));
            }
        }
    }
    breaks.sort_by(f64::total_cmp);
    breaks.windows(2).any(|window| {
        if window[1] <= window[0] {
            return false;
        }
        let t = (window[0] + window[1]) * 0.5;
        inside_open(points, sx + t * dx, sy + t * dy)
    })
}

fn edges(points: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    points.iter().copied().zip(points.iter().copied().cycle().skip(1))
}

fn cross(a: Point, b: Point, p: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(p.y_nm - a.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(p.x_nm - a.x_nm)
}

fn between(p: Point, a: Point, b: Point) -> bool {
    (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm) && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm)
}

/// Closed segment contact includes nonadjacent vertices and collinear overlap.
pub(super) fn intersect(a: Point, b: Point, c: Point, d: Point) -> bool {
    let (ab_c, ab_d) = (cross(a, b, c), cross(a, b, d));
    let (cd_a, cd_b) = (cross(c, d, a), cross(c, d, b));
    ab_c.signum() * ab_d.signum() < 0 && cd_a.signum() * cd_b.signum() < 0
        || ab_c == 0 && between(c, a, b)
        || ab_d == 0 && between(d, a, b)
        || cd_a == 0 && between(a, c, d)
        || cd_b == 0 && between(b, c, d)
}

/// Open-ring test at a sub-nanometre sample between exact edge contacts. A sample within
/// 1e-4 nm of an edge counts as boundary.
pub(super) fn inside_open(points: &[Point], x: f64, y: f64) -> bool {
    inside_open_within(points, x, y, 1e-4)
}

/// Open-ring test that treats a sample within `tolerance` nm of an edge as boundary.
/// Arc-midpoint samples pass zero: they lie strictly inside an open arc interval, so only
/// a point exactly on an edge is boundary there.
pub(super) fn inside_open_within(points: &[Point], x: f64, y: f64, tolerance: f64) -> bool {
    let mut inside = false;
    for (a, b) in edges(points) {
        let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
        let (dx, dy) = (bx - ax, by - ay);
        let directed = dx * (y - ay) - dy * (x - ax);
        if directed.abs() <= tolerance * dx.hypot(dy)
            && x >= ax.min(bx) - tolerance
            && x <= ax.max(bx) + tolerance
            && y >= ay.min(by) - tolerance
            && y <= ay.max(by) + tolerance
        {
            return false;
        }
        if (ay > y) != (by > y) && (directed > 0.) == (by > ay) {
            inside = !inside;
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point((x_nm, y_nm): (i64, i64)) -> Point {
        Point { x_nm, y_nm }
    }

    #[test]
    fn open_interior_excludes_the_notch_and_its_boundary() {
        let ring = [(0, 0), (4, 0), (4, 2), (2, 2), (2, 4), (0, 4)].map(point);
        assert!(simple(&ring));
        assert!(!strictly_convex(&ring));
        assert!(!contains_closed(&ring, point((3, 3))));
        assert!(contains_closed(&ring, point((2, 3))));
        assert!(!penetrates(&ring, point((2, 4)), point((2, 2))));
        assert!(!penetrates(&ring, point((1, 5)), point((5, 1))));
        assert!(penetrates(&ring, point((1, 4)), point((4, 1))));
        assert!(penetrates(&ring, point((-1, 1)), point((5, 1))));
    }

    #[test]
    fn simple_rings_reject_crossings_and_retraced_edges() {
        assert!(!simple(&[(0, 0), (6, 6), (0, 6), (3, 0)].map(point)));
        assert!(!simple(&[(0, 0), (6, 0), (3, 0), (6, 6), (0, 6)].map(point)));
        assert!(simple(&[(0, 0), (3, 0), (6, 0), (6, 6), (0, 6)].map(point)));
    }
}
