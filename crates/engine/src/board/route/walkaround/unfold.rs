//! Turn a walked path into a simple one. Hull following can leave a spur where the walk turned
//! back, a loop where it met its own path, or a corner of more than 90 degrees where it joined a
//! hull. Elbow shortcuts remove most of them from a reached path, and none from a blocked one.
use super::approach::{distance, intersection, project};
use super::*;
use crate::board::track::chains::on_leg;

/// Most sharp corners one path has cut.
const MAX_CUTS: usize = 16;

impl Walker<'_> {
    /// Remove loops and retraced legs from `points`, then cut every corner that turns by more
    /// than 90 degrees. Both ends stay. Removing a loop keeps only copper the walk already
    /// checked; each cut adds one leg, kept only when the exact probe accepts it. A corner with
    /// no legal cut stays, as does a loop that crosses itself between lattice points.
    pub(super) async fn unfold(&mut self, points: &[Point]) -> Result<Vec<Point>, Stop> {
        let mut path = without_loops(points);
        let mut kept = Vec::new();
        for _ in 0..MAX_CUTS {
            let mut corners = 1..path.len().saturating_sub(1);
            let Some(corner) = corners.find(|&i| sharp(path[i - 1], path[i], path[i + 1]) && !kept.contains(&path[i])) else { break };
            match self.cut(path[corner - 1], path[corner], path[corner + 1]).await? {
                Some(leg) => {
                    path.splice(corner..=corner, leg);
                    path = without_loops(&path);
                }
                None => kept.push(path[corner]),
            }
        }
        Ok(path)
    }

    /// The longest legal leg found that replaces the sharp corner `b` between `a` and `c`. Equal
    /// steps back along both legs meet it at a right angle on one and at 45 degrees on the other,
    /// so it stays in the posture. A blocked leg is halved until it is too short to matter.
    async fn cut(&mut self, a: Point, b: Point, c: Point) -> Result<Option<[Point; 2]>, Stop> {
        let ((before, _), (after, _)) = (lattice(b, a), lattice(b, c));
        let shortest = (self.half as i64 / 4).max(MIN_REACH_NM);
        let mut steps = before.min(after);
        while steps >= shortest {
            let leg = [along(b, a, steps, before), along(b, c, steps, after)];
            if self.check(leg[0], leg[1]).await?.legal {
                return Ok(Some(leg));
            }
            steps /= 2;
        }
        Ok(None)
    }
}

/// The part of a blocked path up to its nearest point to `to`. A walk that blocks can end far
/// past that point, on its way round copper it never cleared; the rest is not progress.
pub(super) fn nearest_prefix(points: &[Point], to: Point) -> Vec<Point> {
    let Some(&head) = points.first() else { return Vec::new() };
    let mut nearest = (distance(head, to), 0, head);
    for (i, leg) in points.windows(2).enumerate() {
        let at = project(to, leg[0], leg[1]);
        // As in `reach`, a sliver of a leg adds no copper.
        let at = if lattice(leg[0], at).0 < MIN_REACH_NM { leg[0] } else { at };
        let gap = distance(at, to);
        if gap < nearest.0 {
            nearest = (gap, i + 1, at);
        }
    }
    let mut prefix = points[..nearest.1].to_vec();
    prefix.push(nearest.2);
    simplify(&prefix)
}

/// Whether the path turns by more than 90 degrees at `b`.
fn sharp(a: Point, b: Point, c: Point) -> bool {
    let (_, u) = lattice(a, b);
    let (_, v) = lattice(b, c);
    u.x_nm * v.x_nm + u.y_nm * v.y_nm < 0
}

/// Drop everything a path does between leaving a leg and last meeting that leg again, which
/// includes a leg that doubles straight back. What remains lies on the original legs.
fn without_loops(points: &[Point]) -> Vec<Point> {
    let mut path = simplify(points);
    let mut i = 0;
    while i + 2 < path.len() {
        let meeting = (i + 1..path.len() - 1).rev().find_map(|j| {
            let at = meet([path[i], path[i + 1]], [path[j], path[j + 1]])?;
            // Neighbouring legs always share their corner.
            (j > i + 1 || at != path[i + 1]).then_some((j, at))
        });
        let Some((j, at)) = meeting else {
            i += 1;
            continue;
        };
        path.splice(i + 1..=j, [at]);
        // Back at the start of this leg, the leg itself is gone and its replacement is unchecked.
        if at != path[i] {
            i += 1;
        }
        path.dedup();
    }
    simplify(&path)
}

/// Where `later` last touches `leg`, on the whole-nanometre lattice.
fn meet(leg: [Point; 2], later: [Point; 2]) -> Option<Point> {
    let overlap = [leg[0], leg[1], later[0], later[1]].into_iter().filter(|&p| on_leg(p, leg[0], leg[1]) && on_leg(p, later[0], later[1]));
    overlap.max_by_key(|&p| distance(later[0], p)).or_else(|| intersection(leg[0], leg[1], later[0], later[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(points: &[(i64, i64)]) -> Vec<Point> {
        points.iter().map(|&(x, y)| Point { x_nm: x * 1_000, y_nm: y * 1_000 }).collect()
    }

    /// Spurs, retraced runs and crossed loops go; the ends and every remaining leg's line stay.
    #[test]
    fn loops_and_retraced_legs_are_dropped() {
        for (walked, simple) in [
            // Out and straight back, stopping before, at and beyond where the spur began.
            (vec![(0, 0), (0, 50), (30, 50), (10, 50), (10, 90)], vec![(0, 0), (0, 50), (10, 50), (10, 90)]),
            (vec![(0, 0), (0, 50), (30, 50), (0, 50), (0, 90)], vec![(0, 0), (0, 90)]),
            (vec![(0, 0), (0, 50), (30, 50), (-20, 50), (-20, 90)], vec![(0, 0), (0, 50), (-20, 50), (-20, 90)]),
            // Two legs retraced one after the other.
            (vec![(0, 0), (0, 40), (10, 50), (30, 50), (10, 50), (0, 40), (0, 20)], vec![(0, 0), (0, 20)]),
            // A closed loop, crossed straight and on a diagonal.
            (vec![(0, 0), (50, 0), (50, 30), (20, 30), (20, -40)], vec![(0, 0), (20, 0), (20, -40)]),
            (vec![(0, 0), (40, 40), (40, 60), (0, 60), (0, 20), (60, 20)], vec![(0, 0), (20, 20), (60, 20)]),
            // Ends back on its own first point, and a path with nothing to remove.
            (vec![(0, 0), (50, 0), (50, 30), (0, 30), (0, 0)], vec![(0, 0)]),
            (vec![(0, 0), (50, 0), (60, 10), (60, 80)], vec![(0, 0), (50, 0), (60, 10), (60, 80)]),
        ] {
            assert_eq!(without_loops(&path(&walked)), path(&simple), "{walked:?}");
        }
    }

    /// A blocked path stops beside the target, even part way along a leg, and never beyond the
    /// first of two equally near points. A path that only leaves the target keeps its head.
    #[test]
    fn a_blocked_path_ends_at_its_nearest_point() {
        for (walked, to, prefix) in [
            (vec![(0, 0), (100, 0), (100, 90), (-50, 90)], (40, -30), vec![(0, 0), (40, 0)]),
            (vec![(0, 0), (50, 0), (90, 40), (90, 90)], (90, 20), vec![(0, 0), (50, 0), (80, 30)]),
            (vec![(0, 0), (50, 0), (50, 50)], (80, 80), vec![(0, 0), (50, 0), (50, 50)]),
            (vec![(0, 0), (50, 0), (30, 0)], (50, 10), vec![(0, 0), (50, 0)]),
            (vec![(0, 0), (-50, 0), (-50, 50)], (40, 0), vec![(0, 0)]),
        ] {
            assert_eq!(nearest_prefix(&path(&walked), path(&[to])[0]), path(&prefix), "{walked:?}");
        }
    }
}
