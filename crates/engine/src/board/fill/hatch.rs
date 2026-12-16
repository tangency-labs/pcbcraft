//! Hatched fill: openings cut from finished solid islands in a regular grid.
//!
//! An opening lies at least one line width inside the island, so a solid border follows the
//! island's outline and every clearance cut in it, and at least one line width from other
//! openings. Copper of the zone's own pads and vias gets the same solid collar. The copper is
//! therefore nowhere narrower than a line because of the hatch, and an island stays in one piece.

use super::{clip, keep_away, region};
use crate::board::{fabrication::check_pour_island, geometry::Contour, origin::Frame, zones::Hatch};
use pcbcraft_geometry::planar::{Operation, Regions};
use std::sync::atomic::AtomicBool;

/// Most openings in one island. The planar kernel holds four times 8192 boundary segments in one
/// face, and an opening next to the border has more than four.
const MAX_OPENINGS: usize = 6_000;
/// An opening cut down by a border or collar below this share of a whole one stays copper: a
/// speck that small does not etch reliably.
const MIN_OPENING_SHARE: f64 = 0.15;

/// How much smaller, in nanometres on each side, a clipped opening is tried when fabrication could
/// not write it: where the grid just misses a corner it has an edge of a micrometre or less.
const TRIMS_NM: [i64; 4] = [0, 5_000, 15_000, 40_000];

/// The grid of openings, anchored at board zero so that neighbouring zones line up.
struct Grid {
    cos: f64,
    sin: f64,
    pitch: f64,
    /// Distance of an opening from its cell's edge: half a line.
    inset: f64,
}

impl Grid {
    /// The grid of `hatch`, whose line width plus gap must be positive, as the zone options
    /// require. The angle is counterclockwise on screen; because the board's Y axis points down,
    /// it turns the grid by the negative angle in board coordinates. A zero angle is exact.
    fn new(hatch: Hatch) -> Self {
        let (sin, cos) = match hatch.angle_mdeg {
            0 => (0., 1.),
            // The board's Y axis points down, so counterclockwise on screen is a negative turn.
            angle => (-f64::from(angle) / 1_000.).to_radians().sin_cos(),
        };
        Self { cos, sin, pitch: (hatch.line_width_nm + hatch.gap_nm) as f64, inset: hatch.line_width_nm as f64 / 2. }
    }

    /// A board point in grid units: column and row, one per pitch.
    fn local(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        [(x * self.cos + y * self.sin) / self.pitch, (y * self.cos - x * self.sin) / self.pitch]
    }

    /// The cells whose openings can reach the box `bounds`, as rows, each with an inclusive
    /// column range. Each row keeps only the columns that cross the box itself, so a turned grid
    /// over a long, thin box has about as many cells as an unturned one rather than the cells of
    /// the box's turned envelope.
    ///
    /// # Errors
    /// Returns `too_fine` when the box spans more than `limit` rows or cells; nothing is listed
    /// beyond that work limit.
    fn cells(&self, bounds: [f64; 4], limit: usize, too_fine: impl Fn() -> String) -> Result<Vec<(i64, i64, i64)>, String> {
        let corners =
            [[bounds[0], bounds[1]], [bounds[2], bounds[1]], [bounds[2], bounds[3]], [bounds[0], bounds[3]]].map(|corner| self.local(corner));
        let (low, high) = corners.iter().fold((f64::MAX, f64::MIN), |(low, high), corner| (low.min(corner[1]), high.max(corner[1])));
        let (bottom, top) = (low.floor() as i64, high.floor() as i64);
        if top.saturating_sub(bottom) >= limit as i64 {
            return Err(too_fine());
        }
        let mut rows = Vec::new();
        let mut count = 0_i64;
        for row in bottom..=top {
            // The part of the box inside this row, from its lower to its upper grid line.
            let above = half_plane(&corners, |corner| corner[1] - row as f64);
            let band = half_plane(&above, |corner| (row + 1) as f64 - corner[1]);
            let (left, right) = band.iter().fold((f64::MAX, f64::MIN), |(left, right), corner| (left.min(corner[0]), right.max(corner[0])));
            if left > right {
                continue;
            }
            let (left, right) = (left.floor() as i64, right.floor() as i64);
            count = count.saturating_add(right - left + 1);
            if count > limit as i64 {
                return Err(too_fine());
            }
            rows.push((row, left, right));
        }
        Ok(rows)
    }

    /// The whole opening of one cell, `trim_nm` smaller on each side, with corners on whole
    /// nanometres.
    fn opening(&self, column: i64, row: i64, trim_nm: i64) -> [[i64; 2]; 4] {
        let inset = self.inset + trim_nm as f64;
        let (x0, y0) = (column as f64 * self.pitch + inset, row as f64 * self.pitch + inset);
        let side = self.pitch - 2. * inset;
        [[x0, y0], [x0 + side, y0], [x0 + side, y0 + side], [x0, y0 + side]]
            .map(|[x, y]| [(x * self.cos - y * self.sin).round() as i64, (x * self.sin + y * self.cos).round() as i64])
    }
}

/// The part of the convex polygon `points` where `side` is not negative; `side` must be linear,
/// so that a crossing edge is cut where it passes zero. Empty when the polygon lies outside.
fn half_plane(points: &[[f64; 2]], side: impl Fn([f64; 2]) -> f64) -> Vec<[f64; 2]> {
    let mut kept = Vec::new();
    for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
        let (from, to) = (side(a), side(b));
        if from >= 0. {
            kept.push(a);
        }
        if (from >= 0.) != (to >= 0.) {
            let t = from / (from - to);
            kept.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
        }
    }
    kept
}

/// The smallest box around the corners.
fn envelope(corners: &[[i64; 2]; 4]) -> [f64; 4] {
    corners
        .iter()
        .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, &[x, y]| [b[0].min(x as f64), b[1].min(y as f64), b[2].max(x as f64), b[3].max(y as f64)])
}

/// The parts of an opening inside `core` that are worth cutting: at least `least_nm2` large, and
/// not around a collar, which such a part would cut off.
fn clipped(corners: &[[i64; 2]; 4], core: &Regions, least_nm2: f64) -> Result<Vec<Regions>, String> {
    let kernel = |error: pcbcraft_geometry::GeometryError| format!("hatch: {error}");
    let mut pieces = Vec::new();
    for piece in clip(&Regions::polygon(corners).map_err(kernel)?, core, Operation::Intersection)?.islands() {
        let pierced = piece.boundaries().map_err(kernel)?.iter().any(|boundary| !boundary.holes.is_empty());
        if !pierced && piece.area().map_err(kernel)?.value_nm2 >= least_nm2 {
            pieces.push(piece);
        }
    }
    Ok(pieces)
}

/// Whether the outline of an opening can be written to Gerber, so that the finished fill can.
fn writable(opening: &Regions) -> bool {
    check_pour_island(opening, Frame::BOARD_ZERO).is_ok()
}

/// Cut the hatch openings from one solid island. `contacts` are the zone's own pads and vias,
/// which keep a solid collar one line wide. An island too narrow for an opening is unchanged.
///
/// # Errors
/// Returns cancellation, a kernel refusal, or the reason a grid is too fine for the island; no
/// partly hatched copper is returned.
pub(super) fn cut(island: &Regions, hatch: Hatch, contacts: &[&Contour], canceled: Option<&AtomicBool>) -> Result<Regions, String> {
    let kernel = |error: pcbcraft_geometry::GeometryError| format!("hatch: {error}");
    // The border is a few micrometres wider where the kernel refuses the exact width.
    let mut core = keep_away(island, -hatch.line_width_nm)?;
    for contact in contacts {
        super::check_cancel(canceled)?;
        let Some(bounds) = core.bounds_nm() else { break };
        if super::near(bounds, contact.bounds(), hatch.line_width_nm as f64) {
            core = clip(&core, &region(contact, hatch.line_width_nm)?, Operation::Difference)?;
        }
    }
    let Some(bounds) = core.bounds_nm() else { return Ok(island.clone()) };
    let grid = Grid::new(hatch);
    let too_fine = || format!("The hatch needs more than {MAX_OPENINGS} openings in one area. Use a larger gap or wider lines.");
    // Cells of the island's box that lie outside the island are skipped below, but each costs a
    // containment test, so the box may hold only a bounded multiple of the opening limit.
    let rows = grid.cells(bounds, 16 * MAX_OPENINGS, &too_fine)?;
    let whole_nm2 = (hatch.gap_nm as f64).powi(2);
    let mut openings = Vec::new();
    for (row, left, right) in rows {
        super::check_cancel(canceled)?;
        for column in left..=right {
            let corners = grid.opening(column, row, 0);
            let around = envelope(&corners);
            if !core.may_intersect_box(around).map_err(kernel)? {
                continue;
            }
            let whole = Regions::polygon(&corners).map_err(kernel)?;
            if core.covers_box(around).map_err(kernel)? {
                openings.push(whole);
            } else {
                let mut pieces = Vec::new();
                for trim in TRIMS_NM.into_iter().take_while(|trim| 2 * trim < hatch.gap_nm) {
                    pieces = clipped(&grid.opening(column, row, trim), &core, whole_nm2 * MIN_OPENING_SHARE)?;
                    if pieces.iter().all(writable) {
                        break;
                    }
                }
                openings.extend(pieces.into_iter().filter(writable));
            }
            if openings.len() > MAX_OPENINGS {
                return Err(too_fine());
            }
        }
    }
    if openings.is_empty() {
        return Ok(island.clone());
    }
    island.subtract_independent_enclosed(&openings).map_err(kernel)?.ok_or_else(|| "The hatch openings could not be cut from the fill.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::Point;

    const MM: i64 = 1_000_000;

    fn square(side: i64) -> Regions {
        Regions::polygon(&[[0, 0], [side, 0], [side, side], [0, side]]).unwrap()
    }

    fn hatch(line: i64, gap: i64, angle_mdeg: i32) -> Hatch {
        Hatch { line_width_nm: line, gap_nm: gap, angle_mdeg }
    }

    fn holes(region: &Regions) -> usize {
        region.boundaries().unwrap().iter().map(|boundary| boundary.holes.len()).sum()
    }

    /// The copper stays one piece inside the solid outline, keeps a solid border, and never has
    /// less than a line between two openings, at any angle.
    #[test]
    fn openings_leave_a_border_and_whole_lines() {
        for angle in [0, 30_000, 45_000] {
            let solid = square(10 * MM);
            let hatched = cut(&solid, hatch(300_000, 700_000, angle), &[], None).unwrap();
            assert_eq!(hatched.region_count(), 1, "{angle}");
            assert!(holes(&hatched) > 60, "{angle}: {}", holes(&hatched));
            assert_eq!(hatched.bounds_nm(), solid.bounds_nm());
            let border = clip(&solid, &solid.offset(-299_000).unwrap(), Operation::Difference).unwrap();
            assert!(clip(&border, &hatched, Operation::Difference).unwrap().is_empty(), "{angle}");
            // Removing every feature narrower than a line removes no copper worth a line's width.
            let kept = hatched.area().unwrap().value_nm2;
            let (opened, removed) = super::super::open_to_width(&hatched, 290_000, None).unwrap();
            assert!(removed.is_empty() && opened.len() == 1, "{angle}");
            assert!(opened[0].area().unwrap().value_nm2 > kept * 0.97, "{angle}");
        }
    }

    /// A pad smaller than an opening keeps a collar that reaches the lines, and copper too narrow
    /// for an opening stays solid.
    #[test]
    fn own_pads_stay_connected_and_narrow_copper_stays_solid() {
        let at = Point { x_nm: 5_625_000, y_nm: 5_625_000 };
        let pad = Contour::segment(at, at, 400_000).unwrap();
        let setting = hatch(250_000, 2 * MM, 0);
        // An opening spans 4.625 to 6.625 mm, so the whole collar lies inside it.
        let hatched = cut(&square(10 * MM), setting, &[&pad], None).unwrap();
        assert_eq!(hatched.region_count(), 1);
        let collar = region(&pad, 240_000).unwrap();
        assert!(clip(&collar, &hatched, Operation::Difference).unwrap().is_empty());
        let narrow = square(MM / 2);
        assert_eq!(cut(&narrow, setting, &[], None).unwrap().area().unwrap(), narrow.area().unwrap());
    }

    /// A long, thin island under a turned fine grid is counted by the cells that cross it, not by
    /// its turned envelope, so it is hatched like the same grid at 0 degrees.
    #[test]
    fn a_thin_island_under_a_turned_grid_is_not_refused() {
        let strip = Regions::polygon(&[[0, 0], [100 * MM, 0], [100 * MM, MM], [0, MM]]).unwrap();
        let grid = Grid::new(hatch(150_000, 50_000, 45_000));
        let rows = grid.cells(strip.bounds_nm().unwrap(), 16 * MAX_OPENINGS, String::new).unwrap();
        let cells: i64 = rows.iter().map(|(_, left, right)| right - left + 1).sum();
        assert!(cells < 5_000, "{cells}");
        for angle in [0, 45_000] {
            let hatched = cut(&strip, hatch(150_000, 50_000, angle), &[], None).unwrap();
            assert!(holes(&hatched) > 0, "{angle}");
        }
    }

    /// Too many openings are refused with advice, before any copper is cut.
    #[test]
    fn a_grid_that_is_too_fine_is_refused() {
        let error = cut(&square(100 * MM), hatch(100_000, 100_000, 0), &[], None).unwrap_err();
        assert!(error.contains("Use a larger gap or wider lines"), "{error}");
    }

    /// A whole 100 mm plane with a 1.5 mm grid can be hatched and then used as ordinary copper.
    #[test]
    fn a_large_plane_stays_usable() {
        let started = std::time::Instant::now();
        let mut steps = Vec::new();
        let mut lap = |name: &'static str| steps.push((name, started.elapsed().as_millis()));
        let hatched = cut(&square(100 * MM), hatch(500_000, MM, 45_000), &[], None).unwrap();
        lap("cut");
        assert!(holes(&hatched) > 4_000, "{}", holes(&hatched));
        let track = Contour::segment(Point { x_nm: 20 * MM, y_nm: 20 * MM }, Point { x_nm: 40 * MM, y_nm: 20 * MM }, 250_000).unwrap();
        assert!(super::super::intersects_copper(&hatched, &track, 0).unwrap());
        lap("contact");
        hatched.display_mesh(5_000).unwrap();
        lap("mesh");
        hatched.area().unwrap();
        lap("area");
        check_pour_island(&hatched, Frame::BOARD_ZERO).map_err(|refusal| refusal.reason).unwrap();
        lap("gerber");
        println!("hatch steps, total ms: {steps:?}");
    }

    /// A hatched pour around rows of pads and tracks can be written to Gerber at every angle. A
    /// grid beside rounded clearances leaves some openings whose cut-in would end tangent to one,
    /// in each of the four directions.
    #[test]
    fn a_hatched_pour_around_pads_and_tracks_can_be_fabricated() {
        let at = |x: i64, y: i64| Point { x_nm: x, y_nm: y };
        for angle in [0, 15_000, 30_000, 45_000] {
            let mut solid = Regions::polygon(&[[500_000, 500_000], [29_500_000, 500_000], [29_500_000, 17_500_000], [500_000, 17_500_000]]).unwrap();
            let mut own = Vec::new();
            for y in [5 * MM, 9 * MM, 13 * MM] {
                for (near, far) in [(4_475_000, 5_525_000), (25_525_000, 24_475_000)] {
                    own.push(Contour::segment(at(near, y), at(near, y), 600_000).unwrap());
                    let other = Contour::segment(at(far, y), at(far, y), 600_000).unwrap();
                    solid = clip(&solid, &region(&other, 250_000).unwrap(), Operation::Difference).unwrap();
                }
                let track = Contour::segment(at(5_525_000, y), at(24_475_000, y), 250_000).unwrap();
                solid = clip(&solid, &region(&track, 250_000).unwrap(), Operation::Difference).unwrap();
            }
            let contacts: Vec<&Contour> = own.iter().collect();
            for (line, gap) in [(250_000, 750_000), (200_000, 400_000), (300_000, 1_200_000)] {
                let hatched = cut(&solid, hatch(line, gap, angle), &contacts, None).unwrap();
                check_pour_island(&hatched, Frame::BOARD_ZERO).unwrap_or_else(|refusal| panic!("{angle} {line}/{gap}: {}", refusal.reason));
            }
        }
    }
}
