//! Analytic Boolean overlay of line and circular-arc region boundaries.

use super::{
    Loop2, Operation, Region2, Regions, TOLERANCE_MM, Vec2,
    bounds::{self, Bounds},
    bulge, checked, guard, oriented_loop,
};
use cavalier_contours::{
    polyline::{FindIntersectsOptions, PlineSource, Polyline},
    static_aabb2d_index::{StaticAABB2DIndex, StaticAABB2DIndexBuilder},
};
use solidcore::prism::profile;
use solidcore_record::Seg2;
use std::{
    collections::BTreeMap,
    f64::consts::{FRAC_PI_2, TAU},
};

const JOIN_MM: f64 = TOLERANCE_MM * 0.1;
/// Only treat supports as identical when their disagreement is below the join tolerance.
const SUPPORT_MM: f64 = JOIN_MM;
/// Most input boundary loops one arrangement accepts. Result loops are not capped by this:
/// they are already bounded by [`MAX_SEGMENTS`] result pieces and by the [`MAX_WORK`] budget
/// that hole ownership spends, so a result with many small islands stays analytic (#873).
/// A filled plane has one loop per via or pad clearance. [`MAX_WORK`] bounds the time, so these two
/// only bound memory: a plane above them falls back to the general kernel, which is far slower.
const MAX_LOOPS: usize = 4_096;
const MAX_SEGMENTS: usize = 16_384;
// Allow one maximal loop pair for intersection and another equivalent budget for
// classification and hole ownership. Keep the total bounded across all pairs.
pub(super) const MAX_WORK: usize = 2 * bulge::MAX_LOOP_SEGMENTS * bulge::MAX_LOOP_SEGMENTS;

struct Boundary {
    polyline: Polyline,
    segments: Vec<Seg2>,
    bounds: Bounds,
    sample: profile::Loop2,
    positive: bool,
    cuts: Vec<SegmentCuts>,
}

#[derive(Clone, Default)]
struct SegmentCuts {
    parameters: Vec<f64>,
    shared: Vec<SharedSpan>,
}

#[derive(Clone, Copy)]
struct SharedSpan {
    lo: f64,
    hi: f64,
    same_direction: bool,
    other: usize,
}

impl Boundary {
    /// Normalize the boundary winding and decline spans the analytic overlay cannot represent.
    fn new(boundary: &Loop2, positive: bool) -> Option<Self> {
        let boundary = oriented_loop(boundary, positive).ok()??;
        let polyline = bulge::to_polyline(&boundary)?;
        if !bulge::simple(&polyline) {
            return None;
        }
        // Retain authored circle supports. Reconstructing a shallow arc's center
        // from its short chord can lose precision when recognizing shared spans.
        let mut segments = Vec::with_capacity(polyline.vertex_count());
        for segment in boundary.segs {
            match segment {
                Seg2::Arc { center, radius, start, sweep } => {
                    let count = (sweep.abs() / FRAC_PI_2).ceil() as usize;
                    let span = sweep / count as f64;
                    segments.extend((0..count).map(|i| Seg2::Arc { center, radius, start: start + span * i as f64, sweep: span }));
                }
                _ => segments.push(segment),
            }
        }
        if segments.len() != polyline.vertex_count() {
            return None;
        }
        let split = Loop2 { segs: segments };
        let bounds = bounds::loop_bounds(&split);
        let cuts = vec![SegmentCuts::default(); split.segs.len()];
        let sample = solidcore_convert::loop2(&split);
        Some(Self { polyline, segments: split.segs, bounds, sample, positive, cuts })
    }

    /// Test loop membership. An ambiguous point returns `None`.
    fn contains(&self, point: Vec2) -> Option<bool> {
        if !bounds::near(self.bounds, [point.x, point.y, point.x, point.y], TOLERANCE_MM) {
            return Some(false);
        }
        self.sample.holds(solidcore_convert::vec2(point)).or_else(|| self.side_near_boundary(point))
    }

    /// The general winding test can lose the sign at almost tangential line/arc
    /// events. A single nearby segment with an interior projection provides the
    /// same membership by the directed side test, without subtracting two radii.
    fn side_near_boundary(&self, point: Vec2) -> Option<bool> {
        let mut side = None;
        for &segment in &self.segments {
            let Some(t) = parameter(segment, point) else { continue };
            if t == 0.0 || t == 1.0 || side.is_some() {
                return None;
            }
            let signed_side = match segment {
                Seg2::Line { a, b } => {
                    let delta = point - a;
                    let direction = b - a;
                    let first = direction.x * delta.y;
                    let second = direction.y * delta.x;
                    let sign = first - second;
                    if sign.abs() <= 16.0 * f64::EPSILON * (first.abs() + second.abs()) {
                        return None;
                    }
                    sign
                }
                Seg2::Arc { center, radius, sweep, .. } => {
                    let delta = point - center;
                    let (major, minor) = if delta.x.abs() >= delta.y.abs() { (delta.x.abs(), delta.y) } else { (delta.y.abs(), delta.x) };
                    let radial = (major - radius) * (major + radius);
                    let sign = minor.mul_add(minor, radial);
                    if sign.abs() <= 16.0 * f64::EPSILON * (radial.abs() + minor * minor) {
                        return None;
                    }
                    -sign * sweep.signum()
                }
                _ => return None,
            };
            side = Some((signed_side > 0.0) == self.positive);
        }
        side
    }
}

#[derive(Default)]
struct Operand {
    boundaries: Vec<Boundary>,
    groups: Vec<std::ops::Range<usize>>,
}

impl Operand {
    /// Keep each normalized outer loop with its oppositely oriented holes.
    fn new(regions: &Regions) -> Option<Self> {
        let mut operand = Self::default();
        let mut segments = 0;
        for region in &regions.regions {
            let start = operand.boundaries.len();
            for (index, lp) in region.loops().enumerate() {
                if operand.boundaries.len() >= MAX_LOOPS {
                    return None;
                }
                let boundary = Boundary::new(lp, index == 0)?;
                segments += boundary.segments.len();
                if segments > MAX_SEGMENTS {
                    return None;
                }
                operand.boundaries.push(boundary);
            }
            operand.groups.push(start..operand.boundaries.len());
        }
        Some(operand)
    }

    /// Test material membership within budget. An ambiguous or over-budget test returns `None`.
    fn contains(&self, point: Vec2, work: &mut usize) -> Option<bool> {
        spend(work, self.groups.len())?;
        for range in &self.groups {
            let [outer, holes @ ..] = &self.boundaries[range.clone()] else { return None };
            spend(work, 1)?;
            if !bounds::near(outer.bounds, [point.x, point.y, point.x, point.y], TOLERANCE_MM) {
                continue;
            }
            spend(work, outer.segments.len())?;
            if !outer.contains(point)? {
                continue;
            }
            spend(work, holes.len())?;
            let mut in_hole = false;
            for hole in holes {
                if bounds::near(hole.bounds, [point.x, point.y, point.x, point.y], TOLERANCE_MM) {
                    spend(work, hole.segments.len())?;
                    if hole.contains(point)? {
                        in_hole = true;
                        break;
                    }
                }
            }
            if !in_hole {
                return Some(true);
            }
        }
        Some(false)
    }
}

/// Return proven analytic material, or `None` to let the caller try the kernel.
pub(super) fn boolean(a: &Regions, b: &Regions, op: Operation) -> Option<Regions> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    guard("analytic region overlay", || Ok(many(a, &[b], op))).ok().flatten()
}

/// Record supported intersections and shared spans. Ambiguous or over-budget events return `None`.
fn intersect(
    first: &mut Boundary,
    second: &mut Boundary,
    [first_source, second_source]: [usize; 2],
    index: &StaticAABB2DIndex<f64>,
    work: &mut usize,
    events: &mut usize,
) -> Option<()> {
    // Debit the worst-case segment comparisons even though the underlying index
    // usually visits only a small fraction of them.
    spend(work, first.segments.len() * second.segments.len())?;
    let options = FindIntersectsOptions { pline1_aabb_index: Some(index), pos_equal_eps: JOIN_MM };
    let hits = first.polyline.find_intersects_opt(&second.polyline, &options);
    *events += hits.basic_intersects.len() + 2 * hits.overlapping_intersects.len();
    if *events > MAX_SEGMENTS {
        return None;
    }
    let mut basic: Vec<_> =
        hits.basic_intersects.iter().map(|hit| (hit.start_index1, hit.start_index2, Vec2::new(hit.point.x, hit.point.y))).collect();
    merge_touching_hits(first, second, &mut basic);
    for (ia, ib, point) in basic {
        first.cuts[ia].parameters.push(parameter(first.segments[ia], point)?);
        second.cuts[ib].parameters.push(parameter(second.segments[ib], point)?);
    }
    for overlap in hits.overlapping_intersects {
        let ia = overlap.start_index1;
        let ib = overlap.start_index2;
        let seg_a = first.segments[ia];
        let seg_b = second.segments[ib];
        if !same_support(seg_a, seg_b) {
            if let Some(hit) = intersect_false_line_overlap(seg_a, seg_b) {
                if let Some((a, b)) = hit {
                    first.cuts[ia].parameters.push(a);
                    second.cuts[ib].parameters.push(b);
                }
                continue;
            }
            return None;
        }
        let p = Vec2::new(overlap.point1.x, overlap.point1.y);
        let q = Vec2::new(overlap.point2.x, overlap.point2.y);
        let u = [parameter(seg_a, p)?, parameter(seg_a, q)?];
        let v = [parameter(seg_b, p)?, parameter(seg_b, q)?];
        let same_direction = (u[1] > u[0]) == (v[1] > v[0]);
        if distance(p, q) <= TOLERANCE_MM || u[0] == u[1] || v[0] == v[1] {
            return None;
        }
        first.cuts[ia].add_shared(u, same_direction, second_source);
        second.cuts[ib].add_shared(v, same_direction, first_source);
    }
    Some(())
}

/// Report a touching point once. Where a circle touches a line or another circle, the square
/// root in the intersection can split one touching point into two hits a few hundredths of a
/// nanometre apart, which would leave a piece too short to classify. Hits closer than the
/// model tolerance become one point on every segment they name: a boundary vertex there if
/// one lies on all of them, otherwise their mean. A group that no such point fits is left as
/// reported, so it is refused exactly as before.
fn merge_touching_hits(first: &Boundary, second: &Boundary, hits: &mut [(usize, usize, Vec2)]) {
    if hits.len() < 2 {
        return;
    }
    let mut order: Vec<usize> = (0..hits.len()).collect();
    order.sort_unstable_by(|&a, &b| hits[a].2.x.total_cmp(&hits[b].2.x));
    let mut grouped = vec![false; hits.len()];
    for (position, &i) in order.iter().enumerate() {
        if grouped[i] {
            continue;
        }
        let mut group = vec![i];
        for &j in &order[position + 1..] {
            if hits[j].2.x - hits[i].2.x > TOLERANCE_MM {
                break;
            }
            if !grouped[j] && distance(hits[i].2, hits[j].2) <= TOLERANCE_MM {
                group.push(j);
            }
        }
        if group.len() < 2 {
            continue;
        }
        let fits = |point: Vec2| {
            group.iter().all(|&k| {
                let (ia, ib, _) = hits[k];
                parameter(first.segments[ia], point).is_some() && parameter(second.segments[ib], point).is_some()
            })
        };
        let mean = group.iter().fold(Vec2::new(0.0, 0.0), |sum, &k| sum + hits[k].2) * (1.0 / group.len() as f64);
        let vertices =
            group.iter().flat_map(|&k| [first.segments[hits[k].0], second.segments[hits[k].1]]).flat_map(|seg| [at(seg, 0.0), at(seg, 1.0)]);
        let Some(point) = vertices.flatten().filter(|&v| distance(v, mean) <= TOLERANCE_MM).find(|&v| fits(v)).or_else(|| fits(mean).then_some(mean))
        else {
            continue;
        };
        for &k in &group {
            hits[k].2 = point;
            grouped[k] = true;
        }
    }
}

/// Apply all cutters to one stock arrangement so intermediate faces do not have
/// to be stitched and classified again for every cutter.
pub(super) fn difference_many(stock: &Regions, cuts: &[Regions]) -> Option<Regions> {
    guard("analytic many-cut overlay", || {
        const MAX_CURVED_EXCEPTIONS: usize = 4;
        let stock_bounds = stock.bounds_nm();
        let (analytic, exceptional): (Vec<_>, Vec<_>) =
            cuts.iter().filter(|cut| relevant_cut(stock_bounds, cut, Operation::Difference)).partition(|cut| {
                cut.regions.iter().flat_map(Region2::loops).flat_map(|lp| &lp.segs).all(|seg| matches!(seg, Seg2::Line { .. } | Seg2::Arc { .. }))
            });
        if exceptional.len() > MAX_CURVED_EXCEPTIONS {
            return Ok(None);
        }
        let Some(mut result) = many_relevant(stock, &analytic, Operation::Difference) else { return Ok(None) };
        // The stock already contains the exact analytic cuts. Apply the small
        // remaining set to one prepared multi-loop face, preserving its curves.
        for cutter in exceptional {
            // An unchanged result can still share the original stock's cache.
            if !result.assembled && !std::sync::Arc::ptr_eq(&result.prepared, &stock.prepared) {
                result.assembled = true;
            }
            let Ok(next) = super::kernel::boolean(&result, cutter, Operation::Difference) else { return Ok(None) };
            result = next;
        }
        Ok(Some(result))
    })
    .ok()
    .flatten()
}

/// Unite a set of analytic regions in one arrangement.
pub(super) fn union(inputs: &[Regions]) -> Option<Regions> {
    let mut inputs = inputs.iter().filter(|input| !input.is_empty());
    let Some(first) = inputs.next() else { return Some(Regions::default()) };
    guard("analytic batch union", || Ok(many(first, &inputs.collect::<Vec<_>>(), Operation::Union))).ok().flatten()
}

/// Overlay supported boundaries within the work budget, returning refusal on ambiguity.
fn many(stock: &Regions, cuts: &[&Regions], op: Operation) -> Option<Regions> {
    let stock_bounds = stock.bounds_nm();
    let relevant: Vec<_> = cuts.iter().copied().filter(|cut| relevant_cut(stock_bounds, cut, op)).take(MAX_LOOPS + 1).collect();
    many_relevant(stock, &relevant, op)
}

/// Build and classify an arrangement from already filtered cutters.
fn many_relevant(stock: &Regions, relevant: &[&Regions], op: Operation) -> Option<Regions> {
    if relevant.len() > MAX_LOOPS {
        return None;
    }
    let mut operands = Vec::new();
    let mut boundaries = Vec::new();
    let mut segments = 0;
    for region in std::iter::once(stock).chain(relevant.iter().copied()) {
        let operand = Operand::new(region)?;
        for (index, boundary) in operand.boundaries.iter().enumerate() {
            segments += boundary.segments.len();
            if segments > MAX_SEGMENTS || boundaries.len() >= MAX_LOOPS {
                return None;
            }
            boundaries.push((operands.len(), index, boundary.bounds));
        }
        operands.push(operand);
    }
    if operands.len() == 1 {
        return Some(if op == Operation::Intersection { Regions::default() } else { stock.clone() });
    }

    let boundary_index = make_index(boundaries.iter().map(|&(_, _, b)| b))?;
    let operand_index = make_index(
        operands.iter().map(|operand| operand.groups.iter().map(|range| operand.boundaries[range.start].bounds).fold(bounds::empty(), bounds::join)),
    )?;
    let mut work = MAX_WORK;
    let mut events = 0;
    for (i, &(source, boundary, envelope)) in boundaries.iter().enumerate() {
        let mut nearby = query(&boundary_index, envelope);
        spend(&mut work, nearby.len())?;
        nearby.sort_unstable();
        let mut index = None;
        for j in nearby {
            let (other, target, _) = boundaries[j];
            if j <= i || other == source {
                continue;
            }
            let (earlier, later) = operands.split_at_mut(other);
            let first = &mut earlier[source].boundaries[boundary];
            let second = &mut later[0].boundaries[target];
            let index = index.get_or_insert_with(|| first.polyline.create_approx_aabb_index());
            intersect(first, second, [source, other], index, &mut work, &mut events)?;
        }
    }
    for operand in &mut operands {
        for boundary in &mut operand.boundaries {
            for (cuts, &segment) in boundary.cuts.iter_mut().zip(&boundary.segments) {
                cuts.order(segment)?;
            }
        }
    }

    let mut pieces = Vec::new();
    for (source, boundary, _) in boundaries {
        let boundary = &operands[source].boundaries[boundary];
        let classify = |point, shared: &[SharedSpan], work: &mut usize| many_direction(source, point, shared, &operands, &operand_index, op, work);
        if boundary.cuts.iter().all(|cuts| cuts.parameters.is_empty()) {
            if let Some(reverse) = classify(at(boundary.segments[0], 0.5)?, &[], &mut work)? {
                for &segment in &boundary.segments {
                    pieces.push(slice(segment, 0.0, 1.0, reverse)?);
                }
            }
        } else {
            for (&segment, cuts) in boundary.segments.iter().zip(&boundary.cuts) {
                let params = if cuts.parameters.is_empty() { &[0.0, 1.0] } else { cuts.parameters.as_slice() };
                for pair in params.windows(2) {
                    let lo = pair[0];
                    let hi = pair[1];
                    let middle = (lo + hi) * 0.5;
                    spend(&mut work, cuts.shared.len())?;
                    let shared = cuts.shared.iter().filter(|span| span.lo < middle && middle < span.hi).copied().collect::<Vec<_>>();
                    let decision = match classify(at(segment, middle)?, shared.as_slice(), &mut work) {
                        Some(decision) => decision,
                        None => {
                            // A containment ray grazing a vertex can be indeterminate.
                            // The intersection events establish constant membership on this
                            // span. Require agreement of two other interior witnesses.
                            let left = classify(at(segment, lo + (hi - lo) * 0.25)?, shared.as_slice(), &mut work)?;
                            let right = classify(at(segment, lo + (hi - lo) * 0.75)?, shared.as_slice(), &mut work)?;
                            if left != right {
                                return None;
                            }
                            left
                        }
                    };
                    if let Some(reverse) = decision {
                        if distance(at(segment, lo)?, at(segment, hi)?) <= TOLERANCE_MM {
                            return None;
                        }
                        pieces.push(slice(segment, lo, hi, reverse)?);
                    }
                }
            }
        }
        if pieces.len() > MAX_SEGMENTS {
            return None;
        }
    }
    // A sub-nanometre intersection edge can survive the planar operation but be
    // too short for a subsequent offset of this material. Retry the Boolean using
    // the general kernel instead of accepting an unusable arrangement.
    let short_edge = |seg: &Seg2| match *seg {
        Seg2::Arc { radius, sweep, .. } => radius * sweep.abs() < 1e-6,
        Seg2::Line { a, b } => (a.x - b.x).hypot(a.y - b.y) < 1e-6,
        _ => false,
    };
    if pieces.iter().any(short_edge) {
        return None;
    }
    let result = checked(assemble(stitch(pieces)?, &mut work)?).ok()?;
    let area = result.area().ok()?;
    let stock_area = stock.area().ok()?;
    let (cutters_area, largest_cutter) = relevant.iter().try_fold((0.0, 0.0_f64), |(sum, largest), cut| {
        let area = cut.area().ok()?.value_nm2;
        Some((sum + area, largest.max(area)))
    })?;
    let reserve =
        TOLERANCE_MM * 1e12 * operands.iter().flat_map(|operand| &operand.boundaries).map(|boundary| boundary.polyline.path_length()).sum::<f64>();
    let (min, max) = match op {
        Operation::Union => (stock_area.value_nm2.max(largest_cutter), stock_area.value_nm2 + cutters_area),
        Operation::Difference => ((stock_area.value_nm2 - cutters_area).max(0.0), stock_area.value_nm2),
        Operation::Intersection => (0.0, stock_area.value_nm2.min(cutters_area)),
    };
    (area.value_nm2 <= max + reserve && area.value_nm2 + reserve >= min).then_some(result)
}

/// Distant or empty cutters cannot contribute intersections or consume the overlay budget.
fn relevant_cut(stock: Option<Bounds>, cut: &Regions, op: Operation) -> bool {
    cut.bounds_nm().is_some_and(|bounds| op == Operation::Union || stock.is_some_and(|stock| bounds::near(stock, bounds, super::TOLERANCE_NM)))
}

/// Index envelopes by their position. None when there are none to index.
pub(super) fn make_index(bounds: impl ExactSizeIterator<Item = Bounds>) -> Option<StaticAABB2DIndex<f64>> {
    let mut builder = StaticAABB2DIndexBuilder::new(bounds.len());
    for [min_x, min_y, max_x, max_y] in bounds {
        builder.add(min_x, min_y, max_x, max_y);
    }
    builder.build().ok()
}

fn query(index: &StaticAABB2DIndex<f64>, [min_x, min_y, max_x, max_y]: Bounds) -> Vec<usize> {
    index.query(min_x - TOLERANCE_MM, min_y - TOLERANCE_MM, max_x + TOLERANCE_MM, max_y + TOLERANCE_MM)
}

/// A directed source edge has material to its left. A coincident source supplies
/// the occupancy of one side, while an off-edge containing source supplies both.
fn many_direction(
    source: usize,
    point: Vec2,
    shared: &[SharedSpan],
    operands: &[Operand],
    index: &StaticAABB2DIndex<f64>,
    op: Operation,
    work: &mut usize,
) -> Option<Option<bool>> {
    if shared.iter().any(|span| span.other < source) {
        return Some(None);
    }
    let mut stock = [source == 0, false];
    let mut cutter = [source != 0, false];
    let nearby = query(index, [point.x, point.y, point.x, point.y]);
    spend(work, nearby.len().saturating_mul(shared.len() + 1))?;
    for other in nearby {
        if other == source {
            continue;
        }
        let mut matches = shared.iter().filter(|span| span.other == other);
        let occupied = match matches.next() {
            Some(span) if matches.next().is_none() => [span.same_direction, !span.same_direction],
            Some(_) => return None,
            None => [operands[other].contains(point, work)?; 2],
        };
        if other == 0 {
            stock = occupied;
        } else {
            cutter[0] |= occupied[0];
            cutter[1] |= occupied[1];
        }
    }
    let occupied = |side: usize| match op {
        Operation::Union => stock[side] || cutter[side],
        Operation::Difference => stock[side] && !cutter[side],
        Operation::Intersection => stock[side] && cutter[side],
    };
    let left = occupied(0);
    let right = occupied(1);
    Some((left != right).then_some(right))
}

/// The polyline intersector compares an unnormalized line determinant against
/// its positional tolerance. Short parallel lines can consequently be reported
/// as overlapping even when their physical separation exceeds that tolerance.
fn intersect_false_line_overlap(first: Seg2, second: Seg2) -> Option<Option<(f64, f64)>> {
    let (Seg2::Line { a, b }, Seg2::Line { a: c, b: d }) = (first, second) else { return None };
    let u = b - a;
    let v = d - c;
    let cross = |p: Vec2, q: Vec2| p.x * q.y - p.y * q.x;
    let lu = u.x.hypot(u.y);
    let lv = v.x.hypot(v.y);
    let det = cross(u, v);
    if det.abs() <= 64.0 * f64::EPSILON * lu * lv {
        let distance = cross(c - a, u).abs() / lu;
        return (distance > JOIN_MM).then_some(None);
    }
    let offset = c - a;
    let t = cross(offset, v) / det;
    let s = cross(offset, u) / det;
    if t < -JOIN_MM / lu || t > 1.0 + JOIN_MM / lu || s < -JOIN_MM / lv || s > 1.0 + JOIN_MM / lv {
        return Some(None);
    }
    (distance(a + u * t, c + v * s) <= JOIN_MM).then_some(Some((t.clamp(0.0, 1.0), s.clamp(0.0, 1.0))))
}

fn spend(work: &mut usize, amount: usize) -> Option<()> {
    *work = work.checked_sub(amount)?;
    Some(())
}

fn distance(a: Vec2, b: Vec2) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

/// Evaluate a supported analytic segment, propagating refusal for other curves.
fn at(seg: Seg2, t: f64) -> Option<Vec2> {
    Some(match seg {
        Seg2::Line { a, b } => a + (b - a) * t,
        Seg2::Arc { center, radius, start, sweep } => {
            let angle = start + sweep * t;
            center + Vec2::new(angle.cos(), angle.sin()) * radius
        }
        _ => return None,
    })
}

/// Locate a point within the join tolerance of a supported segment.
fn parameter(seg: Seg2, point: Vec2) -> Option<f64> {
    for t in [0.0, 1.0] {
        if distance(at(seg, t)?, point) <= JOIN_MM {
            return Some(t);
        }
    }
    let t = match seg {
        Seg2::Line { a, b } => {
            let d = b - a;
            let v = point - a;
            (d.x * v.x + d.y * v.y) / (d.x * d.x + d.y * d.y)
        }
        Seg2::Arc { center, start, sweep, .. } => {
            let r = point - center;
            ((r.y.atan2(r.x) - start) * sweep.signum()).rem_euclid(TAU) / sweep.abs()
        }
        _ => return None,
    };
    ((0.0..1.0).contains(&t) && distance(at(seg, t)?, point) <= JOIN_MM).then_some(t)
}

impl SegmentCuts {
    fn add_shared(&mut self, [a, b]: [f64; 2], same_direction: bool, other: usize) {
        self.parameters.extend([a, b]);
        self.shared.push(SharedSpan { lo: a.min(b), hi: a.max(b), same_direction, other });
    }

    /// Order and merge duplicate intersection events, refusing unsupported segments.
    fn order(&mut self, segment: Seg2) -> Option<()> {
        if !self.parameters.is_empty() {
            self.parameters.extend([0.0, 1.0]);
            self.parameters.sort_unstable_by(f64::total_cmp);
            let mut retained = 1;
            let mut q = at(segment, self.parameters[0])?;
            // Intersections from different operand pairs can report the same
            // event at slightly different floating-point positions.
            for i in 1..self.parameters.len() {
                let t = self.parameters[i];
                let p = at(segment, t)?;
                let roundoff = 64.0 * f64::EPSILON * p.x.abs().max(p.y.abs()).max(q.x.abs()).max(q.y.abs()).max(1.0);
                if distance(p, q) <= roundoff.max(JOIN_MM / 16.0) {
                    continue;
                }
                self.parameters[retained] = t;
                retained += 1;
                q = p;
            }
            self.parameters.truncate(retained);
            self.parameters[retained - 1] = 1.0;
        }
        Some(())
    }
}

/// Check whether coincident segments lie on the same infinite line or circle.
fn same_support(first: Seg2, second: Seg2) -> bool {
    match (first, second) {
        (Seg2::Line { a, b }, Seg2::Line { a: c, b: d }) => {
            let line_distance = |start: Vec2, end: Vec2, point: Vec2| {
                let direction = end - start;
                let delta = point - start;
                (direction.x * delta.y - direction.y * delta.x).abs() / direction.x.hypot(direction.y)
            };
            [c, d].iter().all(|&p| line_distance(a, b, p) <= SUPPORT_MM) && [a, b].iter().all(|&p| line_distance(c, d, p) <= SUPPORT_MM)
        }
        (Seg2::Arc { center: a, radius: r, .. }, Seg2::Arc { center: b, radius: s, .. }) => distance(a, b) + (r - s).abs() <= SUPPORT_MM,
        _ => false,
    }
}

/// Retain the original line or circle support when extracting a directed span.
fn slice(segment: Seg2, lo: f64, hi: f64, reverse: bool) -> Option<Seg2> {
    let (lo, hi) = if reverse { (hi, lo) } else { (lo, hi) };
    Some(match segment {
        Seg2::Line { a, b } => Seg2::Line { a: a + (b - a) * lo, b: a + (b - a) * hi },
        Seg2::Arc { center, radius, start, sweep } => Seg2::Arc { center, radius, start: start + sweep * lo, sweep: sweep * (hi - lo) },
        _ => return None,
    })
}

fn cell(p: Vec2) -> (i64, i64) {
    ((p.x / JOIN_MM).floor() as i64, (p.y / JOIN_MM).floor() as i64)
}

/// Join supported pieces into closed loops. Where several pieces start at one point, as
/// where two outlines touch at a single point, an arriving piece continues with the first
/// departing piece clockwise from its own reverse. That keeps each loop around its own
/// wedge of material, so touching islands stay separate loops. A loop that passes through
/// such a point twice, as two touching holes do, is split there into simple loops.
/// Every loop holds at least one piece, so the caller's piece limit also bounds the loop count.
fn stitch(pieces: Vec<Seg2>) -> Option<Vec<Loop2>> {
    let mut starts = BTreeMap::new();
    for (i, &piece) in pieces.iter().enumerate() {
        let p = at(piece, 0.0)?;
        starts.entry(cell(p)).or_insert_with(Vec::new).push((p, i));
    }
    let mut incoming = vec![false; pieces.len()];
    let mut outgoing = Vec::with_capacity(pieces.len());
    // Pieces that start at one touching point share a vertex: the root of their set.
    let mut vertex: Vec<usize> = (0..pieces.len()).collect();
    let mut shared = vec![false; pieces.len()];
    for &piece in &pieces {
        let end = at(piece, 1.0)?;
        let (x, y) = cell(end);
        let mut candidates = Vec::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(nearby) = starts.get(&(x + dx, y + dy)) {
                    candidates.extend(nearby.iter().filter(|(p, _)| distance(*p, end) <= JOIN_MM).map(|&(_, i)| i));
                }
            }
        }
        let next = match candidates.as_slice() {
            [] => return None,
            [only] => *only,
            several => {
                let joined = several.iter().map(|&i| root(&mut vertex, i)).min()?;
                for &i in several {
                    let other = root(&mut vertex, i);
                    vertex[other] = joined;
                    shared[i] = true;
                }
                clockwise_next(piece, several, &pieces)?
            }
        };
        if std::mem::replace(&mut incoming[next], true) {
            return None;
        }
        outgoing.push(next);
    }

    let mut loops = Vec::new();
    let mut visited = vec![false; pieces.len()];
    for start in 0..pieces.len() {
        if visited[start] {
            continue;
        }
        let mut path = Vec::new();
        let mut on_path = BTreeMap::new();
        let mut next = start;
        while !std::mem::replace(&mut visited[next], true) {
            if shared[next] {
                let at_vertex = root(&mut vertex, next);
                if let Some(&from) = on_path.get(&at_vertex) {
                    let closed: Vec<usize> = path.drain(from..).collect();
                    for &piece in &closed {
                        if shared[piece] {
                            on_path.remove(&root(&mut vertex, piece));
                        }
                    }
                    loops.push(simple_loop(&closed, &pieces)?);
                }
                on_path.insert(at_vertex, path.len());
            }
            path.push(next);
            next = outgoing[next];
        }
        if next != start {
            return None;
        }
        loops.push(simple_loop(&path, &pieces)?);
    }
    Some(loops)
}

/// The set a piece's start belongs to, compressing the path to it.
fn root(vertex: &mut [usize], mut i: usize) -> usize {
    while vertex[i] != i {
        vertex[i] = vertex[vertex[i]];
        i = vertex[i];
    }
    i
}

/// Close a stitched run of pieces into a loop. Stitching must yield simple closed profiles
/// even when an intersection was reported close to a pre-existing boundary vertex.
fn simple_loop(run: &[usize], pieces: &[Seg2]) -> Option<Loop2> {
    let lp = Loop2 { segs: run.iter().map(|&i| pieces[i]).collect() };
    bulge::simple(&bulge::to_polyline(&lp)?).then_some(lp)
}

/// Pick the departing piece first clockwise from the reverse of the arriving piece. Pieces
/// that leave in the same direction, such as a circle touching a line, are ordered by how
/// they bend. Two departures that cannot be told apart return `None`.
fn clockwise_next(arriving: Seg2, candidates: &[usize], pieces: &[Seg2]) -> Option<usize> {
    const SAME_ANGLE: f64 = 1e-6;
    let (angle, bend) = heading(arriving, true)?;
    let mut best: Option<((u8, f64), usize)> = None;
    for &i in candidates {
        let (direction, curvature) = heading(pieces[i], false)?;
        let turn = (angle - direction).rem_euclid(TAU);
        let key = if turn > SAME_ANGLE && TAU - turn > SAME_ANGLE {
            (1, turn)
        } else if (curvature - bend).abs() <= SAME_ANGLE * curvature.abs().max(bend.abs()) {
            return None;
        } else if curvature < bend {
            // Bending right of the reversed arrival is just clockwise of it.
            (0, -curvature)
        } else {
            // Bending left of it is almost a full turn clockwise.
            (2, -curvature)
        };
        match best {
            Some((other, _)) if other == key => return None,
            Some((other, _)) if other < key => {}
            _ => best = Some((key, i)),
        }
    }
    best.map(|(_, i)| i)
}

/// The direction in radians and signed curvature of a piece where it leaves its start, or,
/// with `reversed`, of the piece traversed backwards from its end.
fn heading(seg: Seg2, reversed: bool) -> Option<(f64, f64)> {
    let (direction, curvature) = match seg {
        Seg2::Line { a, b } => {
            let d = b - a;
            (d.y.atan2(d.x), 0.0)
        }
        Seg2::Arc { radius, start, sweep, .. } if radius > 0.0 && sweep != 0.0 => {
            let angle = if reversed { start + sweep } else { start };
            (angle + FRAC_PI_2.copysign(sweep), sweep.signum() / radius)
        }
        _ => return None,
    };
    Some(if reversed { (direction + std::f64::consts::PI, -curvature) } else { (direction, curvature) })
}

/// Assign each negative loop to the smallest containing positive outline. Decline unowned holes.
pub(super) fn assemble(loops: Vec<Loop2>, work: &mut usize) -> Option<Vec<Region2>> {
    struct Outline {
        region: Region2,
        bounds: Bounds,
        profile: profile::Loop2,
        area: f64,
    }

    let mut outlines = Vec::new();
    let mut holes = Vec::new();
    for lp in loops {
        let profile = solidcore_convert::loop2(&lp);
        let bounds = bounds::loop_bounds(&lp);
        let area = profile.signed_area().ok()?;
        if area.sign()? {
            outlines.push(Outline { region: Region2 { outer: lp, holes: Vec::new() }, bounds, profile, area: area.value });
        } else {
            holes.push((lp, bounds));
        }
    }
    outlines.sort_by(|a, b| a.area.total_cmp(&b.area));
    for (hole, envelope) in holes {
        spend(work, outlines.len())?;
        let mut owner = None;
        for (i, outer) in outlines.iter().enumerate() {
            if outer.bounds[0] <= envelope[0] + JOIN_MM
                && outer.bounds[1] <= envelope[1] + JOIN_MM
                && outer.bounds[2] + JOIN_MM >= envelope[2]
                && outer.bounds[3] + JOIN_MM >= envelope[3]
            {
                // A hole can touch an outline at a vertex or midway along a segment.
                // Try another point when containment is undecided, within the same work budget.
                let mut contained = None;
                for (segment, along) in hole.segs.iter().flat_map(|segment| [(segment, 0.5), (segment, 0.0)]) {
                    spend(work, outer.region.outer.segs.len())?;
                    let point = solidcore_convert::vec2(at(*segment, along)?);
                    if let Some(inside) = outer.profile.holds(point) {
                        contained = Some(inside);
                        break;
                    }
                }
                if contained? {
                    owner = Some(i);
                    break;
                }
            }
        }
        outlines[owner?].region.holes.push(hole);
    }
    Some(outlines.into_iter().map(|outline| outline.region).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangle(x0: i64, y0: i64, x1: i64, y1: i64) -> Regions {
        Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap()
    }

    /// The swept bands of a zone can have over a thousand edges in a single
    /// loop. Even a nested pair needs budget after intersection for ownership.
    #[test]
    fn dense_zone_contours_stay_in_the_analytic_overlay() {
        let contour = |radius: f64| {
            let points: Vec<_> = (0..2048)
                .map(|i| {
                    let angle = TAU * f64::from(i) / 2048.;
                    Vec2::new(radius * angle.cos(), radius * angle.sin())
                })
                .collect();
            checked(vec![Region2 { outer: Loop2::polygon(&points), holes: Vec::new() }]).unwrap()
        };
        let stock = contour(20.);
        let band = contour(19.875);
        let ring = boolean(&stock, &band, Operation::Difference).expect("dense outlines fit one arrangement");
        assert_eq!(ring.region_count(), 1);
        assert_eq!(ring.regions[0].holes.len(), 1);
        assert_eq!(ring.contains([0, 0]).unwrap(), Some(false));
        assert_eq!(ring.contains([19_950_000, 0]).unwrap(), Some(true));
    }

    /// Holes and independent islands retain their material across all three operations.
    #[test]
    fn overlay_matches_kernel_for_holes_and_separate_islands() {
        let stock = rectangle(-4_000_000, -4_000_000, 4_000_000, 4_000_000);
        let hole = Regions::circle([0, 0], 2_000_000).unwrap();
        let stock = super::super::kernel::boolean(&stock, &hole, Operation::Difference).unwrap();
        let island = Regions::circle([0, 0], 500_000).unwrap();
        let a = super::super::kernel::boolean(&stock, &island, Operation::Union).unwrap();
        let b = rectangle(-400_000, -2_000_000, 400_000, 1_500_000);
        for op in [Operation::Union, Operation::Intersection, Operation::Difference] {
            let actual = boolean(&a, &b, op).expect("transversal line and circle cuts should overlay");
            let reference = super::super::kernel::boolean(&a, &b, op).unwrap();
            assert_eq!(actual.region_count(), reference.region_count());
            assert!((actual.area().unwrap().value_nm2 - reference.area().unwrap().value_nm2).abs() < 100.0);
            for point in [[0, 0], [900_000, 0], [1_500_000, 0], [350_000, 0], [0, -900_000]] {
                assert_eq!(actual.contains(point).unwrap(), reference.contains(point).unwrap());
            }
        }
    }

    /// A shared edge contributes only where material differs between its two sides.
    #[test]
    fn shared_lines_follow_material_on_both_sides() {
        let stock = rectangle(0, 0, 2_000_000, 2_000_000);
        let overlapping = rectangle(1_000_000, 0, 3_000_000, 1_000_000);
        let adjacent = rectangle(1_000_000, -1_000_000, 3_000_000, 0);
        for (other, expected) in [(overlapping, [5e12, 1e12, 3e12]), (adjacent, [6e12, 0.0, 4e12])] {
            for (op, area) in [Operation::Union, Operation::Intersection, Operation::Difference].into_iter().zip(expected) {
                let actual = boolean(&stock, &other, op).expect("shared line spans should overlay");
                assert!((actual.area().unwrap().value_nm2 - area).abs() < 1.0);
            }
        }
    }

    #[test]
    fn matching_arc_outlines_cancel_between_hole_and_island() {
        let stock = rectangle(-2_000_000, -2_000_000, 2_000_000, 2_000_000);
        let disk = Regions::circle([0, 0], 2_000_000).unwrap();
        let ring = super::super::kernel::boolean(&stock, &disk, Operation::Difference).unwrap();
        let joined = boolean(&ring, &disk, Operation::Union).expect("matching circular boundaries should cancel");
        assert_eq!(joined.region_count(), 1);
        assert!(joined.regions[0].holes.is_empty());
        assert_eq!(joined.contains([0, 0]).unwrap(), Some(true));
        assert!(boolean(&ring, &disk, Operation::Intersection).unwrap().is_empty());
        let difference = boolean(&ring, &disk, Operation::Difference).unwrap();
        assert_eq!(difference.regions[0].holes.len(), 1);
        assert_eq!(difference.contains([0, 0]).unwrap(), Some(false));
    }

    /// Batched duplicate and crossing cuts agree with sequential subtraction.
    #[test]
    fn many_difference_matches_sequential_kernel_with_duplicate_shared_and_crossing_cuts() {
        let stock = rectangle(-3_000_000, -3_000_000, 3_000_000, 3_000_000);
        let mut cuts = vec![
            rectangle(-2_000_000, -1_000_000, 1_000_000, 1_000_000),
            rectangle(1_000_000, -1_000_000, 2_000_000, 1_000_000),
            Regions::circle([0, 1_100_000], 1_400_000).unwrap(),
            Regions::circle([2_900_000, 2_000_000], 900_000).unwrap(),
        ];
        let expected = cuts.iter().fold(stock.clone(), |stock, cut| super::super::kernel::boolean(&stock, cut, Operation::Difference).unwrap());
        cuts.push(cuts[0].clone());
        let actual = difference_many(&stock, &cuts).expect("localized many-cut overlay");
        assert_eq!(actual.region_count(), expected.region_count());
        assert!((actual.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 100.0);
        for point in [[0, 0], [0, 1_400_000], [2_900_000, 2_000_000], [0, 2_000_000], [-2_500_000, 0]] {
            assert_eq!(actual.contains(point).unwrap(), expected.contains(point).unwrap());
        }
    }

    #[test]
    fn batch_union_matches_kernel_with_nested_and_touching_cuts() {
        let a = rectangle(0, 0, 3_000_000, 2_000_000);
        let b = rectangle(1_000_000, -1_000_000, 4_000_000, 0);
        let c = Regions::circle([2_000_000, 1_000_000], 800_000).unwrap();
        let ab = super::super::kernel::boolean(&a, &b, Operation::Union).unwrap();
        let expected = super::super::kernel::boolean(&ab, &c, Operation::Union).unwrap();
        let actual = union(&[a, b, c]).unwrap();
        assert_eq!(actual.region_count(), expected.region_count());
        assert!((actual.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 1.0);
    }

    /// Among tangent arcs bending right, prefer the one closest to the reversed arrival.
    #[test]
    fn tangent_departures_take_the_first_clockwise_arc() {
        let arriving = Seg2::Line { a: Vec2::new(1.0, 0.0), b: Vec2::new(0.0, 0.0) };
        let departure = |radius: f64| Seg2::Arc { center: Vec2::new(0.0, -radius), radius, start: FRAC_PI_2, sweep: -FRAC_PI_2 };
        let pieces = [departure(1.0), departure(3.0)];
        assert_eq!(clockwise_next(arriving, &[0, 1], &pieces), Some(1));
        assert_eq!(clockwise_next(arriving, &[1, 0], &pieces), Some(1));
    }

    /// A notch tip touching the middle of the first hole edge leaves a valid hole.
    #[test]
    fn hole_ownership_can_use_a_point_beside_a_midpoint_contact() {
        let polygon = |points: &[[f64; 2]]| Loop2::polygon(&points.iter().map(|&[x, y]| Vec2::new(x, y)).collect::<Vec<_>>());
        let outer = polygon(&[[0., 0.], [10., 0.], [10., 10.], [6., 10.], [5., 5.], [4., 10.], [0., 10.]]);
        let hole = polygon(&[[4., 5.], [6., 5.], [6., 3.], [4., 3.]]);
        let first_midpoint = solidcore_convert::vec2(at(hole.segs[0], 0.5).unwrap());
        assert_eq!(solidcore_convert::loop2(&outer).holds(first_midpoint), None);
        let mut work = MAX_WORK;
        let regions = assemble(vec![outer, hole], &mut work).expect("the hole still has an owner");
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].holes.len(), 1);
    }

    /// Round pads that touch the squares of an exposed-pad lattice at one point each. One row
    /// lands on circle and line roundoff that reports each touching point twice. The union keeps
    /// every pad a separate loop. Cutting it from a board, also in the kernel's form with the
    /// square edges split at the touching points, opens every pad and keeps the gaps between
    /// them, whether a gap comes out as its own island or as part of the board's face.
    #[test]
    fn pads_touching_at_a_point_unite_and_cut_as_separate_loops() {
        let (xs, ys) = ([-2_900_000, -1_500_000, -100_000], [1_050_000, 2_450_000, 3_850_000]);
        let mut pads: Vec<_> =
            xs.iter().flat_map(|&x| ys.iter().map(move |&y| rectangle(x - 450_000, y - 450_000, x + 450_000, y + 450_000))).collect();
        for centre in ys.iter().flat_map(|&y| [[-2_200_000, y], [-800_000, y]]).chain(xs.iter().flat_map(|&x| [[x, 1_750_000], [x, 3_150_000]])) {
            pads.push(Regions::circle(centre, 500_000).unwrap());
        }
        let exact = (9. * 0.81 + 12. * std::f64::consts::PI * 0.0625) * 1e12;
        let united = union(&pads).expect("touching pads unite analytically");
        assert_eq!(united.region_count(), 21);
        assert!((united.area().unwrap().value_nm2 - exact).abs() < 100.0);

        let regions: Vec<_> = pads.iter().flat_map(|pad| pad.regions.clone()).collect();
        let split = super::super::kernel::union(&mut super::super::kernel::context(), &regions).unwrap();
        let board = rectangle(-5_000_000, -2_000_000, 2_000_000, 6_000_000);
        for openings in [united, split] {
            let mask = boolean(&board, &openings, Operation::Difference).expect("touching openings cut analytically");
            assert!((mask.area().unwrap().value_nm2 - (56e12 - exact)).abs() < 100.0);
            for (point, covered) in
                [([-2_900_000, 1_050_000], false), ([-2_200_000, 1_050_000], false), ([-2_200_000, 1_750_000], true), ([-2_200_000, 700_000], true)]
            {
                assert_eq!(mask.contains(point).unwrap(), Some(covered), "{point:?}");
            }
            assert!(!mask.display_mesh(500).unwrap().triangles.is_empty());
        }
    }

    #[test]
    fn directed_side_resolves_almost_tangential_arc_without_accepting_the_contact() {
        let lp = Loop2::circle(Vec2::new(0.0, 0.0), 0.3);
        let boundary = Boundary::new(&lp, true).unwrap();
        assert_eq!(boundary.side_near_boundary(Vec2::new(2e-7, 0.3)), Some(false));
        assert_eq!(boundary.side_near_boundary(Vec2::new(2e-7, 0.3 - 2e-13)), Some(true));
        assert_eq!(boundary.side_near_boundary(Vec2::new(0.0, 0.3)), None);
    }

    #[test]
    fn short_parallel_lines_do_not_become_coincident() {
        let first = Seg2::Line { a: Vec2::new(0.0, 0.0), b: Vec2::new(0.00001, 0.0) };
        let second = Seg2::Line { a: Vec2::new(0.000002, 0.000001), b: Vec2::new(0.000012, 0.000001) };
        assert!(!same_support(first, second));
        assert_eq!(intersect_false_line_overlap(first, second), Some(None));
    }

    #[test]
    fn many_difference_preserves_unsupported_cubic_through_kernel() {
        let stock = rectangle(-4_000_000, -4_000_000, 4_000_000, 4_000_000);
        let circle = Regions::circle([-2_000_000, 0], 1_200_000).unwrap();
        let a = Vec2::new(1.0, -1.0);
        let b = Vec2::new(2.0, -1.0);
        let c = Vec2::new(2.0, 1.0);
        let d = Vec2::new(1.0, 1.0);
        let cubic = checked(vec![Region2 {
            outer: Loop2 {
                segs: vec![
                    Seg2::Cubic { p0: a, p1: Vec2::new(1.2, -1.3), p2: Vec2::new(1.8, -1.3), p3: b },
                    Seg2::Line { a: b, b: c },
                    Seg2::Line { a: c, b: d },
                    Seg2::Line { a: d, b: a },
                ],
            },
            holes: Vec::new(),
        }])
        .unwrap();
        let linear = super::super::kernel::boolean(&stock, &circle, Operation::Difference).unwrap();
        let expected = super::super::kernel::boolean(&linear, &cubic, Operation::Difference).unwrap();
        // With no nearby analytic cut, kernel preparation must follow the stock's mode.
        // The distant analytic cutter must not make the original stock assembled.
        let distant = Regions::circle([40_000_000, 0], 1_200_000).unwrap();
        let untouched_stock = rectangle(-4_000_000, -4_000_000, 4_000_000, 4_000_000);
        let curved_only = difference_many(&untouched_stock, &[distant, cubic.clone()]).unwrap();
        assert_eq!(curved_only.regions[0].holes.len(), 1);
        assert!(!untouched_stock.assembled);

        let actual = difference_many(&stock, &[circle, cubic]).unwrap();
        assert_eq!(actual.regions[0].holes.len(), 2);
        assert!((actual.area().unwrap().value_nm2 - expected.area().unwrap().value_nm2).abs() < 100.0);
        assert!(actual.regions.iter().flat_map(Region2::loops).flat_map(|lp| &lp.segs).any(|s| matches!(s, Seg2::Cubic { .. })));
    }
    #[test]
    fn distant_cutters_do_not_consume_the_arrangement_budget() {
        let stock = rectangle(-4_000_000, -4_000_000, 4_000_000, 4_000_000);
        let distant = Regions::circle([40_000_000, 0], 1_200_000).unwrap();
        let local = Regions::circle([0, 0], 1_200_000).unwrap();
        let mut cutters = vec![distant; MAX_LOOPS + 1];
        cutters.push(local);
        let cut = difference_many(&stock, &cutters).expect("a single relevant cutter fits the budget");
        assert_eq!(cut.regions[0].holes.len(), 1);
        assert_eq!(cut.contains([0, 0]).unwrap(), Some(false));
    }

    /// A grid of 33 by 33 crossing strips leaves 1,024 enclosed islands from 67 inputs. Few inputs
    /// and pieces must resolve here, instead of
    /// falling back to the general kernel, which took about 100 times longer on a zone fill (#873).
    #[test]
    fn many_result_loops_stay_in_one_arrangement() {
        const K: i64 = 33;
        const PITCH: i64 = 1_000_000;
        const HALF: i64 = 150_000;
        let span = (K - 1) * PITCH;
        let strips: Vec<_> = (0..K)
            .flat_map(|i| {
                let at = i * PITCH;
                [rectangle(-PITCH, at - HALF, span + PITCH, at + HALF), rectangle(at - HALF, -PITCH, at + HALF, span + PITCH)]
            })
            .collect();
        let stock = rectangle(-5 * PITCH, -5 * PITCH, span + 5 * PITCH, span + 5 * PITCH);
        let (length, width) = ((span + 2 * PITCH) as f64, (2 * HALF) as f64);
        let strip_area = 2.0 * K as f64 * width * length - (K * K) as f64 * width * width;
        let islands = ((K - 1) * (K - 1)) as usize;

        let cut = difference_many(&stock, &strips).expect("1,026 result loops from 67 inputs fit the piece and work budgets");
        assert_eq!(cut.region_count(), islands + 1);
        let expected = stock.area().unwrap().value_nm2 - strip_area;
        assert!((cut.area().unwrap().value_nm2 - expected).abs() < 100.0, "{} vs {expected}", cut.area().unwrap().value_nm2);
        assert_eq!(cut.contains([PITCH / 2, PITCH / 2]).unwrap(), Some(true));
        assert_eq!(cut.contains([0, 0]).unwrap(), Some(false));

        let united = union(&strips).expect("one outline with 1,024 holes stays analytic");
        assert_eq!(united.region_count(), 1);
        assert_eq!(united.regions[0].holes.len(), islands);
        assert!((united.area().unwrap().value_nm2 - strip_area).abs() < 100.0);
    }

    /// A plane with a clearance around each of 1,500 vias takes more input loops than the former
    /// limit of 1,024. It must not fall back to the general kernel, about 35 times slower (#873).
    #[test]
    fn a_plane_with_more_than_a_thousand_clearances_stays_in_one_arrangement() {
        const PITCH: i64 = 1_000_000;
        const DIAMETER: i64 = 800_000;
        let stock = rectangle(-PITCH, -PITCH, 50 * PITCH, 30 * PITCH);
        let vias: Vec<_> = (0..1_500).map(|i| Regions::circle([i % 50 * PITCH, i / 50 * PITCH], DIAMETER).unwrap()).collect();
        let cut = difference_many(&stock, &vias).expect("1,501 input loops fit the limits and the work budget");
        assert_eq!(cut.region_count(), 1);
        assert_eq!(cut.regions[0].holes.len(), vias.len());
        let expected = stock.area().unwrap().value_nm2 - vias.len() as f64 * std::f64::consts::PI * (DIAMETER * DIAMETER) as f64 / 4.0;
        assert!((cut.area().unwrap().value_nm2 / expected - 1.0).abs() < 1e-6);
        assert_eq!(cut.contains([0, 0]).unwrap(), Some(false));
        assert_eq!(cut.contains([PITCH / 2, PITCH / 2]).unwrap(), Some(true));
    }
}
