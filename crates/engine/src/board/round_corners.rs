//! Round track corners (#910): replace the sharp joint between two straight segments with a
//! tangent native arc, and bend the two conductors of a differential pair around one centre so
//! their gap stays constant through the bend.
//!
//! The command plans every corner from the immutable snapshot and builds one candidate board with
//! the shortened tracks and new arcs. It refuses the whole edit, naming the corner, when a radius
//! does not fit the adjacent segments, an arc would come closer to other copper or the board edge
//! than the sharp corner did and break the clearance rule, enter an area that forbids tracks or be
//! too short to export, copper would lose a contact, or a pair's corners do not bend in parallel. Publication is one undo step; a dry run validates the same candidate and
//! changes nothing. Planning is ordinary geometry over the snapshot; the session only validates
//! and publishes the candidate.

use super::{
    arc::{ArcTrack, Direction},
    track::Track,
    view::BoardView,
};
use crate::{CommandError, Project, Session, schematic::Point};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Round the corners between selected straight track segments into tangent arcs, in one undo step.
pub const ROUND_CORNERS: &str = "pcb.round_track_corners";
/// Largest accepted explicit radius, 100 mm.
pub const MAX_RADIUS_NM: i64 = 100_000_000;
/// Largest accepted radius expressed in track widths.
pub const MAX_RADIUS_WIDTHS: f64 = 100.0;
/// Two pair corners bend together when their incoming and outgoing pitches agree this closely.
const PITCH_TOLERANCE_NM: f64 = 2.0;
/// Sine of the largest angle between two segment directions still treated as parallel.
const PARALLEL_SINE: f64 = 1e-6;
/// How far rounding the two ends of a segment to whole nanometres can move one end sideways
/// against the other.
const ENDS_ROUNDING_NM: f64 = 2.0;
/// A new arc may come this much closer than the replaced corner did, when that corner was already
/// inside the rule: integer centres and tangent points each round by up to about a nanometre.
const CLEARANCE_SLACK_NM: f64 = 2.0;
/// How much farther apart than the sharp pitch the outer arc of a pair bend is kept, so float
/// noise in measuring two concentric integer arcs cannot read as a gap below the sharp one.
const PAIR_ARC_MARGIN_NM: f64 = 1e-3;

/// Whether new copper `gap_nm` from an obstacle breaks a `required_nm` rule that it is inside,
/// where the sharp corner it replaces was `before_nm` from that obstacle. Only a corner that was
/// already inside the rule may be followed by copper up to [`CLEARANCE_SLACK_NM`] closer still;
/// copper that was clear must stay clear as stored, so an accepted rounding passes the design
/// check (#1870).
fn comes_nearer(before_nm: f64, gap_nm: f64, required_nm: f64) -> bool {
    before_nm >= required_nm || before_nm > gap_nm + CLEARANCE_SLACK_NM
}

/// Whether `point` lies off the line through `track`'s ends, exactly in integer arithmetic. A leg
/// whose new end is on that line lies within the old segment and needs no new clearance check.
fn off_line(track: &Track, point: Point) -> bool {
    let (dx, dy) = (track.end.x_nm as i128 - track.start.x_nm as i128, track.end.y_nm as i128 - track.start.y_nm as i128);
    let (px, py) = (point.x_nm as i128 - track.start.x_nm as i128, point.y_nm as i128 - track.start.y_nm as i128);
    dx * py - dy * px != 0
}
/// Endpoint overlap tolerance after rounding a single tangent point to whole nanometres.
const MIN_REMAINING_NM: f64 = 2.0;
/// Base overlap tolerance when both ends of the segment were rounded.
const MIN_BETWEEN_ARCS_NM: f64 = 4.0;

/// How far from each other the tangent points of two arcs of `radii_nm` together, at the ends of one
/// segment of `length_nm`, may lie and still count as one point. Rounding the segment's ends turns
/// it a little, which moves the tangent points of a shallow bend by many nanometres.
fn meeting_tolerance(length_nm: f64, radii_nm: f64) -> f64 {
    MIN_BETWEEN_ARCS_NM + radii_nm * ENDS_ROUNDING_NM / (2. * length_nm.max(1.))
}

/// Most segment pairs at joints, and most parallel corner pairs across a differential pair's
/// conductors, that one request may compare. Both grow with the square of the selection.
const MAX_CANDIDATES: usize = 1 << 18;
/// Most corners of two conductors one request may test against each other for parallel bends.
const MAX_COMPARISONS: usize = 1 << 22;

type Vec2 = (f64, f64);

/// The vector from `a` to `b`.
fn vector(a: Point, b: Point) -> Vec2 {
    ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64)
}
/// An integer point as a floating vector.
fn float(p: Point) -> Vec2 {
    (p.x_nm as f64, p.y_nm as f64)
}
/// Vector sum.
fn add(a: Vec2, b: Vec2) -> Vec2 {
    (a.0 + b.0, a.1 + b.1)
}
/// Vector difference `a - b`.
fn sub(a: Vec2, b: Vec2) -> Vec2 {
    (a.0 - b.0, a.1 - b.1)
}
/// `a` scaled by `k`.
fn scale(a: Vec2, k: f64) -> Vec2 {
    (a.0 * k, a.1 * k)
}
/// Dot product.
fn dot(a: Vec2, b: Vec2) -> f64 {
    a.0 * b.0 + a.1 * b.1
}
/// Z component of the cross product; positive when `b` turns clockwise from `a` in board
/// coordinates (Y down).
fn cross(a: Vec2, b: Vec2) -> f64 {
    a.0 * b.1 - a.1 * b.0
}
/// Euclidean length.
fn norm(a: Vec2) -> f64 {
    a.0.hypot(a.1)
}
/// `a` scaled to unit length; callers pass nonzero vectors between distinct integer points.
fn unit(a: Vec2) -> Vec2 {
    scale(a, 1. / norm(a))
}
/// The nearest integer point.
fn rounded(a: Vec2) -> Point {
    Point { x_nm: a.0.round() as i64, y_nm: a.1.round() as i64 }
}
/// Format a point for refusal messages, in integer nanometres.
fn at(point: Point) -> String {
    format!("({}, {})", point.x_nm, point.y_nm)
}
/// Exact squared distance between two integer points.
fn squared(a: Point, b: Point) -> i128 {
    let (x, y) = (i128::from(a.x_nm) - i128::from(b.x_nm), i128::from(a.y_nm) - i128::from(b.y_nm));
    x * x + y * y
}

/// The requested radius: an explicit length, or a multiple of each corner's track width.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Radius {
    Nm(i64),
    Widths(f64),
}

impl Radius {
    /// Read exactly one of `radius_nm` and `radius_widths`; the catalog has already checked
    /// each value's type and range.
    fn parse(params: &Value) -> Result<Self, CommandError> {
        match (params.get("radius_nm").and_then(Value::as_i64), params.get("radius_widths").and_then(Value::as_f64)) {
            (Some(nm), None) => Ok(Self::Nm(nm)),
            (None, Some(widths)) => Ok(Self::Widths(widths)),
            _ => Err(CommandError::InvalidParams("give exactly one of `radius_nm` or `radius_widths`".into())),
        }
    }

    /// The centerline radius for a corner of `width_nm` track, rounded to the nanometre.
    fn for_width(self, width_nm: i64) -> f64 {
        match self {
            Self::Nm(nm) => nm as f64,
            Self::Widths(widths) => (widths * width_nm as f64).round(),
        }
    }

    /// The request as it is echoed in the report.
    fn report(self) -> Value {
        match self {
            Self::Nm(nm) => json!({"radius_nm": nm}),
            Self::Widths(widths) => json!({"radius_widths": widths}),
        }
    }
}

/// A straight chamfer segment between two non-collinear segments that one tangent arc replaces.
#[derive(Clone, Copy, Debug)]
struct Mitre {
    /// Board index of the chamfer segment itself, removed when the arc replaces it.
    track: usize,
    /// Exact intersection of the incoming and outgoing segment lines.
    apex: Vec2,
    /// Joint where the incoming segment meets the mitre.
    j1: Point,
    /// Joint where the mitre meets the outgoing segment.
    j2: Point,
    /// Distance along the incoming line from `j1` to `apex`.
    s_in: f64,
    /// Distance along the outgoing line from `apex` to `j2`.
    s_out: f64,
    /// Centerline length of the mitre segment.
    length_nm: f64,
}

/// A sharp joint where exactly two selected straight segments of one width end on one layer,
/// or a chamfered corner whose mitre segment one tangent arc spans and replaces.
#[derive(Clone, Debug)]
struct Corner {
    at: Point,
    layer: Uuid,
    width_nm: i64,
    /// Board index of the segment arriving at `at`, and its far end.
    incoming: (usize, Point),
    /// Board index of the segment leaving `at`, and its far end.
    outgoing: (usize, Point),
    /// Unit direction of travel along the incoming and outgoing segments.
    d1: Vec2,
    d2: Vec2,
    /// `1.` when the path turns clockwise in board coordinates (X right, Y down), else `-1.`.
    turn: f64,
    /// The persistent net of the corner's copper island, when it resolves to one.
    net: Option<Uuid>,
    /// Why this corner stays sharp. It still takes part in pair matching, so its partner on the
    /// other conductor stays sharp with it.
    skip: Option<Skip>,
    /// Present when this corner was formed by collapsing a selected mitre segment.
    mitre: Option<Mitre>,
}

/// Why a joint between selected segments is left as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Skip {
    /// Another track or an arc also ends there.
    Branch,
    /// A via sits on the joint.
    Via,
    /// The two segments differ in width.
    WidthChange,
    /// The second segment doubles back along the first.
    Reversal,
    /// The matching corner on the other conductor of its differential pair stays sharp.
    PairPartner,
}

impl Skip {
    /// The stable spelling reported in `skipped`.
    fn as_str(self) -> &'static str {
        match self {
            Self::Branch => "branch",
            Self::Via => "via",
            Self::WidthChange => "width_change",
            Self::Reversal => "reversal",
            Self::PairPartner => "pair_partner",
        }
    }
}

impl Corner {
    /// Build the corner from two segments meeting at `at`, travelling in along `incoming` and out
    /// along `outgoing`. Returns `Err(None)` for a straight joint, which is not a corner, and
    /// `Err(Some(Skip::Reversal))` when the path doubles back. The turn is decided by the exact
    /// integer cross product, so nearly straight joints still round when they turn at all.
    fn new(at: Point, layer: Uuid, width_nm: i64, incoming: (usize, Point), outgoing: (usize, Point)) -> Result<Self, Option<Skip>> {
        let (from, to) = (incoming.1, outgoing.1);
        let (ax, ay) = (i128::from(at.x_nm) - i128::from(from.x_nm), i128::from(at.y_nm) - i128::from(from.y_nm));
        let (bx, by) = (i128::from(to.x_nm) - i128::from(at.x_nm), i128::from(to.y_nm) - i128::from(at.y_nm));
        let exact = ax * by - ay * bx;
        if exact == 0 {
            return Err((ax * bx + ay * by < 0).then_some(Skip::Reversal));
        }
        Ok(Self {
            at,
            layer,
            width_nm,
            incoming,
            outgoing,
            d1: unit(vector(from, at)),
            d2: unit(vector(at, to)),
            turn: if exact > 0 { 1. } else { -1. },
            net: None,
            skip: None,
            mitre: None,
        })
    }

    /// The same corner travelled the other way: the segments swap roles and the turn reverses.
    fn reversed(&self) -> Self {
        Self {
            incoming: self.outgoing,
            outgoing: self.incoming,
            d1: scale(self.d2, -1.),
            d2: scale(self.d1, -1.),
            turn: -self.turn,
            mitre: self.mitre.map(|m| Mitre { j1: m.j2, j2: m.j1, s_in: m.s_out, s_out: m.s_in, ..m }),
            ..self.clone()
        }
    }

    /// Exact vertex used for tangent placement (the virtual apex for a collapsed mitre).
    fn vertex(&self) -> Vec2 {
        self.mitre.map_or_else(|| float(self.at), |m| m.apex)
    }

    /// Joint point on the incoming segment (`j1` for a mitre, `at` for a sharp corner).
    fn incoming_joint(&self) -> Point {
        self.mitre.map_or(self.at, |m| m.j1)
    }

    /// Joint point on the outgoing segment (`j2` for a mitre, `at` for a sharp corner).
    fn outgoing_joint(&self) -> Point {
        self.mitre.map_or(self.at, |m| m.j2)
    }

    /// The angle the path turns through at this corner, in radians, strictly between 0 and π.
    fn deflection(&self) -> f64 {
        cross(self.d1, self.d2).abs().atan2(dot(self.d1, self.d2))
    }

    /// The unit normal of the incoming segment pointing toward the inside of the turn.
    fn inward(&self) -> Vec2 {
        scale((-self.d1.1, self.d1.0), self.turn)
    }

    /// The centre of a tangent arc of `radius` inside this corner.
    fn centre(&self, radius: f64) -> Vec2 {
        let tangent = radius * (self.deflection() / 2.).tan();
        add(sub(self.vertex(), scale(self.d1, tangent)), scale(self.inward(), radius))
    }

    /// Arc sweep direction from the incoming to the outgoing segment.
    fn direction(&self) -> Direction {
        if self.turn > 0. { Direction::Clockwise } else { Direction::Counterclockwise }
    }
}

/// Whether two segments, each from its corner to its far end, run parallel: within
/// [`PARALLEL_SINE`], and within what [`ENDS_ROUNDING_NM`] turns segments of their lengths. Without
/// the second part a short segment of a planned pair would not count as parallel to its partner.
fn parallel(a: (Point, Point), b: (Point, Point)) -> bool {
    let (a, b) = (vector(a.0, a.1), vector(b.0, b.1));
    let (long, other) = (norm(a), norm(b));
    if long == 0. || other == 0. {
        return false;
    }
    let rounding = ENDS_ROUNDING_NM / long + ENDS_ROUNDING_NM / other;
    cross(a, b).abs() / (long * other) < PARALLEL_SINE + rounding && dot(a, b) > 0.
}

/// Whether two of `selected` meet end to end at an angle on one layer. This only looks at the
/// selected tracks: a joint that [`ROUND_CORNERS`] would skip, such as one with a via or a third
/// track on it, still counts, and the command then reports why it stays sharp.
pub fn has_sharp_joint(selected: &[&Track]) -> bool {
    let mut ends: BTreeMap<(Uuid, i64, i64), Vec<Point>> = BTreeMap::new();
    for track in selected {
        for (end, far) in [(track.start, track.end), (track.end, track.start)] {
            ends.entry((track.layer, end.x_nm, end.y_nm)).or_default().push(far);
        }
    }
    ends.iter().any(|(&(_, x_nm, y_nm), fars)| {
        let delta = |far: &Point| (i128::from(far.x_nm) - i128::from(x_nm), i128::from(far.y_nm) - i128::from(y_nm));
        // Every pair is at an angle unless all of them lie on the first one's line.
        let Some((x, y)) = fars.first().map(delta) else { return false };
        fars[1..].iter().map(delta).any(|(u, v)| x * v != y * u)
    })
}

/// A joint left as it is: its layer, position and reason.
type Skipped = (Uuid, Point, Skip);

/// Find the corners between selected segments. A joint counts when exactly two board tracks end
/// at one point of one layer and both are selected; it is skipped, with its reason, when an arc
/// or a third track also ends there, a via sits on it, the widths differ or the path doubles
/// back. A skipped joint that still turns is returned as a corner with `skip` set, one for each
/// pair of selected segments there when `pairs` is set, so pair matching sees every way through
/// a branch; the others are in the second list. Refuses a selection with more than
/// [`MAX_CANDIDATES`] segment pairs to look at.
/// Straight joints are not corners. Corners come in board order of their points, and each corner
/// runs from the segment whose far end is lower in (x, y), so reports, refusals and the arcs'
/// start and end do not depend on track storage order.
fn find_corners(
    tracks: &[Track],
    arcs: &[ArcTrack],
    vias: &BTreeSet<(i64, i64)>,
    selected: &BTreeSet<Uuid>,
    pairs: bool,
) -> Result<(Vec<Corner>, Vec<Skipped>), CommandError> {
    let mut ends: BTreeMap<(Uuid, i64, i64), Vec<usize>> = BTreeMap::new();
    for (index, track) in tracks.iter().enumerate() {
        for end in [track.start, track.end] {
            ends.entry((track.layer, end.x_nm, end.y_nm)).or_default().push(index);
        }
    }
    let mut arc_ends: BTreeSet<(Uuid, i64, i64)> = BTreeSet::new();
    for arc in arcs {
        for end in [arc.start, arc.end] {
            arc_ends.insert((arc.layer, end.x_nm, end.y_nm));
        }
    }
    let (mut corners, mut skipped) = (Vec::new(), Vec::new());
    let mut compared = 0;
    for (&(layer, x_nm, y_nm), members) in &ends {
        let point = Point { x_nm, y_nm };
        let chosen: Vec<usize> = members.iter().copied().filter(|&index| selected.contains(&tracks[index].id)).collect();
        if chosen.len() < 2 {
            continue;
        }
        let skip = if members.len() != 2 || arc_ends.contains(&(layer, x_nm, y_nm)) {
            Some(Skip::Branch)
        } else if vias.contains(&(x_nm, y_nm)) {
            Some(Skip::Via)
        } else if tracks[members[0]].width_nm != tracks[members[1]].width_nm {
            Some(Skip::WidthChange)
        } else {
            None
        };
        let mut turns = false;
        'joint: for (i, &a) in chosen.iter().enumerate() {
            for &b in &chosen[i + 1..] {
                compared += 1;
                if compared > MAX_CANDIDATES {
                    return Err(too_many_corners());
                }
                let far = |index: usize| if tracks[index].start == point { tracks[index].end } else { tracks[index].start };
                // Take the segment whose far end is lower in (x, y) first, so the arc's start, end
                // and direction depend on the geometry, not on the order the tracks are stored in.
                let (mut first, mut second) = ((a, far(a)), (b, far(b)));
                if (second.1.x_nm, second.1.y_nm) < (first.1.x_nm, first.1.y_nm) {
                    std::mem::swap(&mut first, &mut second);
                }
                match Corner::new(point, layer, tracks[a].width_nm, first, second) {
                    Ok(corner) => {
                        turns = true;
                        corners.push(Corner { skip, ..corner });
                        if !pairs {
                            break 'joint;
                        }
                    }
                    Err(Some(reason)) if skip.is_none() => skipped.push((layer, point, reason)),
                    Err(_) => {}
                }
            }
        }
        if let Some(reason) = skip.filter(|_| !turns) {
            skipped.push((layer, point, reason));
        }
    }
    Ok((corners, skipped))
}

/// Refuse a selection whose corners cannot be compared within [`MAX_CANDIDATES`] and
/// [`MAX_COMPARISONS`].
fn too_many_corners() -> CommandError {
    CommandError::InvalidValue {
        reason: "too_many_corners",
        message: "the selection has too many corners to match at once; round fewer tracks at a time".into(),
    }
}

/// Every joint left as it is, once each in board order: those without a turn in `rest` and the
/// corners marked to stay sharp.
fn skipped_joints(corners: &[Corner], rest: &[Skipped]) -> Vec<Skipped> {
    let marked = corners.iter().filter_map(|corner| Some((corner.layer, corner.at, corner.skip?)));
    let mut all: Vec<Skipped> = rest.iter().copied().chain(marked).collect();
    all.sort_by_key(|(layer, point, skip)| (*layer, point.x_nm, point.y_nm, *skip));
    all.dedup();
    all
}

/// How one corner of a pair bend takes part in it.
#[derive(Clone, Debug)]
struct Bend {
    pair: Uuid,
    name: String,
    /// Index of the inner and outer corner in the planned list.
    inner: usize,
    outer: usize,
    pitch_nm: f64,
    /// Whether the pair's positive net is the outer conductor.
    positive_outer: bool,
}

/// Decide whether `b` bends in parallel with `a`: on the same layer, along parallel segments
/// (in either travel direction), at one pitch on both legs within [`PITCH_TOLERANCE_NM`] and what
/// [`ENDS_ROUNDING_NM`] turns legs of their lengths, with `b` wholly inside or wholly outside `a`'s
/// turn. Returns `b` oriented like `a`, the pitch, and whether `b` is the inner conductor. The
/// pitch is the average of both legs' pitches when the legs' end rounding turns the offset by
/// less than 1 nm, and otherwise the pitch on the longer leg, where rounding matters least.
fn partner(a: &Corner, b: &Corner) -> Option<(Corner, f64, bool)> {
    if a.layer != b.layer {
        return None;
    }
    for candidate in [b.clone(), b.reversed()] {
        if !parallel((a.incoming.1, a.at), (candidate.incoming.1, candidate.at))
            || !parallel((a.at, a.outgoing.1), (candidate.at, candidate.outgoing.1))
        {
            continue;
        }
        let offset = vector(a.at, candidate.at);
        let (side_in, side_out) = (cross(a.d1, offset) * a.turn, cross(a.d2, offset) * a.turn);
        let (pitch_in, pitch_out) = (side_in.abs(), side_out.abs());
        let legs = [norm(vector(a.incoming.1, a.at)), norm(vector(a.at, a.outgoing.1))];
        let turned = norm(offset) * ENDS_ROUNDING_NM / legs[0].min(legs[1]);
        if pitch_in < 1. || (pitch_in - pitch_out).abs() > PITCH_TOLERANCE_NM + turned || side_in.signum() != side_out.signum() {
            continue;
        }
        let pitch = if turned < 1. {
            (pitch_in + pitch_out) / 2.
        } else if legs[0] > legs[1] {
            pitch_in
        } else {
            pitch_out
        };
        return Some((candidate, pitch, side_in > 0.));
    }
    None
}

/// Match the first `count` of `edges` (pairs of corner indices, nearest first) so that every
/// corner of `required` has a partner, and return each matched corner's partner. Near pairs are
/// taken first; a corner left over then gets one along a shortest alternating path, which moves
/// other corners to another of their edges and may leave one outside `required` without a
/// partner, but never one of `required` that already has one. Returns the
/// first corner of `required` that cannot get a partner as the error.
fn match_corners(edges: &[(usize, usize)], count: usize, required: &[usize]) -> Result<BTreeMap<usize, usize>, usize> {
    let mut mate: BTreeMap<usize, usize> = BTreeMap::new();
    let mut near: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &(a, b) in &edges[..count] {
        near.entry(a).or_default().push(b);
        near.entry(b).or_default().push(a);
        if !mate.contains_key(&a) && !mate.contains_key(&b) {
            mate.insert(a, b);
            mate.insert(b, a);
        }
    }
    let needed: BTreeSet<usize> = required.iter().copied().collect();
    for &corner in required {
        if mate.contains_key(&corner) {
            continue;
        }
        // `reached` maps a corner on the other conductor to the one on this side it came from.
        let mut reached: BTreeMap<usize, usize> = BTreeMap::new();
        let mut queue = std::collections::VecDeque::from([corner]);
        let mut free = None;
        'search: while let Some(from) = queue.pop_front() {
            for &to in near.get(&from).into_iter().flatten() {
                if reached.contains_key(&to) {
                    continue;
                }
                reached.insert(to, from);
                match mate.get(&to) {
                    Some(&next) if needed.contains(&next) => queue.push_back(next),
                    // A free corner ends the search, and so does one whose partner can go without.
                    released => {
                        if let Some(&next) = released {
                            mate.remove(&next);
                        }
                        free = Some(to);
                        break 'search;
                    }
                }
            }
        }
        let mut end = Some(free.ok_or(corner)?);
        while let Some(to) = end {
            let from = reached[&to];
            end = mate.insert(from, to);
            mate.insert(to, from);
        }
    }
    Ok(mate)
}

/// Every parallel pair of a `positive` and a `negative` corner, nearest first. Only corners on
/// one layer are tested against each other. Those tests are taken from `budget` before any of
/// them runs; a request over it, or with more than `limit` parallel pairs, is refused.
fn parallel_pairs(
    corners: &[Corner],
    positive: &[usize],
    negative: &[usize],
    budget: &mut usize,
    limit: usize,
) -> Result<Vec<(usize, usize)>, CommandError> {
    let mut layers: BTreeMap<Uuid, Vec<usize>> = BTreeMap::new();
    for &n in negative {
        layers.entry(corners[n].layer).or_default().push(n);
    }
    let opposite = |p: usize| layers.get(&corners[p].layer).map_or(&[][..], Vec::as_slice);
    let tests = positive.iter().fold(0_usize, |sum, &p| sum.saturating_add(opposite(p).len()));
    *budget = budget.checked_sub(tests).ok_or_else(too_many_corners)?;
    let mut edges: Vec<(i128, usize, usize)> = Vec::new();
    for &p in positive {
        for &n in opposite(p) {
            if partner(&corners[p], &corners[n]).is_none() {
                continue;
            }
            if edges.len() == limit {
                return Err(too_many_corners());
            }
            edges.push((squared(corners[p].at, corners[n].at), p, n));
        }
    }
    edges.sort_unstable();
    Ok(edges.into_iter().map(|(_, p, n)| (p, n)).collect())
}

/// Pair up corners on the two nets of each differential pair whose nets both have corners in the
/// selection. Partners must bend in parallel. When a corner has several candidates, the matching
/// whose farthest partners are closest together is chosen, so one near pair cannot leave the
/// remaining corners with a far one. The radius plays no part: which corners bend together is a
/// property of the routing, and a radius that does not fit them is refused by [`shorten`] instead
/// of coupling corners further apart. Every corner to round must find its partner, otherwise
/// the whole edit is refused at that corner: rounding one conductor alone would break the
/// constant gap. A corner whose partner stays sharp is marked [`Skip::PairPartner`] and stays
/// sharp too. Corners of a pair are reoriented so both travel the same way. Returns the bends
/// with indices into `corners`.
fn match_pairs(project: &Project, corners: &mut [Corner]) -> Result<Vec<Bend>, CommandError> {
    let mut bends = Vec::new();
    let mut budget = MAX_COMPARISONS;
    for pair in project.differential_pairs() {
        let on = |net: Uuid| corners.iter().enumerate().filter(move |(_, c)| c.net == Some(net)).map(|(i, _)| i).collect::<Vec<_>>();
        let (positive, negative) = (on(pair.positive), on(pair.negative));
        if positive.is_empty() || negative.is_empty() {
            continue;
        }
        let edges = parallel_pairs(corners, &positive, &negative, &mut budget, MAX_CANDIDATES)?;
        let required: Vec<usize> = positive.iter().chain(&negative).copied().filter(|&index| corners[index].skip.is_none()).collect();
        let mut mate = match_corners(&edges, edges.len(), &required).map_err(|index| no_partner(&corners[index], &pair.name))?;
        // Find the shortest list of near candidates that still gives every corner a partner.
        let (mut low, mut high) = (0, edges.len());
        while low < high {
            let middle = low + (high - low) / 2;
            match match_corners(&edges, middle, &required) {
                Ok(found) => (mate, high) = (found, middle),
                Err(_) => low = middle + 1,
            }
        }
        for &p in &positive {
            let Some(&n) = mate.get(&p) else { continue };
            let Some((oriented, pitch_nm, negative_inner)) = partner(&corners[p], &corners[n]) else { continue };
            match (corners[p].skip, corners[n].skip) {
                (None, None) => {
                    corners[n] = oriented;
                    let (inner, outer) = if negative_inner { (n, p) } else { (p, n) };
                    bends.push(Bend { pair: pair.id, name: pair.name.clone(), inner, outer, pitch_nm, positive_outer: negative_inner });
                }
                (None, Some(_)) => corners[p].skip = Some(Skip::PairPartner),
                (Some(_), None) => corners[n].skip = Some(Skip::PairPartner),
                (Some(_), Some(_)) => {}
            }
        }
    }
    Ok(bends)
}

/// Try collapsing two unskipped sharp corners sharing chamfer track `mitre_track` into one
/// convex mitre corner when a tangent arc of `radius_nm` about their virtual apex spans the mitre.
fn try_collapse_mitre(first: &Corner, second: &Corner, mitre_track: usize, radius_nm: f64) -> Option<Corner> {
    if first.skip.is_some() || second.skip.is_some() || first.layer != second.layer || first.width_nm != second.width_nm || first.at == second.at {
        return None;
    }
    let c1 = if first.outgoing.0 == mitre_track {
        first.clone()
    } else if first.incoming.0 == mitre_track {
        first.reversed()
    } else {
        return None;
    };
    let c2 = if second.incoming.0 == mitre_track {
        second.clone()
    } else if second.outgoing.0 == mitre_track {
        second.reversed()
    } else {
        return None;
    };
    if c1.incoming.0 == c2.outgoing.0 || c1.turn != c2.turn {
        return None;
    }
    let denom = cross(c1.d1, c2.d2);
    if denom * c1.turn <= 0. || denom.abs() <= PARALLEL_SINE {
        return None;
    }
    let m_vec = vector(c1.at, c2.at);
    let s_in = cross(m_vec, c2.d2) / denom;
    let s_out = cross(c1.d1, m_vec) / denom;
    if !s_in.is_finite() || !s_out.is_finite() || s_in <= 0. || s_out <= 0. {
        return None;
    }
    let apex = add(float(c1.at), scale(c1.d1, s_in));
    let at_point = rounded(apex);
    if !crate::wire::valid_point(&at_point) {
        return None;
    }
    let deflection = denom.abs().atan2(dot(c1.d1, c2.d2));
    let tangent = radius_nm * (deflection / 2.).tan();
    if tangent < s_in - MIN_REMAINING_NM || tangent < s_out - MIN_REMAINING_NM {
        return None;
    }
    let mut corner = Corner {
        at: at_point,
        layer: c1.layer,
        width_nm: c1.width_nm,
        incoming: c1.incoming,
        outgoing: c2.outgoing,
        d1: c1.d1,
        d2: c2.d2,
        turn: c1.turn,
        net: c1.net,
        skip: None,
        mitre: Some(Mitre { track: mitre_track, apex, j1: c1.at, j2: c2.at, s_in, s_out, length_nm: norm(m_vec) }),
    };
    if (corner.outgoing.1.x_nm, corner.outgoing.1.y_nm) < (corner.incoming.1.x_nm, corner.incoming.1.y_nm) {
        corner = corner.reversed();
    }
    Some(corner)
}

/// Collapse selected convex mitres (A -- M -- B) into single corners when the requested tangent
/// arc spans M. Paired conductors collapse only when both conductors of a parallel bend collapse
/// together so pair matching and constant pitch stay intact.
fn collapse_mitres(tracks: &[Track], corners: &mut Vec<Corner>, bends: &mut Vec<Bend>, radius: Radius) {
    let mut pair_corner: BTreeSet<usize> = BTreeSet::new();
    for bend in bends.iter() {
        pair_corner.insert(bend.inner);
        pair_corner.insert(bend.outer);
    }

    // Group unskipped non-pair corners by each track index they touch.
    let mut by_track: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, corner) in corners.iter().enumerate() {
        if corner.skip.is_some() || pair_corner.contains(&index) {
            continue;
        }
        by_track.entry(corner.incoming.0).or_default().push(index);
        by_track.entry(corner.outgoing.0).or_default().push(index);
    }

    let mut single_candidates: Vec<(f64, usize, usize, usize, Corner)> = Vec::new();
    for (mitre_track, indices) in by_track {
        if indices.len() != 2 || indices[0] == indices[1] {
            continue;
        }
        let (a, b) = (indices[0], indices[1]);
        let r = radius.for_width(corners[a].width_nm);
        if let Some(collapsed) = try_collapse_mitre(&corners[a], &corners[b], mitre_track, r) {
            let length = norm(vector(tracks[mitre_track].start, tracks[mitre_track].end));
            single_candidates.push((length, mitre_track, a, b, collapsed));
        }
    }
    single_candidates.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.cmp(&y.1)));

    // Also check consecutive parallel pair bends that share mitre tracks on both conductors.
    let mut bends_by_inner_track: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (bend_idx, bend) in bends.iter().enumerate() {
        let inner = &corners[bend.inner];
        bends_by_inner_track.entry(inner.incoming.0).or_default().push(bend_idx);
        bends_by_inner_track.entry(inner.outgoing.0).or_default().push(bend_idx);
    }
    struct PairMitreCandidate {
        length: f64,
        inner_mitre: usize,
        outer_mitre: usize,
        b1: usize,
        b2: usize,
        inner: Corner,
        outer: Corner,
        pitch_nm: f64,
    }
    struct AddedPairMitre {
        inner: Corner,
        outer: Corner,
        pair: Uuid,
        name: String,
        pitch_nm: f64,
        positive_outer: bool,
    }
    let mut pair_candidates: Vec<PairMitreCandidate> = Vec::new();
    for (inner_mitre, list) in bends_by_inner_track {
        if list.len() != 2 || list[0] == list[1] {
            continue;
        }
        let (b1, b2) = (list[0], list[1]);
        if bends[b1].pair != bends[b2].pair || bends[b1].positive_outer != bends[b2].positive_outer {
            continue;
        }
        let (o1, o2) = (&corners[bends[b1].outer], &corners[bends[b2].outer]);
        let outer_mitre = [o1.incoming.0, o1.outgoing.0].into_iter().find(|t| *t == o2.incoming.0 || *t == o2.outgoing.0);
        let Some(outer_mitre) = outer_mitre else { continue };
        let r_in = radius.for_width(corners[bends[b1].inner].width_nm);
        let pitch = (bends[b1].pitch_nm + bends[b2].pitch_nm) / 2.;
        let Some(c_in) = try_collapse_mitre(&corners[bends[b1].inner], &corners[bends[b2].inner], inner_mitre, r_in) else {
            continue;
        };
        let Some(c_out_raw) = try_collapse_mitre(o1, o2, outer_mitre, r_in + pitch) else {
            continue;
        };
        let Some((c_out, new_pitch, second_inner)) = partner(&c_in, &c_out_raw) else {
            continue;
        };
        if second_inner {
            continue;
        }
        let length = norm(vector(tracks[inner_mitre].start, tracks[inner_mitre].end));
        pair_candidates.push(PairMitreCandidate { length, inner_mitre, outer_mitre, b1, b2, inner: c_in, outer: c_out, pitch_nm: new_pitch });
    }
    pair_candidates.sort_by(|x, y| x.length.total_cmp(&y.length).then_with(|| x.inner_mitre.cmp(&y.inner_mitre)));

    let mut consumed_corners: BTreeSet<usize> = BTreeSet::new();
    let mut mitre_tracks: BTreeSet<usize> = BTreeSet::new();
    let mut leg_tracks: BTreeSet<usize> = BTreeSet::new();
    let mut added_singles: Vec<Corner> = Vec::new();
    for (_, mitre_track, a, b, collapsed) in single_candidates {
        let (leg_a, leg_b) = (collapsed.incoming.0, collapsed.outgoing.0);
        if consumed_corners.contains(&a)
            || consumed_corners.contains(&b)
            || leg_tracks.contains(&mitre_track)
            || mitre_tracks.contains(&leg_a)
            || mitre_tracks.contains(&leg_b)
        {
            continue;
        }
        consumed_corners.insert(a);
        consumed_corners.insert(b);
        mitre_tracks.insert(mitre_track);
        leg_tracks.insert(leg_a);
        leg_tracks.insert(leg_b);
        added_singles.push(collapsed);
    }

    let mut consumed_bends: BTreeSet<usize> = BTreeSet::new();
    let mut added_pairs: Vec<AddedPairMitre> = Vec::new();
    for cand in pair_candidates {
        let ids = [bends[cand.b1].inner, bends[cand.b2].inner, bends[cand.b1].outer, bends[cand.b2].outer];
        let legs = [cand.inner.incoming.0, cand.inner.outgoing.0, cand.outer.incoming.0, cand.outer.outgoing.0];
        if consumed_bends.contains(&cand.b1)
            || consumed_bends.contains(&cand.b2)
            || ids.iter().any(|i| consumed_corners.contains(i))
            || leg_tracks.contains(&cand.inner_mitre)
            || leg_tracks.contains(&cand.outer_mitre)
            || legs.iter().any(|t| mitre_tracks.contains(t))
        {
            continue;
        }
        consumed_bends.insert(cand.b1);
        consumed_bends.insert(cand.b2);
        consumed_corners.extend(ids);
        mitre_tracks.insert(cand.inner_mitre);
        mitre_tracks.insert(cand.outer_mitre);
        leg_tracks.extend(legs);
        added_pairs.push(AddedPairMitre {
            inner: cand.inner,
            outer: cand.outer,
            pair: bends[cand.b1].pair,
            name: bends[cand.b1].name.clone(),
            pitch_nm: cand.pitch_nm,
            positive_outer: bends[cand.b1].positive_outer,
        });
    }

    if consumed_corners.is_empty() {
        return;
    }

    // Rebuild corners and remap bend indices deterministically.
    let mut remap: BTreeMap<usize, usize> = BTreeMap::new();
    let mut next_corners: Vec<Corner> = Vec::with_capacity(corners.len() - consumed_corners.len() + added_singles.len() + added_pairs.len() * 2);
    for (old_idx, corner) in corners.drain(..).enumerate() {
        if !consumed_corners.contains(&old_idx) {
            remap.insert(old_idx, next_corners.len());
            next_corners.push(corner);
        }
    }
    let mut next_bends: Vec<Bend> = Vec::new();
    for (old_bend, bend) in bends.drain(..).enumerate() {
        if !consumed_bends.contains(&old_bend) {
            next_bends.push(Bend { inner: remap[&bend.inner], outer: remap[&bend.outer], ..bend });
        }
    }
    next_corners.extend(added_singles);
    for added in added_pairs {
        let inner = next_corners.len();
        next_corners.push(added.inner);
        let outer = next_corners.len();
        next_corners.push(added.outer);
        next_bends.push(Bend { pair: added.pair, name: added.name, inner, outer, pitch_nm: added.pitch_nm, positive_outer: added.positive_outer });
    }

    // Restore deterministic board order and remap bend indices to match.
    let mut order: Vec<usize> = (0..next_corners.len()).collect();
    order.sort_by_key(|&i| {
        let c = &next_corners[i];
        (c.layer, c.at.x_nm, c.at.y_nm, c.incoming.0, c.outgoing.0)
    });
    let mut inv = vec![0; next_corners.len()];
    for (new_idx, &old_idx) in order.iter().enumerate() {
        inv[old_idx] = new_idx;
    }
    let mut slots: Vec<Option<Corner>> = next_corners.into_iter().map(Some).collect();
    *corners = order.into_iter().filter_map(|old_idx| slots[old_idx].take()).collect();
    for bend in &mut next_bends {
        bend.inner = inv[bend.inner];
        bend.outer = inv[bend.outer];
    }
    *bends = next_bends;
}

/// Refuse a pair corner without a parallel partner on the other conductor.
fn no_partner(corner: &Corner, pair: &str) -> CommandError {
    CommandError::InvalidValue {
        reason: "pair_corner_unmatched",
        message: format!(
            "the corner at {} on differential pair {pair} has no matching corner on the other conductor; select both conductors where they bend in parallel at a constant pitch, or only one of them",
            at(corner.at)
        ),
    }
}

/// One planned arc and what it replaces.
struct Planned {
    corner: Corner,
    radius_nm: f64,
    /// How much `radius_nm` exceeds the requested radius: the pitch for the outer conductor of a
    /// pair bend, otherwise 0.
    offset_nm: f64,
    arc: ArcTrack,
    /// Centerline length of the sharp corner the arc replaces, between its tangent points, plus
    /// any rest of a segment too short to keep that goes with it.
    replaced_nm: f64,
    /// Length cut from the incoming and outgoing segments.
    consumed: (f64, f64),
}

/// Choose the integer arc end nearest `ideal` that keeps the end on the circle through `start`
/// about `centre`, so the record passes the 1 nm end-on-circle validation. Points within two
/// nanometres of the rounded ideal are considered; the radial error decides first (whether it is
/// within half a nanometre), then the distance from the ideal point.
fn arc_end(centre: Point, start: Point, ideal: Vec2) -> Point {
    let target = squared(centre, start);
    let radius = (target as f64).sqrt();
    let base = rounded(ideal);
    let mut best: Option<((bool, f64), Point)> = None;
    for dx in -2..=2 {
        for dy in -2..=2 {
            let candidate = Point { x_nm: base.x_nm + dx, y_nm: base.y_nm + dy };
            let radial = (squared(centre, candidate) - target).abs() as f64;
            let key = (radial > radius, norm(sub(float(candidate), ideal)));
            if best.as_ref().is_none_or(|(best, _)| (key.0, key.1).partial_cmp(&(best.0, best.1)) == Some(std::cmp::Ordering::Less)) {
                best = Some((key, candidate));
            }
        }
    }
    best.map_or(base, |(_, point)| point)
}

/// Which way the integer tangent points of an arc may round off their ideal positions.
#[derive(Clone, Copy, Debug)]
enum Keep {
    /// The nearest integer points that keep the arc valid, as for a single corner.
    Nearest,
    /// The inner conductor of a pair bend: tangent points on their segment lines or inside them
    /// (toward the bend centre), and the arc's end no farther from its centre than its start.
    Inner,
    /// The outer conductor of a pair bend: tangent points on their segment lines or outside them,
    /// both at least `least_nm` from the arc's integer centre.
    Outer { least_nm: f64 },
}

/// The integer point nearest `ideal`, within three nanometres of it, that `keep` allows: on or
/// beyond its segment line on the side `keep` names, where `outward` is the unit direction from
/// the bend centre through `ideal`, and within the radial bounds about `centre`. With `circle`
/// (the start's squared distance from `centre`, and its square root) the point is an arc end
/// and must stay within 0.9 nm of the start's circle, preferably within half a nanometre, so the
/// arc validates. Returns `None` for [`Keep::Nearest`] and when no point qualifies.
fn kept_point(centre: Point, ideal: Vec2, outward: Vec2, keep: Keep, circle: Option<(i128, f64)>) -> Option<Point> {
    let (sign, least, most) = match keep {
        Keep::Nearest => return None,
        Keep::Inner => (-1., f64::NEG_INFINITY, circle.map_or(f64::INFINITY, |(_, radius)| radius)),
        Keep::Outer { least_nm } => (1., least_nm, f64::INFINITY),
    };
    let base = rounded(ideal);
    let mut best: Option<((bool, f64), Point)> = None;
    for dx in -3..=3 {
        for dy in -3..=3 {
            let candidate = Point { x_nm: base.x_nm + dx, y_nm: base.y_nm + dy };
            // Points within a micro-nanometre of the line count as on it: float noise in `ideal`.
            let side = dot(sub(float(candidate), ideal), outward) * sign;
            let distance = (squared(centre, candidate) as f64).sqrt();
            if side < -1e-6 || distance < least || distance > most {
                continue;
            }
            let loose = match circle {
                Some((target, radius)) => {
                    // |r² - R²| ≈ 2R·|r - R|.
                    let radial = (squared(centre, candidate) - target).abs() as f64;
                    if radial > 1.8 * radius {
                        continue;
                    }
                    radial > radius
                }
                None => false,
            };
            let key = (loose, norm(sub(float(candidate), ideal)));
            if best.as_ref().is_none_or(|(best, _)| if key.0 != best.0 { best.0 } else { key.1 < best.1 }) {
                best = Some((key, candidate));
            }
        }
    }
    best.map(|(_, point)| point)
}

/// The least distance from the shared integer centre that the outer arc of a pair bend may have
/// at its ends: the inner arc's radius plus the sharp pitch. When either is not a whole number,
/// [`PAIR_ARC_MARGIN_NM`] is added, so float noise in measuring the stored arcs cannot read as a
/// gap below the sharp one; whole numbers compare exactly and need none.
fn outer_least(inner: &ArcTrack, pitch_nm: f64) -> f64 {
    let radius = (squared(inner.center, inner.start) as f64).sqrt();
    let whole = |value: f64| (value - value.round()).abs() < 1e-9;
    radius + pitch_nm + if whole(radius) && whole(pitch_nm) { 0. } else { PAIR_ARC_MARGIN_NM }
}

/// Plan the arc of `radius` about `centre` (whose integer form is `centre_nm`) inside `corner`:
/// its tangent points are the projections of the centre onto the two segment lines. Refuses
/// when the centre is not at `radius` from both lines within [`PITCH_TOLERANCE_NM`], which only
/// happens for a pair conductor that does not share the bend's centre, when the integer arc
/// does not validate, or when its ends are too close together for Gerber export. `radius` is the
/// requested radius plus `offset`, the pitch on the outer conductor of a pair.
fn plan_arc(corner: &Corner, centre: Vec2, centre_nm: Point, (radius, offset): (f64, f64), id: Uuid) -> Result<Planned, CommandError> {
    plan_kept_arc(corner, centre, centre_nm, (radius, offset), Keep::Nearest, id)
}

/// [`plan_arc`], with the integer tangent points rounded as `keep` allows. When no integer point
/// near an ideal tangent point qualifies, that point rounds to the nearest one instead; the
/// clearance check on the stored geometry then decides.
fn plan_kept_arc(
    corner: &Corner,
    centre: Vec2,
    centre_nm: Point,
    (radius, offset): (f64, f64),
    keep: Keep,
    id: Uuid,
) -> Result<Planned, CommandError> {
    let vertex = corner.vertex();
    let back = dot(sub(centre, vertex), corner.d1);
    let ahead = dot(sub(centre, vertex), corner.d2);
    let (t_in, t_out) = (add(vertex, scale(corner.d1, back)), add(vertex, scale(corner.d2, ahead)));
    let off = |t: Vec2| (norm(sub(centre, t)) - radius).abs();
    if off(t_in) > 2. * PITCH_TOLERANCE_NM || off(t_out) > 2. * PITCH_TOLERANCE_NM || back > 0. || ahead < 0. {
        return Err(CommandError::InvalidValue {
            reason: "pair_corner_unmatched",
            message: format!(
                "the corner at {} does not share its pair partner's bend centre; keep the pair's gap constant up to the bend",
                at(corner.at)
            ),
        });
    }
    let start = kept_point(centre_nm, t_in, unit(sub(t_in, centre)), keep, None).unwrap_or_else(|| rounded(t_in));
    let target = squared(centre_nm, start);
    let end = kept_point(centre_nm, t_out, unit(sub(t_out, centre)), keep, Some((target, (target as f64).sqrt())))
        .unwrap_or_else(|| arc_end(centre_nm, start, t_out));
    let arc = ArcTrack { id, layer: corner.layer, width_nm: corner.width_nm, center: centre_nm, start, end, direction: corner.direction() };
    arc.validate().map_err(|error| CommandError::InvalidValue {
        reason: "arc_geometry",
        message: format!("the corner at {} cannot take a {radius:.0} nm arc: {error}", at(corner.at)),
    })?;
    if !super::fabrication::plottable_arc(&arc) {
        let least = (super::fabrication::MIN_ARC_CHORD_NM as f64 / (2. * (corner.deflection() / 2.).sin()) - offset).ceil();
        let advice = if least < (MAX_RADIUS_NM as f64).max(MAX_RADIUS_WIDTHS * corner.width_nm as f64) {
            format!("that takes a radius of roughly {least:.0} nm, if the segments have room for it; otherwise leave this corner out")
        } else {
            "leave this corner out".to_owned()
        };
        return Err(CommandError::InvalidValue {
            reason: "arc_too_short",
            message: format!(
                "the corner at {} turns so little that its arc's ends would be less than 2 µm apart, which Gerber export refuses; {advice}",
                at(corner.at)
            ),
        });
    }
    let (consumed, replaced_nm) = match corner.mitre {
        Some(mitre) => {
            let c_in = dot(vector(start, mitre.j1), corner.d1);
            let c_out = dot(vector(mitre.j2, end), corner.d2);
            ((c_in.max(0.), c_out.max(0.)), (c_in + mitre.length_nm + c_out).max(0.))
        }
        None => {
            let consumed = (norm(vector(start, corner.at)), norm(vector(corner.at, end)));
            (consumed, consumed.0 + consumed.1)
        }
    };
    Ok(Planned { corner: corner.clone(), radius_nm: radius, offset_nm: offset, arc, replaced_nm, consumed })
}

/// Refuse a radius below half the track width, where the inside edge of the arc would fold over.
/// `corner` is named in the message when the radius is for one corner.
pub(crate) fn check_radius(width_nm: i64, r: f64, corner: Option<Point>) -> Result<(), CommandError> {
    if 2. * r < width_nm as f64 {
        let place = corner.map_or_else(String::new, |corner| format!(" at the corner at {}", at(corner)));
        return Err(CommandError::InvalidValue {
            reason: "radius_too_small",
            message: format!("a {r:.0} nm radius is less than half the {width_nm} nm track width{place}; use at least {} nm", (width_nm + 1) / 2),
        });
    }
    Ok(())
}

/// The tracks of two conductors that run side by side, with their shared bends rounded.
#[derive(Default)]
pub(super) struct RoundedPair {
    /// What is left of each conductor's segments.
    pub(super) tracks: [Vec<Track>; 2],
    /// Each conductor's arcs, in the order of the bends.
    pub(super) arcs: [Vec<ArcTrack>; 2],
    /// How many of each conductor's arcs, from the first, are bends that both share.
    pub(super) shared: usize,
    /// The sharp corner each arc replaces.
    pub(super) corners: [Vec<Point>; 2],
    /// How much shorter each conductor's centerline is than with sharp corners.
    pub(super) saved_nm: [f64; 2],
    /// How much of that each of the [`OwnBend`]s saves, in their order.
    pub(super) own_saved_nm: Vec<f64>,
}

/// A bend that one conductor of a planned pair makes by itself, with its own radius.
pub(super) struct OwnBend {
    /// The conductor, 0 or 1.
    pub(super) member: usize,
    /// The segment that arrives at the bend.
    pub(super) arriving: usize,
    pub(super) radius_nm: i64,
}

/// Round the bends that the two conductors of a planned pair route share, before either is on a
/// board. `tracks` holds each conductor's segments in path order, and a bend names the segment
/// that arrives at it in each; the next segment leaves it. The inner conductor gets `radius_nm`,
/// and the outer one an arc about the same centre. `own` are the bends one conductor makes by
/// itself; their arcs come after the shared ones. A bend that runs straight on is left alone.
/// `name` words a conductor's segment for a refusal.
///
/// # Errors
/// The first bend where the radius is below half the track width, does not fit its segments, or
/// gives an arc too short to export.
pub(super) fn round_pair(
    tracks: [Vec<Track>; 2],
    bends: &[[usize; 2]],
    own: &[OwnBend],
    radius_nm: i64,
    name: impl Fn(usize, &Track) -> String,
) -> Result<RoundedPair, CommandError> {
    let radius = Radius::Nm(radius_nm);
    let mut planned: [Vec<Planned>; 2] = Default::default();
    let corner = |member: usize, index: usize| {
        let (incoming, outgoing) = (&tracks[member][index], &tracks[member][index + 1]);
        Corner::new(incoming.end, incoming.layer, incoming.width_nm, (index, incoming.start), (index + 1, outgoing.end)).ok()
    };
    let bends: Vec<[Corner; 2]> = bends.iter().filter_map(|&[a, b]| Some([corner(0, a)?, corner(1, b)?])).collect();
    check_room(&tracks, &bends, radius_nm, &name)?;
    for [first, second] in bends {
        let Some((second, pitch, second_inner)) = partner(&first, &second) else {
            return Err(CommandError::InvalidValue {
                reason: "pair_corner_unmatched",
                message: format!("the two tracks do not bend in parallel at {}", at(first.at)),
            });
        };
        let inner = if second_inner { &second } else { &first };
        let r = radius.for_width(inner.width_nm);
        check_radius(inner.width_nm, r, Some(inner.at))?;
        let centre = inner.centre(r);
        let centre_nm = rounded(centre);
        for (plans, (corner, is_inner)) in planned.iter_mut().zip([(&first, !second_inner), (&second, second_inner)]) {
            let offset = if is_inner { 0. } else { pitch };
            plans.push(plan_arc(corner, centre, centre_nm, (r + offset, offset), crate::fresh_id()?)?);
        }
    }
    let mut result = RoundedPair { shared: planned[0].len(), ..Default::default() };
    let mut own_plans = Vec::new();
    for (slot, bend) in own.iter().enumerate() {
        let Some(corner) = corner(bend.member, bend.arriving) else {
            result.own_saved_nm.push(0.);
            continue;
        };
        let r = bend.radius_nm as f64;
        check_radius(corner.width_nm, r, Some(corner.at))?;
        let centre = corner.centre(r);
        let plan = plan_arc(&corner, centre, rounded(centre), (r, 0.), crate::fresh_id()?)?;
        result.own_saved_nm.push(plan.replaced_nm - plan.arc.length_nm().unwrap_or_default() as f64);
        own_plans.push((slot, bend.member, bend.arriving));
        planned[bend.member].push(plan);
    }
    for (member, plans) in planned.iter().enumerate() {
        let (left, mut dropped) = shorten(&tracks[member], plans, radius, Remainders::JoinLaneArcs, |track| name(member, track))?;
        result.tracks[member] = left;
        result.corners[member] = plans.iter().map(|plan| plan.corner.at).collect();
        result.arcs[member] = plans.iter().map(|plan| plan.arc.clone()).collect();
        let arcs: i64 = plans.iter().map(|plan| plan.arc.length_nm().unwrap_or_default()).sum();
        result.saved_nm[member] = plans.iter().map(|plan| plan.replaced_nm).sum::<f64>() + dropped.values().sum::<f64>() - arcs as f64;
        // Charge a dropped remainder once, even when both adjacent fan corners were rounded.
        for &(slot, owner, arriving) in &own_plans {
            if member == owner {
                for index in [arriving, arriving + 1] {
                    result.own_saved_nm[slot] += dropped.remove(&index).unwrap_or_default();
                }
            }
        }
    }
    Ok(result)
}

/// What one rounded corner takes from a segment.
struct Cut {
    at: Point,
    length_nm: f64,
    /// The arc's radius: the requested one plus `offset_nm`.
    radius_nm: f64,
    offset_nm: f64,
    /// Part of `length_nm` that does not scale with the requested radius (outer pair offset minus
    /// any mitre chamfer setback already removed before the joint).
    fixed_nm: f64,
}

/// The refusal for a segment of `length_nm` whose corners need more than that, with the largest
/// request that would fit there. `cuts` is not empty; `who` words the segment.
fn does_not_fit(length_nm: f64, cuts: &[Cut], requested: Radius, who: &str) -> CommandError {
    let needed: f64 = cuts.iter().map(|cut| cut.length_nm).sum();
    // Each cut grows with its arc's radius, of which only the requested part can change.
    let fixed: f64 = cuts.iter().map(|cut| cut.fixed_nm).sum();
    let share = if (needed - fixed).abs() > 1e-6 { (length_nm - fixed) / (needed - fixed) } else { 0. };
    let asked = cuts.first().map_or(0., |cut| cut.radius_nm - cut.offset_nm);
    let (request, largest) = match requested {
        Radius::Nm(nm) => (format!("radius {nm} nm"), format!("{:.0} nm", (asked * share + 0.01).floor())),
        Radius::Widths(widths) => {
            (format!("radius {widths} track widths ({asked:.0} nm)"), format!("{} track widths", (widths * share * 1000.).floor() / 1000.))
        }
    };
    let limit = if share > 0. {
        format!("the largest radius that fits there is about {largest}")
    } else {
        "no radius fits there, because the arc of an outer track is larger by its distance from the innermost one".into()
    };
    let corner = cuts.first().map_or_else(String::new, |cut| at(cut.at));
    CommandError::InvalidValue {
        reason: "radius_does_not_fit",
        message: format!(
            "the {request} does not fit at the corner at {corner}: {who} is {length_nm:.0} nm long but its rounded corners need {needed:.0} nm of it; {limit}"
        ),
    }
}

/// Refuse a planned pair whose corners need more of a segment than it has, before its arcs are
/// matched: on a segment that short, whole nanometres turn the tracks enough to look askew, which
/// would be a misleading reason. `bends` holds both conductors' corners of each bend. A shortage
/// of a few nanometres is left to [`shorten`], which knows the rounded arcs.
fn check_room(tracks: &[Vec<Track>; 2], bends: &[[Corner; 2]], radius_nm: i64, name: impl Fn(usize, &Track) -> String) -> Result<(), CommandError> {
    let mut cuts: [BTreeMap<usize, Vec<Cut>>; 2] = Default::default();
    for bend in bends {
        let across = vector(bend[0].at, bend[1].at);
        let half = bend[0].deflection() / 2.;
        let second_inner = dot(across, bend[0].inward()) > 0.;
        for (member, corner) in bend.iter().enumerate() {
            let offset_nm = if (member == 1) == second_inner { 0. } else { norm(across) * half.cos() };
            let radius = radius_nm as f64 + offset_nm;
            for segment in [corner.incoming.0, corner.outgoing.0] {
                let cut_nm = radius * half.tan();
                cuts[member].entry(segment).or_default().push(Cut {
                    at: corner.at,
                    length_nm: cut_nm,
                    radius_nm: radius,
                    offset_nm,
                    fixed_nm: cut_nm * offset_nm / radius,
                });
            }
        }
    }
    for (member, cuts) in cuts.iter().enumerate() {
        for (&segment, cuts) in cuts {
            let track = &tracks[member][segment];
            let length = norm(vector(track.start, track.end));
            let radii = cuts.iter().map(|cut| cut.radius_nm).sum();
            if cuts.iter().map(|cut| cut.length_nm).sum::<f64>() > length + 6. + meeting_tolerance(length, radii) {
                return Err(does_not_fit(length, cuts, Radius::Nm(radius_nm), &name(member, track)));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Remainders {
    /// An existing or independently drawn path can meet an outside contact anywhere.
    Preserve,
    /// A generated lane may collapse short joins between its neighbouring arcs.
    JoinLaneArcs,
}

/// Shorten every segment that ends at a planned corner to the arc's tangent point, and drop a
/// segment the arcs consume entirely. `Preserve` keeps every forward remainder because even a
/// short segment may carry an external contact. `JoinLaneArcs` can drop one within the meeting
/// tolerance, capped at a quarter width subject to the minimum remainder floor.
/// Refuses the edit at the first segment whose corners need
/// more of it than it has, naming the corner and the largest request that would fit there; for a
/// pair that is the inner radius, so the outer corner's pitch is already taken off. Returns the
/// remaining tracks, and by board index how much was left of each dropped segment. `name` words a
/// segment for the refusal.
fn shorten(
    tracks: &[Track],
    planned: &[Planned],
    requested: Radius,
    remainders: Remainders,
    name: impl Fn(&Track) -> String,
) -> Result<(Vec<Track>, BTreeMap<usize, f64>), CommandError> {
    struct EndCut<'a> {
        joint: Point,
        corner_at: Point,
        tangent: Point,
        consumed_nm: f64,
        fixed_nm: f64,
        plan: &'a Planned,
    }
    let mut ends: BTreeMap<usize, Vec<EndCut<'_>>> = BTreeMap::new();
    let mut mitre_dropped: BTreeSet<usize> = BTreeSet::new();
    for plan in planned {
        let tangent = plan.radius_nm * (plan.corner.deflection() / 2.).tan();
        let (fixed_in, fixed_out) = match plan.corner.mitre {
            Some(mitre) => {
                mitre_dropped.insert(mitre.track);
                (tangent * plan.offset_nm / plan.radius_nm - mitre.s_in, tangent * plan.offset_nm / plan.radius_nm - mitre.s_out)
            }
            None => (plan.consumed.0 * plan.offset_nm / plan.radius_nm, plan.consumed.1 * plan.offset_nm / plan.radius_nm),
        };
        ends.entry(plan.corner.incoming.0).or_default().push(EndCut {
            joint: plan.corner.incoming_joint(),
            corner_at: plan.corner.at,
            tangent: plan.arc.start,
            consumed_nm: plan.consumed.0,
            fixed_nm: fixed_in,
            plan,
        });
        ends.entry(plan.corner.outgoing.0).or_default().push(EndCut {
            joint: plan.corner.outgoing_joint(),
            corner_at: plan.corner.at,
            tangent: plan.arc.end,
            consumed_nm: plan.consumed.1,
            fixed_nm: fixed_out,
            plan,
        });
    }
    let mut next = tracks.to_vec();
    let mut dropped = BTreeMap::new();
    for (&index, cuts) in &ends {
        let original = &tracks[index];
        let track = &mut next[index];
        for cut in cuts {
            if original.start == cut.joint {
                track.start = cut.tangent;
            } else {
                track.end = cut.tangent;
            }
        }
        let along = dot(vector(track.start, track.end), vector(original.start, original.end));
        let rest = norm(vector(track.start, track.end));
        let meeting = match cuts.as_slice() {
            [first, second] => meeting_tolerance(norm(vector(original.start, original.end)), first.plan.radius_nm + second.plan.radius_nm),
            _ => MIN_REMAINING_NM,
        };
        let meeting = meeting.min((original.width_nm as f64 / 4.).max(MIN_REMAINING_NM));
        if along < 0. && rest > meeting {
            let cuts: Vec<Cut> = cuts
                .iter()
                .map(|cut| Cut {
                    at: cut.corner_at,
                    length_nm: cut.consumed_nm,
                    radius_nm: cut.plan.radius_nm,
                    offset_nm: cut.plan.offset_nm,
                    fixed_nm: cut.fixed_nm,
                })
                .collect();
            return Err(does_not_fit(norm(vector(original.start, original.end)), &cuts, requested, &name(original)));
        }
        // Even a short positive remainder can carry a tangent contact that misses both arcs.
        let may_drop = along <= 0. || matches!(remainders, Remainders::JoinLaneArcs) && rest <= (original.width_nm as f64 / 4.).max(MIN_REMAINING_NM);
        if may_drop && rest <= meeting {
            dropped.insert(index, if along < 0. { -rest } else { rest });
        }
    }
    for index in mitre_dropped {
        dropped.entry(index).or_insert(0.);
    }
    let mut index = 0..;
    next.retain(|_| index.next().is_none_or(|index| !dropped.contains_key(&index)));
    Ok((next, dropped))
}

/// The plan for one request: the candidate board and the report, before publication checks.
struct Outcome {
    next: Project,
    report: Value,
    added: Vec<Uuid>,
    /// Each new arc with the corner it rounds and the source segments it replaces (two for a sharp
    /// corner, three including the chamfer segment for a converted mitre).
    arcs: Vec<(Uuid, Point, Vec<Uuid>)>,
    removed: BTreeSet<Uuid>,
}

/// Resolve the selection, find and plan its corners, pair up differential-pair bends and build
/// the candidate project with shortened tracks and new arcs. Refuses an unknown or locked track,
/// a selection without a corner to round, a radius below half the track width, a radius that
/// does not fit, and unmatched pair corners. Clearance and connectivity are checked afterwards
/// on the candidate by [`check_candidate`].
fn plan(project: &Project, view: BoardView<'_>, selected: &[Uuid], radius: Radius) -> Result<Outcome, CommandError> {
    let tracks = view.tracks();
    for id in selected {
        let index = tracks.binary_search_by_key(id, |track| track.id).map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
        if tracks[index].locked {
            return Err(CommandError::InvalidParams(format!("Track {id} is locked; unlock it before rounding its corners.")));
        }
    }
    let selected_set: BTreeSet<Uuid> = selected.iter().copied().collect();
    let vias: BTreeSet<(i64, i64)> = view.vias().iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
    let pairs = !project.differential_pairs().is_empty();
    let (mut corners, rest) = find_corners(tracks, view.arc_tracks(), &vias, &selected_set, pairs)?;
    if pairs {
        let presentation = view.copper_presentation(true).map_err(CommandError::Unavailable)?;
        for corner in &mut corners {
            let id = tracks[corner.incoming.0].id;
            corner.net = presentation.copper.tracks.get(&id).and_then(|island| presentation.net_ids.get(*island).copied().flatten());
        }
    }
    let mut bends = match_pairs(project, &mut corners)?;
    collapse_mitres(tracks, &mut corners, &mut bends, radius);
    let skipped = skipped_joints(&corners, &rest);
    if corners.iter().all(|corner| corner.skip.is_some()) {
        let detail =
            skipped.first().map_or_else(String::new, |(_, point, skip)| format!("; the joint at {} is skipped ({})", at(*point), skip.as_str()));
        return Err(CommandError::InvalidValue {
            reason: "no_corners",
            message: format!("the selected tracks have no corner to round: select two straight segments that meet at a bend{detail}"),
        });
    }
    let mut role: BTreeMap<usize, (usize, bool)> = BTreeMap::new();
    for (index, bend) in bends.iter().enumerate() {
        role.insert(bend.inner, (index, true));
        role.insert(bend.outer, (index, false));
    }
    let mut planned: Vec<Option<Planned>> = (0..corners.len()).map(|_| None).collect();
    for (index, corner) in corners.iter().enumerate().filter(|(_, corner)| corner.skip.is_none()) {
        let inner = match role.get(&index) {
            Some(&(_, false)) => continue,
            Some(&(bend, true)) => Some(&bends[bend]),
            None => None,
        };
        let r = radius.for_width(corner.width_nm);
        check_radius(corner.width_nm, r, Some(corner.at))?;
        let centre = corner.centre(r);
        let centre_nm = rounded(centre);
        // A pair bend's conductors round their tangent points away from each other, so neither
        // the concentric arcs nor the legs between bends come closer than the sharp pitch (#1870).
        let keep = if inner.is_some() { Keep::Inner } else { Keep::Nearest };
        let plan = plan_kept_arc(corner, centre, centre_nm, (r, 0.), keep, crate::fresh_id()?)?;
        if let Some(bend) = inner {
            let outer = &corners[bend.outer];
            let keep = Keep::Outer { least_nm: outer_least(&plan.arc, bend.pitch_nm) };
            planned[bend.outer] = Some(plan_kept_arc(outer, centre, centre_nm, (r + bend.pitch_nm, bend.pitch_nm), keep, crate::fresh_id()?)?);
        }
        planned[index] = Some(plan);
    }
    let mut planned: Vec<Planned> = planned.into_iter().flatten().collect();
    let (shortened, mut dropped) = shorten(tracks, &planned, radius, Remainders::Preserve, |track| format!("track {}", track.id))?;
    let removed: BTreeSet<Uuid> = dropped.keys().map(|&index| tracks[index].id).collect();
    // Count what was left of a dropped segment once, at the first corner on it.
    for plan in &mut planned {
        for index in [plan.corner.incoming.0, plan.corner.outgoing.0] {
            plan.replaced_nm += dropped.remove(&index).unwrap_or(0.);
        }
    }
    let mut next = project.clone();
    let mut new_tracks = shortened;
    let mut vias_copy = project.board.vias.clone();
    super::track::validate(project, &mut new_tracks, &mut vias_copy).map_err(CommandError::InvalidParams)?;
    let mut new_arcs = project.board.arcs.clone();
    new_arcs.extend(planned.iter().map(|plan| plan.arc.clone()));
    super::arc::validate(project, &new_arcs).map_err(CommandError::InvalidParams)?;
    new_arcs.sort_by_key(|arc| arc.id);
    let origins: BTreeMap<Uuid, Uuid> = planned.iter().map(|plan| (plan.arc.id, tracks[plan.corner.incoming.0].id)).collect();
    let board = Arc::make_mut(&mut next.board);
    board.tracks = new_tracks;
    board.arcs = new_arcs;
    if let Some(nets) = board.local_nets.with_track_fragments(&origins) {
        board.local_nets = Arc::new(nets);
    }
    let report = report(&planned, &corners, &bends, &skipped, radius, &removed, tracks);
    let arcs = planned
        .iter()
        .map(|plan| {
            let mut sources = vec![tracks[plan.corner.incoming.0].id, tracks[plan.corner.outgoing.0].id];
            if let Some(mitre) = plan.corner.mitre {
                sources.insert(1, tracks[mitre.track].id);
            }
            (plan.arc.id, plan.corner.at, sources)
        })
        .collect();
    Ok(Outcome { next, report, added: planned.iter().map(|plan| plan.arc.id).collect(), arcs, removed })
}

/// Build the report body: one row per rounded corner, the pair bends with how each changes the pair's skew, the
/// joints left alone and the segments the arcs consumed. Arc IDs are filled in by the caller,
/// and only for an applied edit, so a dry run's report is the same in every session.
fn report(
    planned: &[Planned],
    corners: &[Corner],
    bends: &[Bend],
    skipped: &[Skipped],
    radius: Radius,
    removed: &BTreeSet<Uuid>,
    tracks: &[Track],
) -> Value {
    let by_corner: BTreeMap<(i64, i64, Uuid), &Planned> =
        planned.iter().map(|plan| ((plan.corner.at.x_nm, plan.corner.at.y_nm, plan.corner.layer), plan)).collect();
    let find = |index: usize| by_corner.get(&(corners[index].at.x_nm, corners[index].at.y_nm, corners[index].layer)).copied();
    let rows: Vec<Value> = planned
        .iter()
        .map(|plan| {
            let length = plan.arc.length_nm().unwrap_or_default();
            let mut row = json!({
                "at": plan.corner.at,
                "layer": plan.corner.layer,
                "tracks": [tracks[plan.corner.incoming.0].id, tracks[plan.corner.outgoing.0].id],
                "width_nm": plan.corner.width_nm,
                "radius_nm": plan.radius_nm.round() as i64,
                "deflection_deg": (plan.corner.deflection().to_degrees() * 1000.).round() / 1000.,
                "center": plan.arc.center,
                "start": plan.arc.start,
                "end": plan.arc.end,
                "direction": plan.arc.direction,
                "length_nm": length,
                "replaced_length_nm": plan.replaced_nm.round() as i64,
                "length_change_nm": length - plan.replaced_nm.round() as i64,
            });
            if let Some(mitre) = plan.corner.mitre {
                row["mitre"] = json!(tracks[mitre.track].id);
            }
            row
        })
        .collect();
    let mut pairs: BTreeMap<Uuid, (String, Vec<Value>, i64)> = BTreeMap::new();
    for bend in bends {
        let (Some(inner), Some(outer)) = (find(bend.inner), find(bend.outer)) else { continue };
        let (inner_nm, outer_nm) = (inner.arc.length_nm().unwrap_or_default(), outer.arc.length_nm().unwrap_or_default());
        let skew = outer_nm - inner_nm;
        let sharp = (outer.replaced_nm - inner.replaced_nm).round() as i64;
        let change = if bend.positive_outer { skew - sharp } else { sharp - skew };
        let entry = pairs.entry(bend.pair).or_insert_with(|| (bend.name.clone(), Vec::new(), 0));
        entry.2 += change;
        entry.1.push(json!({
            "inner_at": inner.corner.at,
            "outer_at": outer.corner.at,
            "outer": if bend.positive_outer { "positive" } else { "negative" },
            "pitch_nm": bend.pitch_nm.round() as i64,
            "gap_nm": (bend.pitch_nm - (inner.corner.width_nm + outer.corner.width_nm) as f64 / 2.).round() as i64,
            "inner_radius_nm": inner.radius_nm.round() as i64,
            "outer_radius_nm": outer.radius_nm.round() as i64,
            "skew_nm": skew,
            "sharp_skew_nm": sharp,
            "positive_minus_negative_change_nm": change,
        }));
    }
    let pairs: Vec<Value> = pairs
        .into_iter()
        .map(|(pair, (name, bends, total))| json!({"pair": pair, "name": name, "bends": bends, "positive_minus_negative_change_nm": total}))
        .collect();
    json!({
        "radius": radius.report(),
        "corners": rows,
        "pairs": pairs,
        "skipped": skipped.iter().map(|(layer, point, skip)| json!({"at": point, "layer": layer, "reason": skip.as_str()})).collect::<Vec<_>>(),
        "removed": removed,
    })
}

/// Name a board object for a refusal: a UUID-named track, via or arc as it is, anything else
/// (a pad or opening) by its geometry name.
fn object_name(name: &str) -> String {
    if Uuid::parse_str(name).is_ok() { format!("copper {name}") } else { name.to_owned() }
}

/// Refuse a new arc that enters a footprint area forbidding tracks, naming its corner. An arc on
/// the net of a pad the area allows may enter.
fn refuse_keepouts(after: BoardView<'_>, arcs: &[(Uuid, Point, Vec<Uuid>)]) -> Result<(), CommandError> {
    let added = super::footprint_rule_area::AddedCopper::new(after);
    let refused = match added.refuse(&arcs.iter().map(|(id, _, _)| *id).collect()) {
        Err(CommandError::InvalidParams(message)) => message,
        other => return other,
    };
    for (id, corner, _) in arcs {
        if let Err(CommandError::InvalidParams(message)) = added.refuse(&BTreeSet::from([*id])) {
            return Err(CommandError::InvalidValue {
                reason: "corner_keepout",
                message: format!("the corner at {} cannot be rounded at this radius: {message}", at(*corner)),
            });
        }
    }
    Err(CommandError::InvalidParams(refused))
}

/// Check the candidate `after` against the source `before`: every new arc, and every kept segment
/// whose new integer end left its old line, keeps the effective clearance (board rules and
/// net-class rules) to copper of other nets as stored, unless the sharp corner it replaces was
/// already inside the rule and at least as close to that object (see [`comes_nearer`]). So an
/// accepted rounding passes the design check. The same holds for edge clearance to
/// each edge of the outline and its cutouts, and no new arc enters a footprint area that forbids tracks, unless the area allows the net of a
/// pad the arc is on. No
/// two objects that shared a copper island before are separated afterwards, and neither is
/// anything from the arc that replaces its corner. Zone fill is ignored on both sides, so a pour
/// that has gone stale with the edit cannot decide the result. Refuses naming the corner.
fn check_candidate(
    before: BoardView<'_>,
    after: BoardView<'_>,
    arcs: &[(Uuid, Point, Vec<Uuid>)],
    removed: &BTreeSet<Uuid>,
) -> Result<(), CommandError> {
    use super::clearance::BoardGeometry;
    let unavailable = CommandError::Unavailable;
    let geometry = BoardGeometry::try_with_arcs(after).map_err(unavailable)?;
    let source = BoardGeometry::try_with_arcs(before).map_err(unavailable)?;
    let effective = after.effective_rules();
    let limits = effective.values;
    let clearance = limits.clearance_nm;
    let context = super::class_rules::NetRules::new(after, effective)?.map(|rules| rules.capture(after, &geometry)).transpose()?;
    let reach = context.as_ref().map_or(clearance, |context| context.max_clearance(clearance));
    let reach = geometry.items.iter().map(|item| item.local_clearance_nm).fold(reach, i64::max);
    let index_of = |items: &[super::clearance::Object]| items.iter().enumerate().map(|(i, item)| (item.name.clone(), i)).collect::<BTreeMap<_, _>>();
    let (after_index, before_index) = (index_of(geometry.items.as_slice()), index_of(source.items.as_slice()));
    let origins: BTreeMap<String, Vec<String>> =
        arcs.iter().map(|(id, _, tracks)| (id.to_string(), tracks.iter().map(Uuid::to_string).collect())).collect();
    let origin = |name: &str| origins.get(name).cloned().unwrap_or_else(|| vec![name.to_owned()]);
    let outline = after.outline_edges();
    // Each new arc, then each kept segment that an arc shortened to a new integer end, with the
    // corner that changed it and how a refusal names it.
    let mut changed: Vec<(String, Point, &str)> = arcs.iter().map(|(id, corner, _)| (id.to_string(), *corner, "the arc rounding")).collect();
    let corner_of: BTreeMap<Uuid, Point> = arcs.iter().flat_map(|(_, corner, tracks)| tracks.iter().map(move |id| (*id, *corner))).collect();
    let old_tracks = before.tracks();
    for track in after.tracks() {
        let Some(&corner) = corner_of.get(&track.id) else { continue };
        let moved = old_tracks.binary_search_by_key(&track.id, |old| old.id).is_ok_and(|index| {
            let old = &old_tracks[index];
            (track.start != old.start || track.end != old.end) && (off_line(old, track.start) || off_line(old, track.end))
        });
        if moved {
            changed.push((track.id.to_string(), corner, "the track shortened by rounding"));
        }
    }
    for (name, corner, subject) in &changed {
        let Some(&i) = after_index.get(name) else { continue };
        let item = &geometry.items[i];
        let required = context.as_ref().map_or(limits, |context| context.limits_for(&item.name, limits)).edge_clearance_nm;
        if !outline.allows_copper(&item.contour, required) {
            let sources: Vec<usize> = origin(&item.name).iter().filter_map(|name| before_index.get(name).copied()).collect();
            // Compare each edge with itself, so a leg that already crosses one edge does not
            // excuse an arc that crosses another.
            let worst = outline
                .edges
                .iter()
                .map(std::slice::from_ref)
                .filter_map(|edge| {
                    let (gap, crosses) = super::drc::edge_gap(edge, &item.contour);
                    if !crosses && gap >= required as f64 {
                        return None;
                    }
                    let (old_gap, old_crosses) = sources
                        .iter()
                        .map(|&old| super::drc::edge_gap(edge, &source.items[old].contour))
                        .fold((f64::INFINITY, false), |(gap, crosses), (next, also)| (gap.min(next), crosses || also));
                    (comes_nearer(old_gap, gap, required as f64) || crosses && !old_crosses).then_some((gap, crosses))
                })
                .min_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.total_cmp(&b.0)));
            if let Some((gap, crosses)) = worst {
                let what = if crosses {
                    "would cross the board edge or a cutout".to_owned()
                } else {
                    format!(
                        "would be {} nm from the board edge or a cutout, below the {required} nm edge clearance",
                        crate::board::gap_text::whole_nm(gap.max(0.))
                    )
                };
                return Err(CommandError::InvalidValue {
                    reason: "corner_edge_clearance",
                    message: format!("{subject} the corner at {} {what}; use a smaller radius", at(*corner)),
                });
            }
        }
        for j in geometry.candidates_near(item.contour.bounds(), reach as f64, &item.layers) {
            if j == i {
                continue;
            }
            let Some(decision) = geometry.clearance_decision(i, j, clearance, context.as_ref()) else { continue };
            if !decision.clearance_violation && !decision.conflicting_nets {
                continue;
            }
            let obstacle = &geometry.items[j].name;
            let earlier = origin(item.name.as_str())
                .iter()
                .flat_map(|a| origin(obstacle.as_str()).into_iter().map(move |b| (a.clone(), b)))
                .filter_map(|(a, b)| Some((*before_index.get(&a)?, *before_index.get(&b)?)))
                .filter_map(|(a, b)| source.evaluate(a, b, decision.clearance_nm))
                .map(|old| old.gap_nm)
                .fold(f64::INFINITY, f64::min);
            if !comes_nearer(earlier, decision.gap_nm, decision.clearance_nm as f64) {
                continue;
            }
            let what = if decision.touches {
                format!("would touch {}", object_name(obstacle))
            } else {
                format!(
                    "would be {} nm from {}, below the {} nm clearance",
                    crate::board::gap_text::whole_nm(decision.gap_nm.max(0.)),
                    object_name(obstacle),
                    decision.clearance_nm
                )
            };
            return Err(CommandError::InvalidValue {
                reason: "corner_clearance",
                message: format!("{subject} the corner at {} {what}; use a smaller radius or move the obstacle", at(*corner)),
            });
        }
    }
    refuse_keepouts(after, arcs)?;
    let old = before.routed_copper_presentation().map_err(unavailable)?;
    let new = after.routed_copper_presentation().map_err(unavailable)?;
    let mut joined: BTreeMap<usize, (usize, String)> = BTreeMap::new();
    let mut keep = |name: String, was: usize, now: usize| -> Result<(), CommandError> {
        if let Some((island, first)) = joined.get(&was) {
            if *island == now {
                return Ok(());
            }
            return Err(CommandError::InvalidValue {
                reason: "corner_disconnects",
                message: format!("rounding these corners would disconnect {name} from {first}; the sharp corner carries that contact"),
            });
        }
        joined.insert(was, (now, name));
        Ok(())
    };
    // A new arc carries the island of the corner it replaces, also when both segments are gone.
    for (id, corner, tracks) in arcs {
        if let (Some(&was), Some(&now)) = (old.copper.tracks.get(&tracks[0]), new.copper.arcs.get(id)) {
            keep(format!("the rounded corner at {}", at(*corner)), was, now)?;
        }
    }
    for (key, &was) in &old.copper.pads {
        if let Some(&now) = new.copper.pads.get(key) {
            keep(format!("pad {} of {}", key.1, key.0), was, now)?;
        }
    }
    let objects =
        [("track", &old.copper.tracks, &new.copper.tracks), ("via", &old.copper.vias, &new.copper.vias), ("arc", &old.copper.arcs, &new.copper.arcs)];
    for (kind, before_map, after_map) in objects {
        for (id, &was) in before_map {
            if removed.contains(id) {
                continue;
            }
            if let Some(&now) = after_map.get(id) {
                keep(format!("{kind} {id}"), was, now)?;
            }
        }
    }
    Ok(())
}

impl Session {
    /// Round the corners between the selected straight segments into tangent arcs in one undo
    /// step, or validate the same edit without publishing it when `dry_run` is true. Returns
    /// `revision` and the `round_track_corners` report; `added` lists the new arc IDs of an
    /// applied edit and is empty on a dry run. A refusal leaves board, revision and history
    /// unchanged. Boards with teardrop intents are refused, as for every arc edit.
    pub(crate) fn round_track_corners(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.validate_project_command(ROUND_CORNERS, params)?;
        self.check_revision(params)?;
        let radius = Radius::parse(params)?;
        let selected: Vec<Uuid> = serde_json::from_value(params["tracks"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let dry_run = params["dry_run"].as_bool() == Some(true);
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        if !project.board.teardrops.is_empty() {
            return Err(CommandError::Unavailable(super::teardrop::UNSUPPORTED.into()));
        }
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let Outcome { next, mut report, added, arcs, removed } = plan(project, view, &selected, radius)?;
        let next = crate::clipboard::validate_candidate(next)?;
        let changed: BTreeSet<Uuid> =
            added.iter().copied().chain(arcs.iter().flat_map(|(_, _, tracks)| tracks.iter().copied())).filter(|id| !removed.contains(id)).collect();
        if let Some(join) = super::track::short_for_copper_edit(&next, &changed, &BTreeSet::new()).map_err(CommandError::InvalidParams)? {
            return Err(join.refuse(|a, b| format!("Rounding these corners would connect nets {a} and {b}."), &Default::default()));
        }
        {
            let after = next.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
            check_candidate(view, after, &arcs, &removed)?;
            if super::track::has_placed_net_ties(&next) {
                let geometry = super::clearance::BoardGeometry::try_with_arcs(after).map_err(CommandError::InvalidParams)?;
                super::track::validate_tie_contacts(project, target, &geometry, &changed, &BTreeSet::new())?;
            }
        }
        let prepared = self.prepare_change(next)?;
        if !dry_run {
            self.publish(prepared);
        }
        report["dry_run"] = json!(dry_run);
        report["added"] = json!(if dry_run { Vec::new() } else { added });
        Ok(json!({"revision": self.revision(), "round_track_corners": report}))
    }
}

pub(super) mod lanes;
pub mod route;
#[cfg(test)]
mod tests;
