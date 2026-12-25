//! Force vectors: where each placed footprint would make its connections shortest.
//!
//! For a placed footprint F, every airwire the accepted ratsnest draws with exactly one end on F
//! joins one of F's pads `p` to a pad `q` of another part. Moving F by `d`, with its rotation and
//! side unchanged and every other part fixed, gives those airwires the total straight length
//! `f(d) = Σ |p + d − q|`. The vector this module reports minimises `f`: it is the geometric
//! median of the offsets `q − p`. Airwires between two pads of F keep their length under any
//! translation and are ignored.
//!
//! The spanning trees are held at the ratsnest drawn now. After the move the ratsnest is rebuilt
//! and may choose other airwires. When the moved pads' copper islands are unchanged, each net's
//! new minimum spanning tree is never longer than the old tree measured at the new position, so
//! moving the footprint to `target` then shortens the board's total airwire length by at least
//! `airwire_length_nm` minus `airwire_length_at_target_nm`.
//!
//! The result is advice only: it ignores courtyards, keep-outs and other parts, so a target may
//! lie on another part, and nothing here moves a footprint or edits the board.

use super::{placement_report::airwire_length_nm, ratsnest::Ratsnest, view::BoardView};
use crate::schematic::Point;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const PLACEMENT_FORCES: &str = "pcb.placement_forces";

/// Format version of the `placement_forces` object.
pub const REPORT_VERSION: u32 = 1;

/// Vectors shorter than this are reported as zero: the footprint already sits at, or within this
/// distance of, a position where its airwires are shortest.
pub const MIN_VECTOR_NM: i64 = 1_000;

/// A span of offsets of i64 coordinates is below 2^66 nm after rotation. One hundred halvings
/// resolve it to less than 2^-34 nm unless the endpoints already meet in double-double precision.
const BISECTIONS: usize = 100;

/// Stop bisecting once an axis bracket is narrower than this, well below 1 nm rounding.
const POSITION_TOLERANCE_NM: f64 = 1e-3;

/// Check the interval bound on horizontal pull every N inner steps to exit vertical bisection
/// early once the horizontal pull sign is certified across the remaining vertical bracket.
const INTERVAL_CHECK_STRIDE: usize = 4;

/// Conservative margin on double-double sums (~106-bit precision, ~1e-32 relative error) so
/// neither the anchor shortcut nor an interval early exit trusts a cancellation-noise sign.
const DD_MARGIN: f64 = 1e-24;

/// Double-double number (`hi + lo`, non-overlapping) giving ~106 bits of significand precision.
#[derive(Clone, Copy, Debug)]
struct Dd {
    hi: f64,
    lo: f64,
}

impl Dd {
    const ZERO: Self = Self { hi: 0., lo: 0. };
    const ONE: Self = Self { hi: 1., lo: 0. };

    fn from_f64(hi: f64) -> Self {
        Self { hi, lo: 0. }
    }

    /// Exact conversion for offset differences (|v| < 2^66) and weight sums (|v| < 2^64).
    fn from_i128(value: i128) -> Self {
        let hi = value as f64;
        let lo = (value - hi as i128) as f64;
        Self::quick_two_sum(hi, lo)
    }

    fn two_sum(a: f64, b: f64) -> Self {
        let s = a + b;
        let v = s - a;
        let e = (a - (s - v)) + (b - v);
        Self { hi: s, lo: e }
    }

    fn quick_two_sum(a: f64, b: f64) -> Self {
        let s = a + b;
        let e = b - (s - a);
        Self { hi: s, lo: e }
    }

    fn two_prod(a: f64, b: f64) -> Self {
        let p = a * b;
        let e = a.mul_add(b, -p);
        Self { hi: p, lo: e }
    }

    fn neg(self) -> Self {
        Self { hi: -self.hi, lo: -self.lo }
    }

    fn abs(self) -> Self {
        if self.hi < 0. { self.neg() } else { self }
    }

    fn is_zero(self) -> bool {
        self.hi == 0. && self.lo == 0.
    }

    fn add(self, other: Self) -> Self {
        let s = Self::two_sum(self.hi, other.hi);
        let t = Self::two_sum(self.lo, other.lo);
        let c = Self::two_sum(s.hi, s.lo + t.hi);
        Self::two_sum(c.hi, c.lo + t.lo)
    }

    fn sub(self, other: Self) -> Self {
        self.add(other.neg())
    }

    fn mul(self, other: Self) -> Self {
        let p = Self::two_prod(self.hi, other.hi);
        let c = self.hi.mul_add(other.lo, self.lo * other.hi);
        Self::two_sum(p.hi, p.lo + c)
    }

    fn div(self, other: Self) -> Self {
        let q1 = self.hi / other.hi;
        let r = self.sub(other.mul(Self::from_f64(q1)));
        let q2 = r.hi / other.hi;
        let r = r.sub(other.mul(Self::from_f64(q2)));
        let q3 = r.hi / other.hi;
        Self::two_sum(q1, q2).add(Self::from_f64(q3))
    }

    fn sqrt(self) -> Self {
        if self.hi <= 0. {
            return Self::ZERO;
        }
        let x = self.hi.sqrt();
        let diff = self.sub(Self::two_prod(x, x));
        Self::from_f64(x).add(diff.div(Self::from_f64(2. * x)))
    }

    fn midpoint(self, other: Self) -> Self {
        let s = self.add(other);
        Self { hi: s.hi * 0.5, lo: s.lo * 0.5 }
    }

    fn lt(self, other: Self) -> bool {
        self.sub(other).hi < 0.
    }

    fn le(self, other: Self) -> bool {
        self.sub(other).hi <= 0.
    }

    fn eq_val(self, other: Self) -> bool {
        self.hi == other.hi && self.lo == other.lo
    }

    fn hypot(self, other: Self) -> Self {
        let (mut a, mut b) = (self.abs(), other.abs());
        if a.lt(b) {
            std::mem::swap(&mut a, &mut b);
        }
        if a.is_zero() {
            return Self::ZERO;
        }
        let exp = ((a.hi.to_bits() >> 52) & 0x7ff) as i32 - 1023;
        let shift = (-exp).clamp(-900, 900);
        let scale = f64::from_bits(((1023 + shift) as u64) << 52);
        let inv_scale = f64::from_bits(((1023 - shift) as u64) << 52);
        let sa = Self { hi: a.hi * scale, lo: a.lo * scale };
        let sb = Self { hi: b.hi * scale, lo: b.lo * scale };
        let r = sa.mul(sa).add(sb.mul(sb)).sqrt();
        Self { hi: r.hi * inv_scale, lo: r.lo * inv_scale }
    }
}

type WeightedPoint = ((Dd, Dd), u32);

/// A translation in nanometres.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Vector {
    pub dx_nm: i64,
    pub dy_nm: i64,
}

/// The force vector of one placed footprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlacementForce {
    /// Canonical placement ID, `footprint-N`.
    pub footprint: String,
    pub reference: Option<String>,
    /// The footprint origin now.
    pub position: Point,
    /// The footprint origin after the suggested move: `position` plus `vector`.
    pub target: Point,
    /// The suggested move, zero when the footprint already sits where its airwires are shortest.
    pub vector: Vector,
    /// Length of `vector`, rounded to the nearest nanometre.
    pub length_nm: i64,
    /// Airwires with exactly one end on this footprint.
    pub airwires: usize,
    /// Their total straight length now, each length rounded to the nearest nanometre.
    pub airwire_length_nm: i64,
    /// Their total straight length with the footprint at `target`, rounded the same way.
    pub airwire_length_at_target_nm: i64,
}

/// For each placed footprint, the airwires with exactly one end on it, as (its pad, the other
/// end). Airwires between two pads of one footprint are left out.
fn incident(ratsnest: &Ratsnest) -> BTreeMap<u64, Vec<(Point, Point)>> {
    let mut by_footprint = BTreeMap::<u64, Vec<(Point, Point)>>::new();
    for line in &ratsnest.lines {
        let (from, to) = (line.from.pad.footprint, line.to.pad.footprint);
        if from == to {
            continue;
        }
        by_footprint.entry(from).or_default().push((line.from.position, line.to.position));
        by_footprint.entry(to).or_default().push((line.to.position, line.from.position));
    }
    by_footprint
}

/// The offsets `q − p` of `pairs`, exact in `i128`, with how many airwires share each offset.
fn anchors(pairs: &[(Point, Point)]) -> BTreeMap<(i128, i128), u32> {
    let mut anchors = BTreeMap::<(i128, i128), u32>::new();
    for (pad, other) in pairs {
        let offset = (i128::from(other.x_nm) - i128::from(pad.x_nm), i128::from(other.y_nm) - i128::from(pad.y_nm));
        *anchors.entry(offset).or_default() += 1;
    }
    anchors
}

/// Exact 128×128 → 256-bit unsigned product `(hi, lo)`.
fn mul_u128_wide(a: u128, b: u128) -> (u128, u128) {
    let (a_lo, a_hi) = (a & u128::from(u64::MAX), a >> 64);
    let (b_lo, b_hi) = (b & u128::from(u64::MAX), b >> 64);
    let p0 = a_lo * b_lo;
    let p1 = a_lo * b_hi;
    let p2 = a_hi * b_lo;
    let p3 = a_hi * b_hi;
    let mid = (p0 >> 64) + (p1 & u128::from(u64::MAX)) + (p2 & u128::from(u64::MAX));
    let hi = p3 + (p1 >> 64) + (p2 >> 64) + (mid >> 64);
    let lo = (p0 & u128::from(u64::MAX)) | (mid << 64);
    (hi, lo)
}

/// Exact collinearity predicate: `dx * dy0 == dy * dx0` without intermediate overflow.
fn cross_is_zero(dx0: i128, dy0: i128, dx: i128, dy: i128) -> bool {
    let lhs_neg = (dx < 0) ^ (dy0 < 0);
    let rhs_neg = (dy < 0) ^ (dx0 < 0);
    let lhs = mul_u128_wide(dx.unsigned_abs(), dy0.unsigned_abs());
    let rhs = mul_u128_wide(dy.unsigned_abs(), dx0.unsigned_abs());
    (lhs == (0, 0) && rhs == (0, 0)) || (lhs_neg == rhs_neg && lhs == rhs)
}

/// Weighted unit pull `(pu, pv)` at `(u, v)` plus the weight `here` of any coincident anchor.
///
/// For near-horizontal directions (`|du| >= |dv|`), accumulates `±w` exactly in integers and the
/// small deficit `w·(dv/r)·(dv/(r+|du|))` separately in double-double precision, with the
/// analogous decomposition for near-vertical directions. This preserves the sign of tiny residual
/// pulls even when opposing anchors nearly cancel.
fn pull_at(points: &[WeightedPoint], u: Dd, v: Dd) -> (Dd, Dd, u64) {
    let (mut u_int, mut v_int) = (0_i128, 0_i128);
    let (mut u_corr, mut v_corr) = (Dd::ZERO, Dd::ZERO);
    let mut here = 0_u64;
    for &((au, av), weight) in points {
        let (du, dv) = (au.sub(u), av.sub(v));
        let r = du.hypot(dv);
        if r.is_zero() {
            here += u64::from(weight);
            continue;
        }
        let (adu, adv) = (du.abs(), dv.abs());
        let w = Dd::from_f64(f64::from(weight));
        if adv.le(adu) {
            let loss = w.mul(dv.div(r)).mul(dv.div(r.add(adu)));
            if du.hi >= 0. {
                u_int += i128::from(weight);
                u_corr = u_corr.sub(loss);
            } else {
                u_int -= i128::from(weight);
                u_corr = u_corr.add(loss);
            }
            v_corr = v_corr.add(w.mul(dv).div(r));
        } else {
            let loss = w.mul(du.div(r)).mul(du.div(r.add(adv)));
            if dv.hi >= 0. {
                v_int += i128::from(weight);
                v_corr = v_corr.sub(loss);
            } else {
                v_int -= i128::from(weight);
                v_corr = v_corr.add(loss);
            }
            u_corr = u_corr.add(w.mul(du).div(r));
        }
    }
    (Dd::from_i128(u_int).add(u_corr), Dd::from_i128(v_int).add(v_corr), here)
}

/// Estimate bounds on horizontal pull over `v ∈ [bottom, top]` with a rounding margin.
/// Each term has fixed sign and decreases in magnitude with vertical distance from its anchor.
/// Returns `None` if an anchor lies directly on the vertical segment `{u} × [bottom, top]`.
fn horizontal_pull_bounds(points: &[WeightedPoint], u: Dd, bottom: Dd, top: Dd) -> Option<(Dd, Dd, f64)> {
    let mut u_int = 0_i128;
    let (mut lo_corr, mut hi_corr) = (Dd::ZERO, Dd::ZERO);
    let mut mag_sum = 0_f64;
    for &((au, av), weight) in points {
        let du = au.sub(u);
        if du.is_zero() {
            if bottom.le(av) && av.le(top) {
                return None;
            }
            continue;
        }
        let (d_near, d_far) = if av.lt(bottom) {
            (bottom.sub(av), top.sub(av))
        } else if top.lt(av) {
            (av.sub(top), av.sub(bottom))
        } else {
            let db = av.sub(bottom);
            let dt = top.sub(av);
            (Dd::ZERO, if db.lt(dt) { dt } else { db })
        };
        let adu = du.abs();
        let w = Dd::from_f64(f64::from(weight));
        let r_near = adu.hypot(d_near);
        let r_far = adu.hypot(d_far);
        if d_far.le(adu) {
            let loss_small = w.mul(d_near.div(r_near)).mul(d_near.div(r_near.add(adu)));
            let loss_large = w.mul(d_far.div(r_far)).mul(d_far.div(r_far.add(adu)));
            mag_sum += loss_large.hi;
            if du.hi > 0. {
                u_int += i128::from(weight);
                lo_corr = lo_corr.sub(loss_large);
                hi_corr = hi_corr.sub(loss_small);
            } else {
                u_int -= i128::from(weight);
                lo_corr = lo_corr.add(loss_small);
                hi_corr = hi_corr.add(loss_large);
            }
        } else {
            let term_near = w.mul(adu).div(r_near);
            let term_far = w.mul(adu).div(r_far);
            mag_sum += term_near.hi;
            if du.hi > 0. {
                lo_corr = lo_corr.add(term_far);
                hi_corr = hi_corr.add(term_near);
            } else {
                lo_corr = lo_corr.sub(term_near);
                hi_corr = hi_corr.sub(term_far);
            }
        }
    }
    let base = Dd::from_i128(u_int);
    let margin = (u_int.unsigned_abs() as f64 + mag_sum) * DD_MARGIN;
    Some((base.add(lo_corr), base.add(hi_corr), margin))
}

/// A translation `d` minimising `Σ w·|d − a|` over the weighted `anchors`.
///
/// Collinear anchors are solved exactly in integer arithmetic (returning the point on the
/// optimal median segment nearest the origin when the weight splits evenly). Otherwise the
/// minimum is unique. Anchors whose pull is strictly below their weight win immediately; the
/// remaining general case rotates into the approximate diameter frame and bisects the convex
/// function `g(u) = min_v f(u, v)` in double-double precision with decomposed unit pulls.
fn optimal_offset(anchors: &BTreeMap<(i128, i128), u32>) -> (f64, f64) {
    let raw: Vec<((i128, i128), u32)> = anchors.iter().map(|(&pos, &w)| (pos, w)).collect();
    match raw.as_slice() {
        [] => return (0., 0.),
        [((x, y), _)] => return (*x as f64, *y as f64),
        _ => {}
    }

    // Exact collinearity check: BTreeMap yields points in lexicographic (x, y) order, which is
    // already monotonic along any line.
    let ((x0, y0), _) = raw[0];
    let ((x1, y1), _) = raw[1];
    let (dx0, dy0) = (x1 - x0, y1 - y0);
    if raw[2..].iter().all(|&((x, y), _)| cross_is_zero(dx0, dy0, x - x0, y - y0)) {
        let total: u64 = raw.iter().map(|&(_, w)| u64::from(w)).sum();
        let mut prefix = 0_u64;
        for (index, &((x, y), w)) in raw.iter().enumerate() {
            prefix += u64::from(w);
            if 2 * prefix == total {
                return nearest_to_origin((x, y), raw[index + 1].0);
            }
            if 2 * prefix > total {
                return (x as f64, y as f64);
            }
        }
    }

    // Pick a principal axis via two-sweep approximate diameter so nearly collinear sets align
    // with the outer bisection axis.
    let farthest_from = |origin: (i128, i128)| {
        raw.iter().map(|&(pos, _)| pos).fold(origin, |best, pos| {
            let d_pos = ((pos.0 - origin.0) as f64).hypot((pos.1 - origin.1) as f64);
            let d_best = ((best.0 - origin.0) as f64).hypot((best.1 - origin.1) as f64);
            if d_pos > d_best { pos } else { best }
        })
    };
    let origin = farthest_from(raw[0].0);
    let far = farthest_from(origin);
    let (ax, ay) = (Dd::from_i128(far.0 - origin.0), Dd::from_i128(far.1 - origin.1));
    let axis_len = ax.hypot(ay);
    let (cos_a, sin_a) = (ax.div(axis_len), ay.div(axis_len));

    let points: Vec<WeightedPoint> = raw
        .iter()
        .map(|&((x, y), w)| {
            let (rx, ry) = (Dd::from_i128(x - origin.0), Dd::from_i128(y - origin.1));
            let u = cos_a.mul(rx).add(sin_a.mul(ry));
            let v = cos_a.mul(ry).sub(sin_a.mul(rx));
            ((u, v), w)
        })
        .collect();

    // Conservative anchor check: only short-circuit when pull is strictly below weight by more
    // than double-double rounding noise; razor-edge anchors fall through to bisection.
    let total_w: f64 = raw.iter().map(|&(_, w)| f64::from(w)).sum();
    let slack = Dd::from_f64(total_w * DD_MARGIN);
    for (&((au, av), w), &((x, y), _)) in points.iter().zip(&raw) {
        let (pu, pv, _) = pull_at(&points, au, av);
        if pu.hypot(pv).add(slack).lt(Dd::from_f64(f64::from(w))) {
            return (x as f64, y as f64);
        }
    }

    let (mut left, mut right) = (points[0].0.0, points[0].0.0);
    let (mut bottom, mut top) = (points[0].0.1, points[0].0.1);
    for &((u, v), _) in &points[1..] {
        if u.lt(left) {
            left = u;
        }
        if right.lt(u) {
            right = u;
        }
        if v.lt(bottom) {
            bottom = v;
        }
        if top.lt(v) {
            top = v;
        }
    }

    for _ in 0..BISECTIONS {
        if right.sub(left).hi <= POSITION_TOLERANCE_NM {
            break;
        }
        let u = left.midpoint(right);
        if u.eq_val(left) || u.eq_val(right) {
            break;
        }
        let (_, pull) = vertical_minimum(&points, u, bottom, top, false);
        if pull.is_zero() {
            left = u;
            right = u;
            break;
        }
        if pull.hi > 0. {
            left = u;
        } else {
            right = u;
        }
    }
    let u_opt = left.midpoint(right);
    let (v_opt, _) = vertical_minimum(&points, u_opt, bottom, top, true);
    let res_x = Dd::from_i128(origin.0).add(cos_a.mul(u_opt)).sub(sin_a.mul(v_opt));
    let res_y = Dd::from_i128(origin.1).add(sin_a.mul(u_opt)).add(cos_a.mul(v_opt));
    (res_x.hi, res_y.hi)
}

/// Minimise along a vertical line `u` and return `(v, horizontal pull)`. When `need_v` is false,
/// exits early as soon as the horizontal pull sign is certified across the remaining vertical
/// bracket `[bottom, top]`.
fn vertical_minimum(points: &[WeightedPoint], u: Dd, mut bottom: Dd, mut top: Dd, need_v: bool) -> (Dd, Dd) {
    for step in 0..BISECTIONS {
        let v = bottom.midpoint(top);
        let (horizontal, vertical, here) = pull_at(points, u, v);
        if here > 0 && vertical.abs().le(Dd::from_f64(here as f64)) {
            if horizontal.hypot(vertical).le(Dd::from_f64(here as f64)) {
                return (v, Dd::ZERO);
            }
            return (v, horizontal);
        }
        if vertical.is_zero() || v.eq_val(bottom) || v.eq_val(top) {
            return (v, horizontal);
        }
        if vertical.hi > 0. {
            bottom = v;
        } else {
            top = v;
        }
        if need_v {
            if top.sub(bottom).hi <= POSITION_TOLERANCE_NM {
                return (bottom.midpoint(top), horizontal);
            }
        } else if step >= 2
            && step % INTERVAL_CHECK_STRIDE == 2
            && let Some((plo, phi, margin)) = horizontal_pull_bounds(points, u, bottom, top)
        {
            if plo.hi > margin {
                return (bottom.midpoint(top), plo);
            }
            if phi.hi < -margin {
                return (bottom.midpoint(top), phi);
            }
        }
    }
    let v = bottom.midpoint(top);
    (v, pull_at(points, u, v).0)
}

/// The point of the segment `start`–`end` nearest the origin.
fn nearest_to_origin(start: (i128, i128), end: (i128, i128)) -> (f64, f64) {
    let (sx, sy) = (Dd::from_i128(start.0), Dd::from_i128(start.1));
    let (dx, dy) = (Dd::from_i128(end.0 - start.0), Dd::from_i128(end.1 - start.1));
    let length_sq = dx.mul(dx).add(dy.mul(dy));
    if length_sq.is_zero() {
        return (sx.hi, sy.hi);
    }
    let along = sx.mul(dx).add(sy.mul(dy)).neg().div(length_sq);
    let along = if along.lt(Dd::ZERO) {
        Dd::ZERO
    } else if Dd::ONE.lt(along) {
        Dd::ONE
    } else {
        along
    };
    (sx.add(along.mul(dx)).hi, sy.add(along.mul(dy)).hi)
}

/// Total rounded straight length of `pairs` with the first end of each moved by `vector`.
fn total_length(pairs: &[(Point, Point)], vector: Vector) -> i64 {
    pairs
        .iter()
        .map(|&(pad, other)| {
            let moved = Point { x_nm: pad.x_nm.saturating_add(vector.dx_nm), y_nm: pad.y_nm.saturating_add(vector.dy_nm) };
            airwire_length_nm(moved, other)
        })
        .sum()
}

impl BoardView<'_> {
    /// The force vector of each placed footprint with at least one airwire to another part in
    /// `ratsnest`, which must be this board's [`BoardView::ratsnest`]. `footprints` keeps only
    /// those placements; their airwires still count whatever the other end. Rows are ordered by
    /// vector length, longest first, then by footprint ID, so the same placement always gives
    /// the same list.
    ///
    /// The vector is rounded to whole nanometres. It is zero when it would be shorter than
    /// [`MIN_VECTOR_NM`] or would not make the rounded total shorter, so a non-zero vector always
    /// shortens the footprint's airwires. Footprints without such airwires are left out. Nothing
    /// is edited.
    pub fn placement_forces(self, ratsnest: &Ratsnest, footprints: Option<&BTreeSet<u64>>) -> Vec<PlacementForce> {
        let project = self.project();
        let mut rows: Vec<(u64, PlacementForce)> = Vec::new();
        for (id, pairs) in incident(ratsnest) {
            if footprints.is_some_and(|set| !set.contains(&id)) {
                continue;
            }
            let Some(placement) = project.board.placement(id) else { continue };
            let position = Point { x_nm: placement.x_nm, y_nm: placement.y_nm };
            let (dx, dy) = optimal_offset(&anchors(&pairs));
            let mut vector = Vector { dx_nm: dx.round() as i64, dy_nm: dy.round() as i64 };
            let now = total_length(&pairs, Vector::default());
            let mut at_target = total_length(&pairs, vector);
            if (vector.dx_nm as f64).hypot(vector.dy_nm as f64) < MIN_VECTOR_NM as f64 || at_target >= now {
                vector = Vector::default();
                at_target = now;
            }
            let target = Point { x_nm: position.x_nm.saturating_add(vector.dx_nm), y_nm: position.y_nm.saturating_add(vector.dy_nm) };
            rows.push((
                id,
                PlacementForce {
                    footprint: format!("footprint-{id}"),
                    reference: placement.reference_on(project).map(str::to_owned),
                    position,
                    target,
                    vector,
                    length_nm: (vector.dx_nm as f64).hypot(vector.dy_nm as f64).round() as i64,
                    airwires: pairs.len(),
                    airwire_length_nm: now,
                    airwire_length_at_target_nm: at_target,
                },
            ));
        }
        rows.sort_by(|a, b| b.1.length_nm.cmp(&a.1.length_nm).then(a.0.cmp(&b.0)));
        rows.into_iter().map(|(_, row)| row).collect()
    }
}

impl crate::Session {
    /// Answer `pcb.placement_forces` without changing revision, history or saved bytes. An
    /// omitted `limit` lists [`super::placement_report::DEFAULT_LIMIT`] rows. A `footprints`
    /// entry that names no placement on the board is `not_found`; a board without accepted
    /// connectivity is `unavailable`.
    pub(crate) fn placement_forces_query(&self, params: &Value) -> Result<Value, crate::CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| crate::CommandError::Unavailable("Board unavailable.".into()))?;
        let limit = params.get("limit").and_then(Value::as_u64).map_or(super::placement_report::DEFAULT_LIMIT, |limit| limit as usize);
        let footprints = super::placement_report::footprint_filter(view, params)?;
        let ratsnest = view.ratsnest().map_err(crate::CommandError::Unavailable)?;
        let mut rows = view.placement_forces(&ratsnest, footprints.as_ref());
        let omitted = rows.len().saturating_sub(limit);
        rows.truncate(limit);
        let rows = serde_json::to_value(&rows).map_err(|error| crate::CommandError::Unavailable(error.to_string()))?;
        Ok(json!({
            "revision": self.revision(),
            "placement_forces": {
                "version": REPORT_VERSION,
                "board": board.board,
                "limit": limit,
                "footprint_filter": params.get("footprints").cloned().unwrap_or(Value::Null),
                "footprints": {"rows": rows, "omitted": omitted},
            },
        }))
    }
}

#[cfg(test)]
mod tests;
