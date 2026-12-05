//! Pure meander geometry for length tuning one straight track segment.
//!
//! A meander replaces the middle of a segment with rectangular bumps whose corners are cut at
//! 45 degrees. Each bump rises perpendicular to the segment, runs across its top and returns
//! to the segment's line, so a bump of amplitude `A` with corner cut `c` adds
//! `2A - 4c(2 - sqrt 2)` of centerline length: two legs of `A`, less what four 45-degree cuts
//! save over square corners. This is plain plane geometry; no other tool's code is used.
//!
//! The layout keeps every part of the path at least one pitch (`width + spacing`, centerline to
//! centerline) from any part that is not within two segments of it along the path, so the
//! copper of a bump never comes closer than `spacing` to the copper of another part of the
//! same meander. That needs legs one pitch plus two corner cuts apart and an amplitude of at
//! least one pitch plus one corner cut.

use crate::schematic::Point;
use serde::{Deserialize, Serialize};

/// Which side of the segment the bumps rise on, looking from the segment's start to its end
/// on the board seen from the top, with board `y` growing down the screen.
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
    /// Length of each 45-degree corner cut along both legs it joins; `None` is half the pitch.
    pub chamfer_nm: Option<i64>,
    /// Smallest bump height (centerline offset of a bump's top from the segment's line);
    /// `None` uses the floor of one pitch plus one corner cut.
    pub amplitude_min_nm: Option<i64>,
    /// Largest bump height.
    pub amplitude_max_nm: i64,
    pub side: Side,
    /// Centerline length to add.
    pub add_nm: i64,
    /// Most path points the result may have, ends included.
    pub max_points: usize,
}

/// A planned meander path and the figures it was built from.
#[derive(Clone, Debug, PartialEq)]
pub struct Meander {
    /// Path vertices from `start` to `end`, integer nanometres, neighbours distinct.
    pub points: Vec<Point>,
    pub bumps: usize,
    /// Smallest and largest bump height used; they differ by at most 1 nm.
    pub amplitude_nm: (i64, i64),
    /// Centerline distance between neighbouring legs.
    pub pitch_nm: i64,
    pub chamfer_nm: i64,
    /// Centerline length the path adds over the straight segment, measured on the rounded
    /// points.
    pub added_nm: f64,
}

/// The centerline length of a polyline in nanometres.
pub fn polyline_length(points: &[Point]) -> f64 {
    points.windows(2).map(|pair| ((pair[1].x_nm - pair[0].x_nm) as f64).hypot((pair[1].y_nm - pair[0].y_nm) as f64)).sum()
}

/// Length one bump of amplitude `amplitude` adds with corner cut `chamfer`.
fn bump_gain(amplitude: f64, chamfer: f64) -> f64 {
    2. * amplitude - corner_loss(chamfer)
}

/// Length four 45-degree corner cuts of `chamfer` save over square corners.
fn corner_loss(chamfer: f64) -> f64 {
    4. * chamfer * (2. - std::f64::consts::SQRT_2)
}

/// Plan the fewest equal bumps that add `add_nm` within the amplitude limits, centred on the
/// segment with one pitch of straight track kept at each end.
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
    let pitch = spec.width_nm + spec.spacing_nm;
    let chamfer = spec.chamfer_nm.unwrap_or(pitch / 2).max(1);
    if spec.chamfer_nm.is_some_and(|c| c < 1 || c > pitch / 2) {
        return Err(format!("chamfer_nm must be from 1 to half the pitch (width plus spacing), {} nm", pitch / 2));
    }
    let leg_pitch = pitch + 2 * chamfer;
    let floor = pitch + chamfer;
    let min = spec.amplitude_min_nm.unwrap_or(floor);
    if min < floor {
        return Err(format!(
            "amplitude_min_nm must be at least {floor} nm (width plus spacing plus one corner cut) so the bump's corners keep the spacing"
        ));
    }
    if spec.amplitude_max_nm < min {
        return Err(format!("amplitude_max_nm {} nm is below the minimum amplitude {min} nm", spec.amplitude_max_nm));
    }
    let (dx, dy) = ((spec.end.x_nm - spec.start.x_nm) as f64, (spec.end.y_nm - spec.start.y_nm) as f64);
    let length = dx.hypot(dy);
    // One pitch of straight track at each end, then (2n - 1) leg pitches and two corner cuts.
    let window = length - 2. * pitch as f64;
    let by_length = ((window - 2. * chamfer as f64) / leg_pitch as f64 + 1.) / 2.;
    let by_points = spec.max_points.saturating_sub(2) / 8;
    let fit = if by_length >= 1. { (by_length.floor() as usize).min(by_points) } else { 0 };
    let span = |n: usize| (2 * n as i64 - 1) * leg_pitch + 2 * chamfer;
    if fit == 0 {
        return Err(format!(
            "the segment is {:.0} nm long; one bump needs at least {} nm with one pitch of straight track at each end",
            length,
            span(1) + 2 * pitch
        ));
    }
    let (add, loss) = (spec.add_nm as f64, corner_loss(chamfer as f64));
    let most = bump_gain(spec.amplitude_max_nm as f64, chamfer as f64);
    // A nanometre of slack keeps float rounding from asking for one more bump than needed.
    let bumps = ((add - 1.) / most).ceil().max(1.) as usize;
    if bumps > fit {
        return Err(format!(
            "the segment holds at most {fit} bumps, which add at most {:.0} nm at amplitude_max_nm {} nm; {} nm is needed. Raise amplitude_max_nm or tune a longer segment",
            fit as f64 * most,
            spec.amplitude_max_nm,
            spec.add_nm
        ));
    }
    let total = (((add + bumps as f64 * loss) / 2.).round() as i64).min(bumps as i64 * spec.amplitude_max_nm);
    let (base, extra) = (total / bumps as i64, (total % bumps as i64) as usize);
    if base < min {
        let least = bump_gain(min as f64, chamfer as f64);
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
    let (ux, uy) = (dx / length, dy / length);
    // Left of the direction of travel with y growing down the screen.
    let (nx, ny) = (uy, -ux);
    let place = |along: i64, across: i64| Point {
        x_nm: spec.start.x_nm + (along as f64 * ux + across as f64 * nx).round() as i64,
        y_nm: spec.start.y_nm + (along as f64 * uy + across as f64 * ny).round() as i64,
    };
    let offset = ((length - span(bumps) as f64) / 2.).floor() as i64;
    let mut points = vec![spec.start];
    for bump in 0..bumps {
        let amplitude = base + i64::from(bump < extra);
        let sign = match spec.side {
            Side::Left => 1,
            Side::Right => -1,
            Side::Both if bump % 2 == 0 => 1,
            Side::Both => -1,
        };
        let up = offset + chamfer + 2 * leg_pitch * bump as i64;
        let down = up + leg_pitch;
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
            points.push(place(along, sign * across));
        }
    }
    points.push(spec.end);
    points.dedup();
    let added_nm = polyline_length(&points) - length;
    Ok(Meander { points, bumps, amplitude_nm: (base, base + i64::from(extra > 0)), pitch_nm: leg_pitch, chamfer_nm: chamfer, added_nm })
}

#[cfg(test)]
mod tests;
