//! Reusable clearance profiles and independent thermal neighborhoods.
use super::{cuts, dead_ends, *};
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
        let Self { length, width, .. } = self;
        let lo = width / 2;
        let hi = width - lo;
        let shapes = [
            [[-lo, -lo], [length, -lo], [length, hi], [-lo, hi]],
            [[-length, -lo], [hi, -lo], [hi, hi], [-length, hi]],
            [[-lo, -lo], [hi, -lo], [hi, length], [-lo, length]],
            [[-lo, -length], [hi, -length], [hi, hi], [-lo, hi]],
        ];
        shapes.map(|points| Regions::polygon(&self.placed(points)).map_err(|e| e.to_string()))
    }

    /// Turn points around the pad center by the spoke angle and move them to the pad.
    fn placed(self, points: [[i64; 2]; 4]) -> [[i64; 2]; 4] {
        let Self { at: [x, y], angle_mdeg, .. } = self;
        if angle_mdeg == 0 {
            return points.map(|[dx, dy]| [x + dx, y + dy]);
        }
        let (sin, cos) = (f64::from(angle_mdeg) / 1000.).to_radians().sin_cos();
        points.map(|[dx, dy]| {
            let (dx, dy) = (dx as f64, dy as f64);
            [x + (cos * dx + sin * dy).round() as i64, y + (cos * dy - sin * dx).round() as i64]
        })
    }

    /// A rectangle along the spoke in this direction, in the order of [`Self::regions`]. It
    /// starts `from` past the crossing spokes' edge, ends `beyond` past the spoke's end and is
    /// `beside` wider on both sides.
    fn arm(self, direction: usize, from: i64, beyond: i64, beside: i64) -> Result<Regions, String> {
        let half = self.half();
        self.along(direction, [half + from, self.length + beyond], half + beside)
    }

    /// Half the spoke's width, rounded up.
    fn half(self) -> i64 {
        self.width - self.width / 2
    }

    /// A rectangle between two distances from the pad center in one direction.
    fn along(self, direction: usize, [near, far]: [i64; 2], half: i64) -> Result<Regions, String> {
        let points = match direction {
            0 => [[near, -half], [far, -half], [far, half], [near, half]],
            1 => [[-far, -half], [-near, -half], [-near, half], [-far, half]],
            2 => [[-half, near], [half, near], [half, far], [-half, far]],
            _ => [[-half, -far], [half, -far], [half, -near], [-half, -near]],
        };
        Regions::polygon(&self.placed(points)).map_err(|e| e.to_string())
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

    /// The pad's own copper.
    pub(super) fn body(&self) -> &Regions {
        &self.body
    }

    /// The pad's relief gap, its own copper included.
    pub(super) fn gap(&self) -> &Regions {
        &self.gap
    }

    /// The square in which the pad's four spokes cross, `beyond` larger on every side. A wide
    /// spoke makes it larger than the pad.
    pub(super) fn crossing(&self, beyond: i64) -> Result<Regions, String> {
        let half = self.pad.spokes.half() + beyond;
        self.pad.spokes.along(0, [-half, half], half)
    }

    /// See [`Spokes::arm`].
    pub(super) fn arm(&self, direction: usize, from: i64, beyond: i64, beside: i64) -> Result<Regions, String> {
        self.pad.spokes.arm(direction, from, beyond, beside)
    }

    /// The first `depth` of a spoke, `from` past the crossing spokes' edge.
    pub(super) fn root(&self, direction: usize, from: i64, depth: i64) -> Result<Regions, String> {
        let spokes = self.pad.spokes;
        let near = spokes.half() + from;
        spokes.along(direction, [near, near + depth], spokes.half())
    }

    /// Envelope of a spoke up to `depth` past its pad's gap, and `depth` to both sides. A turned
    /// spoke uses the envelope of all four.
    pub(super) fn landing(&self, direction: usize, depth: i64) -> [f64; 4] {
        let spokes = self.pad.spokes;
        let depth = depth as f64;
        if spokes.angle_mdeg != 0 {
            let [x0, y0, x1, y1] = self.bounds;
            return [x0 - depth, y0 - depth, x1 + depth, y1 + depth];
        }
        let [x, y] = spokes.at.map(|value| value as f64);
        let beside = spokes.half() as f64 + depth;
        // The gap lies within the thermal's bounds, but only its own edge says where fill starts.
        let [x0, y0, x1, y1] = self.gap.bounds_nm().unwrap_or(self.bounds);
        match direction {
            0 => [x, y - beside, x1 + depth, y + beside],
            1 => [x0 - depth, y - beside, x, y + beside],
            2 => [x - beside, y, x + beside, y1 + depth],
            _ => [x - beside, y0 - depth, x + beside, y],
        }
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

/// The spokes that join the fill, per pad in the order given to [`thermal_cuts`].
pub(super) struct Joined {
    /// How many spokes join the fill.
    pub(super) counts: Vec<usize>,
    /// The directions, in the order of [`Spokes::regions`], that never count again.
    dead: Vec<[bool; 4]>,
}

/// Partition thermals using the envelope of each complete gap and all its spokes.
/// A spoke can only change its component's gaps. A bounded interior component can
/// therefore use its local profile even when the rest of the plane changes.
///
/// Spokes that [`dead_ends::find`] reports as stubs are left out, and only their component is
/// calculated again, in board coordinates: a stub depends on copper beyond the component's own
/// bounds, which a reusable local profile does not hold.
///
/// Also returns, in the order of `pads`, which spokes join the fill before pruning. A dead end
/// never counts, also when it stays for other copper of the net.
/// The local and absolute paths count with the same rule, so reuse never changes a count.
pub(super) fn thermal_cuts(
    stock: &Regions,
    keepouts: Vec<Keepout>,
    pads: &[Thermal],
    rules: &dead_ends::Rules<'_>,
    memo: &Memo,
    workers: usize,
    canceled: Option<&AtomicBool>,
) -> Result<(Cuts, Joined), String> {
    let (foreign, placements): (Vec<_>, Vec<_>) =
        keepouts.into_iter().filter(|keepout| !keepout.region.is_empty()).map(|keepout| (keepout.region, keepout.placement)).unzip();
    let foreign = Cuts::new(foreign);
    let bounds: Vec<_> = pads.iter().map(|pad| pad.bounds).collect();
    let tree = Tree::new(bounds.clone());
    let ids: Vec<_> = (0..pads.len()).collect();
    let mut cuts = Vec::new();
    let mut spokes = vec![0; pads.len()];
    let components = cuts::components(&tree, &bounds, &ids, canceled)?;
    for members in &components {
        check_cancel(canceled)?;
        let group: Vec<_> = members.iter().map(|&i| &pads[i]).collect();
        let (regions, reached) = if let Some(found) = use_template(memo, stock, &foreign, &placements, &group, canceled) {
            found
        } else {
            check_cancel(canceled)?;
            absolute_gaps(stock, &foreign, &group, |_, _| true, canceled)?
        };
        cuts.push(regions);
        for (&pad, count) in members.iter().zip(reached) {
            spokes[pad] = count;
        }
    }
    let shapes = foreign.shapes.iter().chain(cuts.iter().flatten()).cloned().collect();
    let all = Cuts::new(shapes);
    let dead = dead_ends::find(stock, &all, foreign.shapes.len(), pads, rules, workers, canceled)?;
    if dead.is_empty() {
        return Ok((all, Joined { counts: spokes, dead: vec![[false; 4]; pads.len()] }));
    }
    let mut ended = vec![[false; 4]; pads.len()];
    let mut omitted = vec![[false; 4]; pads.len()];
    for end in &dead {
        ended[end.pad][end.direction] = true;
        omitted[end.pad][end.direction] = end.omit;
    }
    for (members, regions) in components.iter().zip(&mut cuts) {
        if members.iter().any(|&pad| ended[pad].contains(&true)) {
            check_cancel(canceled)?;
            let group: Vec<_> = members.iter().map(|&i| &pads[i]).collect();
            let (without, reached) = absolute_gaps(stock, &foreign, &group, |index, direction| !omitted[members[index]][direction], canceled)?;
            *regions = without;
            // A spoke's count does not depend on the other spokes, so leaving the kept stubs out
            // of a second calculation counts exactly the others.
            let reached = if members.iter().any(|&pad| ended[pad] != omitted[pad]) {
                absolute_gaps(stock, &foreign, &group, |index, direction| !ended[members[index]][direction], canceled)?.1
            } else {
                reached
            };
            for (&pad, count) in members.iter().zip(reached) {
                spokes[pad] = count;
            }
        }
    }
    let mut shapes = foreign.shapes;
    shapes.extend(cuts.into_iter().flatten());
    Ok((Cuts::new(shapes), Joined { counts: spokes, dead: ended }))
}

/// Calculate one neighborhood in board coordinates with the spokes that `draw` accepts, given
/// the pad's index in `group` and the direction in the order of [`Spokes::regions`].
fn absolute_gaps(
    stock: &Regions,
    foreign: &Cuts,
    group: &[&Thermal],
    draw: impl Fn(usize, usize) -> bool,
    canceled: Option<&AtomicBool>,
) -> Result<(Vec<Regions>, Vec<usize>), String> {
    let gaps = group.iter().map(|pad| pad.gap.clone()).collect();
    let bodies: Vec<_> = group.iter().map(|pad| pad.body.clone()).collect();
    let candidates = spoke_candidates(group.iter().map(|pad| &pad.pad.spokes));
    // Every pad has four candidates in direction order.
    let candidates = candidates.enumerate().filter(|(index, (pad, _))| draw(*pad, index % 4)).map(|(_, candidate)| candidate);
    cuts::thermal_gaps(Some(stock), foreign, gaps, &bodies, candidates, canceled)
}

/// A qualifying spoke piece is part of the fill and touches its pad. Dropping whole islands
/// cannot break that piece unless a dropped island touched the pad. Keep the memoized counts
/// for all other pads. For affected pads the retained copper is already cleared of foreign
/// material; clip each direction to it and use the same continuous pad-to-outside-gaps test.
/// `retained` is each kept island with the objects that touch it. A dead end stays
/// uncounted.
pub(super) fn recount_retained_spokes(
    thermals: &[Thermal],
    pad_indices: &[usize],
    joined: &mut Joined,
    removed: &BTreeSet<usize>,
    retained: &[(&Regions, &[usize])],
    workers: usize,
    canceled: Option<&AtomicBool>,
) -> Result<(), String> {
    let gaps = std::sync::OnceLock::new();
    let pending: Vec<_> =
        thermals.iter().zip(pad_indices).enumerate().filter(|(i, (_, index))| joined.counts[*i] != 0 && removed.contains(index)).collect();
    let results = batch::ordered(&pending, workers, |&(i, (thermal, index))| {
        check_cancel(canceled)?;
        let islands: Vec<_> = retained.iter().filter(|(_, contacts)| contacts.contains(index)).map(|(region, _)| *region).collect();
        if islands.is_empty() {
            return Ok(0);
        }
        let gaps = gaps.get_or_init(|| Cuts::new(thermals.iter().map(|pad| pad.gap.clone()).collect()));
        retained_spokes(thermal, joined.dead[i], &islands, gaps, canceled)
    });
    for ((i, _), result) in pending.into_iter().zip(results) {
        joined.counts[i] = result?;
    }
    Ok(())
}

/// Count each direction at most once, even if its candidate reaches more than one island.
fn retained_spokes(thermal: &Thermal, dead: [bool; 4], islands: &[&Regions], gaps: &Cuts, canceled: Option<&AtomicBool>) -> Result<usize, String> {
    let mut count = 0;
    for (spoke, _) in thermal.pad.spokes.regions().into_iter().zip(dead).filter(|(_, dead)| !dead) {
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

    /// A pour without a minimum width or other copper of its net.
    const PLAIN: dead_ends::Rules<'static> = dead_ends::Rules { min_width_nm: 0, own: &[] };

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
            let (found, counts) = thermal_cuts(&stock, keepouts, &thermals, &PLAIN, &memo, 1, None).unwrap();
            let counts = counts.counts;
            let actual = found.subtract(stock.clone(), None).unwrap();

            // Compare against one absolute calculation with every gap, spoke and track. The first
            // position of the tracks cuts off the spokes that meet them, which both leave out.
            let foreign = Cuts::new(tracks.iter().map(|t| region(t, margin).unwrap()).collect());
            let group: Vec<_> = thermals.iter().collect();
            let (drawn, _) = absolute_gaps(&stock, &foreign, &group, |_, _| true, None).unwrap();
            let all = Cuts::new(foreign.shapes.iter().chain(&drawn).cloned().collect());
            let dead = dead_ends::find(&stock, &all, foreign.shapes.len(), &thermals, &PLAIN, 1, None).unwrap();
            assert_eq!(dead.len(), if moved == 0 { 2 } else { 1 });
            let drawn = |pad, direction| !dead.iter().any(|end| (end.pad, end.direction) == (pad, direction));
            let (mut expected_cuts, expected_counts) = absolute_gaps(&stock, &foreign, &group, drawn, None).unwrap();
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
            thermal_cuts(&stock, keepouts, &[thermal], &PLAIN, &memo, 1, None).unwrap().1.counts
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
        let (found, counts) = thermal_cuts(&stock, Vec::new(), &thermals, &PLAIN, &memo, 1, None).unwrap();
        let counts = counts.counts;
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

    /// Pour a 10 x 10 mm plane around one 0.8 mm square pad at (5.8, 5) mm and trim it to the
    /// minimum width. `own` is other copper of the net. Returns the prepared pad, the trimmed
    /// copper and the spokes that join the fill, before the count is repeated on that copper.
    fn poured(
        gap: i64,
        width: i64,
        angle_mdeg: u32,
        min_width_nm: i64,
        foreign: Vec<Keepout>,
        own: &[&Object],
    ) -> ([Thermal; 1], Vec<Regions>, Joined) {
        let stock = Regions::polygon(&[[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]]).unwrap();
        let memo = Memo::default();
        let pad = rectangle([5_800_000, 5_000_000], [800_000, 800_000]);
        let thermals = [Thermal::new(&pad, width, gap, angle_mdeg, &memo).unwrap()];
        let rules = dead_ends::Rules { min_width_nm, own };
        let (cuts, joined) = thermal_cuts(&stock, foreign, &thermals, &rules, &memo, 1, None).unwrap();
        let (copper, _) = open_to_width(&cuts.subtract(stock, None).unwrap(), min_width_nm, None).unwrap();
        (thermals, copper, joined)
    }

    /// The clearances of foreign copper that keeps 0.2 mm away.
    fn clearances(foreign: &[Contour]) -> Vec<Keepout> {
        let memo = Memo::default();
        foreign.iter().map(|contour| Keepout::physical(contour, 200_002, &memo).unwrap()).collect()
    }

    /// [`poured`] with foreign copper at 0.2 mm clearance. Returns the copper and the pad's
    /// spoke count, both after the trim.
    fn trimmed(gap: i64, width: i64, angle_mdeg: u32, min_width_nm: i64, foreign: &[Contour], own: &[&Object]) -> (Vec<Regions>, usize) {
        let (thermals, copper, mut joined) = poured(gap, width, angle_mdeg, min_width_nm, clearances(foreign), own);
        let retained: Vec<_> = copper.iter().map(|region| (region, [0].as_slice())).collect();
        recount_retained_spokes(&thermals, &[0], &mut joined, &BTreeSet::from([0]), &retained, 1, None).unwrap();
        (copper, joined.counts[0])
    }

    /// The other pad of an 0603 part, on another net.
    fn neighbor() -> Contour {
        rectangle([4_200_000, 5_000_000], [800_000, 800_000]).contour
    }

    /// Tracks of the neighbor's net that block the spokes above and below the pad.
    fn hemming_tracks() -> [Contour; 2] {
        [6_100_000, 3_900_000].map(|y| Contour::capsule(point(4_200_000, y), point(6_600_000, y), 100_000.))
    }

    fn holds(copper: &[Regions], at: [i64; 2]) -> bool {
        copper.iter().any(|region| region.contains(at).unwrap() == Some(true))
    }

    /// A spoke toward another net's pad stays only where it joins the fill (#2098). At a 0.6 mm
    /// gap the neighbor's clearance cuts it off inside the gap. At 0.5 mm it leaves the gap, and
    /// the trim removes the 0.1 mm of copper beside it.
    #[test]
    fn a_spoke_that_ends_at_another_nets_pad_is_left_out() {
        let in_stub = [5_200_000, 5_000_000];
        for (gap, width, min_width, joins) in [
            (500_000, 500_000, 250_000, false),
            (500_000, 300_000, 250_000, false),
            (500_000, 500_000, 150_000, false),
            (600_000, 500_000, 250_000, false),
            (600_000, 500_000, 0, false),
            (700_000, 500_000, 250_000, false),
            (500_000, 500_000, 0, true),
            (400_000, 300_000, 150_000, true),
        ] {
            let case = format!("gap {gap}, spoke {width}, minimum width {min_width}");
            let (copper, count) = trimmed(gap, width, 0, min_width, &[neighbor()], &[]);
            assert_eq!(holds(&copper, in_stub), joins, "{case}");
            assert_eq!(count, 3 + usize::from(joins), "{case}");
            for at in [[6_400_000, 5_000_000], [5_800_000, 5_600_000], [5_800_000, 4_400_000]] {
                assert!(holds(&copper, at), "open spoke at {at:?}: {case}");
            }
        }
    }

    /// A stub never makes up for a missing spoke: with the spokes above and below blocked, one
    /// remains at every gap.
    #[test]
    fn a_dead_end_is_not_counted_as_a_connecting_spoke() {
        let [north, south] = hemming_tracks();
        for gap in [500_000, 600_000] {
            let (copper, count) = trimmed(gap, 500_000, 0, 250_000, &[neighbor(), north.clone(), south.clone()], &[]);
            assert_eq!(count, 1, "gap {gap}");
            assert!(holds(&copper, [6_400_000, 5_000_000]), "the open spoke stays at gap {gap}");
            for at in [[5_200_000, 5_000_000], [5_800_000, 5_550_000], [5_800_000, 4_450_000]] {
                assert!(!holds(&copper, at), "no stub at {at:?}, gap {gap}");
            }
        }
    }

    /// Turned spokes follow the same rule: all four end at foreign copper, so the pad gets no
    /// copper from the pour at all.
    #[test]
    fn a_pad_whose_turned_spokes_all_end_gets_no_copper() {
        let at = |dx: i64, dy: i64| point(5_800_000 + dx, 5_000_000 + dy);
        let ring = [at(0, 1_600_000), at(1_600_000, 0), at(0, -1_600_000), at(-1_600_000, 0)];
        let walls: Vec<_> = (0..4).map(|i| Contour::capsule(ring[i], ring[(i + 1) % 4], 100_000.)).collect();
        assert_eq!(trimmed(500_000, 300_000, 45_000, 250_000, &[], &[]).1, 4);
        let (copper, count) = trimmed(500_000, 300_000, 45_000, 250_000, &walls, &[]);
        assert_eq!(count, 0);
        for [dx, dy] in [[0, 0], [500_000, 500_000], [-500_000, 500_000], [500_000, -500_000], [-500_000, -500_000]] {
            assert!(!holds(&copper, [5_800_000 + dx, 5_000_000 + dy]), "no copper at {dx}, {dy}");
        }
    }

    /// A via of the same net that only the stub joins to the pad keeps its copper, but the stub
    /// is still not a way into the fill. A track that meets the pad itself needs no stub.
    #[test]
    fn a_stub_that_other_copper_of_the_net_needs_is_kept_but_not_counted() {
        let [north, south] = hemming_tracks();
        let foreign = [neighbor(), north, south];
        let via = object(5_150_000, 5_000_000);
        let (copper, count) = trimmed(500_000, 500_000, 0, 250_000, &foreign, &[&via]);
        assert!(holds(&copper, [5_300_000, 5_200_000]));
        assert_eq!(count, 1);
        let track = Object { contour: Contour::capsule(point(5_150_000, 5_000_000), point(5_800_000, 5_000_000), 100_000.), ..via };
        let (copper, count) = trimmed(500_000, 500_000, 0, 250_000, &foreign, &[&track]);
        assert!(!holds(&copper, [5_300_000, 5_200_000]));
        assert_eq!(count, 1);
    }

    /// When the only real spoke is lost after the cuts, a kept stub does not take its place in
    /// the repeated count.
    #[test]
    fn a_kept_stub_does_not_replace_a_spoke_that_is_lost_later() {
        let [north, south] = hemming_tracks();
        let via = object(5_150_000, 5_000_000);
        let (thermals, copper, mut joined) = poured(500_000, 500_000, 0, 250_000, clearances(&[neighbor(), north, south]), &[&via]);
        assert_eq!(joined.counts, [1]);
        let west = Regions::polygon(&[[0, 0], [5_800_000, 0], [5_800_000, 10_000_000], [0, 10_000_000]]).unwrap();
        let west: Vec<_> = copper.iter().map(|region| clip(region, &west, Operation::Intersection).unwrap()).collect();
        assert!(holds(&west, [5_300_000, 5_200_000]), "the stub is still there");
        let retained: Vec<_> = west.iter().map(|region| (region, [0].as_slice())).collect();
        recount_retained_spokes(&thermals, &[0], &mut joined, &BTreeSet::from([0]), &retained, 1, None).unwrap();
        assert_eq!(joined.counts, [0]);
    }

    /// A spoke may lead into a passage between two foreign tracks that is longer than the
    /// examined surroundings. It joins the fill if the passage is at least the minimum width.
    #[test]
    fn a_spoke_through_a_passage_stays_if_the_passage_is_wide_enough() {
        for (passage, joins) in [(320_000, true), (200_000, false)] {
            let offset = passage / 2 + 200_002 + 100_000;
            let walls = [5_000_000 - offset, 5_000_000 + offset].map(|y| Contour::capsule(point(3_400_000, y), point(4_900_000, y), 100_000.));
            let (copper, count) = trimmed(500_000, 300_000, 0, 250_000, &walls, &[]);
            assert_eq!(count, 3 + usize::from(joins), "passage {passage}");
            for x in [5_200_000, 4_000_000] {
                assert_eq!(holds(&copper, [x, 5_000_000]), joins, "copper at {x}, passage {passage}");
            }
        }
    }

    /// A foreign pour around this one blocks a spoke only where its copper is, although its
    /// bounds enclose every spoke.
    #[test]
    fn a_foreign_pour_blocks_only_the_spoke_that_ends_at_it() {
        let outer = Regions::polygon(&[[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]]).unwrap();
        for (west, joins) in [(4_000_000, true), (4_850_000, false)] {
            let opening = Regions::polygon(&[[west, 3_200_000], [7_600_000, 3_200_000], [7_600_000, 6_800_000], [west, 6_800_000]]).unwrap();
            let plane = clip(&outer, &opening, Operation::Difference).unwrap();
            let (_, copper, joined) = poured(500_000, 300_000, 0, 250_000, vec![Keepout::plane(plane)], &[]);
            assert_eq!(joined.counts, [3 + usize::from(joins)], "opening from {west}");
            assert_eq!(holds(&copper, [5_200_000, 5_000_000]), joins, "opening from {west}");
        }
    }

    /// The gaps of two pads of the net overlap, and the upper pad's south spoke would cross the
    /// lower pad's east spoke inside them. It never leaves the gaps, so it is not opened and does
    /// not make the east spoke, which ends at the foreign track, look joined.
    #[test]
    fn a_dead_end_crossed_by_another_pads_spoke_is_not_counted() {
        let stock = Regions::polygon(&[[0, 0], [10_000_000, 0], [10_000_000, 10_000_000], [0, 10_000_000]]).unwrap();
        let memo = Memo::default();
        let pads = [[5_000_000, 5_000_000], [5_600_000, 6_500_000]].map(|at| rectangle(at, [800_000, 800_000]));
        let thermals = pads.each_ref().map(|pad| Thermal::new(pad, 300_000, 1_000_000, 0, &memo).unwrap());
        let own: Vec<_> = pads.iter().collect();
        let rules = dead_ends::Rules { min_width_nm: 250_000, own: &own };
        for (track_x, joins) in [(6_750_000, false), (8_500_000, true)] {
            let track = Contour::capsule(point(track_x, 2_000_000), point(track_x, 8_000_000), 100_000.);
            let (_, joined) = thermal_cuts(&stock, clearances(&[track]), &thermals, &rules, &memo, 1, None).unwrap();
            assert_eq!(joined.counts, [2 + usize::from(joins), 2 + usize::from(joins)], "track at {track_x}");
        }
    }

    /// Spokes wider than their pad cover some of the gap where they cross. Other copper of the net
    /// can touch the pad's copper only there, so the crossing stays although all four spokes end at
    /// the pour's edge.
    #[test]
    fn copper_that_only_the_crossing_of_dead_spokes_joins_keeps_it() {
        let memo = Memo::default();
        let pad = rectangle([5_000_000, 5_000_000], [200_000, 200_000]);
        let square = |from: i64, to: i64| Regions::polygon(&[[from, from], [to, from], [to, to], [from, to]]).unwrap();
        let solid = square(3_850_000, 6_150_000);
        // The other copper lies in a hole of the pour, or half in a smaller one.
        let hollow = clip(&solid, &square(5_250_000, 5_450_000), Operation::Difference).unwrap();
        let nicked = clip(&solid, &square(5_350_000, 5_450_000), Operation::Difference).unwrap();
        let near = rectangle([5_350_000, 5_350_000], [100_000, 100_000]);
        for (stock, own, kept) in
            [(&solid, vec![&pad, &near], true), (&solid, vec![&pad], false), (&hollow, vec![&pad, &near], false), (&nicked, vec![&pad, &near], true)]
        {
            let thermals = [Thermal::new(&pad, 1_000_000, 1_000_000, 0, &memo).unwrap()];
            let rules = dead_ends::Rules { min_width_nm: 250_000, own: &own };
            let (cuts, joined) = thermal_cuts(stock, Vec::new(), &thermals, &rules, &memo, 1, None).unwrap();
            let copper = cuts.subtract(stock.clone(), None).unwrap();
            assert_eq!(copper.contains([5_200_000, 5_200_000]).unwrap(), Some(kept), "other copper joined: {kept}");
            assert_eq!(joined.counts, [0], "other copper joined: {kept}");
        }
    }

    /// Spokes much wider than their pad already leave its gap where they cross, before any single
    /// spoke starts. The surroundings of one spoke then cannot show that it is a dead end.
    #[test]
    fn a_spoke_that_leaves_the_gap_within_the_crossing_counts() {
        let memo = Memo::default();
        let pad = rectangle([5_000_000, 5_000_000], [200_000, 200_000]);
        for angle_mdeg in [0, 45_000] {
            for edge in [5_210_000, 5_220_000, 5_600_000] {
                let stock = Regions::polygon(&[[0, 0], [edge, 0], [edge, 10_000_000], [0, 10_000_000]]).unwrap();
                let thermals = [Thermal::new(&pad, 1_000_000, 100_000, angle_mdeg, &memo).unwrap()];
                let (_, joined) = thermal_cuts(&stock, Vec::new(), &thermals, &PLAIN, &memo, 1, None).unwrap();
                assert_eq!(joined.counts, [4], "edge at {edge}, spokes turned by {angle_mdeg}");
            }
        }
    }

    /// The pour's edge can end a spoke just as foreign copper can.
    #[test]
    fn a_spoke_that_ends_at_the_pours_edge_is_left_out() {
        let memo = Memo::default();
        let pad = rectangle([5_000_000, 5_000_000], [800_000, 800_000]);
        for (edge, joins) in [(4_000_000, false), (3_500_000, true)] {
            let stock = Regions::polygon(&[[edge, 0], [10_000_000, 0], [10_000_000, 10_000_000], [edge, 10_000_000]]).unwrap();
            let thermals = [Thermal::new(&pad, 500_000, 500_000, 0, &memo).unwrap()];
            let rules = dead_ends::Rules { min_width_nm: 250_000, own: &[] };
            let (cuts, joined) = thermal_cuts(&stock, Vec::new(), &thermals, &rules, &memo, 1, None).unwrap();
            let copper = cuts.subtract(stock, None).unwrap();
            assert_eq!(copper.contains([4_400_000, 5_000_000]).unwrap(), Some(joins), "edge at {edge}");
            assert_eq!(joined.counts, [3 + usize::from(joins)], "edge at {edge}");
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
        assert_eq!(retained_spokes(&thermal, [false; 4], &[&west, &east, &second_east], &gaps, None).unwrap(), 2);

        // A pad can touch both the dropped and retained material. Discard the west
        // direction, but count the two retained pieces of the east direction only once.
        let retained = [(&east, [7].as_slice()), (&second_east, [7].as_slice())];
        let mut joined = Joined { counts: vec![2], dead: vec![[false; 4]] };
        recount_retained_spokes(&[thermal], &[7], &mut joined, &BTreeSet::from([7]), &retained, 1, None).unwrap();
        assert_eq!(joined.counts, [1]);
    }
}
