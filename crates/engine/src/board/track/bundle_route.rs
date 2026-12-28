//! Route several nets side by side along one centerline in one undo step.
//!
//! The caller gives one start per net, a centerline at multiples of 45°, a copper layer and the
//! edge-to-edge gap between neighbouring tracks. The tracks take their places across the bundle
//! in the order their starts lie across its first segment, so they never have to cross;
//! [`geometry`], shared with the pair router, offsets the centerline into one lane per net and
//! fans each lane in from its start and out to an optional end. The tracks are checked against
//! each other at the clearance between their nets, then against all other copper and the board
//! edge with the rules DRC uses, before the copper job validates and publishes the candidate
//! like any `pcb.add_tracks` route. With `corner_radius_nm` the bends become concentric arcs, and
//! each track's own bends beside its start and end become arcs where they have room. A segment named
//! in `sideways_steps` shifts the bundle and keeps its direction, as for a pair. With `pair_gap_nm`
//! the two nets of a saved differential pair keep that gap between them, and `gap_nm` separates
//! the pairs and single tracks. `wide_gap_nm` goes on both sides of the nets in `wide_starts`, and with
//! `keep_start_spacing` neighbours stay as far apart as their starts; see [`spacing`].
use super::pair_route::{
    SidewaysStep, centre_radius, expand,
    geometry::{self, Vector},
};
use super::*;
use crate::board::{
    arc::{ArcTrack, geometry::ArcGeometry},
    clearance,
    clearance::ClearanceQuery,
    round_corners::lanes::{self, RoundedLane},
    work::Source,
};
use spacing::Spacing;
pub use spacing::{GapKind, Gaps, places_across};

mod spacing;

/// Route 2 to [`MAX_NETS`] nets side by side along one centerline in one undo step.
pub const ROUTE_BUNDLE: &str = "pcb.route_bundle";
/// Most nets one command routes together.
pub const MAX_NETS: usize = 32;
/// What a fan leaves of straight track before the bundle, so that rounding never turns it back.
const FAN_REST_NM: f64 = 100.;
/// How much wider the gaps are when the bends are rounded. Arc centres and ends are whole
/// nanometres, so two arcs can lie up to about 3 nm nearer each other than planned; without this,
/// a bundle whose gap equals the clearance could not be rounded.
const ARC_ROUNDING_NM: i64 = 6;

/// Which end of a stored track a bundle joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TrackEnd {
    Start,
    End,
}

/// Existing copper a lane starts from or ends at: a pad, a via or one end of a track.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum Joint {
    Pad(PadJoint),
    Via(ViaJoint),
    Track(TrackJoint),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PadJoint {
    footprint: String,
    pad: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ViaJoint {
    via: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackJoint {
    track: Uuid,
    at: TrackEnd,
}

/// The schema of `starts` and `ends`.
pub(crate) fn joints_schema() -> Value {
    let id = crate::ParamKind::TrackId.schema();
    json!({"type":"array","minItems":2,"maxItems":MAX_NETS,"uniqueItems":true,"items":{"oneOf":[
        pad_address_schema(),
        {"type":"object","additionalProperties":false,"required":["via"],"properties":{"via":id}},
        {"type":"object","additionalProperties":false,"required":["track","at"],"properties":{"track":id,"at":{"enum":["start","end"]}}}
    ]}})
}

/// Parse a distinct `starts` or `ends` list; the copper itself is resolved on the board later.
fn joints(value: &Value) -> Option<Vec<Joint>> {
    let items = value.as_array().filter(|items| (2..=MAX_NETS).contains(&items.len()))?;
    let distinct = items.iter().enumerate().all(|(index, item)| !items[..index].contains(item));
    let valid = |item: &Value| match serde_json::from_value::<Joint>(item.clone()).ok()? {
        Joint::Pad(_) if pad_address(item).is_none() => None,
        joint => Some(joint),
    };
    distinct.then(|| items.iter().map(valid).collect()).flatten()
}

/// Whether `value` is a well-formed `starts` or `ends` list.
pub(crate) fn valid_joints(value: &Value) -> bool {
    joints(value).is_some()
}

/// The schema of `wide_starts`.
pub(crate) fn start_indices_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_NETS,"uniqueItems":true,"items":{"type":"integer","minimum":0,"maximum":MAX_NETS - 1}})
}

/// Whether `value` is a well-formed `wide_starts`. Whether the starts exist is checked with the route.
pub(crate) fn valid_start_indices(value: &Value) -> bool {
    let distinct = |items: &Vec<Value>| items.iter().enumerate().all(|(index, item)| !items[..index].contains(item));
    let valid = |item: &Value| item.as_u64().is_some_and(|index| index < MAX_NETS as u64);
    value.as_array().is_some_and(|items| (1..=MAX_NETS).contains(&items.len()) && distinct(items) && items.iter().all(valid))
}

/// One resolved joint: where the lane meets the copper and the net that copper is on.
struct Resolved {
    at: Point,
    /// The bounds of a pad's copper, which a track can run past before it turns; none for a via or track.
    land: Option<[f64; 4]>,
    membership: usize,
    /// The net's name, or a description of the copper for a net without one.
    label: String,
}

/// Resolve a joint on `layer`. Refuses, naming the parameter and the copper, when the object
/// does not exist, has no copper on the layer or none at the point tracks join, or is on no net
/// or on several.
fn resolve(view: BoardView<'_>, query: &ClearanceQuery, key: &str, joint: &Joint, layer: Uuid) -> Result<Resolved, CommandError> {
    let unknown = |what: String| CommandError::NotFound(format!("{key}: unknown {what}"));
    let (kind, name, at) = match joint {
        Joint::Pad(PadJoint { footprint, pad }) => {
            let placed = view.footprints().find(|candidate| candidate.id == *footprint).ok_or_else(|| unknown(format!("footprint {footprint}")))?;
            // A footprint can repeat a number, so the land on the route's layer goes first. Its copper there
            // can lie away from the pad's own point.
            let named = || placed.pads.iter().filter(|candidate| candidate.number == *pad);
            let mut contacts = named().filter_map(|candidate| candidate.contact_on(layer));
            let first = contacts.next();
            if contacts.next().is_some() {
                return Err(CommandError::InvalidParams(format!("{key}: pad {pad} of {footprint} has multiple contacts on this layer")));
            }
            let at = match first {
                Some(contact) => contact,
                None => named().next().ok_or_else(|| unknown(format!("pad {pad} of {footprint}")))?.center,
            };
            (clearance::ObjectKind::Pad, format!("{footprint}:{pad}"), at)
        }
        Joint::Via(ViaJoint { via }) => {
            let found = view.vias().iter().find(|candidate| candidate.id == *via).ok_or_else(|| unknown(format!("via {via}")))?;
            (clearance::ObjectKind::Via, via.to_string(), found.at)
        }
        Joint::Track(TrackJoint { track, at }) => {
            let found = view.tracks().iter().find(|candidate| candidate.id == *track).ok_or_else(|| unknown(format!("track {track}")))?;
            (clearance::ObjectKind::Track, track.to_string(), if *at == TrackEnd::Start { found.start } else { found.end })
        }
    };
    let object = query
        .objects()
        .iter()
        .filter(|object| object.kind == kind && object.name == name && object.layers.contains(&layer))
        .max_by_key(|object| object.contour.touches(&PadContour::capsule(at, at, 0.)))
        .ok_or_else(|| CommandError::InvalidParams(format!("{key}: that copper is not on the route's layer")))?;
    let what = super::tune::describe(view, object);
    if !object.contour.touches(&PadContour::capsule(at, at, 0.)) {
        return Err(CommandError::InvalidParams(format!(
            "{key}: {what} has its copper beside the pad's own point on this layer, so a track there would not touch it; start from a track on that copper"
        )));
    }
    match object.intended_nets.as_slice() {
        [membership] => {
            let label = view.net_membership_name(*membership).unwrap_or(what);
            let land = (kind == clearance::ObjectKind::Pad).then(|| object.contour.bounds());
            Ok(Resolved { at, land, membership: *membership, label })
        }
        [] => Err(CommandError::InvalidParams(format!("{key}: {what} is on no net"))),
        _ => Err(CommandError::InvalidParams(format!("{key}: {what} joins several nets; fix that contact first"))),
    }
}

/// Centre to centre of the two outermost tracks of a bundle whose tracks have these widths and whose
/// neighbours lie `gaps_nm` apart, in any order. With different widths it is a little more than the
/// narrowest order of them needs.
pub fn bundle_span_nm(widths_nm: &[i64], gaps_nm: &[i64], corner_radius_nm: i64) -> i64 {
    let widen_nm = if corner_radius_nm > 0 { ARC_ROUNDING_NM } else { 0 };
    let gaps: i64 = gaps_nm.iter().map(|gap_nm| gap_nm + widen_nm).sum();
    gaps + widths_nm.iter().sum::<i64>() - widths_nm.iter().min().unwrap_or(&0)
}

/// Where one track starts and ends, and how wide it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Member {
    pub start: Point,
    pub end: Option<Point>,
    pub width_nm: i64,
}

/// One planned track: the leg from its start, its part beside the other tracks, and the leg to
/// its end. Adjacent parts share their joining point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    /// The track's place in the bundle, counted from 0 at the left of the centerline.
    pub lane: usize,
    pub fan_in: Vec<Point>,
    pub run: Vec<Point>,
    pub fan_out: Vec<Point>,
}

/// How much of each collinear fan the first and last shared arcs replace.
fn fan_consumed(run: &[Point], rounded: &RoundedLane) -> [f64; 2] {
    // A shared arc belongs to the parallel part. If the first or last tangent runs
    // into a collinear fan, move the consumed part of that fan into the run first.
    let shared = rounded.arcs.len() - rounded.own_saved_nm.len();
    let mut transfer = [0.; 2];
    if shared > 0 {
        for (side, index) in [(0, 0), (1, shared - 1)] {
            let corner = rounded.corners[index];
            let arc = &rounded.arcs[index];
            let tangent = if side == 0 { arc.start } else { arc.end };
            let position = if side == 0 { run.iter().position(|p| *p == corner) } else { run.iter().rposition(|p| *p == corner) };
            if let Some(i) = position {
                let leg = if side == 0 { &run[..=i] } else { &run[i..] };
                transfer[side] = (geometry::distance(corner, tangent) - geometry::path_length(leg)).max(0.);
            }
        }
    }
    transfer
}

impl Planned {
    /// The whole track's vertices, without those where it runs straight on from one part into the
    /// next.
    pub fn points(&self) -> Vec<Point> {
        let mut points = super::pair_route::join(&[self.fan_in.as_slice(), self.run.as_slice(), self.fan_out.as_slice()]);
        let mut index = 1;
        while index + 1 < points.len() {
            if continues([points[index - 1], points[index], points[index + 1]]) {
                points.remove(index);
            } else {
                index += 1;
            }
        }
        points
    }
}

/// How far the tracks run straight out of the pads before their 45° legs, at the start and at the end.
type Stubs = [i64; 2];

/// The members with their starts and ends moved along the centerline's first and last direction by
/// `stubs`, to plan the fans from there.
fn past_pads(members: &[Member], centerline: &[Point], stubs: Stubs) -> Vec<Member> {
    let last = centerline.len() - 1;
    let onward = geometry::direction(centerline[0], centerline[1]);
    let back = geometry::direction(centerline[last], centerline[last - 1]);
    members
        .iter()
        .map(|member| Member {
            start: geometry::along(member.start, onward, stubs[0]),
            end: member.end.map(|end| geometry::along(end, back, stubs[1])),
            width_nm: member.width_nm,
        })
        .collect()
}

/// Start and end `tracks`, planned from [`past_pads`], at the pads of `members` again, and check
/// the whole tracks against each other with the clearance `between` gives. The plan checked the
/// tracks from where the stubs end; staggered pads can bring two stubs closer side by side than
/// those ends. Without stubs the tracks are left as planned and not checked again.
fn restore_stubs(members: &[Member], tracks: &mut [Planned], stubs: Stubs, between: impl Fn(usize, usize) -> i64) -> Result<(), Refusal> {
    if stubs == [0, 0] {
        return Ok(());
    }
    for (track, member) in tracks.iter_mut().zip(members) {
        if stubs[0] > 0 {
            track.fan_in.insert(0, member.start);
        }
        if stubs[1] > 0 {
            track.fan_out.extend(member.end);
        }
    }
    conflict(members, tracks, false, between).map_or(Ok(()), Err)
}

/// The stubs that take every track past the longest pad it starts or ends on.
fn pad_reach(lanes: &[Lane], centerline: &[Point]) -> Stubs {
    let last = centerline.len() - 1;
    let reach = |joint: &Resolved, (dx, dy): Vector| {
        joint.land.map_or(0., |[left, top, right, bottom]| {
            let far = |low: f64, high: f64, at: i64, toward: f64| if toward > 0. { (high - at as f64) * toward } else { (low - at as f64) * toward };
            far(left, right, joint.at.x_nm, dx) + far(top, bottom, joint.at.y_nm, dy)
        })
    };
    let longest = |joints: &mut dyn Iterator<Item = &Resolved>, way: Vector| joints.map(|joint| reach(joint, way)).fold(0., f64::max).ceil() as i64;
    [
        longest(&mut lanes.iter().map(|lane| &lane.start), geometry::direction(centerline[0], centerline[1])),
        longest(&mut lanes.iter().filter_map(|lane| lane.end.as_ref()), geometry::direction(centerline[last], centerline[last - 1])),
    ]
}

/// Why members cannot run side by side along a centerline. Members are named by their index.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The bundle has this many members, not 2 to [`MAX_NETS`].
    Count(usize),
    /// The centerline itself is unusable.
    Centerline(String),
    /// The ends of two members lie in the opposite order to their starts.
    Cross([usize; 2]),
    /// A centerline segment is too short for the bundle to bend around.
    Tight { segment: usize, length_nm: i64, needed_nm: i64 },
    /// A member's start, or its end, lies behind that end of the centerline.
    Behind { member: usize, end: bool },
    /// Two tracks come within the clearance between them.
    Close { members: [usize; 2], gap_nm: f64, at: Point, clearance_nm: i64 },
    /// Two sections of the coupled run approach more closely than the gap between those lanes.
    RunGap { members: [usize; 2], gap_nm: f64, at: Point, laid_nm: i64 },
    /// The two members of a pair with a gap of its own have the member `between` next to one of
    /// them instead of each other.
    Parted { members: [usize; 2], between: usize },
}

/// Whether the path runs straight on at `at`, neither bending nor turning back.
fn continues([before, at, after]: [Point; 3]) -> bool {
    let [ax, ay, bx, by] = [at.x_nm - before.x_nm, at.y_nm - before.y_nm, after.x_nm - at.x_nm, after.y_nm - at.y_nm].map(i128::from);
    ax * by == ay * bx && ax * bx + ay * by > 0
}

/// How far `at` lies to the left of the line through `origin` along `onward`, to the nanometre.
fn lateral(origin: Point, onward: Vector, at: Point) -> i64 {
    let normal = geometry::left_normal(onward);
    geometry::dot(normal, ((at.x_nm - origin.x_nm) as f64, (at.y_nm - origin.y_nm) as f64)).round() as i64
}

/// The member indices in the order their starts lie across the bundle's first segment,
/// leftmost first. Starts level with each other follow their ends, then the order given.
fn arrange(members: &[Member], centerline: &[Point]) -> Result<Vec<usize>, Refusal> {
    let last = centerline.len() - 1;
    let onward = geometry::direction(centerline[0], centerline[1]);
    let arriving = geometry::direction(centerline[last - 1], centerline[last]);
    let start = |index: usize| lateral(centerline[0], onward, members[index].start);
    let end = |index: usize| members[index].end.map_or(0, |at| lateral(centerline[last], arriving, at));
    let mut order: Vec<usize> = (0..members.len()).collect();
    order.sort_by_key(|index| (-start(*index), -end(*index), *index));
    match order.windows(2).find(|pair| end(pair[0]) < end(pair[1])) {
        Some(pair) => Err(Refusal::Cross([pair[0], pair[1]])),
        None => Ok(order),
    }
}

/// Plan side-by-side tracks for `members` along `centerline`, with neighbours `gap_nm` apart
/// edge to edge between their fans, and return them in the order of `members`. `between` is the clearance two
/// members need by their indices; a gap below it for two neighbours is refused, and so are tracks
/// that come closer than it elsewhere. Pure geometry: the caller checks the result against the
/// rest of the board.
///
/// Each track has one 45° leg and one straight leg at either end. Where the 45° legs fit
/// depends on how far apart the starts are: wide starts close up best next to the starts, and
/// starts closer together than the tracks spread best next to the bundle, clear of each other's
/// pads. The shape that suits the starts and ends is tried first, then the others, first for
/// keeping the whole gap and then for keeping just the clearance, as starts closer together than
/// the gap leave no room for it. Between the fans the tracks always keep the whole gap.
pub fn plan(members: &[Member], centerline: &[Point], gap_nm: i64, between: impl Fn(usize, usize) -> i64) -> Result<Vec<Planned>, Refusal> {
    let numbers: Vec<usize> = (0..centerline.len()).collect();
    geometry::check_segments(centerline, |_| false).map_err(Refusal::Centerline)?;
    plan_course(members, centerline, &numbers, (&Spacing::uniform(gap_nm), 0), between, true)
}

/// [`plan`] for a centerline whose segments are checked and whose sideways steps have their bends.
/// Refusals name its points by `numbers`, their index in the request. Every gap that `spacing` asks for
/// must keep the clearance between those neighbours, also where their starts keep them farther apart;
/// `widen_nm` is how much wider the tracks are drawn where arcs are rounded to whole nanometres. Pairs with
/// a gap of their own must be neighbours.
fn plan_course(
    members: &[Member],
    centerline: &[Point],
    numbers: &[usize],
    (spacing, widen_nm): (&Spacing, i64),
    between: impl Fn(usize, usize) -> i64,
    shift: bool,
) -> Result<Vec<Planned>, Refusal> {
    if !(2..=MAX_NETS).contains(&members.len()) {
        return Err(Refusal::Count(members.len()));
    }
    geometry::check_turns(centerline, numbers, &[], &[]).map_err(Refusal::Centerline)?;
    let order = arrange(members, centerline)?;
    spacing.check_order(&order)?;
    // Rounding can widen the tracks' real gap past the clearance, so the asked gap is compared.
    let gaps = &spacing.gaps;
    if let Some(pair) = order.windows(2).find(|pair| gaps.asked(pair[0], pair[1]) < between(pair[0], pair[1])) {
        let (gap_nm, clearance_nm) = (gaps.asked(pair[0], pair[1]), between(pair[0], pair[1]));
        return Err(Refusal::Close { members: [pair[0], pair[1]], gap_nm: gap_nm as f64, at: centerline[0], clearance_nm });
    }
    let widths_nm = |a: usize, b: usize| [members[a].width_nm, members[b].width_nm];
    let pitches: Vec<f64> = order.windows(2).map(|pair| gaps.pitch([pair[0], pair[1]], widths_nm(pair[0], pair[1]), widen_nm)).collect();
    // Moving an end inwards shortens its segment, which can leave a bend beside it too little room
    // for the lanes; the drawn ends are kept then, and the fans are judged on them as before.
    let moved = if shift { with_room_for_fans(members, &order, &pitches, centerline) } else { centerline.to_vec() };
    let (line, runs) = match geometry::lanes(&moved, &pitches) {
        Ok(runs) => (moved, runs),
        Err(_) => {
            let runs = geometry::lanes(centerline, &pitches).map_err(|tight| Refusal::Tight {
                segment: numbers[tight.segment],
                length_nm: tight.length_nm,
                needed_nm: tight.needed_nm,
            })?;
            (centerline.to_vec(), runs)
        }
    };
    let centerline = &line;
    let mut candidates = Vec::with_capacity(4);
    let bundle_nm: f64 = pitches.iter().sum();
    let (left, right) = (members[order[0]], members[order[order.len() - 1]]);
    let spreads = |ends: Option<[Point; 2]>, from: Point, to: Point| {
        ends.is_some_and(|[left, right]| {
            (lateral(from, geometry::direction(from, to), left) - lateral(from, geometry::direction(from, to), right)) as f64 + 1. < bundle_nm
        })
    };
    let last = centerline.len() - 1;
    let start = spreads(Some([left.start, right.start]), centerline[0], centerline[1]);
    let end = spreads(left.end.zip(right.end).map(|(left, right)| [left, right]), centerline[last - 1], centerline[last]);
    for late in [[start, end], [!start, end], [start, !end], [!start, !end]] {
        if !late[1] || members.iter().any(|member| member.end.is_some()) {
            candidates.push(fan_lanes(members, &order, &runs, late)?);
        }
    }
    // The gaps between the fans. Only neighbours are held to them.
    let narrowed = |tracks: &[Planned]| {
        let laid = |a: usize, b: usize| if tracks[a].lane.abs_diff(tracks[b].lane) == 1 { gaps.laid([a, b], widths_nm(a, b)) } else { 0 };
        conflict(members, tracks, true, laid)
    };
    // The fans need not keep the distances of the starts, so those are checked apart from the gaps asked for.
    let whole = |tracks: &[Planned]| {
        conflict(members, tracks, false, |a, b| (gaps.asked(a, b) + widen_nm).max(between(a, b))).is_none()
            && (!gaps.keeps_starts() || narrowed(tracks).is_none())
    };
    if let Some(index) = candidates.iter().position(|tracks| whole(tracks)) {
        return Ok(candidates.swap_remove(index));
    }
    let mut refusal = None;
    for tracks in candidates {
        match conflict(members, &tracks, false, &between) {
            None => {
                // Shorter spacing at the pads is useful, but a fan can never fix the coupled run.
                if let Some(Refusal::Close { members, gap_nm, at, clearance_nm }) = narrowed(&tracks) {
                    return Err(Refusal::RunGap { members, gap_nm, at, laid_nm: clearance_nm });
                }
                return Ok(tracks);
            }
            Some(found) => refusal = refusal.or(Some(found)),
        }
    }
    Err(refusal.unwrap_or(Refusal::Count(members.len())))
}

/// The centerline with its first point, and its last where the members have ends, moved inwards as
/// far as the 45° legs of the fans need. A line may then start between the pads instead of in front
/// of them. An end segment too short for that keeps its point, and the fans are refused if they do
/// not fit. The caller keeps the drawn centerline when the moved one leaves a bend too little room
/// for the lanes.
fn with_room_for_fans(members: &[Member], order: &[usize], pitches: &[f64], centerline: &[Point]) -> Vec<Point> {
    let half = pitches.iter().sum::<f64>() / 2.;
    let lanes: Vec<f64> = std::iter::once(half)
        .chain(pitches.iter().scan(half, |left, pitch| {
            *left -= pitch;
            Some(*left)
        }))
        .collect();
    let mut line = centerline.to_vec();
    let last = line.len() - 1;
    // Seen from the end, the lanes lie on the other side of the line.
    for (from, towards, side) in [(0, 1, 1.), (last, last - 1, -1.)] {
        let onward = geometry::direction(line[from], line[towards]);
        let place = |member: &Member| if from == 0 { Some(member.start) } else { member.end };
        let needed = order
            .iter()
            .zip(&lanes)
            .filter_map(|(member, lane)| {
                let at = place(&members[*member])?;
                let ahead = geometry::dot(onward, ((at.x_nm - line[from].x_nm) as f64, (at.y_nm - line[from].y_nm) as f64));
                Some(ahead + (lateral(line[from], onward, at) as f64 - side * lane).abs())
            })
            .fold(0., f64::max);
        // Whole nanometres on a diagonal move the point up to two further, and a segment must remain.
        let moved = (needed + FAN_REST_NM).ceil();
        if needed > 0. && moved + 2. < geometry::distance(line[from], line[towards]) {
            line[from] = geometry::along(line[from], onward, moved as i64);
        }
    }
    line
}

/// Join every lane to its member's start and end, taking each 45° leg next to the start or end,
/// or next to the bundle where `late` is set for the start side or the end side.
fn fan_lanes(members: &[Member], order: &[usize], runs: &[Vec<Point>], late: [bool; 2]) -> Result<Vec<Planned>, Refusal> {
    let mut tracks = Vec::with_capacity(members.len());
    for (lane, (&member, run)) in order.iter().zip(runs).enumerate() {
        let last = run.len() - 1;
        let fan = |at: Point, from: Point, next: Point, end: bool| {
            geometry::fan_with(at, from, geometry::direction(from, next), late[usize::from(end)]).ok_or(Refusal::Behind { member, end })
        };
        let fan_in = fan(members[member].start, run[0], run[1], false)?;
        let fan_out = match members[member].end {
            Some(at) => {
                let mut out = fan(at, run[last], run[last - 1], true)?;
                out.reverse();
                out
            }
            None => vec![run[last]],
        };
        tracks.push((member, Planned { lane, fan_in, run: run.clone(), fan_out }));
    }
    tracks.sort_by_key(|(member, _)| *member);
    Ok(tracks.into_iter().map(|(_, track)| track).collect())
}

/// The first two tracks that come within the clearance `between` gives for them, if any.
/// Bounding boxes settle most segment pairs without measuring them.
fn conflict(members: &[Member], tracks: &[Planned], coupled_only: bool, between: impl Fn(usize, usize) -> i64) -> Option<Refusal> {
    let copper: Vec<Vec<PadContour>> = members
        .iter()
        .zip(tracks)
        .map(|(member, track)| {
            let capsule = |pair: &[Point]| PadContour::capsule(pair[0], pair[1], member.width_nm as f64 / 2.);
            let full;
            let points = if coupled_only {
                track.run.as_slice()
            } else {
                full = track.points();
                &full
            };
            points.windows(2).map(capsule).collect()
        })
        .collect();
    first_conflict(&copper, between)
}

/// The first two members whose `copper` comes within the clearance `between` gives for them, if
/// any. Bounding boxes settle most pairs without measuring them.
fn first_conflict(copper: &[Vec<PadContour>], between: impl Fn(usize, usize) -> i64) -> Option<Refusal> {
    let copper: Vec<Vec<([f64; 4], &PadContour)>> =
        copper.iter().map(|copper| copper.iter().map(|contour| (contour.bounds(), contour)).collect()).collect();
    for (first, left) in copper.iter().enumerate() {
        for (second, right) in copper.iter().enumerate().skip(first + 1) {
            let clearance_nm = between(first, second);
            let reach = clearance_nm as f64;
            for (a, left) in left {
                for (b, right) in right {
                    if a[0] > b[2] + reach || b[0] > a[2] + reach || a[1] > b[3] + reach || b[1] > a[3] + reach {
                        continue;
                    }
                    let gap_nm = left.gap(right);
                    if gap_nm + 1e-3 < reach {
                        return Some(Refusal::Close { members: [first, second], gap_nm, at: left.gap_midpoint(right), clearance_nm });
                    }
                }
            }
        }
    }
    None
}

/// One net of the request, resolved on the board.
struct Lane {
    start: Resolved,
    end: Option<Resolved>,
    width_nm: i64,
}

/// Phrase a planning refusal with the nets' names. A gap below the clearance is the cause of
/// every conflict it makes, so it is reported as such.
fn explain(refusal: Refusal, spacing: &Spacing, lanes: &[Lane]) -> CommandError {
    let name = |index: usize| lanes.get(index).map_or("", |lane| lane.start.label.as_str());
    let asked = |[first, second]: [usize; 2]| spacing.asked(first, second);
    CommandError::InvalidParams(match refusal {
        Refusal::Count(count) => format!("a bundle has 2 to {MAX_NETS} tracks, not {count}"),
        Refusal::Centerline(reason) => reason,
        Refusal::Cross([first, second]) => format!(
            "{} and {} would cross: their ends lie in the opposite order to their starts across the route; swap the ends or route them separately",
            name(first),
            name(second)
        ),
        Refusal::Tight { segment, length_nm, needed_nm } => format!(
            "the bend at centerline segment {segment} (points {segment} and {}) is too tight for {} tracks: the segment is {length_nm} nm and needs at least {needed_nm} nm; lengthen it, or {}",
            segment + 1,
            lanes.len(),
            if spacing.gaps.keeps_starts() { "leave out keep_start_spacing" } else { "use a smaller gap or width" }
        ),
        Refusal::Behind { member, end } => format!(
            "the {} of {} lies behind that end of the centerline, so its track would turn back; start or end the centerline farther from it",
            if end { "end" } else { "start" },
            name(member)
        ),
        Refusal::RunGap { members: [first, second], gap_nm, at, laid_nm } => format!(
            "the coupled tracks of {} and {} would come {} nm apart near ({}, {}), below the requested {laid_nm} nm gap; separate the centerline sections or reduce the requested gap",
            name(first),
            name(second),
            crate::board::gap_text::whole_nm(gap_nm),
            at.x_nm,
            at.y_nm
        ),
        Refusal::Parted { members, between } => format!(
            "the tracks of pair {} cannot lie pair_gap_nm apart: {} lies between {} and {}; leave it out, start the pair's tracks next to each other, or omit pair_gap_nm",
            spacing.pair_name(members),
            name(between),
            name(members[0]),
            name(members[1])
        ),
        Refusal::Close { members, clearance_nm, .. } if asked(members).1 < clearance_nm => {
            let (parameter, asked_nm) = asked(members);
            format!(
                "{parameter} {asked_nm} is below the {clearance_nm} nm clearance between {} and {}; widen the gap or relax the rule",
                name(members[0]),
                name(members[1])
            )
        }
        Refusal::Close { members: [first, second], gap_nm, at, clearance_nm } => {
            let how = if gap_nm <= 0. { "touch".to_owned() } else { format!("come {} nm apart", crate::board::gap_text::whole_nm(gap_nm)) };
            format!(
                "the tracks of {} and {} would {how} near ({}, {}), inside the {clearance_nm} nm clearance between them; start or end the centerline farther from the pads, or across them",
                name(first),
                name(second),
                at.x_nm,
                at.y_nm
            )
        }
    })
}

/// Round the bends of planned tracks on `layer`. `paths` are the tracks' points, from
/// [`Planned::points`]. The bends of the bundle itself always get `radius_nm`, or are refused. Each
/// track's own bends beside its ends get it where they fit, and stay sharp on every track when the
/// tracks would come too near each other otherwise.
///
/// # Errors
/// A bend of the bundle without room for the radius, two rounded tracks within the clearance
/// `between` gives for them, or copper that does not validate.
fn round(
    lanes: &[Lane],
    tracks: &[Planned],
    paths: &[Vec<Point>],
    centerline: &[Point],
    (layer, radius_nm, spacing, round_fans): (Uuid, i64, &Spacing, bool),
    between: impl Fn(usize, usize) -> i64,
) -> Result<Vec<RoundedLane>, CommandError> {
    let turns = geometry::turning_points(centerline);
    let bends = turns.get(1..turns.len().saturating_sub(1)).unwrap_or_default();
    let sharp = sharp_lanes(lanes, paths, layer)?
        .into_iter()
        .zip(tracks.iter().zip(paths))
        .map(|(lane, (track, path))| {
            let arriving = |bend: &usize| path.iter().position(|at| *at == track.run[*bend])?.checked_sub(1);
            lanes::Lane { tracks: lane.tracks, shared: bends.iter().filter_map(arriving).collect() }
        })
        .collect::<Vec<_>>();
    let name = |index: usize, track: &Track| {
        let (from, to) = (track.start, track.end);
        format!("the track of {} from ({}, {}) to ({}, {})", lanes[index].start.label, from.x_nm, from.y_nm, to.x_nm, to.y_nm)
    };
    let mut refusal = None;
    for own in [true, false].into_iter().filter(|own| !*own || round_fans) {
        let rounded = lanes::round_lanes(&sharp, radius_nm, own, name)?;
        let copper: Vec<Vec<PadContour>> = rounded.iter().map(contours).collect::<Result<_, _>>()?;
        match first_conflict(&copper, &between) {
            None => return Ok(rounded),
            Some(found) => refusal = refusal.or(Some(found)),
        }
    }
    Err(explain(refusal.unwrap_or(Refusal::Count(lanes.len())), spacing, lanes))
}

/// The tracks of a bundle whose bends stay sharp, one segment between each two points.
fn sharp_lanes(lanes: &[Lane], paths: &[Vec<Point>], layer: Uuid) -> Result<Vec<RoundedLane>, CommandError> {
    let segment = |width_nm: i64, pair: &[Point]| Ok(Track { id: crate::fresh_id()?, locked: false, layer, width_nm, start: pair[0], end: pair[1] });
    lanes
        .iter()
        .zip(paths)
        .map(|(lane, path)| {
            let tracks = path.windows(2).map(|pair| segment(lane.width_nm, pair)).collect::<Result<_, CommandError>>()?;
            Ok(RoundedLane { tracks, ..Default::default() })
        })
        .collect()
}

/// The copper of one track and its arcs.
fn contours(lane: &RoundedLane) -> Result<Vec<PadContour>, CommandError> {
    let segments = lane.tracks.iter().map(|track| Ok(PadContour::capsule(track.start, track.end, track.width_nm as f64 / 2.)));
    let curve = |arc: &ArcTrack| ArcGeometry::from_track(arc).map(PadContour::from_arc).map_err(CommandError::InvalidParams);
    segments.chain(lane.arcs.iter().map(curve)).collect()
}

/// Plan the bundle against the copper job's captured snapshot and build its candidate: one
/// track per net (fan-in, parallel run, fan-out) added on `layer`, with the `route_bundle`
/// report. Nothing is published here; the copper job validates the candidate's contacts and
/// nets and publishes it, or drops it for a `dry_run`.
///
/// Refused, with the board unchanged, when: the layer is not a copper layer; `ends` does not
/// match `starts` in number; a joint is missing, has no copper on the layer where a track would
/// join it, or is not on exactly one net;
/// two starts share a net, or an end is on another net than its start; `gap_nm`, `pair_gap_nm`
/// within a pair or `wide_gap_nm` beside a net of `wide_starts` is below the clearance between two
/// neighbouring nets; `wide_gap_nm` and `wide_starts` are not given together, or name a start that does not exist;
/// `pair_gap_nm` is given and another net lies between the two of a saved pair, or that pair awaits review; a width breaks a net-class or board minimum; the
/// centerline is malformed (see [`geometry::check_segments`] and [`geometry::check_turns`]), a bend is
/// too tight for the bundle or has no room for the corner radius, a sideways step is too short for its bends, or the board has teardrops, which
/// arcs do not support yet; two nets would have to cross; a fan would turn back; or a track would come within
/// clearance of another one, of other copper or of the board edge, which is named.
pub(super) fn candidate(source: &Source, params: &Value) -> Result<CandidateEdit, CommandError> {
    let project = source.snapshot.as_ref();
    let view = project.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let layer: Uuid = param(params, "layer")?;
    let gap_nm: i64 = param(params, "gap_nm")?;
    let pair_gap_nm: Option<i64> = params.get("pair_gap_nm").map(|_| param(params, "pair_gap_nm")).transpose()?;
    let wide_gap_nm: Option<i64> = params.get("wide_gap_nm").map(|_| param(params, "wide_gap_nm")).transpose()?;
    let wide_starts: Option<Vec<usize>> = params.get("wide_starts").map(|_| param(params, "wide_starts")).transpose()?;
    let keep_start_spacing = params["keep_start_spacing"].as_bool() == Some(true);
    let corner_radius_nm = params.get("corner_radius_nm").and_then(Value::as_i64);
    if corner_radius_nm.is_some() && !project.board.teardrops.is_empty() {
        return Err(CommandError::Unavailable(crate::board::teardrop::UNSUPPORTED.into()));
    }
    let width_nm: Option<i64> = params.get("width_nm").map(|_| param(params, "width_nm")).transpose()?;
    let asked: Vec<Point> = param(params, "centerline")?;
    let steps: Vec<SidewaysStep> = if params.get("sideways_steps").is_some() { param(params, "sideways_steps")? } else { Vec::new() };
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let list = |key: &str| joints(&params[key]).ok_or_else(|| CommandError::InvalidParams(format!("{key} must list 2 to {MAX_NETS} places to join")));
    let starts = list("starts")?;
    let ends = params.get("ends").map(|_| list("ends")).transpose()?;
    if ends.as_ref().is_some_and(|ends| ends.len() != starts.len()) {
        return Err(CommandError::InvalidParams("ends must have one entry for each entry of starts, in the same order".into()));
    }
    if !copper_layer_ids(project).contains(&layer) {
        return Err(CommandError::InvalidParams("layer must be a copper layer of the board setup".into()));
    }

    let rules = source.effective.values;
    let query = ClearanceQuery::for_source(source)?;
    let mut lanes: Vec<Lane> = Vec::with_capacity(starts.len());
    for (index, joint) in starts.iter().enumerate() {
        let start = resolve(view, &query, &format!("starts[{index}]"), joint, layer)?;
        if let Some(other) = lanes.iter().position(|lane| lane.start.membership == start.membership) {
            return Err(CommandError::InvalidParams(format!("starts[{other}] and starts[{index}] are both on {}", start.label)));
        }
        let end = match &ends {
            Some(ends) => {
                let key = format!("ends[{index}]");
                let end = resolve(view, &query, &key, &ends[index], layer)?;
                if end.membership != start.membership {
                    return Err(CommandError::InvalidParams(format!("{key} is on {}, but starts[{index}] is on {}", end.label, start.label)));
                }
                Some(end)
            }
            None => None,
        };
        let width_nm = match query.probe_policy(&[start.membership])? {
            Some(policy) => policy.track_width(width_nm)?,
            None => width_nm.unwrap_or(rules.preferred_track_width_nm),
        };
        if width_nm < rules.min_track_width_nm {
            return Err(CommandError::InvalidParams(format!(
                "a {width_nm} nm track for {} is below the board's {} nm minimum track width",
                start.label, rules.min_track_width_nm
            )));
        }
        lanes.push(Lane { start, end, width_nm });
    }
    let memberships: Vec<usize> = lanes.iter().map(|lane| lane.start.membership).collect();
    let mut spacing = Spacing::resolve(view, &memberships, gap_nm, pair_gap_nm)?.with_wide(wide_gap_nm, wide_starts.as_deref(), lanes.len())?;
    let between = |first: usize, second: usize| query.membership_clearance(&[lanes[first].start.membership], &[lanes[second].start.membership]);
    let members: Vec<Member> =
        lanes.iter().map(|lane| Member { start: lane.start.at, end: lane.end.as_ref().map(|end| end.at), width_nm: lane.width_nm }).collect();
    let widen_nm = corner_radius_nm.map_or(0, |_| ARC_ROUNDING_NM);
    geometry::check_segments(&asked, |segment| steps.iter().any(|step| step.at == segment)).map_err(CommandError::InvalidParams)?;
    // From here on the centerline has the bends of its sideways steps.
    let widths: Vec<i64> = lanes.iter().map(|lane| lane.width_nm).collect();
    let radius_nm = corner_radius_nm.unwrap_or(0);
    let places: Vec<Point> = members.iter().map(|member| member.start).collect();
    let across = places_across(&places, run_direction(&asked, &steps, 0).unwrap_or_default());
    if keep_start_spacing {
        spacing.gaps.keep_starts(&across, &widths);
    }
    let gaps = spacing.gaps.between_neighbours(&across, &widths);
    let course = expand(&asked, &steps, centre_radius(bundle_span_nm(&widths, &gaps, radius_nm), radius_nm)).map_err(CommandError::InvalidParams)?;
    // The lanes are centred on their line, so it moves along when a pair closes up at the edge of the
    // bundle. The other tracks then stay where their starts are.
    let centerline = geometry::beside(&course.points, spacing.gaps.middle_shift(&across));
    // A shift that creates fan room can put copper against an obstacle. Validate both
    // layouts against the same query before refusing a previously routable centerline.
    let checked = |stubs: Stubs, shift, round_fans| {
        let mut tracks = plan_course(&past_pads(&members, &centerline, stubs), &centerline, &course.numbers, (&spacing, widen_nm), between, shift)
            .map_err(|refusal| explain(refusal, &spacing, &lanes))?;
        restore_stubs(&members, &mut tracks, stubs, between).map_err(|refusal| explain(refusal, &spacing, &lanes))?;
        let points: Vec<Vec<Point>> = tracks.iter().map(Planned::points).collect();
        let rounded = match corner_radius_nm {
            Some(radius_nm) => round(&lanes, &tracks, &points, &centerline, (layer, radius_nm, &spacing, round_fans), between)?,
            None => sharp_lanes(&lanes, &points, layer)?,
        };

        // Every track against all other copper and the board edge, as DRC checks them.
        let outline = view.outline_edges();
        for (lane, rounded) in lanes.iter().zip(&rounded) {
            for contour in contours(rounded)? {
                let probe = query.probe_membership(&contour, &[layer], &[lane.start.membership], None)?;
                let edge_clearance = probe.probe_rules.as_ref().map_or(rules, |applied| applied.hard_values(rules)).edge_clearance_nm;
                if let Some(decision) = super::tune::blocking(&query, &probe.decisions, &[lane.start.membership]) {
                    return Err(CommandError::InvalidParams(format!(
                        "the track of {} would {}, inside the {} nm clearance; route the centerline around it",
                        lane.start.label,
                        super::tune::approach(decision.gap_nm, &super::tune::describe(view, &query.objects()[decision.second])),
                        decision.clearance_nm
                    )));
                }
                if !outline.allows_copper(&contour, edge_clearance) {
                    return Err(CommandError::InvalidParams(format!(
                        "the track of {} would leave the board or come within the {edge_clearance} nm edge clearance",
                        lane.start.label
                    )));
                }
            }
        }

        Ok((tracks, points, rounded))
    };
    let try_layout = |stubs, shift| match checked(stubs, shift, true) {
        Err(first @ CommandError::InvalidParams(_)) if corner_radius_nm.is_some() => checked(stubs, shift, false).map_err(|_| first),
        result => result,
    };
    // A 45° leg that starts in the middle of a long pad can cross the pad beside it. Where the usual
    // fans are refused, the tracks run straight past the pads first, on as few sides as it takes.
    let [out, into] = pad_reach(&lanes, &centerline);
    let past = [[0, into], [out, 0], [out, into]].into_iter().enumerate().filter(|(side, _)| match side {
        0 => into > 0,
        1 => out > 0,
        _ => out > 0 && into > 0,
    });
    let layouts = [([0, 0], true), ([0, 0], false)].into_iter().chain(past.map(|(_, stubs)| (stubs, true)));
    let mut refusal = None;
    let mut laid = None;
    for (stubs, shift) in layouts {
        match try_layout(stubs, shift) {
            Err(error @ CommandError::InvalidParams(_)) => refusal = refusal.or(Some(error)),
            result => {
                laid = Some(result?);
                break;
            }
        }
    }
    let Some((tracks, points, rounded)) = laid else {
        return Err(refusal.unwrap_or_else(|| CommandError::InvalidParams("the tracks have no room".into())));
    };

    // The candidate: the tracks appended in path order, one net after the other, then the arcs.
    let mut board_tracks = project.board.tracks.clone();
    let mut board_arcs = project.board.arcs.clone();
    let mut vias = project.board.vias.clone();
    let count: usize = rounded.iter().map(|lane| lane.tracks.len()).sum();
    validate_counts(board_tracks.len() + count, vias.len()).map_err(CommandError::InvalidParams)?;
    let mut added = BTreeSet::new();
    let mut reports = Vec::with_capacity(lanes.len());
    for (index, (((lane, track), points), rounded)) in lanes.iter().zip(&tracks).zip(&points).zip(&rounded).enumerate() {
        let ids: Vec<Uuid> = rounded.tracks.iter().map(|track| track.id).collect();
        let arc_ids: Vec<Uuid> = rounded.arcs.iter().map(|arc| arc.id).collect();
        added.extend(ids.iter().chain(&arc_ids));
        board_tracks.extend(rounded.tracks.iter().cloned());
        board_arcs.extend(rounded.arcs.iter().cloned());
        // A bend of the track's own belongs to the fan on its side, the bend into the run included.
        let fanned_in = points.iter().rposition(|at| track.fan_in.contains(at)).unwrap_or(0);
        let saved = |at_start: bool| -> f64 {
            rounded.own_saved_nm.iter().filter(|(arriving, _)| (*arriving < fanned_in) == at_start).map(|(_, nm)| nm).sum()
        };
        let transfer = fan_consumed(&track.run, rounded);
        let length = |points: &[Point], saved_nm: f64| (geometry::path_length(points) - saved_nm).round() as i64;
        reports.push(json!({
            "lane": track.lane,
            "net": view.net_membership_name(lane.start.membership),
            "start": starts[index],
            "end": ends.as_ref().map(|ends| &ends[index]),
            "width_nm": lane.width_nm,
            "points": points,
            "arcs": rounded.arcs.iter().zip(&rounded.corners).map(|(arc, corner)| json!({
                "corner": corner, "layer": arc.layer, "center": arc.center, "start": arc.start, "end": arc.end, "direction": arc.direction,
            })).collect::<Vec<_>>(),
            "length_nm": length(points, rounded.shared_saved_nm + saved(true) + saved(false)),
            "parallel_nm": length(&track.run, rounded.shared_saved_nm - transfer[0] - transfer[1]),
            "fan_in_nm": {
                "start": length(&track.fan_in, saved(true) + transfer[0]),
                "end": lane.end.as_ref().map(|_| length(&track.fan_out, saved(false) + transfer[1])),
            },
            "track_ids": if dry_run { Vec::new() } else { ids },
            "arc_ids": if dry_run { Vec::new() } else { arc_ids },
        }));
    }
    let lengths = || reports.iter().filter_map(|report| report["length_nm"].as_i64());
    let coupled: Vec<Value> = spacing
        .pairs()
        .iter()
        .map(|pair| {
            let [positive, negative] = pair.members.map(|member| tracks[member].lane);
            json!({"pair": pair.id, "name": pair.name, "positive_lane": positive, "negative_lane": negative})
        })
        .collect();
    let mut by_lane: Vec<usize> = (0..lanes.len()).collect();
    by_lane.sort_by_key(|member| tracks[*member].lane);
    let laid = |pair: &[usize]| spacing.gaps.laid([pair[0], pair[1]], [widths[pair[0]], widths[pair[1]]]);
    let report = json!({"route_bundle": {
        "dry_run": dry_run,
        "board": source.target.board,
        "layer": layer,
        "gap_nm": gap_nm,
        "pair_gap_nm": spacing.pair_gap_nm(),
        "coupled_pairs": coupled,
        "wide_gap_nm": wide_gap_nm,
        "wide_starts": wide_starts,
        "keep_start_spacing": keep_start_spacing,
        "lane_gaps_nm": by_lane.windows(2).map(laid).collect::<Vec<_>>(),
        "corner_radius_nm": corner_radius_nm,
        "centerline_nm": geometry::path_length(&centerline).round() as i64,
        "length_spread_nm": lengths().max().zip(lengths().min()).map(|(longest, shortest)| longest - shortest),
        "nets": reports,
    }});
    drop(query);
    validate(project, &mut board_tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    board_arcs.sort_by_key(|arc| arc.id);
    let mut next = project.clone();
    let board = std::sync::Arc::make_mut(&mut next.board);
    board.tracks = board_tracks;
    board.arcs = board_arcs;
    crate::board::arc::validate(&next, &next.board.arcs).map_err(CommandError::InvalidParams)?;
    Ok(CandidateEdit {
        candidate: Some(next),
        added,
        displaced: Default::default(),
        route: RouteIndex::new(),
        replacements: None,
        report: Some(report),
        first_segment_width_nm: None,
        contact_check: None,
        created: None,
    })
}

impl Session {
    /// Route several nets side by side; see [`candidate`] for the inputs and refusals. Every
    /// refusal leaves board, revision and history unchanged; `dry_run` plans and validates the
    /// same way and publishes nothing. The reply carries `revision` and `route_bundle` with one
    /// entry per net in the order of `starts`: its lane counted from the left of the
    /// centerline, points, arcs, lengths and the new track and arc IDs (empty on a dry run).
    /// `coupled_pairs` names the saved pairs laid `pair_gap_nm` apart, with their lanes, and
    /// `lane_gaps_nm` lists the gaps between neighbouring lanes from left to right.
    ///
    /// Planning and validation run as one copper job, the job the live editor runs on its
    /// worker; this drains it and publishes through the same guarded commit, in one undo step.
    pub(crate) fn route_bundle(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(ROUTE_BUNDLE, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Bundle routing returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Bundle routing returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
