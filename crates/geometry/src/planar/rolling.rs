//! Round opening of an island with an independently checked line/arc offset.
use super::{Loop2, Regions, TOLERANCE_MM, Vec2, arrangement, bounds, bulge, checked_assembled, guard, kernel, oriented_loop, overlay};
use cavalier_contours::{
    polyline::{PlineSource, PlineSourceMut, seg_arc_radius_and_center},
    shape_algorithms::{Shape, ShapeOffsetOptions},
};
use pcbcraft_units::NM_PER_MM;
use solidcore_record::Seg2;

// Keep the established kernel for small islands. Moving their edges by even
// roundoff can change which intersections a lower priority zone must solve.
// Bound both offset passes, including quarter arcs created by conversion. A ground plane on a
// dense board has several thousand edges, and the general kernel takes most of a minute on one
// that large (#873). The offset checks keep their own work budget.
const MIN_EDGES: usize = 32;
const MAX_EDGES: usize = 16_384;

/// Build a candidate offset in millimetres, retrying once at a binary scale
/// if decimal rounding prevents assembly. The caller must validate the result.
fn offset(source: &Regions, distance_mm: f64, canceled: &impl Fn() -> bool) -> Option<Regions> {
    // Decimal scaling can round near-tangent joins into duplicate vertices.
    // Retry a refused contour with exact binary scaling before falling back.
    // Both candidates still require the same independent offset checks.
    for scale in [1_000., 1_024.] {
        if canceled() {
            return None;
        }
        if let Some(result) = scaled_offset(source, distance_mm, scale) {
            return Some(result);
        }
    }
    None
}

/// Offset closed line and arc contours at a common scale. Refuse unsupported
/// curves, non-simple contours and work beyond either pass's edge budget.
fn scaled_offset(source: &Regions, distance_mm: f64, scale: f64) -> Option<Regions> {
    let mut plines = Vec::new();
    let mut remaining = MAX_EDGES;
    for region in &source.regions {
        for (i, boundary) in region.loops().enumerate() {
            let oriented = oriented_loop(boundary, i == 0).ok()??;
            let mut path = bulge::to_polyline(&oriented)?;
            remaining = remaining.checked_sub(path.vertex_count())?;
            // The polyline kernel also uses fixed absolute comparisons internally.
            // Work near micrometre scale to distinguish nanometre-wide cores.
            path.scale_mut(scale);
            plines.push(path);
        }
    }
    let shape = Shape::from_plines(plines);
    let tolerance = TOLERANCE_MM * scale;
    let result = shape.parallel_offset(
        -distance_mm * scale,
        &ShapeOffsetOptions { pos_equal_eps: tolerance * 0.1, slice_join_eps: tolerance, offset_dist_eps: tolerance * 0.1 },
    );
    let mut loops = Vec::new();
    let mut remaining = MAX_EDGES;
    for indexed in result.ccw_plines.into_iter().chain(result.cw_plines) {
        let mut path = indexed.polyline;
        remaining = remaining.checked_sub(path.vertex_count())?;
        path.scale_mut(1. / scale);
        if !path.is_closed() || !bulge::simple(&path) {
            return None;
        }
        let segs = path
            .iter_segments()
            .map(|(a, b)| {
                if a.bulge == 0. {
                    Seg2::Line { a: Vec2::new(a.x, a.y), b: Vec2::new(b.x, b.y) }
                } else {
                    let (radius, c) = seg_arc_radius_and_center(a, b);
                    Seg2::Arc { center: Vec2::new(c.x, c.y), radius, start: (a.y - c.y).atan2(a.x - c.x), sweep: 4. * a.bulge.atan() }
                }
            })
            .collect();
        loops.push(Loop2 { segs });
    }
    let mut budget = arrangement::MAX_WORK;
    let regions = arrangement::assemble(loops, &mut budget)?;
    overlay::assembled(checked_assembled(regions).ok()?).ok()
}

impl Regions {
    /// Try a round minimum-width opening on one island. A refusal, including an
    /// apparently vanished core, leaves the decision to the general offsetter.
    /// The cancellation predicate must stay true once set. It is checked before
    /// each offset, including retries. Check it again before using a fallback.
    pub fn try_open_island(&self, radius_nm: i64, canceled: impl Fn() -> bool) -> Option<Self> {
        let [stock] = self.regions.as_slice() else { return None };
        if !(1..=pcbcraft_units::MAX_LENGTH_NM).contains(&radius_nm)
            || !(MIN_EDGES..=MAX_EDGES).contains(&stock.loops().map(|l| l.segs.len()).sum::<usize>())
        {
            return None;
        }
        kernel::check_operand_health(self).ok()?;
        guard("analytic island opening", || Ok(self.open_checked(radius_nm as f64 / NM_PER_MM as f64, &canceled))).ok().flatten()
    }

    /// Check both passes against their generating edges and reject ambiguous
    /// containment or a lost clearance hole so the general kernel can retry.
    fn open_checked(&self, r: f64, canceled: &impl Fn() -> bool) -> Option<Self> {
        let core = offset(self, -r, canceled)?;
        self.check_offset(&core, r)?;
        for island in &core.regions {
            if !self.contains_mm(bounds::first_point(&island.outer)?)? {
                return None;
            }
        }
        let opened = offset(&core, r, canceled)?;
        core.check_offset(&opened, r)?;
        for island in &core.regions {
            if !opened.contains_mm(bounds::first_point(&island.outer)?)? {
                return None;
            }
        }
        // The core lies inside the stock, at least r from its boundary. Every
        // grown boundary is within r of the core, so it cannot leave the stock.
        // Also exclude a swallowed void: the outside of a hole need not be
        // connected to the unbounded exterior.
        for hole in &self.regions[0].holes {
            let p = bounds::first_point(hole)?;
            if core.contains_mm(p)? || !hole_survives(hole, &opened)? {
                return None;
            }
        }
        if opened.area().ok()?.value_nm2 > self.area().ok()?.value_nm2 {
            return None;
        }
        Some(opened)
    }
}

/// A boundary point can be shared with the stock. Look just inside its
/// void for a witness, refusing the shortcut if classification is ambiguous.
fn hole_survives(hole: &Loop2, opened: &Regions) -> Option<bool> {
    let profile = solidcore_convert::loop2(hole);
    for seg in hole.segs.iter().take(8) {
        let (p, n) = match *seg {
            Seg2::Line { a, b } => {
                let d = b - a;
                ((a + b) * 0.5, Vec2::new(-d.y, d.x) * (1. / d.x.hypot(d.y)))
            }
            Seg2::Arc { center, radius, start, sweep } => {
                let t = start + sweep * 0.5;
                let n = Vec2::new(t.cos(), t.sin());
                (center + n * radius, n)
            }
            _ => return None,
        };
        for sign in [-1., 1.] {
            let q = p + n * (sign * 10. * TOLERANCE_MM);
            if profile.holds(solidcore_convert::vec2(q)) == Some(true) && opened.contains_mm(q) == Some(false) {
                return Some(true);
            }
        }
    }
    Some(false)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_opening_declines_an_empty_or_collapsed_core() {
        assert!(Regions::default().try_open_island(125_000, || false).is_none());
        let strip = Regions::polygon(&[[0, 0], [3_000_000, 0], [3_000_000, 50_000], [0, 50_000]]).unwrap();
        assert!(strip.open_checked(0.125, &|| false).is_none());
    }

    #[test]
    fn dense_plane_opens_necks_without_filling_clearance_holes() {
        let plane = Regions::polygon(&[[0, 0], [20_000_000, 0], [20_000_000, 10_000_000], [0, 10_000_000]]).unwrap();
        let holes: Vec<_> = (0..108)
            .map(|i| {
                let x = 1_000_000 + (i % 18) * 1_000_000;
                let y = 1_000_000 + (i / 18) * 1_500_000;
                Regions::circle([x, y], 900_000).unwrap()
            })
            .collect();
        let stock = plane.subtract_independent_enclosed(&holes).unwrap().unwrap();
        // A cancellation after successful erosion must prevent growth.
        let checked = std::cell::Cell::new(false);
        assert!(stock.try_open_island(124_999, || checked.replace(true)).is_none());
        let opened = stock.try_open_island(124_999, || false).expect("dense plane uses the direct opening");
        assert_eq!(opened.region_count(), 1);
        assert_eq!(opened.regions[0].holes.len(), 6);
        assert_eq!(opened.contains([1_000_000, 1_000_000]).unwrap(), Some(false));
        assert_eq!(stock.contains([1_500_000, 1_000_000]).unwrap(), Some(true));
        assert_eq!(opened.contains([1_500_000, 1_000_000]).unwrap(), Some(false));
        assert_eq!(opened.contains([1_500_000, 1_750_000]).unwrap(), Some(true));
    }

    /// A plane with more edges than the former limit of 4,096 still opens directly: necks
    /// between neighbouring holes go, wider copper stays.
    #[test]
    fn a_plane_with_thousands_of_edges_opens_directly() {
        let plane = Regions::polygon(&[[0, 0], [82_000_000, 0], [82_000_000, 62_000_000], [0, 62_000_000]]).unwrap();
        // Pairs of holes 0.1 mm apart, with wide copper around each pair.
        let holes: Vec<_> = (0..2_400)
            .map(|i| {
                let (column, row) = (i % 80, i / 80);
                let x = 1_500_000 + (column / 2) * 2_000_000 + (column % 2) * 900_000;
                Regions::circle([x, 1_500_000 + row * 2_000_000], 800_000).unwrap()
            })
            .collect();
        let stock = plane.subtract_independent_enclosed(&holes).unwrap().unwrap();
        // The offset works on at least two arcs for each circle.
        assert!(stock.regions[0].holes.len() * 2 > 4_096);
        let opened = stock.try_open_island(74_999, || false).expect("a large plane uses the direct opening");
        assert_eq!(opened.region_count(), 1);
        assert_eq!(opened.regions[0].holes.len(), 1_200, "each pair of holes is joined");
        assert_eq!(stock.contains([1_950_000, 1_500_000]).unwrap(), Some(true));
        assert_eq!(opened.contains([1_950_000, 1_500_000]).unwrap(), Some(false));
        assert_eq!(opened.contains([2_950_000, 2_500_000]).unwrap(), Some(true));
    }

    #[test]
    fn tangent_clearances_stay_on_the_checked_path_at_200_microns() {
        // The 199,998 nm gap is exactly twice the erosion radius for a
        // 200,000 nm minimum. Rounding a join here used to reject the island.
        let plane = Regions::polygon(&[[0, 1_380_000], [120_000_000, 1_380_000], [120_000_000, 60_000_000], [0, 60_000_000]]).unwrap();
        let holes: Vec<_> = (0..30).map(|i| Regions::circle([5_000_000 + i * 1_200_000, 2_000_000], 840_004).unwrap()).collect();
        let stock = plane.subtract_independent_enclosed(&holes).unwrap().unwrap();
        // The decimal erosion refuses this tangent join. Stop before the
        // binary retry even though it would otherwise produce a valid core.
        let checked = std::cell::Cell::new(false);
        assert!(offset(&stock, -0.099999, &|| checked.replace(true)).is_none());
        for radius in [99_998, 99_999, 100_000] {
            let opened = stock.try_open_island(radius, || false).expect("checked opening at and around tangency");
            assert_eq!(opened.region_count(), 1);
            for i in 0..30 {
                assert_eq!(opened.contains([5_000_000 + i * 1_200_000, 2_000_000]).unwrap(), Some(false));
            }
        }
    }

    #[test]
    fn dense_grid_keeps_exact_width_channels_and_removes_narrower_ones() {
        let plane = Regions::polygon(&[[0, 0], [8_000_000, 0], [8_000_000, 8_000_000], [0, 8_000_000]]).unwrap();
        let holes: Vec<_> =
            (0..36).map(|i| Regions::circle([1_000_000 + (i % 6) * 800_000, 1_000_000 + (i / 6) * 800_000], 600_000).unwrap()).collect();
        let stock = plane.subtract_independent_enclosed(&holes).unwrap().unwrap();
        for (width, expected) in [(190_000, 1), (200_000, 1), (250_000, 26)] {
            let opened = stock.try_open_island(width / 2 - 1, || false).expect("direct grid opening");
            assert_eq!(opened.region_count(), expected);
            assert_eq!(opened.contains([1_400_000, 1_000_000]).unwrap(), Some(expected == 1));
        }
    }

    #[test]
    fn opening_preserves_an_exact_width_neck_and_splits_a_narrow_one() {
        for (width, expected) in [(250_000, 1), (200_000, 2)] {
            let low = 1_000_000 - width / 2;
            let high = low + width;
            let stock = Regions::polygon(&[
                [0, 0],
                [2_000_000, 0],
                [2_000_000, low],
                [3_000_000, low],
                [3_000_000, 0],
                [5_000_000, 0],
                [5_000_000, 2_000_000],
                [3_000_000, 2_000_000],
                [3_000_000, high],
                [2_000_000, high],
                [2_000_000, 2_000_000],
                [0, 2_000_000],
            ])
            .unwrap();
            let opened = stock.open_checked(0.124999, &|| false).unwrap();
            assert_eq!(opened.region_count(), expected);
            assert_eq!(opened.contains([2_500_000, 1_000_000]).unwrap(), Some(expected == 1));
        }
    }

    /// An offset can be one arc where its source is stored in several. Growing such a core back must be
    /// accepted, or a whole plane falls back to the general kernel (#873).
    #[test]
    fn offset_checks_accept_one_arc_grown_from_several() {
        use std::f64::consts::{FRAC_PI_2, TAU};
        let disk = Regions::circle([0, 0], 2_000_000).unwrap();
        let mut core = Regions::circle([0, 0], 1_900_000).unwrap();
        let Seg2::Arc { center, radius, start, sweep } = core.regions[0].outer.segs[0] else { panic!("a circle is an arc") };
        assert_eq!((core.regions[0].outer.segs.len(), sweep.abs()), (1, TAU));
        let quarter = sweep.signum() * FRAC_PI_2;
        core.regions[0].outer.segs = (0..4).map(|i| Seg2::Arc { center, radius, start: start + quarter * f64::from(i), sweep: quarter }).collect();
        assert!(core.check_offset(&disk, 0.05).is_some());
        for diameter in [1_999_000, 2_001_000] {
            assert!(core.check_offset(&Regions::circle([0, 0], diameter).unwrap(), 0.05).is_none(), "{diameter}");
        }
    }

    #[test]
    fn offset_checks_reject_a_chord_that_cuts_inside_a_circular_clearance() {
        let disk = Regions::circle([0, 0], 2_000_000).unwrap();
        let square = Regions::polygon(&[[750_000, 750_000], [-750_000, 750_000], [-750_000, -750_000], [750_000, -750_000]]).unwrap();
        assert!(disk.check_offset(&square, 0.05).is_none());
    }
}
