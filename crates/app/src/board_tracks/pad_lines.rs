//! The lines through pads that a free point of a single route snaps onto, so the track leaves and
//! enters pads straight, also pads turned at an angle.
use super::{Draft, RouteContact, SNAP_PX};
use crate::canvas_camera::Camera;
use egui::{Pos2, Rect};
use pcbcraft_engine::{
    board::{
        definition::PadShape,
        view::{BoardView, PadView},
    },
    schematic::Point,
};
use uuid::Uuid;

/// A line through a pad's centre, by its direction in board coordinates (y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Line {
    pub(super) centre: Point,
    pub(super) along: (f64, f64),
}

impl Line {
    /// The point of the line nearest `free`, for its distance from the pointer.
    fn foot(self, free: Point) -> Point {
        let (dx, dy) = self.along;
        let t = ((free.x_nm - self.centre.x_nm) as f64 * dx + (free.y_nm - self.centre.y_nm) as f64 * dy) / (dx * dx + dy * dy);
        self.at(t)
    }

    /// The point `t` directions from the centre.
    fn at(self, t: f64) -> Point {
        Point { x_nm: self.centre.x_nm + (t * self.along.0).round() as i64, y_nm: self.centre.y_nm + (t * self.along.1).round() as i64 }
    }

    /// The point of the line that keeps the coordinate of `at` the line runs most along, so steps
    /// along it follow the grid.
    fn keeping(self, at: Point) -> Point {
        let (dx, dy) = self.along;
        self.at(if dx.abs() >= dy.abs() { (at.x_nm - self.centre.x_nm) as f64 / dx } else { (at.y_nm - self.centre.y_nm) as f64 / dy })
    }

    /// Where this line crosses `other`; `None` when they are parallel.
    fn crossing(self, other: Self) -> Option<Point> {
        let ((ax, ay), (bx, by)) = (self.along, other.along);
        let across = ax * by - ay * bx;
        if across.abs() < 1e-3 * ax.hypot(ay) * bx.hypot(by) {
            return None;
        }
        let (x, y) = ((other.centre.x_nm - self.centre.x_nm) as f64, (other.centre.y_nm - self.centre.y_nm) as f64);
        Some(self.at((x * by - y * bx) / across))
    }
}

/// The directions along and across `pad` on `layer` when it is turned at an angle. `None` for a pad
/// at a multiple of 90 degrees and for a round one. A direction at 45 degrees is exact, so a
/// track along it needs no bend.
fn turned(pad: &PadView, layer: Uuid) -> Option<[(f64, f64); 2]> {
    let land = pad.copper_land_on(layer).or_else(|| pad.default_copper_land())?;
    if land.shape == PadShape::Circle {
        return None;
    }
    let [a, b, ..] = land.corners;
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let length = dx.hypot(dy);
    // A thousandth of the edge is under 0.06 degrees: corner rounding, not a turn.
    if length == 0. || dx.abs().min(dy.abs()) <= length / 1_000. {
        return None;
    }
    let (x, y) = if (dx.abs() - dy.abs()).abs() <= length / 1_000. { (dx.signum(), dy.signum()) } else { (dx / length, dy / length) };
    Some([(x, y), (-y, x)])
}

/// The lines a free point of `draft` snaps onto on `layer`: those of a turned start pad while only
/// the start is placed, then those of the visible pad nearest the pointer that the route can end on,
/// one of the same net other than its start. Empty for a route that started on a track, a via or a
/// pad without a net.
pub(super) fn of_route(draft: &Draft, pointer: Pos2, camera: &Camera, rect: Rect, view: BoardView<'_>, layer: &str) -> Vec<Line> {
    let Some(RouteContact::Pad { membership: Some(net), footprint: from, number: start, .. }) = &draft.contact else { return Vec::new() };
    let Ok(layer) = Uuid::try_parse(layer) else { return Vec::new() };
    let distance = |point: Point| camera.screen(point, rect).distance(pointer);
    let mut lines = Vec::new();
    let mut nearest: Option<(f32, Point, PadView)> = None;
    for footprint in view.footprints() {
        for pad in footprint.pads {
            if pad.net_membership != Some(*net) {
                continue;
            }
            let Some(centre) = pad.contact_on(layer) else { continue };
            if footprint.id == *from && pad.number == *start {
                if draft.points.as_slice() == [centre] {
                    lines.extend(turned(&pad, layer).into_iter().flatten().map(|along| Line { centre, along }));
                }
            } else if rect.contains(camera.screen(centre, rect)) && nearest.as_ref().is_none_or(|(best, ..)| distance(centre) < *best) {
                nearest = Some((distance(centre), centre, pad));
            }
        }
    }
    if let Some((_, centre, pad)) = nearest {
        let straight = [(1., 0.), (0., 1.)].into_iter();
        lines.extend(straight.chain(turned(&pad, layer).into_iter().flatten()).map(|along| Line { centre, along }));
    }
    lines
}

/// The point to use instead of `at`, the pointer's grid point, and the centres of the pads whose
/// lines it lies on: the crossing of two pads' lines when it is within [`SNAP_PX`] of the pointer on
/// screen, else the point of the nearest line within that distance. `None` when no line is that
/// near. Distances are measured on screen, so a rotated or mirrored view snaps the same way.
pub(super) fn snap(pointer: Pos2, camera: &Camera, rect: Rect, at: Point, lines: &[Line]) -> Option<(Point, [Option<Point>; 2])> {
    let near = |point: Point| camera.screen(point, rect).distance(pointer);
    let crossing = lines
        .iter()
        .enumerate()
        .flat_map(|(index, a)| lines[index + 1..].iter().map(move |b| (a, b)))
        .filter(|(a, b)| a.centre != b.centre)
        .filter_map(|(a, b)| Some((a.crossing(*b)?, [Some(a.centre), Some(b.centre)])))
        .filter(|(point, _)| near(*point) <= SNAP_PX)
        .min_by(|a, b| near(a.0).total_cmp(&near(b.0)));
    if crossing.is_some() {
        return crossing;
    }
    let free = camera.unsnapped(pointer, rect);
    lines
        .iter()
        .map(|line| (near(line.foot(free)), line))
        .filter(|(distance, _)| *distance <= SNAP_PX)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, line)| (line.keeping(at), [Some(line.centre), None]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A point in nanometres.
    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// A 45 degree line gives points exactly on the diagonal, whatever the pointer's grid point.
    #[test]
    fn a_diagonal_is_exact() {
        let line = Line { centre: p(1_234_567, -7_654_321), along: (1., -1.) };
        for at in [p(5_000_001, 3), p(-9_999_999, 77)] {
            let on = line.keeping(at);
            assert_eq!(on.x_nm, at.x_nm);
            assert_eq!(on.x_nm - line.centre.x_nm, line.centre.y_nm - on.y_nm);
        }
    }

    /// Lines of two pads cross where both hold; parallel ones do not cross.
    #[test]
    fn lines_cross_where_both_hold() {
        let diagonal = Line { centre: p(0, 0), along: (1., 1.) };
        let level = Line { centre: p(9_000_000, 2_000_001), along: (1., 0.) };
        assert_eq!(diagonal.crossing(level), Some(p(2_000_001, 2_000_001)));
        assert_eq!(level.crossing(diagonal), Some(p(2_000_001, 2_000_001)));
        assert_eq!(level.crossing(Line { centre: p(0, 5), ..level }), None);
    }
}
