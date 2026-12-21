//! Read-only skew that a routed differential pair's bends add.
//!
//! Each side of the pair is measured between its net's two pads exactly as a matching-group pair
//! member is ([`super::measure_two_pad_net_in`]). The walked tracks and arcs of each side become
//! one conductor in walking order, and its bends are the corners between straight pieces and the
//! arcs. A bend of one conductor couples with a bend of the other when the two run side by side
//! through it: equal turns, parallel legs, and either mitred corners on one bisector or
//! concentric arcs that start on one radius. Coupled bends are paired in order along the route;
//! the skew each adds is the outer conductor's length through it minus the inner one's, signed
//! to the positive conductor. Bends that couple with nothing, such as the steps at the pads and
//! at via pairs, are counted, and the skew they and the straight runs add is the remainder of the
//! total. When the coupled bends do not pair up one to one in order, or one conductor bends on its
//! own between two coupled bends on one layer, the pair is `unmatched` with a reason instead of a
//! guess.

use super::{MemberLength, measure_two_pad_net_in};
use crate::{
    Project,
    board::{
        arc::{Direction, geometry::ArcGeometry},
        power::voltage_drop::graph,
        view::BoardView,
    },
    nets::{Pair, PairState},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Coupled bends listed before the list is truncated; the total stays reported.
const MAX_BENDS: usize = 1000;

/// Smallest direction change, in radians, that counts as a corner (0.05°). Smaller changes come
/// from rounding vertices to whole nanometres.
const CORNER_MIN: f64 = 0.05 * std::f64::consts::PI / 180.;

/// Largest difference in turn or leg direction, in radians, between two coupled bends (0.2°).
const ANGLE_TOLERANCE: f64 = 0.2 * std::f64::consts::PI / 180.;

/// Largest mismatch, in nanometres, of the pitch before and after two coupled corners, or between
/// the centres of two coupled arcs.
const DISTANCE_TOLERANCE: f64 = 10.;

/// A point or direction in board nanometres (X right, Y down).
pub(super) type Vec2 = (f64, f64);

/// One walked piece of a conductor, oriented in walking order.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Piece {
    /// A straight track from `start` to `end`.
    Line { start: Vec2, end: Vec2, layer: Uuid },
    /// An arc track from `start` to `end` about `center`, turning `sweep` radians (positive) in
    /// screen-clockwise direction (the angle grows in X-right, Y-down coordinates) when
    /// `clockwise`.
    Arc { start: Vec2, end: Vec2, center: Vec2, radius: f64, sweep: f64, clockwise: bool, layer: Uuid },
    /// A via, or copper that is not a track or arc: no bend spans it.
    Break,
}

impl Piece {
    /// The two ends in walking order; `None` for a break.
    fn ends(&self) -> Option<(Vec2, Vec2)> {
        match self {
            Self::Line { start, end, .. } | Self::Arc { start, end, .. } => Some((*start, *end)),
            Self::Break => None,
        }
    }

    /// The same piece walked the other way.
    fn reversed(&self) -> Self {
        match self {
            Self::Line { start, end, layer } => Self::Line { start: *end, end: *start, layer: *layer },
            Self::Arc { start, end, center, radius, sweep, clockwise, layer } => {
                Self::Arc { start: *end, end: *start, center: *center, radius: *radius, sweep: *sweep, clockwise: !*clockwise, layer: *layer }
            }
            Self::Break => Self::Break,
        }
    }

    /// The layer of a track or arc; `None` for a break.
    fn layer(&self) -> Option<Uuid> {
        match self {
            Self::Line { layer, .. } | Self::Arc { layer, .. } => Some(*layer),
            Self::Break => None,
        }
    }

    /// The walking direction where the piece starts and where it ends; `None` for a break or a
    /// straight piece of zero length.
    fn directions(&self) -> Option<(Vec2, Vec2)> {
        match self {
            Self::Line { start, end, .. } => unit(sub(*end, *start)).map(|direction| (direction, direction)),
            Self::Arc { start, end, center, clockwise, .. } => Some((tangent(*center, *start, *clockwise)?, tangent(*center, *end, *clockwise)?)),
            Self::Break => None,
        }
    }
}

/// `a - b`.
fn sub(a: Vec2, b: Vec2) -> Vec2 {
    (a.0 - b.0, a.1 - b.1)
}

/// The dot product.
fn dot(a: Vec2, b: Vec2) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

/// The cross product: positive when `b` lies screen-clockwise of `a` (X right, Y down).
fn cross(a: Vec2, b: Vec2) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

/// The straight distance between two points.
fn distance(a: Vec2, b: Vec2) -> f64 {
    let (dx, dy) = sub(b, a);
    dx.hypot(dy)
}

/// The unit vector along `v`; `None` for a zero vector.
fn unit(v: Vec2) -> Option<Vec2> {
    let length = v.0.hypot(v.1);
    (length > 0.).then(|| (v.0 / length, v.1 / length))
}

/// The walking direction at `point` on a circle about `center`, walked screen-clockwise or not;
/// `None` when the point is the centre.
fn tangent(center: Vec2, point: Vec2, clockwise: bool) -> Option<Vec2> {
    let (rx, ry) = unit(sub(point, center))?;
    Some(if clockwise { (-ry, rx) } else { (ry, -rx) })
}

/// The signed turn from direction `a` to direction `b` in radians, positive screen-clockwise.
fn turn(a: Vec2, b: Vec2) -> f64 {
    cross(a, b).atan2(dot(a, b))
}

/// The pieces of the listed path objects, in path order and with each track's authored
/// orientation: straight tracks and arcs on the board, and a break for every other object (a
/// via). An arc whose geometry does not resolve is a break too, so no bend spans it.
pub(super) fn path_pieces(view: BoardView<'_>, objects: &[Uuid]) -> Vec<Piece> {
    let wanted: BTreeSet<Uuid> = objects.iter().copied().collect();
    let mut found: BTreeMap<Uuid, Piece> = BTreeMap::new();
    for track in view.tracks().iter().filter(|track| wanted.contains(&track.id)) {
        let point = |p: crate::schematic::Point| (p.x_nm as f64, p.y_nm as f64);
        found.insert(track.id, Piece::Line { start: point(track.start), end: point(track.end), layer: track.layer });
    }
    for arc in view.arc_tracks().iter().filter(|arc| wanted.contains(&arc.id)) {
        if let Ok(geometry) = ArcGeometry::from_track(arc) {
            found.insert(
                arc.id,
                Piece::Arc {
                    start: geometry.start(),
                    end: geometry.circular_end(),
                    center: geometry.center(),
                    radius: geometry.radius(),
                    sweep: geometry.sweep(),
                    clockwise: geometry.direction() == Direction::Clockwise,
                    layer: arc.layer,
                },
            );
        }
    }
    objects.iter().map(|object| found.get(object).cloned().unwrap_or(Piece::Break)).collect()
}

/// Orient pieces listed in walking order: each piece starts at the end nearer the previous
/// piece's end (across breaks), and the first piece ends at the end nearer the next piece. A lone
/// piece keeps its authored orientation.
pub(super) fn orient(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut oriented: Vec<Piece> = Vec::with_capacity(pieces.len());
    let mut previous_end: Option<Vec2> = None;
    for (index, piece) in pieces.iter().enumerate() {
        let Some((start, end)) = piece.ends() else {
            oriented.push(Piece::Break);
            continue;
        };
        let flip = match previous_end {
            Some(at) => distance(end, at) < distance(start, at),
            None => match pieces[index + 1..].iter().find_map(Piece::ends) {
                Some((next_start, next_end)) => {
                    let near = |point: Vec2| distance(point, next_start).min(distance(point, next_end));
                    near(start) < near(end)
                }
                None => false,
            },
        };
        let piece = if flip { piece.reversed() } else { piece.clone() };
        previous_end = piece.ends().map(|(_, end)| end);
        oriented.push(piece);
    }
    oriented
}

/// What a bend is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum BendKind {
    /// A corner between two pieces at `at`.
    Corner { at: Vec2 },
    /// An arc piece; `length` is its swept centerline length.
    Arc { center: Vec2, start: Vec2, radius: f64, length: f64 },
}

/// One bend of a conductor in walking order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bend {
    pub kind: BendKind,
    /// The signed turn in radians, positive screen-clockwise.
    pub turn: f64,
    pub layer: Uuid,
    /// The walking direction entering and leaving the bend.
    pub incoming: Vec2,
    pub outgoing: Vec2,
    /// Which stretch of the conductor between breaks (vias) the bend is on.
    pub run: usize,
}

/// The bends of one oriented conductor in walking order: a corner wherever the walking direction
/// changes by more than [`CORNER_MIN`] between two pieces on one layer, and every arc that turns
/// by more than that. Breaks and layer changes start a new run, and no corner spans them.
pub(super) fn bends(pieces: &[Piece]) -> Vec<Bend> {
    let mut found = Vec::new();
    let mut run = 0;
    let mut previous: Option<(Vec2, Uuid)> = None;
    for piece in pieces {
        let (Some(layer), Some((incoming, outgoing)), Some((start, _))) = (piece.layer(), piece.directions(), piece.ends()) else {
            if matches!(piece, Piece::Break) {
                run += 1;
                previous = None;
            }
            continue;
        };
        match previous {
            Some((before, previous_layer)) if previous_layer == layer => {
                let angle = turn(before, incoming);
                if angle.abs() > CORNER_MIN {
                    found.push(Bend { kind: BendKind::Corner { at: start }, turn: angle, layer, incoming: before, outgoing: incoming, run });
                }
            }
            Some(_) => run += 1,
            None => {}
        }
        if let Piece::Arc { start, center, radius, sweep, clockwise, .. } = piece
            && *sweep > CORNER_MIN
        {
            let angle = if *clockwise { *sweep } else { -*sweep };
            let kind = BendKind::Arc { center: *center, start: *start, radius: *radius, length: radius * sweep };
            found.push(Bend { kind, turn: angle, layer, incoming, outgoing, run });
        }
        previous = Some((outgoing, layer));
    }
    found
}

/// One bend through which both conductors run side by side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Coupled {
    /// `corner` or `arc`.
    pub kind: &'static str,
    pub layer: Uuid,
    /// The centerline corner (midway between the two conductors' corners) or the arcs' centre.
    pub at: Vec2,
    /// The size of the turn in radians.
    pub angle: f64,
    /// Whether the positive conductor runs on the inside of the bend.
    pub positive_inner: bool,
    /// Centre-to-centre distance of the conductors through the bend.
    pub pitch: f64,
    /// Each conductor's length through the bend.
    pub inner_length: f64,
    pub outer_length: f64,
    /// The positive conductor's length through the bend minus the negative one's.
    pub skew: f64,
}

/// Whether two directions agree within [`ANGLE_TOLERANCE`].
fn parallel(a: Vec2, b: Vec2) -> bool {
    turn(a, b).abs() <= ANGLE_TOLERANCE
}

/// Whether bend `positive` of the positive conductor and bend `negative` of the negative one are
/// one bend of the pair, and if so its lengths.
///
/// Both must be on one layer with equal turns and parallel legs. Two corners couple when the
/// pitch measured across the legs before and after them agrees, so the corners lie on one
/// bisector; the inner conductor's length through the corner is zero and the outer one's is
/// `2 × pitch × tan(angle / 2)`, measured between the cross-sections through the inner corner.
/// Two arcs couple when they are concentric and start on one radius; each one's length through
/// the bend is its own swept length. A corner never couples with an arc.
pub(super) fn coupled(positive: &Bend, negative: &Bend) -> Option<Coupled> {
    let agree = positive.layer == negative.layer
        && (positive.turn - negative.turn).abs() <= ANGLE_TOLERANCE
        && parallel(positive.incoming, negative.incoming)
        && parallel(positive.outgoing, negative.outgoing);
    if !agree {
        return None;
    }
    let angle = positive.turn.abs();
    match (positive.kind, negative.kind) {
        (BendKind::Corner { at: p }, BendKind::Corner { at: n }) => {
            let across = sub(n, p);
            let (before, after) = (cross(positive.incoming, across), cross(positive.outgoing, across));
            if (before - after).abs() > DISTANCE_TOLERANCE || before.abs() <= DISTANCE_TOLERANCE || before.signum() != after.signum() {
                return None;
            }
            let pitch = (before.abs() + after.abs()) / 2.;
            // The negative conductor is on the clockwise side when `before` is positive, and that
            // side is the inside of a clockwise turn.
            let negative_inner = (before > 0.) == (positive.turn > 0.);
            let outer_length = 2. * pitch * (angle / 2.).tan();
            let skew = if negative_inner { outer_length } else { -outer_length };
            Some(Coupled {
                kind: "corner",
                layer: positive.layer,
                at: ((p.0 + n.0) / 2., (p.1 + n.1) / 2.),
                angle,
                positive_inner: !negative_inner,
                pitch,
                inner_length: 0.,
                outer_length,
                skew,
            })
        }
        (BendKind::Arc { center: pc, start: ps, radius: pr, length: pl }, BendKind::Arc { center: nc, start: ns, radius: nr, length: nl }) => {
            if distance(pc, nc) > DISTANCE_TOLERANCE || (pr - nr).abs() <= DISTANCE_TOLERANCE {
                return None;
            }
            let (Some(p_ray), Some(n_ray)) = (unit(sub(ps, pc)), unit(sub(ns, nc))) else { return None };
            if !parallel(p_ray, n_ray) {
                return None;
            }
            let positive_inner = pr < nr;
            let (inner_length, outer_length) = if positive_inner { (pl, nl) } else { (nl, pl) };
            Some(Coupled {
                kind: "arc",
                layer: positive.layer,
                at: pc,
                angle,
                positive_inner,
                pitch: (pr - nr).abs(),
                inner_length,
                outer_length,
                skew: pl - nl,
            })
        }
        _ => None,
    }
}

/// The coupled bends of a pair and how many bends each conductor has.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Analysis {
    /// Coupled bends in walking order along the positive conductor.
    pub coupled: Vec<Coupled>,
    /// Bends on each conductor, positive first.
    pub bends: [usize; 2],
    /// Bends on each conductor that couple with none of the other's, positive first.
    pub uncoupled: [usize; 2],
}

impl Analysis {
    /// The skew the coupled bends add together, positive minus negative.
    pub(super) fn bend_skew(&self) -> f64 {
        self.coupled.iter().map(|bend| bend.skew).sum()
    }
}

/// The `(x, y)` label of a bend's place for reasons.
fn place(bend: &Bend) -> String {
    let at = match bend.kind {
        BendKind::Corner { at } => at,
        BendKind::Arc { center, .. } => center,
    };
    format!("({}, {}) nm", at.0.round() as i64, at.1.round() as i64)
}

/// Pair up the bends of two oriented conductors.
///
/// The negative conductor is walked from the end nearer the positive conductor's start, so the
/// two may be measured from opposite pads. Each coupled bend pair must be one to one and in the
/// same order on both conductors; a bend of either conductor that couples with none between two
/// coupled bends of one run (no via between) means the conductors part there. Each of these is
/// an error naming the place, since the bends cannot then be paired without guessing.
pub(super) fn analyse(positive: &[Piece], negative: &[Piece]) -> Result<Analysis, String> {
    let first_start = positive.iter().find_map(Piece::ends).map(|(start, _)| start);
    let negative_start = negative.iter().find_map(Piece::ends).map(|(start, _)| start);
    let negative_end = negative.iter().rev().find_map(Piece::ends).map(|(_, end)| end);
    let reverse = match (first_start, negative_start, negative_end) {
        (Some(at), Some(start), Some(end)) => distance(end, at) < distance(start, at),
        _ => false,
    };
    let negative: Vec<Piece> = if reverse { negative.iter().rev().map(Piece::reversed).collect() } else { negative.to_vec() };
    let (p_bends, n_bends) = (bends(positive), bends(&negative));
    let mut pairs: Vec<(usize, usize, Coupled)> = Vec::new();
    for (i, p) in p_bends.iter().enumerate() {
        for (j, n) in n_bends.iter().enumerate() {
            if let Some(bend) = coupled(p, n) {
                pairs.push((i, j, bend));
            }
        }
    }
    let mut p_count = vec![0_usize; p_bends.len()];
    let mut n_count = vec![0_usize; n_bends.len()];
    for (i, j, _) in &pairs {
        p_count[*i] += 1;
        n_count[*j] += 1;
    }
    if let Some(i) = p_count.iter().position(|count| *count > 1) {
        return Err(format!("the positive conductor's bend at {} runs beside more than one bend of the negative conductor", place(&p_bends[i])));
    }
    if let Some(j) = n_count.iter().position(|count| *count > 1) {
        return Err(format!("the negative conductor's bend at {} runs beside more than one bend of the positive conductor", place(&n_bends[j])));
    }
    if let Some(pair) = pairs.windows(2).find(|pair| pair[1].1 <= pair[0].1) {
        return Err(format!(
            "the bends at {} and {} of the positive conductor pair with bends of the negative conductor in the opposite order",
            place(&p_bends[pair[0].0]),
            place(&p_bends[pair[1].0])
        ));
    }
    for (label, side, matched) in [
        ("positive", &p_bends, pairs.iter().map(|(i, _, _)| *i).collect::<Vec<_>>()),
        ("negative", &n_bends, pairs.iter().map(|(_, j, _)| *j).collect::<Vec<_>>()),
    ] {
        for window in matched.windows(2) {
            let (a, b) = (window[0], window[1]);
            if side[a].run != side[b].run {
                continue;
            }
            if let Some(alone) = side[a + 1..b].iter().find(|bend| bend.run == side[a].run) {
                return Err(format!(
                    "the {label} conductor bends on its own at {} between two bends the pair takes together, so the conductors do not run side by side there",
                    place(alone)
                ));
            }
        }
    }
    Ok(Analysis {
        bends: [p_bends.len(), n_bends.len()],
        uncoupled: [p_bends.len() - pairs.len(), n_bends.len() - pairs.len()],
        coupled: pairs.into_iter().map(|(_, _, bend)| bend).collect(),
    })
}

/// Round nanometres for the report.
fn nm(value: f64) -> i64 {
    value.round() as i64
}

/// One coupled bend as a report row.
fn bend_row(index: usize, bend: &Coupled) -> Value {
    json!({
        "index": index,
        "kind": bend.kind,
        "layer": bend.layer,
        "at": {"x_nm": nm(bend.at.0), "y_nm": nm(bend.at.1)},
        "angle_deg": (bend.angle.to_degrees() * 1000.).round() / 1000.,
        "inner": if bend.positive_inner { "positive" } else { "negative" },
        "pitch_nm": nm(bend.pitch),
        "inner_length_nm": nm(bend.inner_length),
        "outer_length_nm": nm(bend.outer_length),
        "skew_nm": nm(bend.skew)
    })
}

/// The `pair` section of a `pcb.measure_routes` report: each side measured between its net's
/// two pads as a matching-group pair member, the pair's total skew (positive minus negative), and
/// the coupled bends with the skew each adds.
///
/// Never fails: a side that is not measured gives the pair that side's status (positive side
/// first) with the side's reasons; a path listing too many objects to walk is `unsupported`;
/// bends that cannot be paired are `unmatched` with the total skew kept and no bends. A pair that
/// needs review is still measured, with the review reason listed. `bend_skew_nm` sums the
/// unrounded bend skews before rounding, and `other_skew_nm` is the total minus it.
pub(super) fn pair_report(project: &Project, view: BoardView<'_>, pair: &Pair) -> Value {
    let copper = graph::BoardCopper::prepare(view);
    let counterparts = view.net_counterparts();
    let measure = |net| measure_two_pad_net_in(project, view, copper.as_ref(), &counterparts, net);
    let (positive, negative) = (measure(pair.positive), measure(pair.negative));
    let mut reasons: Vec<String> = Vec::new();
    if let PairState::NeedsReview { reason } = &pair.state {
        reasons.push(format!("the pair needs review: {reason}"));
    }
    let skew = positive.length_nm.zip(negative.length_nm).map(|(p, n)| p - n);
    let unmeasured = [&positive, &negative].into_iter().map(|side| side.status).find(|status| *status != "measured");
    let mut analysis: Option<Analysis> = None;
    let status = if let Some(status) = unmeasured {
        for (label, side) in [("positive", &positive), ("negative", &negative)] {
            reasons.extend(side.reasons.iter().map(|reason| format!("{label}: {reason}")));
        }
        status
    } else if !positive.objects_complete || !negative.objects_complete {
        reasons.push("a side's path has more objects than a report lists, so its bends are not walked".into());
        "unsupported"
    } else {
        let walk = |side: &MemberLength| orient(path_pieces(view, &side.objects));
        match analyse(&walk(&positive), &walk(&negative)) {
            Ok(found) => {
                analysis = Some(found);
                "measured"
            }
            Err(reason) => {
                reasons.push(reason);
                "unmatched"
            }
        }
    };
    let side = |net: Uuid, member: &MemberLength, index: usize| {
        json!({
            "net": net,
            "net_name": member.name,
            "status": member.status,
            "length_nm": member.length_nm,
            "bends": analysis.as_ref().map(|found| found.bends[index]),
            "uncoupled_bends": analysis.as_ref().map(|found| found.uncoupled[index])
        })
    };
    let bend_skew = analysis.as_ref().map(Analysis::bend_skew);
    let rows: Vec<Value> = analysis
        .as_ref()
        .map(|found| found.coupled.iter().take(MAX_BENDS).enumerate().map(|(index, bend)| bend_row(index, bend)).collect())
        .unwrap_or_default();
    let total = analysis.as_ref().map_or(0, |found| found.coupled.len());
    json!({
        "pair": pair.id,
        "name": pair.name,
        "status": status,
        "reasons": reasons,
        "skew_nm": skew.filter(|_| unmeasured.is_none()),
        "bend_skew_nm": bend_skew.map(nm),
        "other_skew_nm": skew.zip(bend_skew).map(|(total, bends)| nm(total as f64 - bends)),
        "positive": side(pair.positive, &positive, 0),
        "negative": side(pair.negative, &negative, 1),
        "bends": rows,
        "bend_total": total,
        "bends_omitted": total - total.min(MAX_BENDS)
    })
}

#[cfg(test)]
mod tests;
