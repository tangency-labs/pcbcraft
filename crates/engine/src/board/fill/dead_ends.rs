//! Find thermal spokes that foreign copper or the pour's edge leaves without a way into the fill.
//!
//! A spoke is drawn past its pad's gap, so whether it joins the fill depends on what clearances
//! and the minimum-width trim leave around it. The trim keeps a spoke's own width but removes
//! narrower copper beside it. That can leave a stub which ends at a neighbor's clearance,
//! although it did leave the gap. The trim is therefore worked out in a small window around
//! each spoke in doubt, before the pour is assembled, and the spokes that end there are never
//! drawn.
use super::{templates::Thermal, *};

/// Copper beside a spoke counts as fill only beyond the bulge that the trim's round corners can
/// leave, which is at most half the minimum width. This is the reserve on top of it.
const BULGE_RESERVE_NM: i64 = 2_000;
/// How far past that bulge a spoke's surroundings are examined.
const BAND_NM: i64 = 10_000;
/// Keeps the examined part of a spoke off the edges of the spokes beside it.
const EDGE_RESERVE_NM: i64 = 1_000;

/// What decides whether a spoke may be left out, beyond the geometry of the cuts.
pub(super) struct Rules<'a> {
    /// The pour's minimum width, which removes narrower copper after the cuts.
    pub(super) min_width_nm: i64,
    /// Copper of the pour's own net on its layer. A stub that touches such copper is kept if
    /// only the stub may join it to the pad.
    pub(super) own: &'a [&'a Object],
}

/// One spoke that does not join the fill.
pub(super) struct DeadEnd {
    pub(super) pad: usize,
    pub(super) direction: usize,
    /// The spoke has copper to leave out: a stub that joins no other copper of the net.
    pub(super) omit: bool,
}

/// Find the spokes of `pads` that do not join the fill, in pad and direction order.
///
/// `cuts` holds the pour's `foreign` clearances first, then the thermal gaps with all spokes
/// already opened. A spoke clear of every foreign cut and of the pour's edge joins the fill
/// without further work. If the geometry kernel refuses to examine a spoke, that spoke is not
/// reported, so the pour keeps it as drawn.
///
/// # Errors
/// Returns cancellation only.
pub(super) fn find(
    stock: &Regions,
    cuts: &Cuts,
    foreign: usize,
    pads: &[Thermal],
    rules: &Rules<'_>,
    workers: usize,
    canceled: Option<&AtomicBool>,
) -> Result<Vec<DeadEnd>, String> {
    let reach = Reach::new(rules.min_width_nm);
    let mut doubtful = Vec::new();
    for (pad, thermal) in pads.iter().enumerate() {
        check_cancel(canceled)?;
        for direction in 0..4 {
            let landing = thermal.landing(direction, reach.landing);
            if stock.covers_box(landing).ok() != Some(true) || meets(cuts, landing).any(|index| index < foreign) {
                doubtful.push((pad, direction));
            }
        }
    }
    let results = batch::ordered(&doubtful, workers, |&(pad, direction)| {
        check_cancel(canceled)?;
        let found = examine(stock, cuts, &pads[pad], direction, rules, &reach, canceled);
        // Only cancellation stops the pour: a refused examination leaves the spoke as drawn.
        check_cancel(canceled)?;
        Ok(found.ok().flatten().map(|omit| DeadEnd { pad, direction, omit }))
    });
    results.into_iter().filter_map(Result::transpose).collect()
}

/// The cuts whose material may meet a box. The clearance of a large pour encloses most of the
/// board with its bounds, so its actual outline decides. An uncertain cut is included.
fn meets(cuts: &Cuts, bounds: [f64; 4]) -> impl Iterator<Item = usize> + '_ {
    cuts.candidates(bounds).into_iter().filter(move |&index| cuts.shapes[index].may_intersect_box(bounds).unwrap_or(true))
}

/// Distances from a spoke's sides and end, derived from the pour's minimum width.
struct Reach {
    /// Copper beyond this distance is fill, not a bulge of the spoke.
    fill: i64,
    /// The examined part of the pour.
    probe: i64,
    /// The copper that can influence the trim within `probe`.
    window: i64,
    /// Clear copper this deep beyond the gap, and this far to both sides, joins the spoke.
    landing: i64,
}

impl Reach {
    fn new(min_width_nm: i64) -> Self {
        let fill = min_width_nm / 2 + BULGE_RESERVE_NM;
        let probe = fill + BAND_NM;
        let window = probe + min_width_nm + EDGE_RESERVE_NM;
        Self { fill, probe, window, landing: window }
    }
}

/// Decide one spoke. `None`: it joins the fill. Otherwise it does not, and the value tells
/// whether it leaves a stub that can be omitted.
///
/// A spoke that starts outside its pad's gap has already left the gap where the spokes cross, so
/// it joins the fill as far as the cuts say.
///
/// Another pad's opened spoke that crosses this one counts as a way into the fill, since that
/// spoke may be the connection. Two dead ends that cross each other are therefore both kept.
///
/// # Errors
/// Returns cancellation or a kernel refusal.
fn examine(
    stock: &Regions,
    cuts: &Cuts,
    thermal: &Thermal,
    direction: usize,
    rules: &Rules<'_>,
    reach: &Reach,
    canceled: Option<&AtomicBool>,
) -> Result<Option<bool>, String> {
    let part = |from: i64, beyond: i64, beside: i64| thermal.arm(direction, from, beyond, beside);
    let root = thermal.root(direction, EDGE_RESERVE_NM, BAND_NM)?;
    let bounds = root.bounds_nm().ok_or("A thermal spoke has no material.")?;
    if !thermal.gap().covers_box(bounds).map_err(|e| e.to_string())? && !clip(&root, thermal.gap(), Operation::Difference)?.is_empty() {
        return Ok(None);
    }
    // The copper that the pour leaves in a window, right only `reach.window` inside its edges.
    let poured = |window: Regions| -> Result<Vec<Regions>, String> {
        let bounds = window.bounds_nm().ok_or("A thermal spoke has no surroundings.")?;
        let window = if stock.covers_box(bounds).map_err(|e| e.to_string())? { window } else { clip(stock, &window, Operation::Intersection)? };
        // Only the cuts that meet the window, so a retry never works on the whole board.
        let cuts = Cuts::new(meets(cuts, bounds).map(|index| cuts.shapes[index].clone()).collect());
        let copper = cuts.subtract_zone_clearances(window, canceled)?;
        Ok(open_to_width(&copper, rules.min_width_nm, canceled)?.0)
    };
    let copper = poured(part(EDGE_RESERVE_NM - reach.window, reach.window, reach.window)?)?;
    let probe = part(EDGE_RESERVE_NM, reach.probe, reach.probe)?;
    let own = part(0, reach.fill, reach.fill)?;
    let mut stubs = Vec::new();
    for island in copper {
        for piece in clip(&island, &probe, Operation::Intersection)?.islands() {
            check_cancel(canceled)?;
            if clip(&piece, &root, Operation::Intersection)?.is_empty() {
                continue;
            }
            if !clip(&piece, &own, Operation::Difference)?.is_empty() {
                return Ok(None);
            }
            stubs.push(piece);
        }
    }
    if stubs.is_empty() {
        return Ok(Some(false));
    }
    let joins_other = |stub: &Regions| -> Result<bool, String> {
        for object in rules.own {
            if island_contacts_copper(stub, object)? && !intersects_copper(thermal.body(), &object.contour, 0)? {
                return Ok(true);
            }
        }
        Ok(false)
    };
    for stub in &stubs {
        if joins_other(stub)? {
            return Ok(Some(false));
        }
    }
    // Without any spoke, the copper where they cross goes too. What the pour leaves of it is
    // worked out only if other copper lies there.
    let crossing = thermal.crossing(0)?;
    if joins_other(&crossing)? {
        for island in poured(thermal.crossing(reach.window)?)? {
            check_cancel(canceled)?;
            if joins_other(&clip(&island, &crossing, Operation::Intersection)?)? {
                return Ok(Some(false));
            }
        }
    }
    Ok(Some(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A large foreign pour encloses most spokes with its bounds. Only those near its copper may
    /// cost an examination.
    #[test]
    fn a_cut_meets_a_box_only_where_its_material_is() {
        let square = |lo, hi| Regions::polygon(&[[lo, lo], [hi, lo], [hi, hi], [lo, hi]]).unwrap();
        let frame = clip(&square(0, 10_000_000), &square(2_000_000, 8_000_000), Operation::Difference).unwrap();
        let cuts = Cuts::new(vec![frame]);
        let inside = [4_000_000., 4_000_000., 6_000_000., 6_000_000.];
        assert_eq!(cuts.candidates(inside).len(), 1);
        assert_eq!(meets(&cuts, inside).count(), 0);
        assert_eq!(meets(&cuts, [1_000_000., 4_000_000., 3_000_000., 6_000_000.]).count(), 1);
    }
}
