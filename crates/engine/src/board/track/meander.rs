//! Pure meander geometry for length tuning one straight track segment.
//!
//! A meander replaces the middle of a segment with bumps, in one of two shapes ([`Corners`]).
//!
//! [`Corners::Round`] bumps end in a half circle whose diameter is one pitch (`width + spacing`,
//! centerline to centerline), so their two legs are exactly the spacing apart. A quarter circle of
//! the same radius `r` leads in and out, and two neighbouring bumps on one side with no gap between
//! them join in the same half circle. A bump of amplitude `A` adds `2A - 4r(2 - pi/2)` and is at
//! least one pitch high.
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
        2. * amplitude - self.loss(cut)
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
}

impl Layout {
    /// The accepted wire spellings, in schema order.
    pub const ALL: [&'static str; 2] = ["spread", "packed"];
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
    /// `None` uses the floor: one pitch plus one corner cut, or one pitch for round bumps.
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
        let distance = |a: Point, b: Point| ((a.x_nm - b.x_nm) as f64).hypot((a.y_nm - b.y_nm) as f64);
        let center = (-2..=2)
            .flat_map(|dx| (-2..=2).map(move |dy| Point { x_nm: ideal.x_nm + dx, y_nm: ideal.y_nm + dy }))
            .filter(|&center| validate_arc_geometry(center, from, to).is_ok())
            .min_by(|&a, &b| {
                let miss = |center| (distance(center, from) - distance(center, to)).abs() + distance(center, ideal) / 4.;
                miss(a).total_cmp(&miss(b))
            })
            .ok_or("a half circle of the meander does not fit the nanometre grid; use a larger spacing")?;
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
    let Room { pitch, chamfer, leg_pitch, stride, min, length, ranged, low, high, window, fit, point_limited } = room(spec)?;
    let (dx, dy) = ((spec.end.x_nm - spec.start.x_nm) as f64, (spec.end.y_nm - spec.start.y_nm) as f64);
    let span = |n: usize| (n as i64 - 1) * stride + leg_pitch + 2 * chamfer;
    let (add, loss) = (spec.add_nm as f64, spec.corners.loss(chamfer as f64));
    let most = spec.corners.gain(spec.amplitude_max_nm as f64, chamfer as f64);
    let too_much = || {
        if point_limited {
            return format!(
                "the path point limit allows at most {fit} bumps, which add at most {:.0} nm at amplitude_max_nm {} nm; {} nm is needed. Raise amplitude_max_nm or spread the length over more segments",
                fit as f64 * most,
                spec.amplitude_max_nm,
                spec.add_nm
            );
        }
        format!(
            "the {} holds at most {fit} bumps, which add at most {:.0} nm at amplitude_max_nm {} nm; {} nm is needed. Raise amplitude_max_nm or tune a longer {}",
            if ranged { "range" } else { "segment" },
            fit as f64 * most,
            spec.amplitude_max_nm,
            spec.add_nm,
            if ranged { "range" } else { "segment" }
        )
    };
    // The summed bump heights that add exactly `add` with `n` bumps.
    let total = |n: usize| ((add + n as f64 * loss) / 2.).round() as i64;
    let bumps = match spec.layout {
        Layout::Packed => {
            // A nanometre of slack keeps float rounding from asking for one more bump than needed.
            let bumps = ((add - 1.) / most).ceil().max(1.) as usize;
            if bumps > fit {
                return Err(too_much());
            }
            bumps
        }
        Layout::Spread => (1..=fit).rev().find(|&n| total(n) / n as i64 >= min).unwrap_or(1),
    };
    let mut total = total(bumps);
    if spec.layout == Layout::Packed {
        total = total.min(bumps as i64 * spec.amplitude_max_nm);
    }
    let (base, extra) = (total / bumps as i64, (total % bumps as i64) as usize);
    let top = base + i64::from(extra > 0);
    if base < min {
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
    if top > spec.amplitude_max_nm {
        return Err(if bumps == fit {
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
    let base_width = leg_pitch + 2 * chamfer;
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
        let up = start + chamfer;
        let down = up + leg_pitch;
        if spec.corners == Corners::Round {
            // Rising on the left turns left into the bump, right around its top and left out of it.
            let (turn, over) =
                if sign > 0 { (Direction::Counterclockwise, Direction::Clockwise) } else { (Direction::Clockwise, Direction::Counterclockwise) };
            let at = |along: i64, across: i64| place(along, sign * across);
            path.line(at(up - chamfer, 0));
            path.arc(at(up, chamfer), (up - chamfer, sign * chamfer), at(up - chamfer, chamfer), turn)?;
            path.line(at(up, amplitude - chamfer));
            path.arc(at(down, amplitude - chamfer), (up + chamfer, sign * (amplitude - chamfer)), at(up + chamfer, amplitude - chamfer), over)?;
            path.line(at(down, chamfer));
            path.arc(at(down + chamfer, 0), (down + chamfer, sign * chamfer), at(down + chamfer, chamfer), turn)?;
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
struct Room {
    /// Width plus spacing, centerline to centerline.
    pitch: i64,
    /// The corner cut, or the radius of round corners.
    chamfer: i64,
    /// Centerline distance between neighbouring legs: one pitch plus two corner cuts, or the
    /// diameter of a round bump's half circle.
    leg_pitch: i64,
    /// Distance from one bump to the next where they are packed: two leg pitches, or the
    /// requested bump pitch.
    stride: i64,
    /// The smallest bump height allowed.
    min: i64,
    /// The segment's length.
    length: f64,
    /// Whether `from_nm` or `to_nm` limits where bumps go.
    ranged: bool,
    /// Bumps lie from `low` to `high` along the segment, `window` apart.
    low: i64,
    high: f64,
    window: f64,
    /// The most bumps the window and the point limit hold; at least one.
    fit: usize,
    /// Whether the point limit sets `fit`, alone or tied with the window, so a longer segment
    /// would not hold more bumps.
    point_limited: bool,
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
    let (leg_pitch, floor) = if round { (2 * chamfer, 2 * chamfer) } else { (pitch + 2 * chamfer, pitch + chamfer) };
    let stride = spec.bump_pitch_nm.unwrap_or(2 * leg_pitch);
    if stride < 2 * leg_pitch {
        return Err(format!("bump_pitch_nm must be at least {} nm at this width and spacing; lower the spacing for a smaller one", 2 * leg_pitch));
    }
    let min = spec.amplitude_min_nm.unwrap_or(floor);
    if min < floor {
        let made_of = if round { "width plus spacing" } else { "width plus spacing plus one corner cut" };
        return Err(format!("amplitude_min_nm must be at least {floor} nm ({made_of}) so the bump's corners keep the spacing"));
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
    let by_length = (window - (leg_pitch + 2 * chamfer) as f64) / stride as f64 + 1.;
    let by_points = spec.max_points.saturating_sub(2) / spec.corners.points();
    let fit = if by_length >= 1. { (by_length.floor() as usize).min(by_points) } else { 0 };
    let point_limited = by_length >= 1. && by_points <= by_length.floor() as usize;
    if fit == 0 {
        let one = leg_pitch + 2 * chamfer;
        return Err(if ranged {
            format!(
                "from_nm {from} to {to:.0} nm leaves {:.0} nm for bumps on the {length:.0} nm segment, after the straight track kept at the segment's ends; one bump needs at least {} nm",
                window.max(0.),
                one
            )
        } else {
            // Everything scales with the pitch, and no lead-in is longer than one.
            let fitting = (length * pitch as f64 / (one + 2 * pitch) as f64).floor() as i64 - spec.width_nm;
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
    Ok(Room { pitch, chamfer, leg_pitch, stride, min, length, ranged, low, high, window, fit, point_limited })
}

/// The most centerline length, rounded down to the nanometre, that the segment of `spec` holds
/// within `amplitude_max_nm`: as many bumps as fit, each `amplitude_max_nm` high. Planning
/// `spec` with this as `add_nm` succeeds in either layout, with every bump at the full height.
/// Refuses as [`plan`] does when the spacing, corner cut, amplitude limits or range are wrong or
/// the segment holds no bump; `add_nm` is not looked at.
pub fn capacity(spec: &Spec) -> Result<i64, String> {
    if spec.width_nm <= 0 || spec.spacing_nm < 0 {
        return Err("the track width must be positive and the spacing at least zero".into());
    }
    let room = room(spec)?;
    Ok((room.fit as f64 * spec.corners.gain(spec.amplitude_max_nm as f64, room.chamfer as f64)).floor() as i64)
}

/// The most centerline length, at most `cap`, that some count of bumps on the segment of
/// `spec` adds within its amplitude limits. `n` bumps reach from `n` bumps of the minimum
/// amplitude to `n` of `amplitude_max_nm`, so a cap between two counts gets the top of the
/// lower one; whether a count reaches the cap is decided by [`plan`] in `spec`'s layout, at most
/// once per count, and only a plan with that many bumps counts. A cap no count reaches comes back unchanged, so that [`plan`] refuses it with
/// its reason. Refuses as [`capacity`] does; `add_nm` is not looked at.
pub fn at_most(spec: &Spec, cap: i64) -> Result<i64, String> {
    if spec.width_nm <= 0 || spec.spacing_nm < 0 {
        return Err("the track width must be positive and the spacing at least zero".into());
    }
    let room = room(spec)?;
    let most = spec.corners.gain(spec.amplitude_max_nm as f64, room.chamfer as f64);
    // From the most bumps down, the cap or that count's full-height length, whichever is smaller,
    // and the first of these that `plan` accepts with that many bumps: eligibility then follows
    // the planner's own rounding of bump heights, in either layout. Requiring the count keeps one
    // rounding rule: a cap the planner takes by rounding a lower count's top up is not returned
    // above that count's floored top, so a larger cap never gets less.
    Ok((1..=room.fit)
        .rev()
        .map(|n| (n, cap.min((n as f64 * most).floor() as i64)))
        .find(|&(n, add)| plan(&Spec { add_nm: add, ..*spec }).is_ok_and(|meander| meander.bumps == n))
        .map_or(cap, |(_, add)| add))
}

#[cfg(test)]
mod tests;
