//! Drawing a single route whose corners are rounded (#910): the lines and arcs of the path that
//! the next `pcb.add_tracks` with a `corner_radius_nm` adds. The arcs follow the pointer at once;
//! where other copper leaves less room, the command's answer gives the radius that fits.

use pcbcraft_engine::{
    board::{
        arc::{Direction, geometry::ArcGeometry},
        round_corners::route::{RoutePreview, preview},
        track::Track,
    },
    schematic::Point,
};
use std::ops::Range;
use uuid::Uuid;

/// Points along an arc from its start to its end, close enough to look round.
pub(super) fn arc_points(arc: &ArcGeometry) -> Vec<Point> {
    // Cached paths have no camera. Use a conservative 100 nm sagitta for those.
    sampled_arc(arc, 100.)
}

/// Limit the sagitta in board units and bound allocation at extreme zoom.
fn sampled_arc(arc: &ArcGeometry, tolerance_nm: f64) -> Vec<Point> {
    let step = (2. * (1. - tolerance_nm / arc.radius()).clamp(0., 1.).acos()).min(std::f64::consts::PI / 36.);
    let turn = if arc.direction() == Direction::Clockwise { arc.sweep() } else { -arc.sweep() };
    let pieces = (arc.sweep() / step).ceil().clamp(1., 4096.) as usize;
    let between = (1..pieces).map(|piece| {
        let (x, y) = arc.point_at_angle(arc.start_angle() + turn * piece as f64 / pieces as f64);
        Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }
    });
    std::iter::once(arc.start_point()).chain(between).chain([arc.end_point()]).collect()
}

/// A path with rounded corners, for drawing parts of it.
pub(super) struct RoundedPath {
    /// The points drawn at each vertex: the arc there, or the vertex itself.
    vertices: Vec<Vec<Point>>,
    /// Width and layer of each segment.
    segments: Vec<(i64, usize)>,
}

impl RoundedPath {
    /// Round `points` with `radius_nm`. `layers` and `widths` give each segment's layer and
    /// width; `known` are the corners that the latest answer gave a smaller radius.
    pub(super) fn new(
        points: &[Point],
        layers: &[&str],
        widths: impl Fn(usize) -> i64,
        radius_nm: i64,
        known: &[(usize, i64)],
        tolerance_nm: f64,
    ) -> Self {
        // Only whether two segments share a layer matters here.
        let layer = |index: usize| layers.iter().position(|name| *name == layers[index]).unwrap_or(index);
        let segments: Vec<_> = (0..points.len().saturating_sub(1)).map(|index| (widths(index), layer(index))).collect();
        let tracks: Vec<_> = points
            .windows(2)
            .zip(&segments)
            .map(|(ends, (width_nm, layer))| Track {
                id: Uuid::nil(),
                locked: false,
                // An arc on the nil layer would be refused.
                layer: Uuid::from_u128(*layer as u128 + 1),
                width_nm: *width_nm,
                start: ends[0],
                end: ends[1],
            })
            .collect();
        let RoutePreview { arcs, .. } = preview(&tracks, radius_nm, known);
        let mut vertices: Vec<_> = points.iter().map(|point| vec![*point]).collect();
        for (vertex, arc) in arcs {
            if let Ok(arc) = ArcGeometry::from_track(&arc) {
                vertices[vertex] = sampled_arc(&arc, tolerance_nm);
            }
        }
        Self { vertices, segments }
    }

    /// The lines to draw for `part` of the segments, one for each stretch of one width and layer,
    /// with the index of its first segment. The arc where two parts meet goes to the later one.
    pub(super) fn lines(&self, part: Range<usize>) -> Vec<(usize, Vec<Point>)> {
        let mut lines: Vec<(usize, Vec<Point>)> = Vec::new();
        for index in part {
            match lines.last_mut() {
                Some((first, line)) if self.segments[*first] == self.segments[index] => line.extend(&self.vertices[index]),
                _ => lines.push((index, self.vertices[index].clone())),
            }
            // The next segment's arc replaces this end when it goes on in the same line.
            if let Some((_, line)) = lines.last_mut() {
                line.push(self.vertices[index + 1][0]);
            }
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MM: i64 = 1_000_000;

    /// A point in whole millimetres.
    fn p(x: i64, y: i64) -> Point {
        Point { x_nm: x * MM, y_nm: y * MM }
    }

    /// The parts of a path meet where an arc starts, and a change of layer starts a new line.
    #[test]
    fn parts_of_a_rounded_path_join() {
        let points = [p(0, 0), p(10, 0), p(10, 10), p(20, 10)];
        let path = RoundedPath::new(&points, &["top", "top", "bottom"], |_| 250_000, 2 * MM, &[], 100.);
        let fixed = path.lines(0..1);
        let rest = path.lines(1..3);
        assert_eq!(fixed, [(0, vec![p(0, 0), p(8, 0)])]);
        assert_eq!(rest.iter().map(|(first, _)| *first).collect::<Vec<_>>(), [1, 2]);
        assert_eq!((rest[0].1[0], *rest[0].1.last().unwrap()), (p(8, 0), p(10, 10)));
        assert!(rest[0].1.contains(&p(10, 2)), "the arc ends on the next leg");
        assert_eq!(rest[1].1, [p(10, 10), p(20, 10)], "a via keeps the corner");
        let sharp = RoundedPath::new(&points, &["top"; 3], |_| 250_000, 2 * MM, &[(1, 0), (2, 0)], 100.);
        assert_eq!(sharp.lines(0..3)[0].1.iter().filter(|at| **at == p(10, 0)).count(), 2);
    }
}
