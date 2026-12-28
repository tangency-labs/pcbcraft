//! Reusable clearance profiles and independent thermal neighborhoods.
use super::{cuts, *};
use crate::board::clearance::index::Tree;
use std::sync::Mutex;

/// Only small analytic profiles are retained. These limits bound the memo's memory;
/// every other shape still goes through the same calculation.
const CONTOUR_MEMO_LIMIT: usize = 2_048;
const THERMAL_MEMO_LIMIT: usize = 512;
const THERMAL_PADS_PER_TEMPLATE: usize = 8;
const FOREIGN_CUTS_PER_TEMPLATE: usize = 16;

/// Pure geometry shared by native refills of this open project. No cached value can
/// publish, identify a live job, or keep an authored snapshot alive.
#[derive(Default, Debug)]
pub(super) struct Memo(Mutex<Profiles>);

#[derive(Default, Debug)]
struct Profiles {
    contours: BTreeMap<ContourProfile, Arc<Regions>>,
    thermals: BTreeMap<ThermalProfile, Arc<Template>>,
}

/// A neighborhood's gap cuts and, in the key's pad order, how many spokes reach fill
/// before island pruning. Both depend only on the relative geometry captured by the key.
#[derive(Debug)]
struct Template {
    shapes: Vec<Regions>,
    spokes: Vec<usize>,
}

impl Memo {
    fn profiles(&self) -> std::sync::MutexGuard<'_, Profiles> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keep the core order and exact fractional radius. Pose is never part of the key.
    fn contour(&self, key: ContourProfile) -> Result<Arc<Regions>, String> {
        if let Some(profile) = self.profiles().contours.get(&key).cloned() {
            return Ok(profile);
        }
        let local = Arc::new(Regions::rounded_core(&key.core, f64::from_bits(key.radius)).map_err(|e| e.to_string())?);
        // Clear disposable kernel preparation before sharing a template between jobs.
        if let Some(profile) = local.place_profile([0, 0]) {
            let mut entries = self.profiles();
            if entries.contours.len() < CONTOUR_MEMO_LIMIT {
                entries.contours.entry(key).or_insert_with(|| Arc::new(profile));
            }
        }
        Ok(local)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ContourProfile {
    core: [[i64; 2]; 4],
    radius: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ContourPlacement {
    profile: ContourProfile,
    at: [i64; 2],
}

fn position(point: Point) -> [i64; 2] {
    [point.x_nm, point.y_nm]
}

fn relative(p: [i64; 2], origin: [i64; 2]) -> [i64; 2] {
    [p[0] - origin[0], p[1] - origin[1]]
}

impl ContourPlacement {
    fn new(contour: &Contour, margin: i64) -> Option<Self> {
        let points = contour.compact_core()?;
        let at = position(points[0]);
        let core = points.map(|point| relative(position(point), at));
        Some(Self { profile: ContourProfile { core, radius: (contour.radius + margin as f64).to_bits() }, at })
    }

    fn relative_to(self, origin: [i64; 2]) -> Self {
        Self { at: relative(self.at, origin), ..self }
    }

    fn instantiate(self, memo: &Memo) -> Option<Regions> {
        memo.contour(self.profile).ok()?.place_profile(self.at)
    }

    fn build(self, contour: &Contour, margin: i64, memo: &Memo) -> Result<Regions, String> {
        if let Some(profile) = self.instantiate(memo) { Ok(profile) } else { region(contour, margin) }
    }
}

/// A foreign keepout stores its template coordinates only when it was generated from
/// a physical contour. Intersecting older pours use the absolute Boolean path.
pub(super) struct Keepout {
    pub(super) region: Regions,
    placement: Option<ContourPlacement>,
}

impl Keepout {
    pub(super) fn physical(contour: &Contour, margin: i64, memo: &Memo) -> Result<Self, String> {
        if let Some(arc) = contour.arc_geometry() {
            return Ok(Self::plane(super::arcs::exclusion(arc, margin)?));
        }
        let Some(placement) = ContourPlacement::new(contour, margin) else {
            return Ok(Self::plane(region(contour, margin)?));
        };
        let region = placement.build(contour, margin, memo)?;
        Ok(Self { region, placement: Some(placement) })
    }

    pub(super) fn plane(region: Regions) -> Self {
        Self { region, placement: None }
    }
}

/// Four independent spokes. A blocked direction cannot count as reaching material
/// merely because the opposite direction reaches it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Spokes {
    at: [i64; 2],
    length: i64,
    width: i64,
    angle_mdeg: u32,
}

impl Spokes {
    fn new(object: &Object, width: i64, gap: i64, angle_mdeg: u32) -> Self {
        let [x0, y0, x1, y1] = object.contour.bounds();
        let length = (x1 - x0).max(y1 - y0).ceil() as i64 + gap + width;
        Self { at: position(object.at), length, width, angle_mdeg }
    }

    fn relative_to(self, origin: [i64; 2]) -> Self {
        Self { at: relative(self.at, origin), ..self }
    }

    /// The four spoke rectangles, each starting inside the pad at its center, turned by
    /// `angle_mdeg` around that center (axis-aligned at zero).
    fn regions(self) -> [Result<Regions, String>; 4] {
        let Self { at: [x, y], length, width, angle_mdeg } = self;
        let lo = width / 2;
        let hi = width - lo;
        let shapes = [
            [[-lo, -lo], [length, -lo], [length, hi], [-lo, hi]],
            [[-length, -lo], [hi, -lo], [hi, hi], [-length, hi]],
            [[-lo, -lo], [hi, -lo], [hi, length], [-lo, length]],
            [[-lo, -length], [hi, -length], [hi, hi], [-lo, hi]],
        ];
        let transformed = (angle_mdeg != 0).then(|| (f64::from(angle_mdeg) / 1000.).to_radians().sin_cos());
        shapes.map(|points| {
            let points = if let Some((sin, cos)) = transformed {
                points.map(|[dx, dy]| {
                    let (dx, dy) = (dx as f64, dy as f64);
                    [x + (cos * dx + sin * dy).round() as i64, y + (cos * dy - sin * dx).round() as i64]
                })
            } else {
                points.map(|[dx, dy]| [x + dx, y + dy])
            };
            Regions::polygon(&points).map_err(|e| e.to_string())
        })
    }

    fn bounds(self) -> [f64; 4] {
        let [x, y] = self.at;
        let r = self.length + if self.angle_mdeg == 0 { 0 } else { self.width };
        [(x - r) as f64, (y - r) as f64, (x + r) as f64, (y + r) as f64]
    }
}

fn join(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ThermalPad {
    body: Option<ContourPlacement>,
    gap: Option<ContourPlacement>,
    spokes: Spokes,
}

impl ThermalPad {
    fn relative_to(self, origin: [i64; 2]) -> Self {
        Self {
            body: self.body.map(|body| body.relative_to(origin)),
            gap: self.gap.map(|gap| gap.relative_to(origin)),
            spokes: self.spokes.relative_to(origin),
        }
    }
}

pub(super) struct Thermal {
    pad: ThermalPad,
    body: Regions,
    gap: Regions,
    bounds: [f64; 4],
}

impl Thermal {
    /// Prepare one pad's copper body, its clearance gap and its four candidate spokes.
    /// A contour without a compact placement is built in absolute coordinates and never
    /// uses a local template.
    pub(super) fn new(object: &Object, width: i64, gap: i64, angle_mdeg: u32, memo: &Memo) -> Result<Self, String> {
        let contour = &object.contour;
        let margin = gap + CLEARANCE_RESERVE_NM;
        let placement = ContourPlacement::new(contour, margin);
        let gap_shape = match placement {
            Some(placement) => placement.build(contour, margin, memo)?,
            None => region(contour, margin)?,
        };
        let body = ContourPlacement::new(contour, 0);
        let body_shape = match body {
            Some(body) => body.build(contour, 0, memo)?,
            None => region(contour, 0)?,
        };
        let spokes = Spokes::new(object, width, gap, angle_mdeg);
        let bounds = gap_shape.bounds_nm().ok_or("Thermal clearance has no material.")?;
        Ok(Self { pad: ThermalPad { body, gap: placement, spokes }, body: body_shape, gap: gap_shape, bounds: join(bounds, spokes.bounds()) })
    }
}

/// Pair every spoke candidate with the index of its pad, four per pad in pad order.
fn spoke_candidates<'a>(spokes: impl IntoIterator<Item = &'a Spokes>) -> impl Iterator<Item = (usize, Result<Regions, String>)> {
    spokes.into_iter().enumerate().flat_map(|(pad, spokes)| spokes.regions().map(|spoke| (pad, spoke)))
}

/// A neighborhood key contains every gap/spoke and every potentially interfering
/// foreign contour in the same local frame. An edit invalidates only the keys for
/// neighborhoods whose relative geometry changes.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ThermalProfile {
    pads: Vec<ThermalPad>,
    foreign: Vec<ContourPlacement>,
}

/// Reuse or calculate one neighborhood in its local frame. Any failure returns `None`,
/// and the caller then calculates the same neighborhood in absolute coordinates.
fn local_profile(key: &ThermalProfile, memo: &Memo, canceled: Option<&AtomicBool>) -> Option<Arc<Template>> {
    if let Some(result) = memo.profiles().thermals.get(key).cloned() {
        return Some(result);
    }
    let gaps = key.pads.iter().map(|pad| pad.gap?.instantiate(memo)).collect::<Option<Vec<_>>>()?;
    let bodies = key.pads.iter().map(|pad| pad.body?.instantiate(memo)).collect::<Option<Vec<_>>>()?;
    let foreign = Cuts::new(key.foreign.iter().map(|cut| cut.instantiate(memo)).collect::<Option<Vec<_>>>()?);
    let candidates = spoke_candidates(key.pads.iter().map(|pad| &pad.spokes));
    let (shapes, spokes) = cuts::thermal_gaps(None, &foreign, gaps, &bodies, candidates, canceled).ok()?;
    // Drop the temporary prepared bodies and prove that the output can be translated.
    let shapes = shapes.iter().map(|region| region.place_profile([0, 0])).collect::<Option<_>>()?;
    Some(Arc::new(Template { shapes, spokes }))
}

fn use_template(
    memo: &Memo,
    stock: &Regions,
    foreign: &Cuts,
    placements: &[Option<ContourPlacement>],
    group: &[&Thermal],
    canceled: Option<&AtomicBool>,
) -> Option<(Vec<Regions>, Vec<usize>)> {
    if group.len() > THERMAL_PADS_PER_TEMPLATE {
        return None;
    }
    let extent = group.iter().map(|thermal| thermal.bounds).reduce(join)?;
    let neighbors = foreign.candidates(extent);
    if neighbors.len() > FOREIGN_CUTS_PER_TEMPLATE || stock.covers_box(extent).ok() != Some(true) {
        return None;
    }
    let origin = group.first()?.pad.gap?.at;
    let key = ThermalProfile {
        pads: group.iter().map(|thermal| thermal.pad.relative_to(origin)).collect(),
        foreign: neighbors.into_iter().map(|index| placements[index].map(|cut| cut.relative_to(origin))).collect::<Option<_>>()?,
    };
    let profile = local_profile(&key, memo, canceled)?;
    let result = profile.shapes.iter().map(|region| region.place_profile(origin)).collect::<Option<_>>()?;
    let spokes = profile.spokes.clone();
    let mut entries = memo.profiles();
    if entries.thermals.len() < THERMAL_MEMO_LIMIT {
        entries.thermals.entry(key).or_insert(profile);
    }
    Some((result, spokes))
}

/// Partition thermals using the envelope of each complete gap and all its spokes.
/// A spoke can only change its component's gaps. A bounded interior component can
/// therefore use its local profile even when the rest of the plane changes.
///
/// Also returns, in the order of `pads`, how many spokes reach material before pruning.
/// The local and absolute paths count with the same rule, so reuse never changes a count.
pub(super) fn thermal_cuts(
    stock: &Regions,
    keepouts: Vec<Keepout>,
    pads: &[Thermal],
    memo: &Memo,
    canceled: Option<&AtomicBool>,
) -> Result<(Cuts, Vec<usize>), String> {
    let (foreign, placements): (Vec<_>, Vec<_>) =
        keepouts.into_iter().filter(|keepout| !keepout.region.is_empty()).map(|keepout| (keepout.region, keepout.placement)).unzip();
    let foreign = Cuts::new(foreign);
    let bounds: Vec<_> = pads.iter().map(|pad| pad.bounds).collect();
    let tree = Tree::new(bounds.clone());
    let ids: Vec<_> = (0..pads.len()).collect();
    let mut cuts = Vec::new();
    let mut spokes = vec![0; pads.len()];
    for members in cuts::components(&tree, &bounds, &ids, canceled)? {
        check_cancel(canceled)?;
        let group: Vec<_> = members.iter().map(|&i| &pads[i]).collect();
        let (regions, reached) = if let Some(found) = use_template(memo, stock, &foreign, &placements, &group, canceled) {
            found
        } else {
            check_cancel(canceled)?;
            let gaps = group.iter().map(|pad| pad.gap.clone()).collect();
            let bodies: Vec<_> = group.iter().map(|pad| pad.body.clone()).collect();
            let candidates = spoke_candidates(group.iter().map(|pad| &pad.pad.spokes));
            cuts::thermal_gaps(Some(stock), &foreign, gaps, &bodies, candidates, canceled)?
        };
        cuts.extend(regions);
        for (&pad, count) in members.iter().zip(reached) {
            spokes[pad] = count;
        }
    }
    let mut shapes = foreign.shapes;
    shapes.extend(cuts);
    Ok((Cuts::new(shapes), spokes))
}

/// A qualifying spoke piece is part of the fill and touches its pad. Dropping whole islands
/// cannot break that piece unless a dropped island touched the pad. Keep the memoized counts
/// for all other pads. For affected pads the retained copper is already cleared of foreign
/// material; clip each direction to it and use the same continuous pad-to-outside-gaps test.
/// `retained` is each kept island with the objects that touch it.
pub(super) fn recount_retained_spokes(
    thermals: &[Thermal],
    pad_indices: &[usize],
    counts: &mut [usize],
    removed: &BTreeSet<usize>,
    retained: &[(&Regions, &[usize])],
    workers: usize,
    canceled: Option<&AtomicBool>,
) -> Result<(), String> {
    let gaps = std::sync::OnceLock::new();
    let pending: Vec<_> = thermals.iter().zip(pad_indices).enumerate().filter(|(i, (_, index))| counts[*i] != 0 && removed.contains(index)).collect();
    let results = batch::ordered(&pending, workers, |&(_, (thermal, index))| {
        check_cancel(canceled)?;
        let islands: Vec<_> = retained.iter().filter(|(_, contacts)| contacts.contains(index)).map(|(region, _)| *region).collect();
        if islands.is_empty() {
            return Ok(0);
        }
        let gaps = gaps.get_or_init(|| Cuts::new(thermals.iter().map(|pad| pad.gap.clone()).collect()));
        retained_spokes(thermal, &islands, gaps, canceled)
    });
    for ((i, _), result) in pending.into_iter().zip(results) {
        counts[i] = result?;
    }
    Ok(())
}

/// Count each direction at most once, even if its candidate reaches more than one island.
fn retained_spokes(thermal: &Thermal, islands: &[&Regions], gaps: &Cuts, canceled: Option<&AtomicBool>) -> Result<usize, String> {
    let mut count = 0;
    for spoke in thermal.pad.spokes.regions() {
        check_cancel(canceled)?;
        let spoke = spoke?;
        let bounds = spoke.bounds_nm().ok_or("A thermal spoke has no material.")?;
        for island in islands {
            check_cancel(canceled)?;
            if island.may_intersect_box(bounds).map_err(|e| e.to_string())?
                && cuts::reaches(&clip(&spoke, island, Operation::Intersection)?, &thermal.body, gaps, canceled)?
            {
                count += 1;
                break;
            }
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// A round pad 0.36 mm across.
    fn object(x: i64, y: i64) -> Object {
        let at = point(x, y);
        shaped(at, Contour::capsule(at, at, 180_000.5))
    }

    /// A rectangular pad of the given size centered at `at`.
    fn rectangle([x, y]: [i64; 2], [width, height]: [i64; 2]) -> Object {
        let (w, h) = (width / 2, height / 2);
        shaped(point(x, y), Contour::quadrilateral([point(x - w, y - h), point(x + w, y - h), point(x + w, y + h), point(x - w, y + h)]))
    }

    /// A pad with this contour and no net, layers or clearance of its own.
    fn shaped(at: Point, contour: Contour) -> Object {
        Object {
            name: String::new(),
            kind: crate::board::clearance::ObjectKind::Pad,
            contour,
            layers: Vec::new(),
            intended_nets: Vec::new(),
            at,
            island: 0,
            net: None,
            local_clearance_nm: 0,
            mechanical: false,
        }
    }

    #[test]
    fn moved_copper_reuses_other_neighborhoods_and_matches_absolute_recalculation() {
        let stock = Regions::polygon(&[[0, 0], [14_000_000, 0], [14_000_000, 8_000_000], [0, 8_000_000]]).unwrap();
        let pads = [object(2_200_000, 3_000_000), object(3_700_000, 3_000_000), object(9_200_000, 3_000_000), object(10_700_000, 3_000_000)];
        let make_track = |x, y| Contour::capsule(point(x, y), point(x, y + 610_000), 90_000.5);
        let memo = Memo::default();
        let run = |moved: i64| {
            let tracks = [make_track(2_830_000, 2_730_000 + moved), make_track(9_830_000, 2_730_000)];
            let (width, gap, margin) = (260_001, 300_000, 120_002);
            let keepouts = tracks.iter().map(|track| Keepout::physical(track, margin, &memo).unwrap()).collect();
            let thermals: Vec<_> = pads.iter().map(|pad| Thermal::new(pad, width, gap, 0, &memo).unwrap()).collect();
            let (found, counts) = thermal_cuts(&stock, keepouts, &thermals, &memo, None).unwrap();
            let actual = found.subtract(stock.clone(), None).unwrap();

            // Compare against one absolute calculation with every gap, spoke and track.
            let raw_gaps = pads.iter().map(|p| region(&p.contour, gap + CLEARANCE_RESERVE_NM).unwrap()).collect();
            let raw_bodies: Vec<_> = pads.iter().map(|p| region(&p.contour, 0).unwrap()).collect();
            let raw_spokes: Vec<_> = pads.iter().map(|p| Spokes::new(p, width, gap, 0)).collect();
            let foreign = Cuts::new(tracks.iter().map(|t| region(t, margin).unwrap()).collect());
            let (mut expected_cuts, expected_counts) =
                cuts::thermal_gaps(Some(&stock), &foreign, raw_gaps, &raw_bodies, spoke_candidates(&raw_spokes), None).unwrap();
            assert_eq!(counts, expected_counts);
            expected_cuts.extend(foreign.shapes);
            let expected = Cuts::new(expected_cuts).subtract(stock.clone(), None).unwrap();
            assert_eq!(actual.region_count(), expected.region_count());
            assert!((actual.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 10.);
            for (a, b) in [(&actual, &expected), (&expected, &actual)] {
                assert!(clip(a, b, Operation::Difference).unwrap().is_empty());
            }
            actual
        };

        let before = run(0);
        let original = {
            let entries = memo.profiles();
            assert_eq!(entries.thermals.len(), 1);
            assert_eq!(entries.thermals.first_key_value().unwrap().0.pads.len(), 2);
            entries.thermals.first_key_value().unwrap().1.clone()
        };
        let after = run(700_000);
        assert_eq!(memo.profiles().thermals.len(), 2);
        assert!(memo.profiles().thermals.values().any(|profile| Arc::ptr_eq(profile, &original)));
        let probe = [2_830_000, 3_025_000];
        assert_eq!(before.contains(probe).unwrap(), Some(false));
        assert_eq!(after.contains(probe).unwrap(), Some(true));
    }

    /// Count the spokes of one round pad at (5, 5) mm hemmed in by the given foreign
    /// capsules, through the reusable local path (twice, the second time from the memo)
    /// and through the absolute path. All three counts must agree.
    fn hemmed_spokes(blocks: &[(Point, Point, f64)]) -> usize {
        hemmed_spokes_at(0, blocks)
    }

    /// [`hemmed_spokes`] with the spokes turned by `angle_mdeg` around the pad center.
    fn hemmed_spokes_at(angle_mdeg: u32, blocks: &[(Point, Point, f64)]) -> usize {
        let stock = Regions::polygon(&[[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]]).unwrap();
        let pad = object(5_000_000, 5_000_000);
        let (width, gap) = (260_001, 300_000);
        let contours: Vec<_> = blocks.iter().map(|&(a, b, radius)| Contour::capsule(a, b, radius)).collect();
        let memo = Memo::default();
        let local = || {
            let keepouts = contours.iter().map(|contour| Keepout::physical(contour, 0, &memo).unwrap()).collect();
            let thermal = Thermal::new(&pad, width, gap, angle_mdeg, &memo).unwrap();
            thermal_cuts(&stock, keepouts, &[thermal], &memo, None).unwrap().1
        };
        let first = local();
        assert_eq!(memo.profiles().thermals.len(), 1, "the local path must have been used");
        assert_eq!(local(), first);
        let foreign = Cuts::new(contours.iter().map(|contour| region(contour, 0).unwrap()).collect());
        let gaps = vec![region(&pad.contour, gap + CLEARANCE_RESERVE_NM).unwrap()];
        let bodies = [region(&pad.contour, 0).unwrap()];
        let spokes = [Spokes::new(&pad, width, gap, angle_mdeg)];
        let (_, absolute) = cuts::thermal_gaps(Some(&stock), &foreign, gaps, &bodies, spoke_candidates(&spokes), None).unwrap();
        assert_eq!(absolute, first);
        assert_eq!(first.len(), 1);
        first[0]
    }

    #[test]
    fn only_spokes_that_reach_the_fill_from_the_pad_are_counted() {
        let p = |x_mm: f64, y_mm: f64| point((x_mm * 1e6) as i64, (y_mm * 1e6) as i64);
        // Each block clears one spoke's whole length beyond the gap without touching the pad.
        let east = (p(5.75, 4.4), p(5.75, 5.6), 300_000.);
        let north = (p(4.4, 5.75), p(5.6, 5.75), 300_000.);
        let south = (p(4.4, 4.25), p(5.6, 4.25), 300_000.);
        assert_eq!(hemmed_spokes(&[]), 4);
        assert_eq!(hemmed_spokes(&[east, north]), 2);
        assert_eq!(hemmed_spokes(&[east, north, south]), 1);
        // A thin cut across the west spoke inside the gap leaves a stub outside the gap.
        // The fill keeps that stub, but it no longer joins the pad, so it is not counted.
        let severed = (p(4.65, 4.4), p(4.65, 5.6), 50_000.);
        assert_eq!(hemmed_spokes(&[east, north, south, severed]), 0);
    }

    #[test]
    fn turned_spokes_are_counted_alike_on_the_local_and_absolute_paths() {
        assert_eq!(hemmed_spokes_at(45_000, &[]), 4);
    }

    /// Fill a 10 x 6 mm plane around pads, each with its spoke angle, with a 0.5 mm gap and
    /// 0.3 mm spokes. Returns the copper and each pad's spoke count, after checking that the
    /// reusable local path and the absolute path agree on both.
    fn relieved(pads: &[(Object, u32)]) -> (Regions, Vec<usize>) {
        let stock = Regions::polygon(&[[0, 0], [10_000_000, 0], [10_000_000, 6_000_000], [0, 6_000_000]]).unwrap();
        let memo = Memo::default();
        let thermals: Vec<_> = pads.iter().map(|(pad, angle)| Thermal::new(pad, 300_000, 500_000, *angle, &memo).unwrap()).collect();
        let (found, counts) = thermal_cuts(&stock, Vec::new(), &thermals, &memo, None).unwrap();
        assert_eq!(memo.profiles().thermals.len(), 1, "one neighborhood, through the local path");
        let actual = found.subtract(stock.clone(), None).unwrap();

        let gaps = thermals.iter().map(|pad| pad.gap.clone()).collect();
        let bodies: Vec<_> = thermals.iter().map(|pad| pad.body.clone()).collect();
        let candidates = spoke_candidates(thermals.iter().map(|pad| &pad.pad.spokes));
        let (cuts, absolute) = cuts::thermal_gaps(Some(&stock), &Cuts::new(Vec::new()), gaps, &bodies, candidates, None).unwrap();
        assert_eq!(absolute, counts);
        let expected = Cuts::new(cuts).subtract(stock, None).unwrap();
        assert!((actual.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 10.);
        (actual, counts)
    }

    /// The two pads of #1966: the right pad's west spoke is long enough to cross the fill into
    /// the left pad's gap (first spacing) or to reach that pad (second spacing).
    #[test]
    fn a_spoke_stops_where_it_enters_another_pads_gap() {
        for x in [6_500_000, 6_200_000] {
            let left = rectangle([3_500_000, 3_000_000], [1_000_000, 1_000_000]);
            let right = rectangle([x, 3_000_000], [1_600_000, 800_000]);
            let own = Spokes::new(&left, 300_000, 500_000, 45_000).regions().map(Result::unwrap);
            let gap = region(&left.contour, 500_000).unwrap();
            let (copper, counts) = relieved(&[(left, 45_000), (right, 0)]);
            assert_eq!(copper.contains([4_250_000, 3_000_000]).unwrap(), Some(false), "copper beside the left pad at {x}");
            let stray = clip(&clip(&copper, &gap, Operation::Intersection).unwrap(), &Regions::union_all(&own).unwrap(), Operation::Difference);
            let stray = stray.unwrap();
            assert!(stray.is_empty() || stray.area().unwrap().value_nm2 < 1_000., "only the left pad's own spokes cross its gap at {x}");
            assert_eq!(copper.contains([x - 1_050_000, 3_000_000]).unwrap(), Some(true), "the right pad keeps its west spoke at {x}");
            assert_eq!(counts, [4, 4]);
        }
    }

    /// The gaps of a fine-pitch row overlap. Each pad keeps full-width spokes along the row's
    /// sides, while no spoke runs through the neighbors to the copper beyond the row.
    #[test]
    fn overlapping_gaps_keep_full_width_spokes_but_none_through_the_next_pad() {
        let xs = [4_500_000, 5_000_000, 5_500_000];
        let (copper, counts) = relieved(&xs.map(|x| (rectangle([x, 3_000_000], [300_000, 1_000_000]), 0)));
        assert_eq!(counts, [3, 2, 3]);
        for x in xs {
            for (dx, y) in [(-140_000, 3_750_000), (140_000, 3_750_000), (-140_000, 2_250_000), (140_000, 2_250_000)] {
                assert_eq!(copper.contains([x + dx, y]).unwrap(), Some(true), "spoke of the pad at {x}");
            }
        }
        for x in [4_750_000, 5_250_000] {
            assert_eq!(copper.contains([x, 3_000_000]).unwrap(), Some(false), "copper between the pads at {x}");
        }
    }

    /// The cut follows the round gap of a round pad: the right pad's west spoke would otherwise
    /// end 0.34 mm inside it.
    #[test]
    fn a_spoke_stops_at_a_round_gap() {
        let (copper, counts) = relieved(&[(object(4_250_000, 3_000_000), 45_000), (object(5_750_000, 3_000_000), 0)]);
        assert_eq!(counts, [4, 4]);
        assert_eq!(copper.contains([4_800_000, 3_000_000]).unwrap(), Some(false), "inside the left pad's gap");
        assert_eq!(copper.contains([5_200_000, 3_000_000]).unwrap(), Some(true), "inside the right pad's own gap");
    }

    /// Pads whose copper meets keep the spokes that leave their own gap: two in the same place
    /// share one gap, two side by side block each other, and one flush inside a larger pad
    /// reaches the fill only over the shared edge.
    #[test]
    fn touching_pads_keep_their_outward_spokes() {
        let pad = |x, side| (rectangle([x, 3_000_000], [side, side]), 0);
        // Each layout with its spoke counts, then points in the gaps where a spoke runs and where none does.
        for (pads, counts, spokes, clear) in [
            (
                [pad(5_000_000, 1_000_000), pad(5_000_000, 1_000_000)],
                [4, 4],
                [[5_000_000, 3_750_000], [4_250_000, 3_000_000], [5_750_000, 3_000_000]],
                [5_400_000, 3_750_000],
            ),
            (
                [pad(4_500_000, 1_000_000), pad(5_500_000, 1_000_000)],
                [3, 3],
                [[4_500_000, 3_750_000], [5_500_000, 3_750_000], [3_750_000, 3_000_000]],
                [5_000_000, 3_750_000],
            ),
            (
                [pad(5_000_000, 2_000_000), pad(5_700_000, 600_000)],
                [4, 1],
                [[5_000_000, 4_250_000], [3_750_000, 3_000_000], [6_250_000, 3_000_000]],
                [5_700_000, 4_250_000],
            ),
        ] {
            let (copper, found) = relieved(&pads);
            assert_eq!(found, counts);
            for at in spokes {
                assert_eq!(copper.contains(at).unwrap(), Some(true), "a spoke at {at:?}");
            }
            assert_eq!(copper.contains(clear).unwrap(), Some(false), "no copper at {clear:?}");
        }
    }

    #[test]
    fn removing_one_landing_island_keeps_only_the_retained_spoke_direction() {
        let thermal = Thermal::new(&object(5_000_000, 5_000_000), 260_001, 300_000, 0, &Memo::default()).unwrap();
        let gaps = Cuts::new(vec![thermal.gap.clone()]);
        let strip = |x0, y0, x1, y1| Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap();
        let west = strip(3_500_000, 4_960_000, 4_900_000, 5_040_000);
        let east = strip(5_050_000, 5_030_000, 6_500_000, 5_080_000);
        let second_east = strip(5_050_000, 4_920_000, 6_500_000, 4_970_000);
        assert_eq!(retained_spokes(&thermal, &[&west, &east, &second_east], &gaps, None).unwrap(), 2);

        // A pad can touch both the dropped and retained material. Discard the west
        // direction, but count the two retained pieces of the east direction only once.
        let retained = [(&east, [7].as_slice()), (&second_east, [7].as_slice())];
        let mut counts = [2];
        recount_retained_spokes(&[thermal], &[7], &mut counts, &BTreeSet::from([7]), &retained, 1, None).unwrap();
        assert_eq!(counts, [1]);
    }
}
