//! Pure meander geometry for length tuning one straight track segment.
//!
//! A meander replaces the middle of a segment with bumps, in one of two shapes ([`Corners`]).
//!
//! [`Corners::Round`] bumps end in a half circle whose diameter is one pitch (`width + spacing`,
//! centerline to centerline), so their two legs are exactly the spacing apart. A quarter circle of
//! the same radius `r` leads in and out, and two neighbouring bumps on one side with no gap between
//! them join in the same half circle. A bump of amplitude `A` adds `2A - 4r(2 - pi/2)`. A bump lower
//! than one pitch is a wave of the same radius: its arcs turn by less than a quarter circle, the angle
//! `t` with `cos t = 1 - A/2r`, take `4r sin t` of track and add `4r(t - sin t)`.
//!
//! [`Corners::Chamfer`] bumps are rectangular with corners cut at 45 degrees. Each bump rises perpendicular to the segment, runs across its top and returns
//! to the segment's line, so a bump of amplitude `A` with corner cut `c` adds
//! `2A - 4c(2 - sqrt 2)` of centerline length: two legs of `A`, less what four 45-degree cuts
//! save over square corners. This is plain plane geometry; no other tool's code is used.
//!
//! The chamfered layout keeps every part of the path at least one pitch (`width + spacing`, centerline to
//! centerline) from any part that is not within two segments of it along the path, so the
//! copper of a bump never comes closer than `spacing` to the copper of another part of the
//! same meander. That needs legs one pitch plus two corner cuts apart and an amplitude of at
//! least one pitch plus one corner cut.

use crate::{
    board::arc::{Direction, geometry::ArcGeometry, validate_arc_geometry},
    schematic::Point,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Which side of the segment the bumps rise on, looking along the segment from its start point
/// to its end point as drawn on screen, board seen from the top, with `y` growing down.
///
/// A segment from (0, 0) to (10 mm, 0) runs left to right across the screen, so `Left` bumps
/// rise toward negative `y` (up the screen) and `Right` bumps toward positive `y`. Swapping the
/// segment's start and end swaps the two sides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// Every bump on the left.
    #[default]
    Left,
    /// Every bump on the right.
    Right,
    /// Bumps alternate, starting on the left.
    Both,
}

impl Side {
    /// The accepted wire spellings, in schema order.
    pub const ALL: [&'static str; 3] = ["left", "right", "both"];
}

/// The lowest round bump. Lower ones would vanish in the rounding to whole nanometres.
const MIN_ROUND_HEIGHT_NM: i64 = 10_000;

/// Most steps the [`Layout::Fit`] bumps are moved along the segment in, at one height.
const SLIDES: i64 = 40;

/// The shape of the bumps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Corners {
    /// Rectangular bumps with every corner cut at 45 degrees.
    #[default]
    Chamfer,
    /// Bumps that end in half circles one pitch across.
    Round,
}

impl Corners {
    /// The accepted wire spellings, in schema order.
    pub const ALL: [&'static str; 2] = ["chamfer", "round"];

    /// Length the four corners of one bump save over square ones, with corner cut or radius `cut`.
    fn loss(self, cut: f64) -> f64 {
        4. * cut
            * match self {
                Self::Chamfer => 2. - std::f64::consts::SQRT_2,
                Self::Round => 2. - std::f64::consts::FRAC_PI_2,
            }
    }

    /// Length one bump of amplitude `amplitude` adds with corner cut or radius `cut`.
    fn gain(self, amplitude: f64, cut: f64) -> f64 {
        match self.turn(amplitude, cut) {
            Some(turn) => 4. * cut * (turn - turn.sin()),
            None => 2. * amplitude - self.loss(cut),
        }
    }

    /// How far each arc of a round bump lower than its half circle turns, in radians. `None` for
    /// bumps with straight legs and quarter circles, and for corner cuts.
    fn turn(self, amplitude: f64, cut: f64) -> Option<f64> {
        (self == Self::Round && amplitude < 2. * cut).then(|| (1. - amplitude.max(0.) / (2. * cut)).acos())
    }

    /// The amplitude at which one bump adds `gain`, the inverse of [`Self::gain`].
    fn amplitude_for(self, gain: f64, cut: f64) -> f64 {
        let straight = (gain + self.loss(cut)) / 2.;
        if self.turn(straight, cut).is_none() {
            return straight;
        }
        let (mut low, mut high) = (0., 2. * cut);
        for _ in 0..64 {
            let middle = (low + high) / 2.;
            if self.gain(middle, cut) < gain { low = middle } else { high = middle }
        }
        high
    }

    /// The track one corner of a bump takes along the segment: the whole cut or radius, or less for
    /// a round bump lower than its half circle.
    pub(super) fn reach(self, amplitude: i64, cut: i64) -> i64 {
        self.turn(amplitude as f64, cut as f64).map_or(cut, |turn| ((cut as f64 * turn.sin()).ceil() as i64).clamp(1, cut))
    }

    /// Most path points one bump takes.
    fn points(self) -> usize {
        match self {
            Self::Chamfer => 8,
            Self::Round => 6,
        }
    }
}

/// How bumps are chosen and placed along the segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// The most bumps that still reach `amplitude_min_nm`, so the lowest amplitude that reaches
    /// the length, spread evenly over the segment. `amplitude_max_nm` is only a cap.
    #[default]
    Spread,
    /// The fewest bumps that reach the length within `amplitude_max_nm`, packed together at
    /// the minimum gap in the middle of the segment.
    Packed,
    /// Packed at the first height and place along the segment [`fitting`] finds that reaches the
    /// length and is accepted by the caller's checks against other copper. `amplitude_max_nm` is
    /// only a cap.
    Fit,
}

impl Layout {
    /// The accepted wire spellings, in schema order.
    pub const ALL: [&'static str; 3] = ["spread", "packed", "fit"];
}

/// What one meander must achieve and the room it may use. All lengths are integer nanometres.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    /// The segment's two ends; the meander starts and ends exactly here.
    pub start: Point,
    pub end: Point,
    /// Track width, which sets the pitch with `spacing_nm`.
    pub width_nm: i64,
    /// Edge-to-edge gap kept between parallel parts of the meander.
    pub spacing_nm: i64,
    pub corners: Corners,
    /// Length of each 45-degree corner cut along both legs it joins; `None` is half the pitch.
    /// Not used by [`Corners::Round`].
    pub chamfer_nm: Option<i64>,
    /// Smallest bump height (centerline offset of a bump's top from the segment's line);
    /// `None` is one pitch plus one corner cut, the least a chamfered bump can have. For round bumps
    /// `None` prefers bumps of at least one pitch and goes lower where that is what fits.
    pub amplitude_min_nm: Option<i64>,
    /// Largest bump height.
    pub amplitude_max_nm: i64,
    /// Distance from one bump to the next along the segment. With it the bumps are placed that far
    /// apart in the middle of the segment, in either layout. `None` is the least the spacing allows
    /// when packed, and more when spread.
    pub bump_pitch_nm: Option<i64>,
    /// Distance along the segment from its start before which no bump may begin; `None` is 0.
    pub from_nm: Option<i64>,
    /// Distance along the segment from its start after which no bump may end; `None` is the
    /// segment's end.
    pub to_nm: Option<i64>,
    /// Straight track kept at the segment's start and end, at most one pitch each; `None` is one
    /// pitch at both.
    pub leads_nm: Option<(i64, i64)>,
    pub side: Side,
    pub layout: Layout,
    /// Centerline length to add.
    pub add_nm: i64,
    /// Most path points the result may have, ends included.
    pub max_points: usize,
}

/// One curved piece of a planned path: the piece from the path point at `segment` to the next one
/// is a circular arc around `center`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathArc {
    pub segment: usize,
    pub center: Point,
    pub direction: Direction,
}

/// A planned meander path and the figures it was built from.
#[derive(Clone, Debug, PartialEq)]
pub struct Meander {
    /// Path vertices from `start` to `end`, integer nanometres, neighbours distinct.
    pub points: Vec<Point>,
    /// The curved pieces, by ascending segment; every other piece is straight.
    pub arcs: Vec<PathArc>,
    pub bumps: usize,
    /// Smallest and largest bump height used; they differ by at most 1 nm.
    pub amplitude_nm: (i64, i64),
    /// Centerline distance between neighbouring legs.
    pub pitch_nm: i64,
    /// Distance from one bump to the next; `None` for a single bump.
    pub bump_pitch_nm: Option<i64>,
    /// The corner cut, or the arcs' radius for round bumps.
    pub chamfer_nm: i64,
    /// Centerline length the path adds over the straight segment, measured on the rounded
    /// points.
    pub added_nm: f64,
}

/// The centerline length of a polyline in nanometres.
pub fn polyline_length(points: &[Point]) -> f64 {
    points.windows(2).map(|pair| ((pair[1].x_nm - pair[0].x_nm) as f64).hypot((pair[1].y_nm - pair[0].y_nm) as f64)).sum()
}

/// The centerline length of a path whose pieces are straight except for `arcs`, in nanometres. An
/// arc that does not resolve counts as its chord.
pub fn path_length(points: &[Point], arcs: &[PathArc]) -> f64 {
    let curved = arcs.iter().filter_map(|arc| {
        let (start, end) = (*points.get(arc.segment)?, *points.get(arc.segment + 1)?);
        let geometry = ArcGeometry::from_stroke(arc.center, start, end, arc.direction, super::MIN_WIDTH_NM).ok()?;
        Some(geometry.radius() * geometry.sweep() - polyline_length(&[start, end]))
    });
    polyline_length(points) + curved.sum::<f64>()
}

/// The grid point close to `ideal` from which `from` and `to`, the ends of an arc, are most nearly
/// equally far. Fails when no arc around such a point joins both ends.
pub(super) fn grid_center(from: Point, to: Point, ideal: Point) -> Result<Point, String> {
    let distance = |a: Point, b: Point| ((a.x_nm - b.x_nm) as f64).hypot((a.y_nm - b.y_nm) as f64);
    (-2..=2)
        .flat_map(|dx| (-2..=2).map(move |dy| Point { x_nm: ideal.x_nm + dx, y_nm: ideal.y_nm + dy }))
        .filter(|&center| validate_arc_geometry(center, from, to).is_ok())
        .min_by(|&a, &b| {
            let miss = |center| (distance(center, from) - distance(center, to)).abs() + distance(center, ideal) / 4.;
            miss(a).total_cmp(&miss(b))
        })
        .ok_or_else(|| "a half circle of the meander does not fit the nanometre grid; use a larger spacing".to_owned())
}

/// A path being drawn in whole nanometres. An arc that ends where the next begins, around the
/// same center in the same direction, is one arc.
struct Drawn {
    points: Vec<Point>,
    arcs: Vec<PathArc>,
    /// The planned center of the last piece when that is an arc, along and across the segment.
    around: Option<(i64, i64)>,
}

impl Drawn {
    /// Draw straight on to `to`; nothing when the path is already there.
    fn line(&mut self, to: Point) {
        if self.points.last() != Some(&to) {
            self.points.push(to);
            self.around = None;
        }
    }

    /// Draw an arc on to `to` around `around`, which is `ideal` on the board. The center is the
    /// grid point close to `ideal` from which both ends are most nearly equally far, since the
    /// rounded ends rarely share the rounded center's circle. Fails when none fits both ends.
    fn arc(&mut self, to: Point, around: (i64, i64), ideal: Point, direction: Direction) -> Result<(), String> {
        let joined = self.around == Some(around) && self.arcs.last().is_some_and(|last| last.direction == direction);
        if joined {
            self.points.pop();
            self.arcs.pop();
        }
        let Some(&from) = self.points.last() else { return Err("the meander has no start".into()) };
        let center = grid_center(from, to, ideal)?;
        self.arcs.push(PathArc { segment: self.points.len() - 1, center, direction });
        self.points.push(to);
        self.around = Some(around);
        Ok(())
    }
}

/// Plan equal bumps that add `add_nm` within the amplitude limits, keeping `leads_nm`, or one
/// pitch, of straight track at each end of the segment.
///
/// With `from_nm` or `to_nm`, every bump lies between those distances along the segment,
/// measured from its start; the lead-ins still apply at the segment's own ends, so the
/// usable stretch is from the larger of `from_nm` and the first lead-in to the smaller of `to_nm`
/// and the length less the last one. A range that is negative, empty, inverted or past the
/// segment's end is refused.
///
/// [`Layout::Spread`] takes the most bumps the segment holds whose amplitude still reaches the
/// minimum, which is the lowest amplitude that reaches the length, and spaces them evenly with
/// equal gaps (half gaps beyond the lead-in at the ends). [`Layout::Packed`] takes the fewest
/// bumps within `amplitude_max_nm` and packs them at the minimum gap in the middle. Neighbouring
/// bumps are never closer than in the packed layout.
///
/// Bump heights are whole nanometres, split as evenly as possible, so on a horizontal or
/// vertical segment the added length is within 1 nm of the request; other angles add the
/// rounding of each vertex to the board grid. Refuses, with a reason that names the limit, a
/// non-positive width or addition, a negative spacing, a corner cut outside 1 nm to half the
/// pitch, an amplitude range below the self-spacing floor or inverted, a segment too short for
/// one bump, an addition smaller than one bump of the minimum amplitude or that falls between
/// two bump counts, and an addition the segment cannot hold within `amplitude_max_nm` and
/// `max_points`.
pub fn plan(spec: &Spec) -> Result<Meander, String> {
    if spec.width_nm <= 0 || spec.spacing_nm < 0 {
        return Err("the track width must be positive and the spacing at least zero".into());
    }
    if spec.add_nm <= 0 {
        return Err(format!("the length to add must be positive; it is {} nm", spec.add_nm));
    }
    let room = room(spec)?;
    let Room { pitch, chamfer, min, least, length, ranged, low, high, window, fit, point_limited } = room;
    let (dx, dy) = ((spec.end.x_nm - spec.start.x_nm) as f64, (spec.end.y_nm - spec.start.y_nm) as f64);
    let (add, loss) = (spec.add_nm as f64, spec.corners.loss(chamfer as f64));
    let highest = |n: usize| room.highest(spec, n);
    let most = |n: usize| room.most(spec, n);
    let too_much = || {
        let (bumps, held) = room.best(spec);
        let (place, height) = (if ranged { "range" } else { "segment" }, highest(bumps));
        if height < spec.amplitude_max_nm {
            return format!(
                "the {place} holds at most {held:.0} nm, with {bumps} bumps {height} nm high; {} nm is needed. Lower the spacing or tune a longer {place}",
                spec.add_nm
            );
        }
        if point_limited && bumps == fit {
            return format!(
                "the path point limit allows at most {bumps} bumps, which add at most {held:.0} nm at amplitude_max_nm {} nm; {} nm is needed. Raise amplitude_max_nm or spread the length over more segments",
                spec.amplitude_max_nm, spec.add_nm
            );
        }
        format!(
            "the {place} holds at most {bumps} bumps, which add at most {held:.0} nm at amplitude_max_nm {} nm; {} nm is needed. Raise amplitude_max_nm or tune a longer {place}",
            spec.amplitude_max_nm, spec.add_nm
        )
    };
    // The summed bump heights that add exactly `add` with `n` bumps.
    let total = |n: usize| {
        // Low waves gain little per height, so the whole nanometre that a capacity drops would cost
        // several of height.
        if spec.corners == Corners::Round && (most(n) - add).abs() < 1. {
            return n as i64 * highest(n);
        }
        let each = spec.corners.amplitude_for(add / n as f64, chamfer as f64);
        if spec.corners.turn(each, chamfer as f64).is_some() {
            (n as f64 * each).round() as i64
        } else {
            ((add + n as f64 * loss) / 2.).round() as i64
        }
    };
    let bumps = match spec.layout {
        // A nanometre of slack keeps float rounding from asking for one more bump than needed.
        Layout::Packed | Layout::Fit => (1..=fit).find(|&n| add - 1. <= most(n)).ok_or_else(too_much)?,
        Layout::Spread => {
            let within = |n: usize| total(n) <= n as i64 * highest(n);
            let high = |n: &usize| total(*n) / *n as i64 >= min;
            // Round bumps may be lower than `min`: the fewest that stay below the largest height.
            (1..=fit)
                .rev()
                .find(|n| high(n) && within(*n))
                .or_else(|| (1..=fit).find(|&n| within(n) && total(n) / n as i64 >= least))
                .or_else(|| (1..=fit).rev().find(high))
                .unwrap_or(1)
        }
    };
    let mut total = total(bumps);
    if spec.layout != Layout::Spread {
        total = total.min(bumps as i64 * highest(bumps));
    }
    let (base, extra) = (total / bumps as i64, (total % bumps as i64) as usize);
    let top = base + i64::from(extra > 0);
    if base < least {
        let min = least;
        let least = spec.corners.gain(min as f64, chamfer as f64);
        return Err(if bumps == 1 {
            format!("{} nm is less than one bump of amplitude {min} nm adds ({least:.0} nm); lower amplitude_min_nm or spacing", spec.add_nm)
        } else {
            format!(
                "{} nm falls between {} and {bumps} bumps within amplitudes {min} to {} nm; widen the amplitude range",
                spec.add_nm,
                bumps - 1,
                spec.amplitude_max_nm
            )
        });
    }
    if top > highest(bumps) {
        return Err(if add > room.best(spec).1 {
            too_much()
        } else {
            format!(
                "{} nm falls between {bumps} and {} bumps within amplitudes {min} to {} nm; widen the amplitude range",
                spec.add_nm,
                bumps + 1,
                spec.amplitude_max_nm
            )
        });
    }
    // Where each bump's base starts along the segment: packed in the middle, or spread with
    // equal whole-nanometre gaps, never tighter than the packed gap of one pitch.
    let reach = spec.corners.reach(top, chamfer);
    let (leg_pitch, stride) = strides(spec, pitch, reach);
    let base_width = leg_pitch + 2 * reach;
    let span = |n: usize| (n as i64 - 1) * stride + base_width;
    let packed = |bump: usize| low + ((window - span(bumps) as f64) / 2.).floor() as i64 + stride * bump as i64;
    let gap = (high.floor() as i64 - low - bumps as i64 * base_width) / bumps as i64;
    let starts: Vec<i64> = (0..bumps)
        .map(|bump| match spec.layout {
            Layout::Spread if gap >= pitch && spec.bump_pitch_nm.is_none() => low + gap / 2 + (base_width + gap) * bump as i64,
            _ => packed(bump),
        })
        .collect();
    let (ux, uy) = (dx / length, dy / length);
    // Left of the direction of travel with y growing down the screen.
    let (nx, ny) = (uy, -ux);
    let place = |along: i64, across: i64| Point {
        x_nm: spec.start.x_nm + (along as f64 * ux + across as f64 * nx).round() as i64,
        y_nm: spec.start.y_nm + (along as f64 * uy + across as f64 * ny).round() as i64,
    };
    let mut path = Drawn { points: vec![spec.start], arcs: Vec::new(), around: None };
    for (bump, start) in starts.iter().enumerate() {
        let amplitude = base + i64::from(bump < extra);
        let sign = match spec.side {
            Side::Left => 1,
            Side::Right => -1,
            Side::Both if bump % 2 == 0 => 1,
            Side::Both => -1,
        };
        let up = start + reach;
        let down = up + leg_pitch;
        if spec.corners == Corners::Round {
            // Rising on the left turns left into the bump, right around its top and left out of it.
            let (turn, over) =
                if sign > 0 { (Direction::Counterclockwise, Direction::Clockwise) } else { (Direction::Clockwise, Direction::Counterclockwise) };
            let at = |along: i64, across: i64| place(along, sign * across);
            // A bump below two radii has no straight legs: its arcs meet halfway up.
            let (foot, shoulder) = if amplitude < 2 * chamfer { (amplitude / 2, amplitude / 2) } else { (chamfer, amplitude - chamfer) };
            path.line(at(up - reach, 0));
            path.arc(at(up, foot), (up - reach, sign * chamfer), at(up - reach, chamfer), turn)?;
            path.line(at(up, shoulder));
            path.arc(at(down, shoulder), (up + reach, sign * (amplitude - chamfer)), at(up + reach, amplitude - chamfer), over)?;
            path.line(at(down, foot));
            path.arc(at(down + reach, 0), (down + reach, sign * chamfer), at(down + reach, chamfer), turn)?;
            continue;
        }
        for (along, across) in [
            (up - chamfer, 0),
            (up, chamfer),
            (up, amplitude - chamfer),
            (up + chamfer, amplitude),
            (down - chamfer, amplitude),
            (down, amplitude - chamfer),
            (down, chamfer),
            (down + chamfer, 0),
        ] {
            path.line(place(along, sign * across));
        }
    }
    path.line(spec.end);
    let Drawn { points, arcs, .. } = path;
    let added_nm = path_length(&points, &arcs) - length;
    Ok(Meander {
        points,
        arcs,
        bumps,
        amplitude_nm: (base, base + i64::from(extra > 0)),
        pitch_nm: leg_pitch,
        bump_pitch_nm: starts.get(1).map(|next| next - starts[0]),
        chamfer_nm: chamfer,
        added_nm,
    })
}

/// The room one meander has on its segment, after the spacing and range checks.
#[derive(Clone, Copy)]
struct Room {
    /// Width plus spacing, centerline to centerline.
    pitch: i64,
    /// The corner cut, or the radius of round corners.
    chamfer: i64,
    /// The smallest bump height that several bumps are chosen for.
    min: i64,
    /// The smallest bump height allowed, `min` unless round bumps have no requested one.
    least: i64,
    /// The segment's length.
    length: f64,
    /// Whether `from_nm` or `to_nm` limits where bumps go.
    ranged: bool,
    /// Bumps lie from `low` to `high` along the segment, `window` apart.
    low: i64,
    high: f64,
    window: f64,
    /// The most bumps the window and the point limit hold at any allowed height; at least one.
    fit: usize,
    /// Whether the point limit sets `fit`, alone or tied with the window, so a longer segment
    /// would not hold more bumps.
    point_limited: bool,
}

impl Room {
    /// The largest height within `spec`'s limits at which `bumps` bumps fit, for a count from 1 to
    /// [`Self::fit`]. Round bumps lower than their half circle take less track, so more of them fit
    /// the lower they are; every other bump takes the same track at any height.
    fn highest(&self, spec: &Spec, bumps: usize) -> i64 {
        let (bumps, window) = (bumps as i64, self.window.floor() as i64);
        // The most track one corner may take.
        let reach = match spec.bump_pitch_nm {
            Some(stride) => (window - (bumps - 1) * stride) / 4,
            None => window / (4 * bumps),
        };
        if spec.corners != Corners::Round || spec.corners.reach(spec.amplitude_max_nm, self.chamfer) <= reach {
            return spec.amplitude_max_nm;
        }
        // The height whose arcs take just that much, less what rounding adds.
        let radius = self.chamfer as f64;
        let height = 2. * radius * (1. - (1. - (reach as f64 / radius).powi(2)).max(0.).sqrt());
        let mut height = (height.floor() as i64).clamp(self.least, spec.amplitude_max_nm);
        while height > self.least && spec.corners.reach(height, self.chamfer) > reach {
            height -= 1;
        }
        height
    }

    /// The most length `bumps` bumps add, each as high as [`Self::highest`] allows.
    fn most(&self, spec: &Spec, bumps: usize) -> f64 {
        bumps as f64 * spec.corners.gain(self.highest(spec, bumps) as f64, self.chamfer as f64)
    }

    /// The bump count that adds the most length, and that length. Fewer, higher round bumps can add
    /// more than the most bumps that fit.
    fn best(&self, spec: &Spec) -> (usize, f64) {
        (1..=self.fit).map(|bumps| (bumps, self.most(spec, bumps))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((1, 0.))
    }
}

/// Centerline distance between neighbouring legs, one pitch plus two corner cuts or a round bump's
/// two arcs, and the distance from one bump to the next where they are packed: two of these, or the
/// requested bump pitch. `reach` is [`Corners::reach`].
fn strides(spec: &Spec, pitch: i64, reach: i64) -> (i64, i64) {
    let legs = if spec.corners == Corners::Round { 2 * reach } else { pitch + 2 * reach };
    (legs, spec.bump_pitch_nm.unwrap_or(2 * legs))
}

/// Check the spacing, corner cut, amplitude limits and range of `spec` and find how many bumps
/// its segment holds. Refuses, with a reason that names the limit, as [`plan`] documents; the
/// length to add is not looked at.
fn room(spec: &Spec) -> Result<Room, String> {
    let pitch = spec.width_nm + spec.spacing_nm;
    let round = spec.corners == Corners::Round;
    // Rounded up, so a half circle of an odd pitch keeps the spacing.
    let chamfer = if round { (pitch + 1) / 2 } else { spec.chamfer_nm.unwrap_or(pitch / 2).max(1) };
    if !round && spec.chamfer_nm.is_some_and(|c| c < 1 || c > pitch / 2) {
        return Err(format!("chamfer_nm must be from 1 to half the pitch (width plus spacing), {} nm", pitch / 2));
    }
    // The highest bump allowed takes the most track, which a requested bump pitch must leave room for.
    let (leg_pitch, stride) = strides(spec, pitch, spec.corners.reach(spec.amplitude_max_nm, chamfer));
    let floor = if round { MIN_ROUND_HEIGHT_NM } else { pitch + chamfer };
    if stride < 2 * leg_pitch {
        return Err(format!("bump_pitch_nm must be at least {} nm at this width and spacing; lower the spacing for a smaller one", 2 * leg_pitch));
    }
    let least = spec.amplitude_min_nm.unwrap_or(floor);
    let min = if round && spec.amplitude_min_nm.is_none() { (2 * chamfer).min(spec.amplitude_max_nm).max(floor) } else { least };
    if min < floor {
        return Err(if round {
            format!("amplitude_min_nm must be at least {floor} nm")
        } else {
            format!("amplitude_min_nm must be at least {floor} nm (width plus spacing plus one corner cut) so the bump's corners keep the spacing")
        });
    }
    if spec.amplitude_max_nm < min {
        return Err(format!("amplitude_max_nm {} nm is below the minimum amplitude {min} nm", spec.amplitude_max_nm));
    }
    let length = ((spec.end.x_nm - spec.start.x_nm) as f64).hypot((spec.end.y_nm - spec.start.y_nm) as f64);
    let (from, to) = (spec.from_nm.unwrap_or(0), spec.to_nm.map_or(length, |to| to as f64));
    if from < 0 || to <= from as f64 || to > length.ceil() {
        return Err(format!(
            "from_nm and to_nm must satisfy 0 <= from_nm < to_nm <= the segment length, {length:.0} nm; they are {from} and {to:.0} nm"
        ));
    }
    let ranged = spec.from_nm.is_some() || spec.to_nm.is_some();
    // Bumps lie within [low, high]: the range, less the straight track kept at each end of the
    // segment. Within it, n bumps need (2n - 1) leg pitches and two corner cuts.
    let (lead_in, lead_out) = spec.leads_nm.map_or((pitch, pitch), |(a, b)| (a.clamp(0, pitch), b.clamp(0, pitch)));
    let low = from.max(lead_in);
    let high = to.min(length - lead_out as f64);
    let window = high - low as f64;
    // The lowest bump allowed takes the least track.
    let reach = spec.corners.reach(least, chamfer);
    let (leg_pitch, stride) = strides(spec, pitch, reach);
    let one = leg_pitch + 2 * reach;
    let by_length = (window - one as f64) / stride as f64 + 1.;
    let by_points = spec.max_points.saturating_sub(2) / spec.corners.points();
    let fit = if by_length >= 1. { (by_length.floor() as usize).min(by_points) } else { 0 };
    let point_limited = by_length >= 1. && by_points <= by_length.floor() as usize;
    if fit == 0 {
        return Err(if ranged {
            format!(
                "from_nm {from} to {to:.0} nm leaves {:.0} nm for bumps on the {length:.0} nm segment, after the straight track kept at the segment's ends; one bump needs at least {} nm",
                window.max(0.),
                one
            )
        } else {
            // Everything scales with the pitch, and no lead-in is longer than one. A low round bump is
            // counted at its full width, since its width shrinks less than the pitch.
            let full = if round { 4 * chamfer } else { one };
            let fitting = (length * pitch as f64 / (full + 2 * pitch) as f64).floor() as i64 - spec.width_nm;
            let hint = if spec.chamfer_nm.is_none() && fitting >= spec.width_nm {
                format!("; spacing_nm {fitting} nm or less fits one")
            } else {
                String::new()
            };
            format!(
                "the segment is {length:.0} nm long; one bump needs at least {} nm with the straight track kept at the segment's ends{hint}",
                one + lead_in + lead_out
            )
        });
    }
    Ok(Room { pitch, chamfer, min, least, length, ranged, low, high, window, fit, point_limited })
}

/// The packed specs that add `spec`'s length exactly with each bump count its segment holds, each
/// capped at the height that count needs: first the counts whose bumps are at least two corner cuts
/// high (half circles, for round bumps) from the lowest height up, then those with lower bumps,
/// from the highest down. `leads` gives the straight track each height keeps at the segment's ends.
/// Empty when no count reaches the length within the amplitude limits.
fn fit_candidates(spec: &Spec, leads: impl Fn(&Spec) -> Option<(i64, i64)>) -> Vec<(Spec, usize)> {
    let most = spec.max_points.saturating_sub(2) / spec.corners.points();
    let candidates = (1..=most).rev().filter_map(|bumps| {
        let packed = Spec { layout: Layout::Packed, ..*spec };
        let cut = room(&packed).ok()?.chamfer as f64;
        // A nanometre more, so that rounding the height does not ask for one more bump.
        let height = spec.corners.amplitude_for(spec.add_nm as f64 / bumps as f64, cut).ceil() as i64 + 1;
        if height > spec.amplitude_max_nm.saturating_add(1) {
            return None;
        }
        let packed = Spec { amplitude_max_nm: height.min(spec.amplitude_max_nm), ..packed };
        let packed = Spec { leads_nm: leads(&packed), ..packed };
        let holds = room(&packed).is_ok_and(|room| room.fit >= bumps && room.highest(&packed, bumps) == packed.amplitude_max_nm);
        holds.then_some(((packed, bumps), height as f64 >= 2. * cut))
    });
    let (full, low): (Vec<_>, Vec<_>) = candidates.partition(|(_, full)| *full);
    full.into_iter().chain(low.into_iter().rev()).map(|(spec, _)| spec).collect()
}

/// `spec`, whose `bumps` bumps are packed, with them centred as close to `near_nm` as the segment or
/// range allows (`None`: in its middle), and after it the same bumps moved along it both ways, a
/// pitch at a time or in [`SLIDES`] steps, the nearest first.
fn slides(spec: Spec, near_nm: Option<i64>, bumps: usize) -> Vec<Spec> {
    let Ok(Room { pitch, chamfer, low, high, window, .. }) = room(&spec) else { return vec![spec] };
    let reach = spec.corners.reach(spec.amplitude_max_nm, chamfer);
    let (leg_pitch, stride) = strides(&spec, pitch, reach);
    // Two nanometres more than the bumps take, so that rounding does not cost one.
    let span = (bumps as i64 - 1) * stride + leg_pitch + 2 * reach + 2;
    let free = window.floor() as i64 - span;
    if free <= 0 {
        return vec![spec];
    }
    let last = low + free;
    let first = near_nm.map_or(low + free / 2, |near| near.saturating_sub(span / 2).clamp(low, last));
    let step = pitch.max(free / SLIDES).max(1);
    let away = (1..).map(|n| n * step).take_while(|away| *away <= free).flat_map(|away| [first - away, first + away]);
    std::iter::once(first)
        .chain(away.filter(|from| (low..=last).contains(from)))
        .filter(|from| (from + span) as f64 <= high)
        .map(|from| Spec { from_nm: Some(from), to_nm: Some(from + span), ..spec })
        .collect()
}

/// Run `attempt`, which plans one packed spec and checks it against other copper, on the heights
/// of [`fit_candidates`] in order, each at the places [`slides`] gives, and return the first result
/// it accepts. When it refuses them all, the refusal of the lowest one nearest `near_nm` is returned,
/// the one with the most room around it. When the
/// segment does not hold the length at any height, `attempt` runs once at the largest height, for
/// its refusal.
pub(super) fn fitting<T, E>(
    spec: &Spec,
    near_nm: Option<i64>,
    leads: impl Fn(&Spec) -> Option<(i64, i64)>,
    mut attempt: impl FnMut(&Spec) -> Result<T, E>,
) -> Result<T, E> {
    let mut refused: Option<(i64, E)> = None;
    let candidates = fit_candidates(spec, leads);
    for candidate in candidates.into_iter().flat_map(|(candidate, bumps)| slides(candidate, near_nm, bumps)) {
        match attempt(&candidate) {
            Ok(found) => return Ok(found),
            Err(error) if refused.as_ref().is_none_or(|(height, _)| candidate.amplitude_max_nm < *height) => {
                refused = Some((candidate.amplitude_max_nm, error));
            }
            Err(_) => {}
        }
    }
    match refused {
        Some((_, error)) => Err(error),
        None => attempt(&Spec { layout: Layout::Packed, ..*spec }),
    }
}

/// The most centerline length, rounded down to the nanometre, that the segment of `spec` holds
/// within `amplitude_max_nm`: as many bumps as fit, each `amplitude_max_nm` high, or for round bumps
/// more and lower ones where those add more. Planning `spec` with this as `add_nm` succeeds in
/// either layout.
/// Refuses as [`plan`] does when the spacing, corner cut, amplitude limits or range are wrong or
/// the segment holds no bump; `add_nm` is not looked at.
pub fn capacity(spec: &Spec) -> Result<i64, String> {
    if spec.width_nm <= 0 || spec.spacing_nm < 0 {
        return Err("the track width must be positive and the spacing at least zero".into());
    }
    let room = room(spec)?;
    Ok(room.best(spec).1.floor() as i64)
}

/// The most centerline length, at most `cap`, that some count of bumps on the segment of
/// `spec` adds within its amplitude limits. `n` bumps reach from `n` bumps of the minimum
/// amplitude to `n` of the largest height at which they fit, so a cap between two counts gets the top of the
/// lower one; whether a count reaches the cap is decided by [`plan`] in `spec`'s layout, at most
/// once per count, and only a plan with that many bumps counts. A cap no count reaches comes back unchanged, so that [`plan`] refuses it with
/// its reason. Refuses as [`capacity`] does; `add_nm` is not looked at.
pub fn at_most(spec: &Spec, cap: i64) -> Result<i64, String> {
    if spec.width_nm <= 0 || spec.spacing_nm < 0 {
        return Err("the track width must be positive and the spacing at least zero".into());
    }
    let room = room(spec)?;
    // Each count adds the cap or the most it can, whichever is smaller. From the largest of these
    // down, the first that `plan` accepts with a count that can add it: eligibility then follows
    // the planner's own rounding of bump heights, in either layout. Requiring the count keeps one
    // rounding rule: a cap the planner takes by rounding a lower count's top up is not returned
    // above that count's floored top, so a larger cap never gets less.
    let reached = |bumps: usize| cap.min(room.most(spec, bumps).floor() as i64);
    let adds: BTreeSet<i64> = (1..=room.fit).map(reached).collect();
    Ok(adds.into_iter().rev().find(|&add| plan(&Spec { add_nm: add, ..*spec }).is_ok_and(|meander| reached(meander.bumps) == add)).unwrap_or(cap))
}

#[cfg(test)]
mod tests;
