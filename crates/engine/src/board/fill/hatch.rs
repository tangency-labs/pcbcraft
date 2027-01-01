//! Hatched fill: openings cut from finished solid islands in a regular grid.
//!
//! An opening lies at least one line width inside the island, so a solid border follows the
//! island's outline and every clearance cut in it, and at least one line width from other
//! openings. Copper of the zone's own pads and vias gets the same solid collar. The copper is
//! therefore nowhere narrower than a line because of the hatch, and an island stays in one piece.
//! Where a border or collar stands inside an opening, a strip one line wide along the grid ties
//! it to the hatch lines on both sides, so the rest of that opening is still cut.

use super::{clip, keep_away, region};
use crate::board::{fabrication::check_pour_island, geometry::Contour, origin::Frame, zones::Hatch};
use pcbcraft_geometry::planar::{Edge, Operation, Regions};
use std::sync::atomic::AtomicBool;

/// Most openings in one island. The planar kernel holds four times 8192 boundary segments in one
/// face, and an opening next to the border has more than four.
const MAX_OPENINGS: usize = 6_000;
/// An opening cut down by a border or collar below this share of a whole one stays copper: a
/// speck that small does not etch reliably.
const MIN_OPENING_SHARE: f64 = 0.15;

/// Most enclosed outlines one opening is split around before the rest of it stays copper.
const MAX_BRIDGES: usize = 4;

/// How much smaller, in nanometres on each side, a clipped opening is tried when fabrication could
/// not write it: where the grid just misses a corner it has an edge of a micrometre or less.
const TRIMS_NM: [i64; 4] = [0, 5_000, 15_000, 40_000];

/// Steps of grid preparation, each one outline piece crossing one row, between cancellation
/// checks. Every long edge of a narrow comb crosses the island's full height again, so this work
/// is bounded by pieces times rows rather than by the cell budget, and is checked as it goes.
const CANCEL_CHECK_STEPS: usize = 1_024;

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

    /// The cells whose openings can reach `core`, as rows, each with an inclusive column range.
    /// Each row keeps only the columns that the core's outer outlines span inside that row, found
    /// by cutting every outline piece at the row's grid lines, so a thin island at any angle to
    /// the grid counts about the cells it crosses rather than those of its box. Arcs are replaced
    /// by triangles that enclose them, which can only add cells. The work is at most one step per
    /// outline piece and row it crosses; `check` is called before the first step and then every
    /// [`CANCEL_CHECK_STEPS`] steps, and its error ends the preparation unchanged.
    ///
    /// # Errors
    /// Returns `too_fine` when the core's box spans more than `limit` rows or the rows hold more
    /// than `limit` cells, so nothing is listed beyond that work limit, the error of `check`, such
    /// as cancellation, and a kernel refusal when the outline cannot be read.
    fn cells(
        &self,
        core: &Regions,
        limit: usize,
        too_fine: impl Fn() -> String,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Vec<(i64, i64, i64)>, String> {
        let Some(bounds) = core.bounds_nm() else { return Ok(Vec::new()) };
        let corners =
            [[bounds[0], bounds[1]], [bounds[2], bounds[1]], [bounds[2], bounds[3]], [bounds[0], bounds[3]]].map(|corner| self.local(corner));
        let (low, high) = corners.iter().fold((f64::MAX, f64::MIN), |(low, high), corner| (low.min(corner[1]), high.max(corner[1])));
        let (bottom, top) = (low.floor() as i64, high.floor() as i64);
        if top.saturating_sub(bottom) >= limit as i64 {
            return Err(too_fine());
        }
        // The lowest and highest column position the outline reaches in each row.
        let mut spans = vec![(f64::MAX, f64::MIN); (top - bottom + 1) as usize];
        let boundaries = core.boundaries().map_err(|error| format!("hatch: {error}"))?;
        let mut steps = 0_usize;
        // Holes lie inside their outer outline, so they never widen a row.
        for piece in boundaries.iter().flat_map(|boundary| outline_pieces(&boundary.outer)) {
            let [a, b] = piece.map(|point| self.local(point));
            let (from, to) = (a[1].min(b[1]).floor() as i64, a[1].max(b[1]).floor() as i64);
            for row in from.max(bottom)..=to.min(top) {
                if steps.is_multiple_of(CANCEL_CHECK_STEPS) {
                    check()?;
                }
                steps += 1;
                // The part of the piece from the row's lower to its upper grid line.
                let (start, end) = if a[1] == b[1] {
                    (0., 1.)
                } else {
                    let at = |v: f64| ((v - a[1]) / (b[1] - a[1])).clamp(0., 1.);
                    let (t0, t1) = (at(row as f64), at((row + 1) as f64));
                    (t0.min(t1), t0.max(t1))
                };
                let Some(span) = spans.get_mut((row - bottom) as usize) else { continue };
                for t in [start, end] {
                    let u = a[0] + t * (b[0] - a[0]);
                    *span = (span.0.min(u), span.1.max(u));
                }
            }
        }
        let mut rows = Vec::new();
        let mut count = 0_i64;
        for (row, (left, right)) in (bottom..=top).zip(spans) {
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

    /// A strip `width_nm` wide along the grid's rows through `centre`, reaching two pitches to
    /// each side so that it crosses any opening containing `centre`.
    fn strip(&self, [x, y]: [f64; 2], width_nm: i64) -> pcbcraft_geometry::Result<Regions> {
        let (u, v) = (x * self.cos + y * self.sin, y * self.cos - x * self.sin);
        let (reach, half) = (2. * self.pitch, width_nm as f64 / 2.);
        Regions::polygon(
            &[[u - reach, v - half], [u + reach, v - half], [u + reach, v + half], [u - reach, v + half]]
                .map(|[a, b]| [(a * self.cos - b * self.sin).round() as i64, (a * self.sin + b * self.cos).round() as i64]),
        )
    }
}

/// The straight pieces of one closed outline, in board nanometres. An arc becomes the sides of
/// triangles that enclose it: it is split into parts of at most an eighth of a turn, and each
/// part gives its chord and the two tangents that meet beyond it.
fn outline_pieces(loop_edges: &[Edge]) -> Vec<[[f64; 2]; 2]> {
    let mut pieces = Vec::new();
    let starts = loop_edges.iter().map(|edge| match *edge {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
    });
    for (edge, end) in loop_edges.iter().zip(starts.cycle().skip(1)) {
        match *edge {
            Edge::Line { start_nm } => pieces.push([start_nm, end]),
            Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                let parts = (sweep_rad.abs() / std::f64::consts::FRAC_PI_4).ceil().clamp(1., 64.);
                let step = sweep_rad / parts;
                let first = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                let at = |angle: f64, radius: f64| [center_nm[0] + radius * angle.cos(), center_nm[1] + radius * angle.sin()];
                let mut from = start_nm;
                for part in 1..=parts as usize {
                    let angle = first + step * part as f64;
                    let to = if part == parts as usize { end } else { at(angle, radius_nm) };
                    let apex = at(angle - step / 2., radius_nm / (step / 2.).cos());
                    pieces.extend([[from, to], [from, apex], [apex, to]]);
                    from = to;
                }
            }
        }
    }
    pieces
}

/// The smallest box around the corners.
fn envelope(corners: &[[i64; 2]; 4]) -> [f64; 4] {
    corners
        .iter()
        .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, &[x, y]| [b[0].min(x as f64), b[1].min(y as f64), b[2].max(x as f64), b[3].max(y as f64)])
}

/// The parts of an opening inside `core` that are worth cutting: at least `least_nm2` large.
/// A part that encloses a clearance cutout or a collar would cut that ring of copper off, so it
/// is first split by a strip one line wide along the grid through the enclosed outline; the strip
/// stays copper and ties the ring to the hatch lines on both sides. A part that still encloses
/// an outline after [`MAX_BRIDGES`] splits, such as one whose enclosed outline does not contain
/// its own centre, stays copper.
fn clipped(corners: &[[i64; 2]; 4], core: &Regions, least_nm2: f64, grid: &Grid, line_nm: i64) -> Result<Vec<Regions>, String> {
    let kernel = |error: pcbcraft_geometry::GeometryError| format!("hatch: {error}");
    let mut pieces = Vec::new();
    for piece in clip(&Regions::polygon(corners).map_err(kernel)?, core, Operation::Intersection)?.islands() {
        let mut parts = vec![piece];
        for _ in 0..MAX_BRIDGES {
            let mut next = Vec::new();
            let mut split = false;
            for part in parts {
                let enclosed = part.boundaries().map_err(kernel)?.into_iter().find_map(|boundary| boundary.holes.into_iter().next());
                match enclosed {
                    None => next.push(part),
                    Some(ring) => {
                        split = true;
                        let rest = clip(&part, &grid.strip(middle(&ring), line_nm).map_err(kernel)?, Operation::Difference)?;
                        next.extend(rest.islands());
                    }
                }
            }
            parts = next;
            if !split {
                break;
            }
        }
        for part in parts {
            let pierced = part.boundaries().map_err(kernel)?.iter().any(|boundary| !boundary.holes.is_empty());
            if !pierced && part.area().map_err(kernel)?.value_nm2 >= least_nm2 {
                pieces.push(part);
            }
        }
    }
    Ok(pieces)
}

/// The middle of the box around a closed outline's corner points.
fn middle(ring: &[Edge]) -> [f64; 2] {
    let [x0, y0, x1, y1] = ring.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, edge| {
        let (Edge::Line { start_nm: [x, y] } | Edge::Arc { start_nm: [x, y], .. }) = *edge;
        [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
    });
    [(x0 + x1) / 2., (y0 + y1) / 2.]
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
    if core.bounds_nm().is_none() {
        return Ok(island.clone());
    }
    let grid = Grid::new(hatch);
    let too_fine = || format!("The hatch needs more than {MAX_OPENINGS} openings in one area. Use a larger gap or wider lines.");
    // Cells across the outline that lie outside the island are skipped below, but each costs a
    // containment test, so the rows may hold only a bounded multiple of the opening limit.
    let rows = grid.cells(&core, 16 * MAX_OPENINGS, too_fine, || super::check_cancel(canceled))?;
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
                    pieces = clipped(&grid.opening(column, row, trim), &core, whole_nm2 * MIN_OPENING_SHARE, &grid, hatch.line_width_nm)?;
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
        let rows = grid.cells(&strip, 16 * MAX_OPENINGS, String::new, || Ok(())).unwrap();
        let cells: i64 = rows.iter().map(|(_, left, right)| right - left + 1).sum();
        assert!(cells < 5_000, "{cells}");
        for angle in [0, 45_000] {
            let hatched = cut(&strip, hatch(150_000, 50_000, angle), &[], None).unwrap();
            assert!(holes(&hatched) > 0, "{angle}");
        }
    }

    /// A long, thin island turned to a diagonal under an unturned fine grid is counted by the
    /// cells along it, not by its box, so it is hatched rather than refused.
    #[test]
    fn a_diagonal_thin_island_under_an_unturned_grid_is_not_refused() {
        // 100 x 1 mm, turned 45 degrees about the origin.
        let (c, s) = (std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2);
        let turn = |x: f64, y: f64| [((x * c - y * s) * 1e6).round() as i64, ((x * s + y * c) * 1e6).round() as i64];
        let strip = Regions::polygon(&[turn(0., 0.), turn(100., 0.), turn(100., 1.), turn(0., 1.)]).unwrap();
        let grid = Grid::new(hatch(150_000, 50_000, 0));
        let rows = grid.cells(&strip, 16 * MAX_OPENINGS, String::new, || Ok(())).unwrap();
        let cells: i64 = rows.iter().map(|(_, left, right)| right - left + 1).sum();
        assert!(cells < 5_000, "{cells}");
        let hatched = cut(&strip, hatch(150_000, 50_000, 0), &[], None).unwrap();
        assert!(holes(&hatched) > 0);
    }

    /// Grid preparation for a narrow comb, whose long teeth each cross every row, checks for
    /// cancellation as it goes and stops at the first canceled check without listing cells.
    #[test]
    fn grid_preparation_of_a_narrow_comb_can_be_canceled() {
        // 40 teeth 0.1 mm wide and 100 mm tall on a 1 mm base: 80 long edges across 500 rows.
        let (base, height, tooth, spacing) = (MM, 100 * MM, 100_000, 500_000);
        let teeth = 40;
        let width = 200_000 + (teeth - 1) * spacing + tooth + 200_000;
        let mut outline = vec![[0, 0], [width, 0], [width, base]];
        for index in (0..teeth).rev() {
            let left = 200_000 + index * spacing;
            outline.extend([[left + tooth, base], [left + tooth, height], [left, height], [left, base]]);
        }
        outline.push([0, base]);
        let comb = Regions::polygon(&outline).unwrap();
        let grid = Grid::new(hatch(100_000, 100_000, 0));

        let checks = std::cell::Cell::new(0);
        let rows = grid
            .cells(&comb, 16 * MAX_OPENINGS, String::new, || {
                checks.set(checks.get() + 1);
                Ok(())
            })
            .unwrap();
        assert!(!rows.is_empty());
        let complete = checks.get();
        assert!(complete > 30, "{complete}");

        let trip_after = 3;
        let checks = std::cell::Cell::new(0);
        let error = grid
            .cells(&comb, 16 * MAX_OPENINGS, String::new, || {
                checks.set(checks.get() + 1);
                if checks.get() >= trip_after { super::super::check_cancel(Some(&AtomicBool::new(true))) } else { Ok(()) }
            })
            .unwrap_err();
        assert_eq!(error, "Zone fill canceled.");
        assert_eq!(checks.get(), trip_after);

        // A canceled fill with no own pads stops in grid preparation with the same error, not copper.
        let error = cut(&comb, hatch(100_000, 100_000, 0), &[], Some(&AtomicBool::new(true))).unwrap_err();
        assert_eq!(error, "Zone fill canceled.");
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

    /// A foreign via's clearance in the middle of an opening keeps a border tied to the hatch
    /// lines, and the rest of that opening is still cut; the copper stays one piece.
    #[test]
    fn an_opening_around_a_clearance_is_still_cut() {
        let at = |x: i64, y: i64| Point { x_nm: x, y_nm: y };
        // Openings of a 0.3 mm line and 3 mm gap span 3.45..6.45 mm in the second cell.
        let centre = 4_950_000;
        let via = Contour::segment(at(centre, centre), at(centre, centre), 600_000).unwrap();
        let solid = clip(&square(13_200_000), &region(&via, 250_000).unwrap(), Operation::Difference).unwrap();
        let hatched = cut(&solid, hatch(300_000, 3 * MM, 0), &[], None).unwrap();
        let cell = Regions::polygon(&[[3_450_000, 3_450_000], [6_450_000, 3_450_000], [6_450_000, 6_450_000], [3_450_000, 6_450_000]]).unwrap();
        let inside = clip(&hatched, &cell, Operation::Intersection).unwrap().area().unwrap().value_nm2 / (MM * MM) as f64;
        // A border ring 0.3 mm wide around the 1.1 mm clearance and two 0.3 mm bridges; a whole
        // opening left as copper would hold about 8 mm².
        assert!((1.0..3.0).contains(&inside), "{inside} mm² of copper in the opening");
        assert_eq!(hatched.islands().count(), 1);
        check_pour_island(&hatched, Frame::BOARD_ZERO).unwrap();
    }
}
