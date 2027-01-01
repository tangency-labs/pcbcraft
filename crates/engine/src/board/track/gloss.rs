//! Pull-tight gloss of existing copper track chains in the same homotopy class.
//!
//! Only the addressed, unlocked, unconstrained segments take part (`scope: "selected"`).
//! Locked segments, differential pairs, length-matched nets/paths, junctions (degree != 2),
//! and track ends touching a via or pad stay pinned so deliberate geometry, length/skew
//! constraints, and connectivity are preserved. Within each unlocked chain of equal layer and
//! width, iterative corner cutting tries shorter 45° posture shortcuts (direct or two-leg
//! 45° elbows) and accepts a replacement only when it strictly reduces length (or preserves
//! length with fewer corners), stays in the same homotopy class (encloses no other copper or
//! mechanical obstacle), avoids self-intersection, respects footprint track rule areas
//! (`Restriction::Tracks`), and passes the shared overlay clearance probe and board-outline
//! edge clearance and hole-to-copper checks (for example IPC-2221A §6.3 Table 6-1 conductor
//! spacing when configured on the board). The result must add no design check finding.
//!
//! Three strength levels are supported: `off` performs collinear and stacked-duplicate
//! cleanup only, `weak` limits pull-tight to local two-segment corners, and `strong`
//! (default) revisits selected chains until a sweep makes no changes. Repeating strong
//! gloss on the surviving selection is a no-op. If its work bounds are exhausted before
//! convergence, the command refuses the edit rather than publishing a partial result. Planned
//! deletions and reshapes are applied atomically to a private snapshot copy, validated once
//! through the shared copper preparation job (preserving caller relation and net-reconciliation
//! policy), and published as one undo step; `dry_run` returns the same diff without changing
//! revision or history.
use super::{
    design_gate::DesignGate,
    fanout::Drills,
    host_fill::HostFill,
    merge::{Obstacles, report_fits, selected_ids},
    *,
};
use crate::board::{
    clearance::{ClearanceQuery, ObjectKind, ObstacleId, Overlay},
    drc,
    footprint_rule_area::Restriction,
    geometry::{Contour, continues_straight, proximity_interval},
    route::{Posture, elbow},
    work::{Source, yield_unit},
};
use std::{
    future::Future,
    ops::Bound,
    pin::Pin,
    sync::{Arc, atomic::AtomicBool},
    task::{Context, Poll, Waker},
};

/// Accepted `scope` spellings for `pcb.gloss_tracks`.
pub(crate) const SCOPE_NAMES: [&str; 1] = ["selected"];

/// A track gloss has no relation review, so it cannot accept a relation loss or remap.
pub(super) const WOULD_LOSE: &str = "This track gloss would lose board relation references. \
    Delete the relations listed in the details, gloss the tracks, then add them again.";
pub(super) const REMAP_REQUIRED: &str = "This track gloss changes references that board relations pin. \
    Delete the relations listed in the details, gloss the tracks, then add them again.";

/// Cooperative yield cadence for inner loops and chunked sorts.
const WORK_CHUNK: usize = 64;

/// Maximum accepted pull-tight moves per chain in one sweep. Each move improves
/// `(length, corners)`; strong gloss probes once more at the limit to prove stability.
const MAX_CHAIN_MOVES: usize = 64;

/// Maximum sweeps of the surviving selection, including the confirming no-change sweep.
pub(super) const MAX_STRONG_SWEEPS: usize = 64;

// Counts obstacle points inspected inside homotopy bounding boxes so scale regressions can
// prove distant board objects are skipped by the spatial index. Calling test thread only.
#[cfg(test)]
std::thread_local! {
    static HOMOTOPY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reset and read the per-thread homotopy obstacle-point visit counter for scale tests.
#[cfg(test)]
pub(super) fn take_homotopy_visits() -> usize {
    HOMOTOPY_VISITS.with(|visits| visits.replace(0))
}

/// Result of a completed gloss preparation, ready for copper validation and atomic publication.
pub(super) struct PreparedGloss {
    /// Next project when applying a non-empty gloss; `None` for dry runs and no-ops.
    pub(super) candidate: Option<Project>,
    /// Reshaped survivor track IDs requiring contact, tie and net-class validation.
    pub(super) added: BTreeSet<Uuid>,
    pub(super) report: Value,
}

/// Own the immutable inputs while any native or browser work queue advances track glossing.
/// Dropping the continuation cancels all remaining work without publishing any edit.
pub(super) struct Planner {
    work: Pin<Box<dyn Future<Output = Result<PreparedGloss, CommandError>> + Send>>,
    completed: usize,
}

impl Planner {
    /// Capture only owned inputs; the first planning unit runs when polled.
    pub(super) fn new(
        source: Source,
        params: Arc<Value>,
        report_budget: usize,
        sweep_limit: usize,
        canceled: Arc<AtomicBool>,
        host: HostFill,
    ) -> Self {
        Self { work: Box::pin(async move { prepare(source, &params, report_budget, sweep_limit, canceled, host).await }), completed: 0 }
    }

    /// Consume at most `budget` units, retaining sweep and chain state between polls.
    pub(super) fn step(&mut self, budget: usize) -> Option<Result<PreparedGloss, CommandError>> {
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            match self.work.as_mut().poll(&mut context) {
                Poll::Ready(result) => return Some(result),
                Poll::Pending => self.completed = self.completed.saturating_add(1),
            }
        }
        None
    }

    /// Logical progress, not an estimate of total work on a dense board.
    pub(super) fn completed(&self) -> usize {
        self.completed
    }
}

/// Floating-point tolerance in nanometres for comparing segment path lengths.
const LENGTH_EPS_NM: f64 = 1e-6;

/// Deterministic UUID prefix for temporary overlay anchors and glossed chain segments.
/// Never persisted to the project; used only inside a disposable `Overlay`.
const OVERLAY_ANCHOR_ID: Uuid = Uuid::from_u128(0x676c_6f73_735f_616e_6368_6f72_0000_0001);
const OVERLAY_SEGMENT_BASE: u128 = 0x676c_6f73_735f_7365_6700_0000_0000;

/// Gloss strength level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Strength {
    /// Cleanup only: merge collinear and stacked duplicate segments without moving vertices.
    Off,
    /// Local pull-tight across adjacent two-segment corners.
    Weak,
    /// Full pull-tight across multi-corner detours in the same homotopy class.
    #[default]
    Strong,
}

impl Strength {
    /// Stable spellings accepted by command clients.
    pub(crate) const NAMES: [&'static str; 3] = ["off", "weak", "strong"];

    /// Parse the optional `strength` parameter, defaulting to `strong` and rejecting any
    /// spelling outside [`Self::NAMES`] as invalid params.
    fn parse(value: Option<&str>) -> Result<Self, CommandError> {
        match value.unwrap_or("strong") {
            "off" => Ok(Self::Off),
            "weak" => Ok(Self::Weak),
            "strong" => Ok(Self::Strong),
            _ => Err(CommandError::InvalidParams("strength must be off, weak, or strong".into())),
        }
    }

    /// Stable report spelling of this strength (one of [`Self::NAMES`]).
    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Weak => "weak",
            Self::Strong => "strong",
        }
    }
}

/// A maximal simple chain of unlocked selected tracks sharing one layer and width, bounded by
/// pinned endpoints (free ends, junctions, pads, vias, or width/selection boundaries).
#[derive(Clone, Debug)]
struct Chain {
    layer: Uuid,
    width_nm: i64,
    track_ids: Vec<Uuid>,
    vertices: Vec<Point>,
}

/// Shared board clearance state while glossing chains sequentially so later chains respect
/// earlier chains' updated positions. Source and replacement obstacle points are indexed by
/// X coordinate per layer so homotopy checks query only points inside each shortcut's box.
struct GlossContext<'a> {
    query: &'a ClearanceQuery,
    overlay: Overlay<'a>,
    outline: drc::Outline,
    /// Drilled holes, when the board has a hole spacing rule.
    drills: Option<Drills>,
    track_to_src: BTreeMap<Uuid, usize>,
    added_islands: BTreeMap<Uuid, usize>,
    source_points: BTreeMap<Uuid, Vec<(i64, Point, usize, bool)>>,
    glossed_points: BTreeMap<Uuid, BTreeSet<(i64, i64)>>,
    next_added_seq: u128,
}

/// Euclidean length of one segment in nanometres.
fn seg_len(a: Point, b: Point) -> f64 {
    ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64)
}

/// Total Euclidean length of a polyline in nanometres.
fn path_len(points: &[Point]) -> f64 {
    points.windows(2).map(|leg| seg_len(leg[0], leg[1])).sum()
}

/// Exact 2D cross product `(a - o) x (b - o)` in `i128`.
fn cross_i128(o: Point, a: Point, b: Point) -> i128 {
    (i128::from(a.x_nm) - i128::from(o.x_nm)) * (i128::from(b.y_nm) - i128::from(o.y_nm))
        - (i128::from(a.y_nm) - i128::from(o.y_nm)) * (i128::from(b.x_nm) - i128::from(o.x_nm))
}

/// Exact 2D dot product `(a - o) . (b - o)` in `i128`.
fn dot_i128(o: Point, a: Point, b: Point) -> i128 {
    (i128::from(a.x_nm) - i128::from(o.x_nm)) * (i128::from(b.x_nm) - i128::from(o.x_nm))
        + (i128::from(a.y_nm) - i128::from(o.y_nm)) * (i128::from(b.y_nm) - i128::from(o.y_nm))
}

/// Whether `p` lies on the closed segment `a`–`b`.
fn point_on_segment(p: Point, a: Point, b: Point) -> bool {
    cross_i128(a, b, p) == 0
        && p.x_nm >= a.x_nm.min(b.x_nm)
        && p.x_nm <= a.x_nm.max(b.x_nm)
        && p.y_nm >= a.y_nm.min(b.y_nm)
        && p.y_nm <= a.y_nm.max(b.y_nm)
}

/// Whether closed segments `a`–`b` and `c`–`d` intersect or touch anywhere.
fn segments_intersect_or_touch(a: Point, b: Point, c: Point, d: Point) -> bool {
    let o1 = cross_i128(a, b, c).signum();
    let o2 = cross_i128(a, b, d).signum();
    let o3 = cross_i128(c, d, a).signum();
    let o4 = cross_i128(c, d, b).signum();
    if o1 != 0 && o2 != 0 && o3 != 0 && o4 != 0 {
        return o1 != o2 && o3 != o4;
    }
    point_on_segment(c, a, b) || point_on_segment(d, a, b) || point_on_segment(a, c, d) || point_on_segment(b, c, d)
}

/// Worst contact wins across obstacles and legs. Prefer a tighter joint when elbows tie.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum LegFit {
    Clear,
    ExtendedJoint,
    Blocked,
}

/// Position of one candidate leg inside the proposed polyline `verts[..i] ++ cand ++ verts[j + 1..]`.
struct LegContext<'a> {
    verts: &'a [Point],
    i: usize,
    j: usize,
    cand: &'a [Point],
    leg_index: usize,
}

impl<'a> LegContext<'a> {
    /// Intermediate vertices between the chain's start and this leg's start (`cand` then `verts`).
    fn to_start(&self) -> (&'a [Point], &'a [Point]) {
        (&self.cand[1..self.leg_index + 1], &self.verts[1..self.i + 1])
    }

    /// Intermediate vertices between this leg's end and the chain's end (`cand` then `verts`).
    fn to_end(&self) -> (&'a [Point], &'a [Point]) {
        (&self.cand[self.leg_index + 1..self.cand.len() - 1], &self.verts[self.j..self.verts.len() - 1])
    }
}

/// Whether the `leg_radius` copper envelope of `leg_span` on `leg` stays strictly on
/// `end`'s side of the perpendicular bisector between `end` and `other`.
fn span_stays_on_end_side(leg: [Point; 2], leg_span: (f64, f64), leg_radius: f64, end: Point, other: Point) -> bool {
    // `side` is signed distance to the bisector times twice the end separation.
    let side = leg.map(|p| (dot_i128(end, other, other) - 2 * dot_i128(end, other, p)) as f64);
    let margin = 2. * seg_len(end, other) * (leg_radius + LENGTH_EPS_NM);
    [leg_span.0, leg_span.1].iter().all(|&t| (1. - t) * side[0] + t * side[1] > margin)
}

/// Whether every vertex cap in `first`, followed by `second` (reversed when `reverse` is set
/// so vertices closer to the candidate leg fail first), touches `contour` within `half`,
/// yielding every `WORK_CHUNK` checks.
async fn caps_touch_async(contour: &Contour, half: f64, first: &[Point], second: &[Point], reverse: bool, steps: &mut usize) -> bool {
    for &point in first {
        *steps = steps.saturating_add(1);
        if (*steps).is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if !contour.overlaps_segment(point, point, half) {
            return false;
        }
    }
    if reverse {
        for &point in second.iter().rev() {
            *steps = steps.saturating_add(1);
            if (*steps).is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if !contour.overlaps_segment(point, point, half) {
                return false;
            }
        }
    } else {
        for &point in second {
            *steps = steps.saturating_add(1);
            if (*steps).is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if !contour.overlaps_segment(point, point, half) {
                return false;
            }
        }
    }
    true
}

/// Both projections of a continuous contact must fit the retained `end` that the leg reaches
/// through touching vertex caps. When `other` is `Some`, the track also touches the other
/// distinct chain end, so the contact envelope must stay strictly on `end`'s side of their
/// bisector to keep separate end contacts from bridging across an elbow or gap. The probe
/// already found contact, so an indeterminate interval cannot authorize a shortcut.
fn contact_at_one_end(leg: [Point; 2], track: [Point; 2], reach: f64, leg_radius: f64, end: Point, other: Option<Point>) -> LegFit {
    let Some(leg_span) = proximity_interval(leg, track, reach) else { return LegFit::Blocked };
    let Some(track_span) = proximity_interval(track, leg, reach) else { return LegFit::Blocked };
    // Every point of shared copper is within one leg radius of leg_span. Keep that
    // whole envelope strictly on one side of the ends' bisector: otherwise the inside
    // of an elbow can bridge the contacts even when its vertex clears the track.
    if let Some(other) = other
        && !span_stays_on_end_side(leg, leg_span, leg_radius, end, other)
    {
        return LegFit::Blocked;
    }
    let fits = |radius: f64| {
        let covered =
            |line, (lo, hi)| proximity_interval(line, [end, end], radius + LENGTH_EPS_NM).is_some_and(|(start, stop)| start <= lo && stop >= hi);
        covered(leg, leg_span) && covered(track, track_span)
    };
    if fits(reach) {
        return LegFit::Clear;
    }
    // At a 45° junction the copper extends reach / sin(45°) along both lines. Only
    // grant that extra room at a shared centerline joint, not for a nearby pass
    // or a shallower angle (including a short collinear overlap).
    let away = |[a, b]: [Point; 2]| if a == end { b } else { a };
    let joint = leg.contains(&end)
        && point_on_segment(end, track[0], track[1])
        && cross_i128(end, away(leg), away(track)).abs() >= dot_i128(end, away(leg), away(track)).abs();
    if joint && fits(reach * std::f64::consts::SQRT_2) {
        return LegFit::ExtendedJoint;
    }
    LegFit::Blocked
}

/// Stable bottom-up merge sort yielding every `WORK_CHUNK` comparisons/writes so large
/// track or obstacle lists never starve cooperative polling.
async fn merge_sort_by_key_async<T: Copy, K: Ord, F: FnMut(&T) -> K>(mut items: Vec<T>, mut key: F) -> Vec<T> {
    let n = items.len();
    if n <= 1 {
        return items;
    }
    let mut buf: Vec<T> = Vec::with_capacity(n);
    let mut steps = 0usize;
    for &item in &items {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        buf.push(item);
    }
    let mut width = 1usize;
    while width < n {
        let mut lo = 0usize;
        while lo < n {
            let mid = lo.saturating_add(width).min(n);
            let hi = mid.saturating_add(width).min(n);
            let (mut left, mut right, mut dst) = (lo, mid, lo);
            while left < mid && right < hi {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if key(&items[left]) <= key(&items[right]) {
                    buf[dst] = items[left];
                    left += 1;
                } else {
                    buf[dst] = items[right];
                    right += 1;
                }
                dst += 1;
            }
            while left < mid {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                buf[dst] = items[left];
                left += 1;
                dst += 1;
            }
            while right < hi {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                buf[dst] = items[right];
                right += 1;
                dst += 1;
            }
            lo = hi;
        }
        std::mem::swap(&mut items, &mut buf);
        width = width.saturating_mul(2);
    }
    items
}

/// Total Euclidean length of a polyline in nanometres, yielding every `WORK_CHUNK` legs.
async fn path_len_async(points: &[Point], steps: &mut usize) -> f64 {
    let mut total = 0.;
    for leg in points.windows(2) {
        *steps = steps.saturating_add(1);
        if (*steps).is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        total += seg_len(leg[0], leg[1]);
    }
    total
}

/// Whether `p` lies strictly inside the closed polygon `loop_pts` (non-zero winding number,
/// boundary excluded), using exact integer arithmetic and yielding every `WORK_CHUNK` edges.
async fn strictly_inside_loop_async(p: Point, loop_pts: &[Point], steps: &mut usize) -> bool {
    let n = loop_pts.len();
    if n < 3 {
        return false;
    }
    let mut winding: i32 = 0;
    for i in 0..n {
        *steps = steps.saturating_add(1);
        if (*steps).is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let a = loop_pts[i];
        let b = loop_pts[(i + 1) % n];
        if point_on_segment(p, a, b) {
            return false;
        }
        if a.y_nm <= p.y_nm {
            if b.y_nm > p.y_nm && cross_i128(a, b, p) > 0 {
                winding += 1;
            }
        } else if b.y_nm <= p.y_nm && cross_i128(a, b, p) < 0 {
            winding -= 1;
        }
    }
    winding != 0
}

/// Whether `cand` (replacing `verts[i..=j]`) intersects or folds back onto the rest of the
/// same chain (`verts[0..=i]` or `verts[j..]`), yielding every `WORK_CHUNK` leg checks.
async fn candidate_self_intersects_async(verts: &[Point], i: usize, j: usize, cand: &[Point], steps: &mut usize) -> bool {
    let cand_legs = cand.len().saturating_sub(1);
    for c_idx in 0..cand_legs {
        let (u, v) = (cand[c_idx], cand[c_idx + 1]);
        // Check against legs before `i`.
        for k in 0..i {
            *steps = steps.saturating_add(1);
            if (*steps).is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let (p, q) = (verts[k], verts[k + 1]);
            if c_idx == 0 && k + 1 == i {
                // Shared endpoint `q == u == verts[i]`: reject 180° foldback onto `p`–`q`.
                if cross_i128(u, p, v) == 0 && dot_i128(u, p, v) > 0 {
                    return true;
                }
            } else if segments_intersect_or_touch(u, v, p, q) {
                return true;
            }
        }
        // Check against legs after `j`.
        for k in j..verts.len().saturating_sub(1) {
            *steps = steps.saturating_add(1);
            if (*steps).is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let (p, q) = (verts[k], verts[k + 1]);
            if c_idx + 1 == cand_legs && k == j {
                // Shared endpoint `v == p == verts[j]`: reject 180° foldback onto `p`–`q`.
                if cross_i128(v, u, q) == 0 && dot_i128(v, u, q) > 0 {
                    return true;
                }
            } else if segments_intersect_or_touch(u, v, p, q) {
                return true;
            }
        }
    }
    false
}

/// Replace `verts[i..=j]` with a non-longer `cand`, shifting the tail in bounded chunks.
async fn splice_shrink_async(verts: &mut Vec<Point>, i: usize, j: usize, cand: &[Point]) {
    let old_len = j - i + 1;
    debug_assert!(cand.len() <= old_len);
    for (offset, &pt) in cand.iter().enumerate() {
        verts[i + offset] = pt;
    }
    let shift = old_len - cand.len();
    if shift > 0 {
        let new_len = verts.len() - shift;
        let mut steps = 0usize;
        for dst in (i + cand.len())..new_len {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            verts[dst] = verts[dst + shift];
        }
        verts.truncate(new_len);
    }
}

/// Remove any interior vertex where consecutive legs continue straight in the same direction,
/// compacting in O(n) with cooperative yields every `WORK_CHUNK` steps.
async fn collapse_collinear_async(verts: &mut Vec<Point>) {
    if verts.len() < 3 {
        return;
    }
    let mut write = 1usize;
    let mut steps = 0usize;
    for read in 1..verts.len() {
        steps = steps.saturating_add(1);
        if steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        let next = verts[read];
        while write >= 2 && continues_straight(verts[write - 2], verts[write - 1], next) {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            write -= 1;
        }
        verts[write] = next;
        write += 1;
    }
    verts.truncate(write);
}

/// Total Euclidean length (rounded to whole nanometres) of the tracks in `active`, yielding
/// every `WORK_CHUNK` scanned tracks.
async fn total_length_nm(view: BoardView<'_>, active: &BTreeSet<Uuid>) -> u64 {
    let mut sum = 0.;
    for (index, track) in view.tracks().iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if active.contains(&track.id) {
            sum += seg_len(track.start, track.end);
        }
    }
    sum.round().max(0.) as u64
}

/// Indexed endpoint graph used to decompose unlocked selected tracks into maximal chains.
struct ChainGraph<'a> {
    active_by_id: BTreeMap<Uuid, &'a Track>,
    board_ends: BTreeMap<(Uuid, i64, i64), usize>,
    adj: BTreeMap<(Uuid, i64, i64), Vec<Uuid>>,
    obstacles: Obstacles,
}

impl<'a> ChainGraph<'a> {
    /// Whether `at` on `layer` is an unpinned degree-2 interior vertex shared by two active
    /// unlocked tracks of equal width `width_nm`, with no via or pad touching it.
    fn is_free_interior(&self, layer: Uuid, width_nm: i64, at: Point) -> bool {
        let key = (layer, at.x_nm, at.y_nm);
        if self.board_ends.get(&key) != Some(&2) {
            return false;
        }
        let Some(incident) = self.adj.get(&key) else { return false };
        if incident.len() != 2 {
            return false;
        }
        let same_width = incident.iter().all(|id| self.active_by_id.get(id).is_some_and(|t| t.width_nm == width_nm));
        same_width && !self.obstacles.touch(at, layer, width_nm)
    }

    /// Walk one maximal simple chain starting at `(start_id, start_pt)`, yielding every
    /// `WORK_CHUNK` vertex checks.
    async fn walk_chain_async(&self, start_id: Uuid, start_pt: Point, visited: &mut BTreeSet<Uuid>, steps: &mut usize) -> Chain {
        let first = self.active_by_id[&start_id];
        let layer = first.layer;
        let width_nm = first.width_nm;
        let mut track_ids = vec![start_id];
        visited.insert(start_id);
        let mut cur = if first.start == start_pt { first.end } else { first.start };
        let mut vertices = vec![start_pt, cur];
        while cur != start_pt {
            *steps = steps.saturating_add(1);
            if (*steps).is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if !self.is_free_interior(layer, width_nm, cur) {
                break;
            }
            let key = (layer, cur.x_nm, cur.y_nm);
            let next_id = self.adj.get(&key).and_then(|ids| ids.iter().copied().find(|id| !visited.contains(id)));
            let Some(next_id) = next_id else { break };
            let next_track = self.active_by_id[&next_id];
            visited.insert(next_id);
            track_ids.push(next_id);
            cur = if next_track.start == cur { next_track.end } else { next_track.start };
            vertices.push(cur);
        }
        Chain { layer, width_nm, track_ids, vertices }
    }
}

/// Decompose `active` unlocked tracks into maximal simple chains sharing `(layer, width_nm)`.
async fn decompose_chains(view: BoardView<'_>, active: &BTreeSet<Uuid>) -> Vec<Chain> {
    let tracks = view.tracks();
    let mut board_ends: BTreeMap<(Uuid, i64, i64), usize> = BTreeMap::new();
    let mut active_by_id: BTreeMap<Uuid, &Track> = BTreeMap::new();
    let mut adj: BTreeMap<(Uuid, i64, i64), Vec<Uuid>> = BTreeMap::new();
    for (index, track) in tracks.iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        for end in [track.start, track.end] {
            *board_ends.entry((track.layer, end.x_nm, end.y_nm)).or_default() += 1;
        }
        if active.contains(&track.id) && !track.locked {
            active_by_id.insert(track.id, track);
            adj.entry((track.layer, track.start.x_nm, track.start.y_nm)).or_default().push(track.id);
            adj.entry((track.layer, track.end.x_nm, track.end.y_nm)).or_default().push(track.id);
        }
    }
    let mut adj_steps = 0usize;
    for ids in adj.values_mut() {
        adj_steps = adj_steps.saturating_add(1);
        if adj_steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if ids.len() > 1 {
            let taken = std::mem::take(ids);
            *ids = merge_sort_by_key_async(taken, |&id| id).await;
        }
    }
    let obstacles = Obstacles::new_async(view.project(), view).await;
    let graph = ChainGraph { active_by_id, board_ends, adj, obstacles };

    let mut visited: BTreeSet<Uuid> = BTreeSet::new();
    let mut chains = Vec::new();
    let mut walk_steps = 0usize;

    // Pass 1: open chains anchored at a pinned endpoint.
    for (&id, &track) in &graph.active_by_id {
        walk_steps = walk_steps.saturating_add(1);
        if walk_steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if visited.contains(&id) {
            continue;
        }
        let start_pinned = !graph.is_free_interior(track.layer, track.width_nm, track.start);
        let end_pinned = !graph.is_free_interior(track.layer, track.width_nm, track.end);
        if start_pinned {
            chains.push(graph.walk_chain_async(id, track.start, &mut visited, &mut walk_steps).await);
        } else if end_pinned {
            chains.push(graph.walk_chain_async(id, track.end, &mut visited, &mut walk_steps).await);
        }
    }
    // Pass 2: pure closed cycles (no pinned vertex) break deterministically at lowest-UUID start.
    for (&id, &track) in &graph.active_by_id {
        walk_steps = walk_steps.saturating_add(1);
        if walk_steps.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if !visited.contains(&id) {
            chains.push(graph.walk_chain_async(id, track.start, &mut visited, &mut walk_steps).await);
        }
    }
    chains
}

impl<'a> GlossContext<'a> {
    /// Build a gloss context over `query`'s pre-gloss obstacles, mapping each view track to
    /// its source object index, indexing obstacle reference points per layer by X coordinate,
    /// and starting from an empty working overlay.
    async fn new(query: &'a ClearanceQuery, view: BoardView<'_>) -> Self {
        let mut track_to_src = BTreeMap::new();
        let mut source_points: BTreeMap<Uuid, Vec<(i64, Point, usize, bool)>> = BTreeMap::new();
        let tracks = view.tracks();
        // `query.objects()` holds pads first, then `view.tracks()` in exact slice order.
        let objects = query.objects();
        let mut build_steps = 0usize;
        for (src_idx, object) in objects.iter().enumerate() {
            build_steps = build_steps.saturating_add(1);
            if build_steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if let Ok(id) = Uuid::parse_str(&object.name)
                && tracks.binary_search_by_key(&id, |t| t.id).is_ok()
            {
                track_to_src.insert(id, src_idx);
            }
            let has_core_ends = !object.mechanical && object.contour.core[0] != object.contour.core[1];
            for &layer in &object.layers {
                build_steps = build_steps.saturating_add(1);
                if build_steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let list = source_points.entry(layer).or_default();
                list.push((object.at.x_nm, object.at, src_idx, false));
                if has_core_ends {
                    list.push((object.contour.core[0].x_nm, object.contour.core[0], src_idx, true));
                    list.push((object.contour.core[1].x_nm, object.contour.core[1], src_idx, true));
                }
            }
        }
        for list in source_points.values_mut() {
            yield_unit().await;
            let taken = std::mem::take(list);
            *list = merge_sort_by_key_async(taken, |&(x, ..)| x).await;
        }
        Self {
            query,
            overlay: query.overlay(),
            outline: view.outline_edges(),
            drills: Drills::new(view, query),
            track_to_src,
            added_islands: BTreeMap::new(),
            source_points,
            glossed_points: BTreeMap::new(),
            next_added_seq: 1,
        }
    }

    /// Whether replacing `old_slice` with `cand` (sharing endpoints) sweeps over no obstacle
    /// point on `chain.layer`, keeping the route in the same homotopy class. Source copper
    /// already removed from the working overlay by an earlier glossed chain is skipped; that
    /// chain's replacement vertices come from `glossed_points` instead. Pads, vias and other
    /// copper touching an end of the chain are skipped whole. Of a track attached there only an
    /// end that is the chain's own end is skipped: its midpoint and other end must stay outside
    /// the loop. Queries only obstacle points inside the swept loop's X range so large boards
    /// avoid per-chain full scans.
    async fn homotopy_clear(&self, chain: &Chain, chain_src: &BTreeSet<usize>, old_slice: &[Point], cand: &[Point], steps: &mut usize) -> bool {
        if old_slice.len() < 2 || cand.len() < 2 {
            return true;
        }
        let mut loop_pts = Vec::with_capacity(old_slice.len() + cand.len().saturating_sub(2));
        for &point in old_slice {
            *steps = steps.saturating_add(1);
            if (*steps).is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            loop_pts.push(point);
        }
        if cand.len() > 2 {
            for &point in cand[1..cand.len() - 1].iter().rev() {
                loop_pts.push(point);
            }
        }
        if loop_pts.len() < 3 {
            return true;
        }
        let (mut min_x, mut max_x) = (i64::MAX, i64::MIN);
        let (mut min_y, mut max_y) = (i64::MAX, i64::MIN);
        for &pt in &loop_pts {
            *steps = steps.saturating_add(1);
            if (*steps).is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            min_x = min_x.min(pt.x_nm);
            max_x = max_x.max(pt.x_nm);
            min_y = min_y.min(pt.y_nm);
            max_y = max_y.max(pt.y_nm);
        }
        if min_x.saturating_add(1) >= max_x || min_y.saturating_add(1) >= max_y {
            return true;
        }
        let start = chain.vertices[0];
        let end = chain.vertices[chain.vertices.len() - 1];
        let half = chain.width_nm as f64 / 2.;
        if let Some(points) = self.source_points.get(&chain.layer) {
            let first = points.partition_point(|&(x, ..)| x <= min_x);
            for &(x, pt, idx, is_core) in &points[first..] {
                if x >= max_x {
                    break;
                }
                *steps = steps.saturating_add(1);
                if (*steps).is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                #[cfg(test)]
                HOMOTOPY_VISITS.with(|visits| visits.set(visits.get() + 1));
                if pt.y_nm <= min_y || pt.y_nm >= max_y || (is_core && (pt == start || pt == end)) {
                    continue;
                }
                if chain_src.contains(&idx) || self.overlay.object(ObstacleId::Source(idx)).is_none() {
                    continue;
                }
                let object = &self.query.objects()[idx];
                if object.kind != ObjectKind::Track
                    && (object.contour.overlaps_segment(start, start, half) || object.contour.overlaps_segment(end, end, half))
                {
                    continue;
                }
                if strictly_inside_loop_async(pt, &loop_pts, steps).await {
                    return false;
                }
            }
        }
        if let Some(extra) = self.glossed_points.get(&chain.layer) {
            for &(x, y) in extra.range((Bound::Excluded((min_x, i64::MAX)), Bound::Excluded((max_x, i64::MIN)))) {
                *steps = steps.saturating_add(1);
                if (*steps).is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                #[cfg(test)]
                HOMOTOPY_VISITS.with(|visits| visits.set(visits.get() + 1));
                if y <= min_y || y >= max_y {
                    continue;
                }
                let pt = Point { x_nm: x, y_nm: y };
                if pt == start || pt == end {
                    continue;
                }
                if strictly_inside_loop_async(pt, &loop_pts, steps).await {
                    return false;
                }
            }
        }
        true
    }

    /// Whether one candidate leg in `context` satisfies footprint rule areas
    /// (`Restriction::Tracks`), clearance, hole-to-copper spacing, net isolation, and board
    /// outline edge clearance against the current overlay. Copper already connected to `chain`
    /// may touch the leg only when a continuous sequence of touching shared vertex caps connects
    /// the leg back to a retained chain end, because an isolated pass can close a loop. For a
    /// track, check both centerlines' full contact spans against that connected end, and when
    /// the track touches both distinct ends keep both the leg and any touching retained leg on
    /// the opposite side strictly on their own sides of the ends' bisector.
    async fn leg_clear(&self, chain: &Chain, first_src: usize, chain_island: usize, context: LegContext<'_>) -> Result<LegFit, CommandError> {
        let a = context.cand[context.leg_index];
        let b = context.cand[context.leg_index + 1];
        let (layer, half) = (chain.layer, chain.width_nm as f64 / 2.);
        if !Posture::Diagonal.allows(a, b) {
            return Ok(LegFit::Blocked);
        }
        let contour = Contour::capsule(a, b, half);
        let nets = &self.query.objects()[first_src].intended_nets;
        if self.query.authority().restricted_area(&contour, &[layer], Restriction::Tracks, nets)?.is_some() {
            return Ok(LegFit::Blocked);
        }
        if self.drills.as_ref().is_some_and(|drills| drills.blocking_hole(self.query, first_src, &contour, &[layer]).is_some()) {
            return Ok(LegFit::Blocked);
        }
        let verts = context.verts;
        let start = verts[0];
        let end = verts[verts.len() - 1];
        let mut fit = LegFit::Clear;
        let mut check_steps = 0usize;
        let results = self.overlay.probe(&contour, &[layer], Some(ObstacleId::Added(OVERLAY_ANCHOR_ID)))?;
        for (index, decision) in results.decisions.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(object) = self.overlay.object(decision.obstacle) else { continue };
            let object_island = match decision.obstacle {
                ObstacleId::Source(_) => object.island,
                ObstacleId::Added(id) => self.added_islands.get(&id).copied().unwrap_or(object.island),
            };
            if !object.mechanical && !decision.conflicting_nets && object_island == chain_island {
                if !decision.touches {
                    continue;
                }
                let start_touches = object.contour.overlaps_segment(start, start, half);
                let end_touches = if end == start { start_touches } else { object.contour.overlaps_segment(end, end, half) };
                if !start_touches && !end_touches {
                    return Ok(LegFit::Blocked);
                }
                let (c_start, v_start) = context.to_start();
                let start_connected = start_touches && caps_touch_async(&object.contour, half, c_start, v_start, true, &mut check_steps).await;
                let (c_end, v_end) = context.to_end();
                let end_connected = end_touches && caps_touch_async(&object.contour, half, c_end, v_end, false, &mut check_steps).await;
                if !start_connected && !end_connected {
                    return Ok(LegFit::Blocked);
                }
                // An oval pad has a centerline too, but it is judged whole like other pads.
                let is_track = object.kind == ObjectKind::Track || matches!(decision.obstacle, ObstacleId::Added(_));
                if let Some(track) = object.contour.track_centerline().filter(|_| is_track) {
                    // Reaching both distinct chain ends through touching caps bridges their contacts.
                    if start != end && start_connected && end_connected {
                        return Ok(LegFit::Blocked);
                    }
                    let assigned_end = if start_connected { start } else { end };
                    let other = (start != end && start_touches && end_touches).then_some(if assigned_end == start { end } else { start });
                    let reach = half + object.contour.radius;
                    let leg_fit = contact_at_one_end([a, b], track, reach, half, assigned_end, other);
                    if leg_fit == LegFit::Blocked {
                        return Ok(LegFit::Blocked);
                    }
                    if let Some(other) = other {
                        let other_side = if assigned_end == end { &verts[..=context.i] } else { &verts[context.j..] };
                        for retained in other_side.windows(2) {
                            check_steps = check_steps.saturating_add(1);
                            if check_steps.is_multiple_of(WORK_CHUNK) {
                                yield_unit().await;
                            }
                            if contour.overlaps_segment(retained[0], retained[1], half)
                                && let Some(ret_span) = proximity_interval([retained[0], retained[1]], track, reach + LENGTH_EPS_NM)
                                && !span_stays_on_end_side([retained[0], retained[1]], ret_span, half, other, assigned_end)
                            {
                                return Ok(LegFit::Blocked);
                            }
                        }
                    }
                    fit = fit.max(leg_fit);
                }
                continue;
            }
            if decision.conflicting_nets || decision.clearance_violation || decision.touches {
                return Ok(LegFit::Blocked);
            }
        }
        let baseline = self.query.authority().rules().values;
        let rules = results.probe_rules.as_ref().map_or(baseline, |applied| applied.hard_values(baseline));
        Ok(if self.outline.allows_copper(&contour, rules.edge_clearance_nm) { fit } else { LegFit::Blocked })
    }

    /// Whether any external copper in the current overlay touches `chain` away from both of
    /// its endpoints (read-only). A contact through an unchanged endpoint remains connected.
    /// Any external copper that touches only elsewhere pins the chain; a shorter clear route
    /// alone cannot prove topology.
    async fn has_unpinned_attachment(&self, chain: &Chain, src: &BTreeSet<usize>) -> Result<bool, CommandError> {
        let half = chain.width_nm as f64 / 2.;
        let layer = [chain.layer];
        let anchors = [chain.vertices[0], chain.vertices[chain.vertices.len() - 1]].map(|p| Contour::capsule(p, p, half));
        let mut steps = 0usize;
        for pair in chain.vertices.windows(2) {
            steps = steps.saturating_add(1);
            if steps.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let leg = Contour::capsule(pair[0], pair[1], half);
            for id in self.overlay.candidates(&leg, &layer)? {
                steps = steps.saturating_add(1);
                if steps.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if matches!(id, ObstacleId::Source(index) if src.contains(&index)) {
                    continue;
                }
                if self
                    .overlay
                    .object(id)
                    .is_some_and(|obj| !obj.mechanical && obj.contour.gap(&leg) <= 0. && anchors.iter().all(|end| obj.contour.gap(end) > 0.))
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Pull-tight gloss one chain in place, updating the shared overlay with its final legs.
    /// The chain's sources are hidden behind a zero-radius net anchor while shortcuts are
    /// searched. An unchanged chain restores its source slots; a changed chain publishes its
    /// final legs and vertices for later chains and returns `Some(final_vertices)`. A
    /// clearance-probe error during the search is returned after the anchor is released and
    /// before any leg is published; overlay errors (for example `CapExceeded`) propagate and
    /// abort the whole preparation.
    async fn gloss_chain(&mut self, chain: &Chain, strength: Strength) -> Result<Option<Vec<Point>>, CommandError> {
        if strength == Strength::Off || chain.vertices.len() < 3 {
            return Ok(None);
        }
        let mut src_indices = Vec::with_capacity(chain.track_ids.len());
        let mut chain_src_set = BTreeSet::new();
        for (index, id) in chain.track_ids.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let Some(&src) = self.track_to_src.get(id) else {
                return Ok(None);
            };
            src_indices.push(src);
            chain_src_set.insert(src);
        }
        let first_src = src_indices[0];
        let chain_island = self.query.objects()[first_src].island;
        if self.has_unpinned_attachment(chain, &chain_src_set).await? {
            return Ok(None);
        }

        let mut verts = Vec::with_capacity(chain.vertices.len());
        for (index, &pt) in chain.vertices.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            verts.push(pt);
        }

        // Hide this chain's original segments while keeping its net membership via a zero-radius anchor.
        self.overlay.add(OVERLAY_ANCHOR_ID, Contour::capsule(verts[0], verts[0], 0.), vec![chain.layer], Some(first_src))?;
        for (index, &src) in src_indices.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            self.overlay.remove(src)?;
        }

        let mut changed = false;
        let mut gloss_result: Result<(), CommandError> = Ok(());
        let mut search_steps = 0usize;
        for pass in 0..=MAX_CHAIN_MOVES {
            yield_unit().await;
            if pass == MAX_CHAIN_MOVES && strength != Strength::Strong {
                break;
            }
            let max_span = match strength {
                Strength::Off => 0,
                Strength::Weak => 2.min(verts.len() - 1),
                Strength::Strong => (verts.len() - 1).min(MAX_PATH_POINTS),
            };
            let mut improved = false;
            'search: for span in (2..=max_span).rev() {
                if span >= verts.len() {
                    continue;
                }
                for i in 0..=(verts.len() - 1 - span) {
                    search_steps = search_steps.saturating_add(1);
                    if search_steps.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    let j = i + span;
                    let (a, b) = (verts[i], verts[j]);
                    if a == b {
                        continue;
                    }
                    let old_slice = &verts[i..=j];
                    let old_len = path_len_async(old_slice, &mut search_steps).await;
                    let old_corners = j - i - 1;

                    let mut candidates: Vec<Vec<Point>> = Vec::with_capacity(3);
                    if Posture::Diagonal.allows(a, b) {
                        candidates.push(vec![a, b]);
                    }
                    for flipped in [false, true] {
                        let cand = elbow(a, b, Posture::Diagonal, flipped);
                        if cand.len() <= old_slice.len() && !candidates.contains(&cand) {
                            candidates.push(cand);
                        }
                    }

                    // Keep only candidates that strictly improve `(length, corners)` and preserve posture.
                    let mut ranked: Vec<(f64, usize, usize, Vec<Point>)> = candidates
                        .into_iter()
                        .filter_map(|cand| {
                            let cand_len = path_len(&cand);
                            let cand_corners = cand.len().saturating_sub(2);
                            let strictly_shorter = cand_len + LENGTH_EPS_NM < old_len;
                            let fewer_corners = (cand_len - old_len).abs() <= LENGTH_EPS_NM && cand_corners < old_corners;
                            if !strictly_shorter && !fewer_corners {
                                return None;
                            }
                            // Tie-break in favor of an elbow that aligns straight with an adjacent leg.
                            let mut continuity_penalty = 2usize;
                            if i > 0 && continues_straight(verts[i - 1], cand[0], cand[1]) {
                                continuity_penalty -= 1;
                            }
                            if j + 1 < verts.len() && continues_straight(cand[cand.len() - 2], cand[cand.len() - 1], verts[j + 1]) {
                                continuity_penalty -= 1;
                            }
                            Some((cand_len, cand_corners, continuity_penalty, cand))
                        })
                        .collect();
                    ranked.sort_by(|left, right| left.0.total_cmp(&right.0).then(left.1.cmp(&right.1)).then(left.2.cmp(&right.2)));

                    // A newly allowed acute joint should not displace an equally short,
                    // equally continuous elbow that leaves the end with less overlap.
                    let mut chosen = None;
                    for (length, corners, penalty, cand) in ranked {
                        let rank = (length, corners, penalty);
                        if let Some((previous, _)) = &chosen
                            && *previous != rank
                        {
                            break;
                        }
                        if candidate_self_intersects_async(&verts, i, j, &cand, &mut search_steps).await
                            || !self.homotopy_clear(chain, &chain_src_set, old_slice, &cand, &mut search_steps).await
                        {
                            continue;
                        }
                        let mut fit = LegFit::Clear;
                        for leg_index in 0..cand.len().saturating_sub(1) {
                            yield_unit().await;
                            let context = LegContext { verts: &verts, i, j, cand: &cand, leg_index };
                            match self.leg_clear(chain, first_src, chain_island, context).await {
                                Ok(result) => fit = fit.max(result),
                                Err(err) => {
                                    gloss_result = Err(err);
                                    break 'search;
                                }
                            }
                            if fit == LegFit::Blocked {
                                break;
                            }
                        }
                        match fit {
                            LegFit::Clear => {
                                chosen = Some((rank, cand));
                                break;
                            }
                            LegFit::ExtendedJoint => {
                                chosen.get_or_insert((rank, cand));
                            }
                            LegFit::Blocked => {}
                        }
                    }
                    if let Some((_, cand)) = chosen {
                        if pass == MAX_CHAIN_MOVES {
                            gloss_result = Err(CommandError::CapExceeded(format!(
                                "strong gloss did not converge within {MAX_CHAIN_MOVES} moves in one chain; gloss fewer tracks at a time"
                            )));
                            break 'search;
                        }
                        splice_shrink_async(&mut verts, i, j, &cand).await;
                        collapse_collinear_async(&mut verts).await;
                        changed = true;
                        improved = true;
                        break 'search;
                    }
                }
            }
            if gloss_result.is_err() || !improved {
                break;
            }
        }

        self.overlay.remove_added(OVERLAY_ANCHOR_ID)?;
        gloss_result?;
        if !changed {
            for (index, src) in src_indices.into_iter().enumerate() {
                if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                self.overlay.restore_source(src)?;
            }
            return Ok(None);
        }

        // Publish final chain legs into the overlay so subsequent chains respect them.
        let radius = chain.width_nm as f64 / 2.;
        for (index, leg) in verts.windows(2).enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let id = Uuid::from_u128(OVERLAY_SEGMENT_BASE | self.next_added_seq);
            self.next_added_seq += 1;
            self.overlay.add(id, Contour::capsule(leg[0], leg[1], radius), vec![chain.layer], Some(first_src))?;
            self.added_islands.insert(id, chain_island);
        }
        let extra = self.glossed_points.entry(chain.layer).or_default();
        for (index, &p) in verts.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            extra.insert((p.x_nm, p.y_nm));
        }
        Ok(Some(verts))
    }
}

/// Apply planned deletions and reshapes atomically to a private board copy, validating track
/// geometry and lock protection without committing intermediate relation stages.
async fn apply_edits_to_project(
    project: &Arc<Project>,
    removed: &[Uuid],
    reshaped: &[(Uuid, Point, Point)],
    carried: &BTreeMap<Uuid, Uuid>,
) -> Result<Arc<Project>, CommandError> {
    let mut removed_set = BTreeSet::new();
    for (index, &id) in removed.iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        removed_set.insert(id);
    }
    let mut reshaped_map = BTreeMap::new();
    for (index, &(id, start, end)) in reshaped.iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        reshaped_map.insert(id, (start, end));
    }
    let mut tracks = Vec::with_capacity(project.board.tracks.len().saturating_sub(removed_set.len()));
    for (index, track) in project.board.tracks.iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if removed_set.contains(&track.id) {
            continue;
        }
        if let Some(&(start, end)) = reshaped_map.get(&track.id) {
            tracks.push(Track { start, end, ..track.clone() });
        } else {
            tracks.push(track.clone());
        }
    }
    let mut vias = project.board.vias.clone();
    yield_unit().await;
    validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = (**project).clone();
    let board = Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    if !carried.is_empty()
        && let Some(nets) = board.local_nets.with_track_fragments_async(carried, WORK_CHUNK).await
    {
        board.local_nets = Arc::new(nets);
    }
    if let Some(nets) = board.local_nets.without_deleted_objects(board) {
        board.local_nets = Arc::new(nets);
    }
    protect_locked(project, &next)?;
    Ok(Arc::new(next))
}

/// Try each chain once in deterministic order on the current working snapshot. The shared
/// overlay preserves clearance against earlier replacements in this sweep. Apply the planned
/// edits and final collinear merge atomically to the working snapshot; return whether it changed.
async fn apply_gloss_sweep(
    base_source: &Source,
    current: &mut Arc<Project>,
    active: &mut BTreeSet<Uuid>,
    strength: Strength,
) -> Result<bool, CommandError> {
    let target = base_source.target;
    let effective = current.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?.effective_rules();
    let sweep_source = Source {
        fill_authority: current.fill_authority(),
        fill_slot_stamp: None,
        snapshot: current.clone(),
        session: base_source.session.clone(),
        opening: base_source.opening,
        revision: base_source.revision,
        target,
        effective,
    };
    let mut prep = crate::board::clearance::preparation::Preparation::new(sweep_source);
    let query = loop {
        if let Some(query) = prep.step(WORK_CHUNK)? {
            break query;
        }
        yield_unit().await;
    };
    let (removed, reshaped, carried) = {
        let view = current.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let chains = decompose_chains(view, active).await;
        let mut ctx = GlossContext::new(&query, view).await;
        let mut removed = Vec::new();
        let mut reshaped = Vec::new();
        let mut carried = BTreeMap::new();
        for chain in &chains {
            yield_unit().await;
            let Some(final_verts) = ctx.gloss_chain(chain, strength).await? else {
                continue;
            };
            let pool = merge_sort_by_key_async(chain.track_ids.clone(), |&id| id).await;
            let new_count = final_verts.len().saturating_sub(1);
            let local = &current.board.local_nets;
            let carrier = pool.iter().copied().find(|&id| local.copper(id).is_some());
            if let Some(carrier) = carrier
                && pool[..new_count].iter().all(|&id| local.copper(id).is_none())
            {
                for (idx, &id) in pool[..new_count].iter().enumerate() {
                    if idx > 0 && idx.is_multiple_of(WORK_CHUNK) {
                        yield_unit().await;
                    }
                    carried.insert(id, carrier);
                }
            }
            for idx in 0..new_count {
                if idx > 0 && idx.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let id = pool[idx];
                let (start, end) = (final_verts[idx], final_verts[idx + 1]);
                if let Ok(pos) = view.tracks().binary_search_by_key(&id, |t| t.id) {
                    let cur = &view.tracks()[pos];
                    if cur.start != start || cur.end != end {
                        reshaped.push((id, start, end));
                    }
                }
            }
            for (offset, &id) in pool[new_count..].iter().enumerate() {
                if offset > 0 && offset.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                removed.push(id);
            }
        }
        (removed, reshaped, carried)
    };
    if removed.is_empty() && reshaped.is_empty() {
        return Ok(false);
    }
    let removed = merge_sort_by_key_async(removed, |&id| id).await;
    let reshaped = merge_sort_by_key_async(reshaped, |&(id, ..)| id).await;
    *current = apply_edits_to_project(current, &removed, &reshaped, &carried).await?;
    for (index, id) in removed.iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        active.remove(id);
    }
    if let Some(merged) = merge::apply_to_project(current, target, active).await? {
        *current = merged;
    }
    Ok(true)
}

/// One name for all `edited` tracks of a layer that touch each other, directly or through other
/// copper, on the board as saved. Glossing leaves such copper under fewer of its IDs, so a finding
/// that stays may name another of them.
async fn edited_copper(source: &Source, edited: &BTreeMap<Uuid, Track>) -> Result<BTreeMap<String, String>, CommandError> {
    let mut prep = crate::board::clearance::preparation::Preparation::new(source.clone());
    let query = loop {
        if let Some(query) = prep.step(WORK_CHUNK)? {
            break query;
        }
        yield_unit().await;
    };
    let mut names = BTreeMap::new();
    for (index, item) in query.objects().iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        if item.kind == ObjectKind::Track
            && let Some(track) = Uuid::parse_str(&item.name).ok().and_then(|id| edited.get(&id))
        {
            names.insert(item.name.clone(), format!("copper {} on {}", item.island, track.layer));
        }
    }
    Ok(names)
}

/// Plan and validate pull-tight track glossing against an immutable board snapshot without
/// mutating live state or running intermediate relation finalizations. Yields across
/// selection validation, chain decomposition, sweeps, candidate updates, and report sizing
/// so worker cancellation stays responsive.
async fn prepare(
    source: Source,
    params: &Value,
    report_budget: usize,
    sweep_limit: usize,
    canceled: Arc<AtomicBool>,
    host: HostFill,
) -> Result<PreparedGloss, CommandError> {
    let target = source.target;
    let revision = source.revision;
    let scope = params.get("scope").and_then(Value::as_str).unwrap_or("selected");
    if !SCOPE_NAMES.contains(&scope) {
        return Err(CommandError::InvalidParams("scope must be selected".into()));
    }
    let strength = Strength::parse(params.get("strength").and_then(Value::as_str))?;
    let dry_run = params["dry_run"].as_bool().unwrap_or(false);

    let (selected, locked, skipped, original_tracks, length_before_nm, corners_before) = {
        let view = source.snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let selected = selected_ids(params, view.tracks()).await?;
        if selected.is_empty() {
            return Err(CommandError::InvalidParams("name at least one track to gloss".into()));
        }
        let mut protected_reasons: BTreeMap<Uuid, &'static str> = BTreeMap::new();
        if !source.snapshot.differential_pairs().is_empty() || !source.snapshot.board.matching_groups.is_empty() {
            let mut prep = crate::board::clearance::preparation::Preparation::new(source.clone());
            let query = loop {
                if let Some(query) = prep.step(WORK_CHUNK)? {
                    break query;
                }
                yield_unit().await;
            };
            let reserved = super::straighten::Reserved::for_cleanup(&source.snapshot, view, &query)?;
            let mut sources = BTreeMap::new();
            for (index, item) in query.objects().iter().enumerate() {
                if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if item.kind == ObjectKind::Track
                    && let Ok(id) = Uuid::parse_str(&item.name)
                    && selected.contains(&id)
                {
                    sources.insert(id, index);
                }
            }
            for (index, &id) in selected.iter().enumerate() {
                if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                let Some(&src) = sources.get(&id) else {
                    return Err(CommandError::Unavailable("Track contour unavailable.".into()));
                };
                if let Some(reason) = reserved.reason(&query.objects()[src]) {
                    protected_reasons.insert(id, reason);
                }
            }
        }
        let mut locked = Vec::new();
        let mut skipped: BTreeMap<&'static str, Vec<Uuid>> = BTreeMap::new();
        let mut unlocked = BTreeSet::new();
        let mut original_tracks = BTreeMap::new();
        for (index, track) in view.tracks().iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            if !selected.contains(&track.id) {
                continue;
            }
            if track.locked {
                locked.push(track.id);
                skipped.entry("locked").or_default().push(track.id);
            } else if let Some(&reason) = protected_reasons.get(&track.id) {
                skipped.entry(reason).or_default().push(track.id);
            } else {
                unlocked.insert(track.id);
                original_tracks.insert(track.id, track.clone());
            }
        }
        let chains_before = decompose_chains(view, &unlocked).await;
        let mut corners_before = 0usize;
        let mut mixed_local_tracks = BTreeSet::new();
        for (index, chain) in chains_before.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            let mut local_ids = BTreeSet::new();
            for (member_index, &id) in chain.track_ids.iter().enumerate() {
                if member_index > 0 && member_index.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                if let Some(net) = source.snapshot.board.local_nets.copper(id) {
                    local_ids.insert(net);
                }
            }
            if local_ids.len() > 1 {
                mixed_local_tracks.extend(&chain.track_ids);
            } else {
                corners_before = corners_before.saturating_add(chain.vertices.len().saturating_sub(2));
            }
        }
        if !mixed_local_tracks.is_empty() {
            let entry = skipped.entry("local_nets").or_default();
            for (index, id) in mixed_local_tracks.into_iter().enumerate() {
                if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                    yield_unit().await;
                }
                unlocked.remove(&id);
                original_tracks.remove(&id);
                entry.push(id);
            }
        }
        let length_before_nm = total_length_nm(view, &unlocked).await;
        (unlocked, locked, skipped, original_tracks, length_before_nm, corners_before)
    };

    let mut current = source.snapshot.clone();
    let mut active = selected.clone();

    // Step 1: clean up collinear and stacked duplicate segments first.
    if let Some(merged) = merge::apply_to_project(&current, target, &mut active).await? {
        current = merged;
    }

    // Strong gloss needs a no-change sweep, not just a fixed point for each chain in
    // isolation. Rebuild chains and clearance from the actual surviving tracks so a
    // chain blocked earlier can use clearance opened by a later chain or merge.
    match strength {
        Strength::Off => {}
        Strength::Weak if !active.is_empty() => {
            apply_gloss_sweep(&source, &mut current, &mut active, strength).await?;
        }
        Strength::Strong => {
            let mut stable = active.is_empty();
            for _ in 0..sweep_limit {
                yield_unit().await;
                if stable || !apply_gloss_sweep(&source, &mut current, &mut active, strength).await? {
                    stable = true;
                    break;
                }
            }
            if !stable {
                return Err(CommandError::CapExceeded(format!(
                    "strong gloss did not converge within {sweep_limit} sweeps; gloss fewer tracks at a time"
                )));
            }
        }
        Strength::Weak => {}
    }

    // Compute the unified before/after diff against the original snapshot.
    let (before, after, removed, reshaped_ids, length_after_nm, corners_after) = {
        let tx_view = current.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut removed = Vec::new();
        let mut reshaped_ids = Vec::new();
        for (index, (id, orig)) in original_tracks.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            match tx_view.tracks().binary_search_by_key(id, |t| t.id) {
                Ok(pos) => {
                    let cur = &tx_view.tracks()[pos];
                    if cur != orig {
                        before.push(orig.clone());
                        after.push(cur.clone());
                        reshaped_ids.push(*id);
                    }
                }
                Err(_) => {
                    before.push(orig.clone());
                    removed.push(*id);
                }
            }
        }
        let length_after_nm = total_length_nm(tx_view, &active).await;
        let chains_after = decompose_chains(tx_view, &active).await;
        let mut corners_after = 0usize;
        for (index, chain) in chains_after.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            corners_after = corners_after.saturating_add(chain.vertices.len().saturating_sub(2));
        }
        (before, after, removed, reshaped_ids, length_after_nm, corners_after)
    };

    let changed = !removed.is_empty() || !after.is_empty();
    let mut before_json = Vec::with_capacity(before.len());
    for (index, track) in before.iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        before_json.push(track.inspect());
    }
    let mut after_json = Vec::with_capacity(after.len());
    for (index, track) in after.iter().enumerate() {
        if index > 0 && index.is_multiple_of(WORK_CHUNK) {
            yield_unit().await;
        }
        after_json.push(track.inspect());
    }
    let mut skipped_json = Vec::with_capacity(skipped.len());
    for (reason, tracks) in &skipped {
        let mut ids = Vec::with_capacity(tracks.len());
        for (index, id) in tracks.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            ids.push(json!(id));
        }
        skipped_json.push(json!({"reason": reason, "tracks": ids}));
    }
    let report = json!({
        "board": target.board,
        "scope": scope,
        "strength": strength.as_str(),
        "before": before_json,
        "after": after_json,
        "removed": removed,
        "reshaped": reshaped_ids,
        "locked": locked,
        "skipped": skipped_json,
        "length_before_nm": length_before_nm,
        "length_after_nm": length_after_nm,
        "corners_before": corners_before,
        "corners_after": corners_after,
        "changed": changed,
        "dry_run": dry_run,
    });
    yield_unit().await;
    if !report_fits(&report, report_budget) {
        return Err(CommandError::CapExceeded(format!("the gloss report would exceed {report_budget} bytes; gloss fewer tracks at a time")));
    }
    if changed {
        let aliases = edited_copper(&source, &original_tracks).await?;
        let mut gate = DesignGate::new(&source, &canceled, &host, "Glossing was canceled.").with_aliases(aliases);
        if let Some(finding) = gate.new_findings(&current).await?.first() {
            return Err(finding.refusal("Glossing"));
        }
    }
    let envelope = json!({"revision": revision, "gloss_tracks": report});
    let mut added = BTreeSet::new();
    let candidate = if changed && !dry_run {
        for (index, &id) in reshaped_ids.iter().enumerate() {
            if index > 0 && index.is_multiple_of(WORK_CHUNK) {
                yield_unit().await;
            }
            added.insert(id);
        }
        Some((*current).clone())
    } else {
        None
    };
    Ok(PreparedGloss { candidate, added, report: envelope })
}

impl Session {
    /// Pull-tight gloss addressed track segments in the same homotopy class, or report the
    /// full diff on a dry run. Applies all deletions and reshapes through the shared
    /// preparation job and publishes one undo step. With nothing to change, revision and
    /// history stay intact. Reports exceeding [`GLOSS_REPORT_MAX_BYTES`] are refused with
    /// `cap_exceeded` before anything changes, for dry runs and applied glosses alike.
    pub(crate) fn gloss_tracks(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.gloss_tracks_within(params, GLOSS_REPORT_MAX_BYTES)
    }

    /// [`Self::gloss_tracks`] with an explicit report byte budget.
    pub(crate) fn gloss_tracks_within(&mut self, params: &Value, report_budget: usize) -> Result<Value, CommandError> {
        self.gloss_tracks_with_limits(params, report_budget, MAX_STRONG_SWEEPS)
    }

    /// Strong gloss also requires a stable sweep within `sweep_limit`; exhausting that budget
    /// returns `cap_exceeded` without changing the live board or its undo history.
    pub(super) fn gloss_tracks_with_limits(&mut self, params: &Value, report_budget: usize, sweep_limit: usize) -> Result<Value, CommandError> {
        let mut job = self.prepare_gloss_tracks_with_limits(params, report_budget, sweep_limit)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Gloss preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Gloss preparation returned no report.".into()))
    }
}
