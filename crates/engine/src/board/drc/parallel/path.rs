//! Centrelines of tracks and arcs as paths measured by the distance from their start, and the
//! stretches of one path that face another. Arcs are exact circles here, never chords.
use super::{EPSILON_NM, Point};
use crate::board::arc::{Direction, geometry::ArcGeometry};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::{FRAC_1_SQRT_2, FRAC_PI_4, PI, SQRT_2, TAU},
};

/// Circle centres closer than this are one centre, whose circles never cross.
const SAME_CENTRE_NM: f64 = 1e-6;
/// Cuts closer than this along a path bound no stretch of their own.
const SAME_CUT_NM: f64 = 1e-6;

/// The centreline of one track or arc.
#[derive(Clone, Copy, Debug)]
pub(in crate::board::drc) enum Path {
    /// Two different points.
    Line(Point, Point),
    Arc(ArcGeometry),
}

/// Where a point lies beside a path: the path's direction there and its distance.
struct Foot {
    along: [f64; 2],
    distance: f64,
}

fn vector(from: [f64; 2], to: [f64; 2]) -> [f64; 2] {
    [to[0] - from[0], to[1] - from[1]]
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn length(v: [f64; 2]) -> f64 {
    v[0].hypot(v[1])
}

fn floats(point: Point) -> [f64; 2] {
    [point.x_nm as f64, point.y_nm as f64]
}

/// The unit vector from one point of a line to another.
fn unit(from: Point, to: Point) -> [f64; 2] {
    let delta = vector(floats(from), floats(to));
    let size = length(delta);
    [delta[0] / size, delta[1] / size]
}

/// An arc's centre.
fn centre(arc: &ArcGeometry) -> [f64; 2] {
    let (x, y) = arc.center();
    [x, y]
}

/// 1 for an arc whose angle grows from its start to its end, otherwise -1.
fn turn(arc: &ArcGeometry) -> f64 {
    match arc.direction() {
        Direction::Clockwise => 1.,
        Direction::Counterclockwise => -1.,
    }
}

impl Path {
    /// Whole length in nanometres.
    pub(in crate::board::drc) fn length(&self) -> f64 {
        match self {
            Self::Line(start, end) => length(vector(floats(*start), floats(*end))),
            Self::Arc(arc) => arc.radius() * arc.sweep(),
        }
    }

    /// Bounds of the centreline, widened by `half`.
    pub(super) fn bounds(&self, half: f64) -> [f64; 4] {
        let [left, top, right, bottom] = match self {
            Self::Line(start, end) => {
                let (start, end) = (floats(*start), floats(*end));
                [start[0].min(end[0]), start[1].min(end[1]), start[0].max(end[0]), start[1].max(end[1])]
            }
            Self::Arc(arc) => arc.bounds(),
        };
        [left - half, top - half, right + half, bottom + half]
    }

    /// The point `at` nanometres from the start, and the direction of travel there.
    pub(in crate::board::drc) fn position(&self, at: f64) -> ([f64; 2], [f64; 2]) {
        match self {
            Self::Line(start, end) => {
                let (base, along) = (floats(*start), unit(*start, *end));
                ([base[0] + along[0] * at, base[1] + along[1] * at], along)
            }
            Self::Arc(arc) => {
                let sign = turn(arc);
                let angle = arc.start_angle() + sign * at / arc.radius();
                let (x, y) = arc.point_at_angle(angle);
                ([x, y], [-sign * angle.sin(), sign * angle.cos()])
            }
        }
    }

    /// Distance from `point` to the whole line or circle this path lies on.
    fn distance(&self, point: [f64; 2]) -> f64 {
        match self {
            Self::Line(start, end) => cross(unit(*start, *end), vector(floats(*start), point)).abs(),
            Self::Arc(arc) => (length(vector(centre(arc), point)) - arc.radius()).abs(),
        }
    }

    /// The foot of the perpendicular from `point`, or `None` when it falls beyond an end.
    fn foot(&self, point: [f64; 2]) -> Option<Foot> {
        match self {
            Self::Line(start, end) => {
                let (along, offset) = (unit(*start, *end), vector(floats(*start), point));
                (0. ..=self.length()).contains(&dot(offset, along)).then(|| Foot { along, distance: self.distance(point) })
            }
            Self::Arc(arc) => {
                let offset = vector(centre(arc), point);
                let away = length(offset);
                let sign = turn(arc);
                let angle = (sign * (offset[1].atan2(offset[0]) - arc.start_angle())).rem_euclid(TAU);
                (away > 0. && angle <= arc.sweep())
                    .then(|| Foot { along: [-sign * offset[1] / away, sign * offset[0] / away], distance: self.distance(point) })
            }
        }
    }

    /// Add where this path crosses the endless line through `through` at right angles to `normal`.
    fn cut_line(&self, through: [f64; 2], normal: [f64; 2], cuts: &mut Vec<f64>) {
        match self {
            Self::Line(start, end) => {
                let slope = dot(unit(*start, *end), normal);
                if slope != 0. {
                    cuts.push(dot(vector(floats(*start), through), normal) / slope);
                }
            }
            Self::Arc(arc) => {
                let ratio = dot(vector(centre(arc), through), normal) / arc.radius();
                if ratio.abs() <= 1. {
                    let middle = normal[1].atan2(normal[0]);
                    self.cut_angles([middle - ratio.acos(), middle + ratio.acos()], cuts);
                }
            }
        }
    }

    /// Add where this path crosses the circle of `radius` around `around`.
    fn cut_circle(&self, around: [f64; 2], radius: f64, cuts: &mut Vec<f64>) {
        if radius.is_nan() || radius <= 0. {
            return;
        }
        match self {
            Self::Line(start, end) => {
                let (along, offset) = (unit(*start, *end), vector(floats(*start), around));
                let (middle, aside) = (dot(offset, along), cross(along, offset));
                let reach = radius * radius - aside * aside;
                if reach >= 0. {
                    cuts.extend([middle - reach.sqrt(), middle + reach.sqrt()]);
                }
            }
            Self::Arc(arc) => {
                let offset = vector(centre(arc), around);
                let apart = length(offset);
                if apart <= SAME_CENTRE_NM {
                    return;
                }
                let own = arc.radius();
                // As a product, so that nearly equal radii keep their difference.
                let ratio = ((own - radius) * (own + radius) + apart * apart) / (2. * own * apart);
                if ratio.abs() <= 1. {
                    let middle = offset[1].atan2(offset[0]);
                    self.cut_angles([middle - ratio.acos(), middle + ratio.acos()], cuts);
                }
            }
        }
    }

    /// Add where an arc passes `angles`, given around its own centre.
    fn cut_angles<const N: usize>(&self, angles: [f64; N], cuts: &mut Vec<f64>) {
        if let Self::Arc(arc) = self {
            cuts.extend(angles.map(|angle| (turn(arc) * (angle - arc.start_angle())).rem_euclid(TAU) * arc.radius()));
        }
    }

    /// Every place where a point moving along this path may start or stop facing `other` within
    /// `reach`, or has an extreme distance to it: perpendicular to its ends, at the reach and on
    /// its centreline, where the two are 45° apart, and where they are parallel.
    fn cuts(&self, other: &Self, reach: f64) -> Vec<f64> {
        let mut cuts = vec![0., self.length()];
        match other {
            Self::Line(start, end) => {
                let along = unit(*start, *end);
                let normal = [-along[1], along[0]];
                for through in [floats(*start), floats(*end)] {
                    self.cut_line(through, along, &mut cuts);
                }
                let base = floats(*start);
                for aside in [-reach, 0., reach] {
                    self.cut_line([base[0] + normal[0] * aside, base[1] + normal[1] * aside], normal, &mut cuts);
                }
                let angle = along[1].atan2(along[0]);
                self.cut_angles(std::array::from_fn::<_, 8, _>(|step| angle + step as f64 * FRAC_PI_4), &mut cuts);
            }
            Self::Arc(arc) => {
                let (around, radius) = (centre(arc), arc.radius());
                for end in [arc.start_angle(), arc.start_angle() + turn(arc) * arc.sweep()] {
                    self.cut_line(around, [-end.sin(), end.cos()], &mut cuts);
                }
                for radius in [radius - reach, radius, radius + reach] {
                    self.cut_circle(around, radius, &mut cuts);
                }
                match self {
                    Self::Line(start, end) => {
                        let (along, offset) = (unit(*start, *end), vector(floats(*start), around));
                        let (middle, aside) = (dot(offset, along), cross(along, offset));
                        cuts.extend([middle - aside, middle, middle + aside]);
                    }
                    Self::Arc(own) => {
                        let offset = vector(centre(own), around);
                        let apart = length(offset);
                        let middle = offset[1].atan2(offset[0]);
                        self.cut_angles([middle, middle + PI], &mut cuts);
                        // The two radii through a point are 45° or 135° apart where the other one is this long.
                        let root = (4. * apart * apart - 2. * own.radius() * own.radius()).sqrt();
                        for radius in [SQRT_2 * own.radius() + root, SQRT_2 * own.radius() - root, root - SQRT_2 * own.radius()] {
                            self.cut_circle(around, radius / 2., &mut cuts);
                        }
                    }
                }
            }
        }
        cuts.retain(|cut| cut.is_finite() && (0. ..=self.length()).contains(cut));
        cuts.sort_by(f64::total_cmp);
        cuts
    }

    /// Whether two straight paths run less than 45° apart, from their whole-nanometre ends. `None`
    /// when either is an arc, whose angle to the other path changes along it.
    fn lines_below_45_degrees(&self, other: &Self) -> Option<bool> {
        let (Self::Line(start, end), Self::Line(other_start, other_end)) = (self, other) else { return None };
        let delta = |from: &Point, to: &Point| [i128::from(to.x_nm) - i128::from(from.x_nm), i128::from(to.y_nm) - i128::from(from.y_nm)];
        let ([ax, ay], [bx, by]) = (delta(start, end), delta(other_start, other_end));
        Some((ax * by - ay * bx).abs() < (ax * bx + ay * by).abs())
    }

    /// The stretches of this path, from and to in nanometres from its start, that face `other`
    /// with less than `reach` between the centrelines, and the smallest such distance on them.
    /// A point faces the other path when its perpendicular foot on it lies between that path's
    /// ends. Where the two run 45° or more apart they cross rather than run along each other.
    pub(in crate::board::drc) fn facing(&self, other: &Self, reach: f64) -> Option<(Vec<[f64; 2]>, f64)> {
        let along_each_other = self.lines_below_45_degrees(other);
        if along_each_other == Some(false) {
            return None;
        }
        let cuts = self.cuts(other, reach);
        let mut stretches: Vec<[f64; 2]> = Vec::new();
        let mut nearest = f64::INFINITY;
        for ends in cuts.windows(2) {
            let [from, to] = [ends[0], ends[1]];
            if to - from <= SAME_CUT_NM {
                continue;
            }
            let (point, along) = self.position((from + to) / 2.);
            let Some(foot) = other.foot(point) else { continue };
            if foot.distance >= reach || along_each_other.is_none() && dot(along, foot.along).abs() <= FRAC_1_SQRT_2 + 1e-9 {
                continue;
            }
            // The distance has its extremes at the cuts.
            for at in [from, to] {
                nearest = nearest.min(other.distance(self.position(at).0));
            }
            match stretches.last_mut() {
                Some(last) if from - last[1] <= EPSILON_NM => last[1] = to,
                _ => stretches.push([from, to]),
            }
        }
        stretches.retain(|[from, to]| to - from > EPSILON_NM);
        (!stretches.is_empty()).then_some((stretches, nearest))
    }

    /// The whole line or circle this path lies on.
    fn support(&self) -> Support {
        match self {
            Self::Line(start, end) => {
                let (dx, dy) = (i128::from(end.x_nm) - i128::from(start.x_nm), i128::from(end.y_nm) - i128::from(start.y_nm));
                let divisor = divisor(dx.unsigned_abs(), dy.unsigned_abs()) as i128 * if (dx, dy) < (0, 0) { -1 } else { 1 };
                let (dx, dy) = (dx / divisor, dy / divisor);
                Support::Line([dx, dy], dx * i128::from(start.y_nm) - dy * i128::from(start.x_nm))
            }
            Self::Arc(arc) => {
                let (x, y) = arc.center();
                let (x, y) = (x as i128, y as i128);
                let start = arc.start_point();
                let (dx, dy) = (i128::from(start.x_nm) - x, i128::from(start.y_nm) - y);
                Support::Circle([x, y], dx * dx + dy * dy)
            }
        }
    }

    /// Add `stretch` in its support's own measure, split where a circle's measure starts over.
    fn place(&self, support: &Support, [from, to]: [f64; 2], placed: &mut Vec<[f64; 2]>) {
        match (self, support) {
            (Self::Arc(arc), _) => {
                let (radius, sign) = (arc.radius(), turn(arc));
                let whole = TAU * radius;
                let first = if sign > 0. { from } else { to };
                let start = (arc.start_angle() * radius + sign * first).rem_euclid(whole);
                let end = start + to - from;
                placed.push([start, end.min(whole)]);
                if end > whole {
                    placed.push([0., end - whole]);
                }
            }
            (Self::Line(start, _), Support::Line(direction, _)) => {
                let along = Support::along(*direction);
                let (base, sign) = (dot(floats(*start), along), dot(self.position(0.).1, along).signum());
                let ends = [base + sign * from, base + sign * to];
                placed.push([ends[0].min(ends[1]), ends[0].max(ends[1])]);
            }
            (Self::Line(..), Support::Circle(..)) => {}
        }
    }
}

/// Greatest common divisor of two numbers that are not both zero.
fn divisor(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// An endless line or whole circle that several tracks of a net may lie on. Equal lines and
/// circles are equal values, because they come from whole nanometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Support {
    /// The smallest whole-number direction, pointing right or straight down, and its cross
    /// product with any point of the line.
    Line([i128; 2], i128),
    /// Centre and squared radius.
    Circle([i128; 2], i128),
}

impl Support {
    /// Unit vector of a line's direction.
    fn along([x, y]: [i128; 2]) -> [f64; 2] {
        let direction = [x as f64, y as f64];
        let size = length(direction);
        [direction[0] / size, direction[1] / size]
    }

    /// The point at `at` in this support's measure.
    fn point(&self, at: f64) -> [f64; 2] {
        match *self {
            Self::Line(direction, offset) => {
                let along = Self::along(direction);
                let aside = offset as f64 / length([direction[0] as f64, direction[1] as f64]);
                [along[0] * at - along[1] * aside, along[1] * at + along[0] * aside]
            }
            Self::Circle([x, y], squared) => {
                let radius = (squared as f64).sqrt();
                let (sine, cosine) = (at / radius).sin_cos();
                [x as f64 + radius * cosine, y as f64 + radius * sine]
            }
        }
    }
}

/// Stretches of one net on one or more layers, each place counted once.
#[derive(Debug, Default)]
pub(in crate::board::drc) struct Coverage {
    pieces: Vec<Covered>,
}

/// An unbroken part of one support on one layer.
#[derive(Debug)]
struct Covered {
    layer: usize,
    support: Support,
    span: [f64; 2],
}

impl Covered {
    fn length(&self) -> f64 {
        self.span[1] - self.span[0]
    }

    /// An end as whole nanometres, to find the ends that meet it.
    fn end(&self, side: usize) -> (usize, i64, i64) {
        let [x, y] = self.support.point(self.span[side]);
        (self.layer, x.round() as i64, y.round() as i64)
    }
}

impl Coverage {
    /// Join stretches that overlap or meet on one line or circle, also between different tracks,
    /// and leave out those no longer than float noise.
    /// Each is a copper stack position, a path and its stretch.
    pub(in crate::board::drc) fn new(stretches: impl IntoIterator<Item = (usize, Path, [f64; 2])>) -> Self {
        let mut spans = BTreeMap::<(usize, Support), Vec<[f64; 2]>>::new();
        for (layer, path, stretch) in stretches {
            let support = path.support();
            path.place(&support, stretch, spans.entry((layer, support)).or_default());
        }
        let mut pieces: Vec<Covered> = Vec::new();
        for ((layer, support), mut spans) in spans {
            spans.retain(|[from, to]| to - from > EPSILON_NM);
            spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let first = pieces.len();
            for span in spans {
                match pieces[first..].last_mut() {
                    Some(last) if span[0] - last.span[1] <= EPSILON_NM => last.span[1] = last.span[1].max(span[1]),
                    _ => pieces.push(Covered { layer, support, span }),
                }
            }
        }
        Self { pieces }
    }

    /// Covered length, and the float noise it may carry.
    pub(in crate::board::drc) fn length(&self) -> (f64, f64) {
        (self.pieces.iter().map(Covered::length).sum(), EPSILON_NM * self.pieces.len() as f64)
    }

    /// The middle and length of the longest unbroken stretch, which may follow corners from one
    /// line or arc to the next. It ends where nothing or more than one other stretch meets it.
    pub(in crate::board::drc) fn longest(&self) -> Option<([f64; 2], f64)> {
        let mut ends = BTreeMap::<(usize, i64, i64), Vec<(usize, usize)>>::new();
        for (index, piece) in self.pieces.iter().enumerate() {
            for side in 0..2 {
                ends.entry(piece.end(side)).or_default().push((index, side));
            }
        }
        // An arc's authored end may lie 1 nm off its circle, and both ends are rounded.
        let only = |(index, side): (usize, usize)| {
            let (layer, x, y) = self.pieces[index].end(side);
            let near = (x - 2..=x + 2).flat_map(|x| (y - 2..=y + 2).map(move |y| (layer, x, y)));
            let mut met = near.filter_map(|key| ends.get(&key)).flatten().copied().filter(|end| *end != (index, side));
            met.next().filter(|_| met.next().is_none())
        };
        let next = |end: (usize, usize)| only(end).filter(|met| only(*met) == Some(end));
        let mut seen = BTreeSet::new();
        let mut longest: Option<(Vec<(usize, usize)>, f64)> = None;
        // Chains first, from an end that meets nothing; only closed rings are left after them.
        for ring in [false, true] {
            for start in (0..self.pieces.len()).flat_map(|index| [(index, 0), (index, 1)]) {
                if seen.contains(&start.0) || (!ring && next(start).is_some()) {
                    continue;
                }
                let (mut chain, mut total, mut entered) = (Vec::new(), 0., start);
                while seen.insert(entered.0) {
                    chain.push(entered);
                    total += self.pieces[entered.0].length();
                    let Some(met) = next((entered.0, 1 - entered.1)) else { break };
                    entered = met;
                }
                if longest.as_ref().is_none_or(|(_, known)| total > *known) {
                    longest = Some((chain, total));
                }
            }
        }
        let (chain, total) = longest?;
        let mut left = total / 2.;
        for (index, side) in chain {
            let piece = &self.pieces[index];
            if left <= piece.length() {
                let at = if side == 0 { piece.span[0] + left } else { piece.span[1] - left };
                return Some((piece.support.point(at), total));
            }
            left -= piece.length();
        }
        None
    }
}

/// Total-order wrapper for `f64` span starts in [`CoverageBuilder`].
#[derive(Clone, Copy, Debug)]
struct OrdF64(f64);

impl PartialEq for OrdF64 {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0).is_eq()
    }
}

impl Eq for OrdF64 {}

impl PartialOrd for OrdF64 {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrdF64 {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

type SpanGroup = BTreeMap<(OrdF64, usize), [f64; 2]>;

/// Resumable coverage length accumulator producing the same `(length, noise)` as
/// `Coverage::new(...).length()` while charging one unit per stretch placement and span merge.
#[derive(Default)]
pub(super) struct CoverageBuilder {
    spans: BTreeMap<(usize, Support), SpanGroup>,
    active: Option<(SpanGroup, Option<[f64; 2]>)>,
    length: f64,
    count: usize,
    seq: usize,
}

impl CoverageBuilder {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Place one stretch onto its support, ignoring stretches no longer than `EPSILON_NM`.
    pub(super) fn push(&mut self, layer: usize, path: Path, stretch: [f64; 2]) {
        let support = Path::support(&path);
        let mut placed = Vec::with_capacity(2);
        Path::place(&path, &support, stretch, &mut placed);
        for span in placed {
            if span[1] - span[0] > EPSILON_NM {
                let seq = self.seq;
                self.seq += 1;
                self.spans.entry((layer, support)).or_default().insert((OrdF64(span[0]), seq), span);
            }
        }
    }

    /// Advance merging by at most `*remaining` units, returning `(length, noise)` when complete.
    pub(super) fn step_merge(&mut self, remaining: &mut usize) -> Option<(f64, f64)> {
        while *remaining > 0 {
            if let Some((group, last)) = &mut self.active {
                if let Some((_, span)) = group.pop_first() {
                    *remaining -= 1;
                    match last {
                        Some(prev) if span[0] - prev[1] <= EPSILON_NM => prev[1] = prev[1].max(span[1]),
                        Some(prev) => {
                            self.length += prev[1] - prev[0];
                            self.count += 1;
                            *last = Some(span);
                        }
                        None => *last = Some(span),
                    }
                } else {
                    if let Some(prev) = last.take() {
                        self.length += prev[1] - prev[0];
                        self.count += 1;
                    }
                    self.active = None;
                }
            } else {
                let Some((_, group)) = self.spans.pop_first() else {
                    return Some((self.length, EPSILON_NM * self.count as f64));
                };
                *remaining -= 1;
                self.active = Some((group, None));
            }
        }
        None
    }
}
