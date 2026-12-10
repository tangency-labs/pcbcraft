//! Exact contact tests against one island of copper through an index of its boundary pieces,
//! so a hole or pad far from a plane's boundary examines a few nearby pieces instead of running
//! a Boolean against the whole plane.
//!
//! A round-ended stroke with core segment S and radius r shares area with an island exactly when
//! a point of S lies inside the island, or some boundary piece comes closer to S than r. A piece
//! at distance r or more meets the stroke only at its edge, which is not contact. The engine's
//! track-arc distance helpers work on authored integer tracks, so the boundary pieces here, which
//! the geometry kernel reports in floating-point nanometres, carry their own small helpers.

use pcbcraft_geometry::planar::{Edge, Regions};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// How far, in nanometres, a stroke must reach past an island's boundary to count as contact,
/// so a stroke that only meets the boundary within rounding does not connect.
pub(super) const CONTACT_TOLERANCE_NM: f64 = 1.0;
/// Clearance, in nanometres, a point needs from every boundary piece before the indexed ray
/// classifies it; a nearer point is left to the geometry kernel.
const POINT_CLEARANCE_NM: f64 = 1.0;
/// Offset of the classifying ray above the tested point, so the ray misses the whole-nanometre
/// vertices most boundaries have. Smaller than [`POINT_CLEARANCE_NM`], so it cannot cross the
/// boundary on its way.
const RAY_OFFSET_NM: f64 = 0.25;
/// A vertex or crossing nearer than this to the ray's line or start makes the ray ambiguous.
const RAY_AMBIGUITY_NM: f64 = 1e-3;
/// Margin added to each piece's envelope, so rounding cannot drop a piece from a cell it meets.
const ENVELOPE_MARGIN_NM: f64 = 1.0;
/// The most index cells along each side of an island.
const MAX_CELLS: usize = 128;

/// A circular boundary piece in nanometres. `sweep` is positive counter-clockwise; `end` is the
/// start of the next piece of the loop.
#[derive(Clone, Copy, Debug)]
struct Arc {
    start: [f64; 2],
    end: [f64; 2],
    center: [f64; 2],
    radius: f64,
    start_angle: f64,
    sweep: f64,
}

/// One straight or circular piece of an island's boundary.
#[derive(Clone, Copy, Debug)]
enum Piece {
    Line([f64; 2], [f64; 2]),
    Arc(Arc),
}

/// An island's boundary pieces, bucketed by their envelopes in a uniform grid over the island.
pub(super) struct Outline {
    pieces: Vec<Piece>,
    envelopes: Vec<[f64; 4]>,
    origin: [f64; 2],
    cell: [f64; 2],
    size: usize,
    cells: Vec<Vec<u32>>,
}

impl Outline {
    /// Index the exact boundary of `material`, whose envelope is `bounds`. Fails when the
    /// kernel cannot report the boundary as lines and arcs.
    pub(super) fn new(material: &Regions, bounds: [f64; 4]) -> pcbcraft_geometry::Result<Self> {
        let start = |edge: &Edge| match *edge {
            Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
        };
        let mut pieces = Vec::new();
        for boundary in material.boundaries()? {
            for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
                for (index, edge) in edges.iter().enumerate() {
                    let end = start(&edges[(index + 1) % edges.len()]);
                    pieces.push(match *edge {
                        Edge::Line { start_nm } => Piece::Line(start_nm, end),
                        Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => Piece::Arc(Arc {
                            start: start_nm,
                            end,
                            center: center_nm,
                            radius: radius_nm,
                            start_angle: (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]),
                            sweep: sweep_rad,
                        }),
                    });
                }
            }
        }
        let size = ((pieces.len() as f64).sqrt().ceil() as usize).clamp(1, MAX_CELLS);
        let cell = [((bounds[2] - bounds[0]) / size as f64).max(1.), ((bounds[3] - bounds[1]) / size as f64).max(1.)];
        let mut outline =
            Self { envelopes: pieces.iter().map(Piece::envelope).collect(), pieces, origin: [bounds[0], bounds[1]], cell, size, cells: Vec::new() };
        let mut cells = vec![Vec::new(); size * size];
        for (index, envelope) in outline.envelopes.iter().enumerate() {
            for row in outline.index(envelope[1], 1)..=outline.index(envelope[3], 1) {
                for column in outline.index(envelope[0], 0)..=outline.index(envelope[2], 0) {
                    cells[row * size + column].push(index as u32);
                }
            }
        }
        outline.cells = cells;
        Ok(outline)
    }

    /// The cell index of `value` along `axis` (0 for x, 1 for y), clamped to the grid, so
    /// values outside the island fall in its edge cells.
    fn index(&self, value: f64, axis: usize) -> usize {
        ((value - self.origin[axis]) / self.cell[axis]).floor().clamp(0., (self.size - 1) as f64) as usize
    }

    /// Whether `test` accepts any piece whose envelope meets `query`, `[min_x, min_y, max_x,
    /// max_y]` in nanometres. A piece listed in several cells may be tested more than once.
    fn any_near(&self, query: [f64; 4], mut test: impl FnMut(&Piece) -> bool) -> bool {
        for row in self.index(query[1], 1)..=self.index(query[3], 1) {
            for column in self.index(query[0], 0)..=self.index(query[2], 0) {
                for &piece in &self.cells[row * self.size + column] {
                    let envelope = self.envelopes[piece as usize];
                    let meets = envelope[0] <= query[2] && envelope[2] >= query[0] && envelope[1] <= query[3] && envelope[3] >= query[1];
                    if meets && test(&self.pieces[piece as usize]) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Whether any boundary piece's envelope meets `query`. When none does, the whole box is
    /// inside the island or wholly outside it.
    pub(super) fn meets_box(&self, query: [f64; 4]) -> bool {
        self.any_near(query, |_| true)
    }

    /// Whether the boundary comes closer than `radius` to the segment `ends`: `Some(true)` when
    /// a piece is nearer than `radius` less [`CONTACT_TOLERANCE_NM`], so the stroke crosses
    /// the boundary into material; `Some(false)` when no piece is, so the whole segment lies on
    /// one side of the boundary. `None` when the stroke is too thin to judge this way.
    pub(super) fn stroke_near(&self, ends: [[f64; 2]; 2], radius: f64) -> Option<bool> {
        let reach = radius - CONTACT_TOLERANCE_NM;
        if reach <= POINT_CLEARANCE_NM {
            return None;
        }
        let [a, b] = ends;
        let query = [a[0].min(b[0]) - radius, a[1].min(b[1]) - radius, a[0].max(b[0]) + radius, a[1].max(b[1]) + radius];
        Some(self.any_near(query, |piece| piece.segment_distance(a, b) < reach))
    }

    /// Whether `point` lies in the island's material, by the parity of the boundary pieces a
    /// ray to +x crosses. `None` when the point is within [`POINT_CLEARANCE_NM`] of the
    /// boundary or the ray meets a vertex or touches an arc, so the caller asks the kernel.
    pub(super) fn inside(&self, point: [f64; 2]) -> Option<bool> {
        let clear = POINT_CLEARANCE_NM;
        let near = [point[0] - clear, point[1] - clear, point[0] + clear, point[1] + clear];
        if self.any_near(near, |piece| piece.segment_distance(point, point) < clear) {
            return None;
        }
        let y = point[1] + RAY_OFFSET_NM;
        let row = self.index(y, 1);
        let mut candidates: Vec<u32> =
            (self.index(point[0], 0)..self.size).flat_map(|column| self.cells[row * self.size + column].iter().copied()).collect();
        candidates.sort_unstable();
        candidates.dedup();
        let mut crossings = 0;
        for piece in candidates {
            crossings += self.pieces[piece as usize].ray_crossings(point[0], y)?;
        }
        Some(crossings % 2 == 1)
    }
}

impl Piece {
    /// The piece's envelope, widened by [`ENVELOPE_MARGIN_NM`]. An arc's includes each axis
    /// extreme its sweep passes.
    fn envelope(&self) -> [f64; 4] {
        let mut envelope = match self {
            Self::Line(a, b) => [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])],
            Self::Arc(arc) => {
                let mut envelope =
                    [arc.start[0].min(arc.end[0]), arc.start[1].min(arc.end[1]), arc.start[0].max(arc.end[0]), arc.start[1].max(arc.end[1])];
                let [x, y, r] = [arc.center[0], arc.center[1], arc.radius];
                for (angle, extreme) in [(0., [x + r, y]), (FRAC_PI_2, [x, y + r]), (PI, [x - r, y]), (-FRAC_PI_2, [x, y - r])] {
                    if arc.within_sweep(angle) {
                        envelope =
                            [envelope[0].min(extreme[0]), envelope[1].min(extreme[1]), envelope[2].max(extreme[0]), envelope[3].max(extreme[1])];
                    }
                }
                envelope
            }
        };
        envelope[0] -= ENVELOPE_MARGIN_NM;
        envelope[1] -= ENVELOPE_MARGIN_NM;
        envelope[2] += ENVELOPE_MARGIN_NM;
        envelope[3] += ENVELOPE_MARGIN_NM;
        envelope
    }

    /// The shortest distance between this piece and the closed segment `a`–`b`; a segment with
    /// equal ends is a point.
    fn segment_distance(&self, a: [f64; 2], b: [f64; 2]) -> f64 {
        match self {
            Self::Line(c, d) => segment_segment(a, b, *c, *d),
            Self::Arc(arc) => arc.segment_distance(a, b),
        }
    }

    /// How many times this piece crosses the ray from `(x, y)` towards +x, or `None` when a
    /// vertex or a tangent lies within [`RAY_AMBIGUITY_NM`] of the ray's line, or a crossing
    /// lies that close to the ray's start.
    fn ray_crossings(&self, x: f64, y: f64) -> Option<usize> {
        let near = |value: f64, target: f64| (value - target).abs() < RAY_AMBIGUITY_NM;
        match self {
            Self::Line(a, b) => {
                if near(a[1], y) || near(b[1], y) {
                    return None;
                }
                if (a[1] > y) == (b[1] > y) {
                    return Some(0);
                }
                let crossing = a[0] + (y - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                if near(crossing, x) {
                    return None;
                }
                Some(usize::from(crossing > x))
            }
            Self::Arc(arc) => {
                let dy = y - arc.center[1];
                if near(arc.start[1], y) || near(arc.end[1], y) || near(dy.abs(), arc.radius) {
                    return None;
                }
                if dy.abs() > arc.radius {
                    return Some(0);
                }
                let half = ((arc.radius - dy.abs()) * (arc.radius + dy.abs())).sqrt();
                let mut count = 0;
                for dx in [-half, half] {
                    if !arc.within_sweep(dy.atan2(dx)) {
                        continue;
                    }
                    if near(arc.center[0] + dx, x) {
                        return None;
                    }
                    count += usize::from(arc.center[0] + dx > x);
                }
                Some(count)
            }
        }
    }
}

impl Arc {
    /// Whether the direction `angle` (radians from +x) from the centre lies on the arc's sweep,
    /// its ends included. A sweep of a full turn or more covers every direction.
    fn within_sweep(&self, angle: f64) -> bool {
        if self.sweep.abs() >= TAU {
            return true;
        }
        let offset = if self.sweep >= 0. { (angle - self.start_angle).rem_euclid(TAU) } else { (self.start_angle - angle).rem_euclid(TAU) };
        offset <= self.sweep.abs()
    }

    /// The shortest distance from `point` to the arc: radial when the point's direction lies
    /// on the sweep, otherwise to the nearer end. A point at the centre is a radius away.
    fn point_distance(&self, point: [f64; 2]) -> f64 {
        let (dx, dy) = (point[0] - self.center[0], point[1] - self.center[1]);
        let distance = dx.hypot(dy);
        if distance == 0. {
            return self.radius;
        }
        if self.within_sweep(dy.atan2(dx)) {
            return (distance - self.radius).abs();
        }
        between(point, self.start).min(between(point, self.end))
    }

    /// The shortest distance between the arc and the closed segment `a`–`b`. The nearest pair
    /// lies at an end of either, where the segment crosses the arc (distance zero), or at the
    /// foot of the perpendicular from the centre, measured radially.
    fn segment_distance(&self, a: [f64; 2], b: [f64; 2]) -> f64 {
        let mut best = self.point_distance(a).min(self.point_distance(b)).min(point_segment(self.start, a, b)).min(point_segment(self.end, a, b));
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let length2 = dx * dx + dy * dy;
        if length2 == 0. {
            return best;
        }
        let t = ((self.center[0] - a[0]) * dx + (self.center[1] - a[1]) * dy) / length2;
        let (fx, fy) = (a[0] + t * dx - self.center[0], a[1] + t * dy - self.center[1]);
        let offset = fx.hypot(fy);
        if (0.0..=1.0).contains(&t) && offset > 0. && self.within_sweep(fy.atan2(fx)) {
            best = best.min((offset - self.radius).abs());
        }
        if offset < self.radius {
            let half = ((self.radius - offset) * (self.radius + offset)).sqrt() / length2.sqrt();
            for s in [t - half, t + half] {
                let (qx, qy) = (a[0] + s * dx - self.center[0], a[1] + s * dy - self.center[1]);
                if (0.0..=1.0).contains(&s) && self.within_sweep(qy.atan2(qx)) {
                    return 0.;
                }
            }
        }
        best
    }
}

/// The distance between two points.
fn between(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// The distance from `p` to the closed segment `a`–`b`; a segment with equal ends is a point.
fn point_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length2 = dx * dx + dy * dy;
    let t = if length2 > 0. { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length2).clamp(0., 1.) } else { 0. };
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

/// The shortest distance between the closed segments `a`–`b` and `c`–`d`: zero when they
/// cross, otherwise the nearest end to the other segment.
fn segment_segment(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> f64 {
    let cross = |o: [f64; 2], p: [f64; 2], q: [f64; 2]| (p[0] - o[0]) * (q[1] - o[1]) - (p[1] - o[1]) * (q[0] - o[0]);
    let opposite = |u: f64, v: f64| (u > 0. && v < 0.) || (u < 0. && v > 0.);
    if opposite(cross(c, d, a), cross(c, d, b)) && opposite(cross(a, b, c), cross(a, b, d)) {
        return 0.;
    }
    point_segment(a, c, d).min(point_segment(b, c, d)).min(point_segment(c, a, b)).min(point_segment(d, a, b))
}
