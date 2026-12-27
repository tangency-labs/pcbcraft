//! Open ends of a pair or a group of tracks that is already routed part of the way, so that a new
//! route of the same nets can meet them.
use super::course::{Sizes, Style};
use super::*;
use pcbcraft_engine::board::track::{
    BoardPair, SidewaysStep,
    bundle_route::{GapKind, Gaps},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Two open track ends side by side, one of each member, that a route can run straight into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OpenPair {
    pub(super) layer: Uuid,
    /// The end of the positive member's track, then of the negative member's.
    pub(super) ends: [Point; 2],
    /// The direction in which the tracks go on from there, as steps of -1, 0 or 1 on each axis.
    onward: (i64, i64),
    /// The distance between the tracks, centre to centre, and the width of the narrower one.
    pitch_nm: i64,
    width_nm: i64,
}

/// Open ends side by side, one for each net of a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OpenGroup {
    /// One end per net, in the order in which the nets were asked for.
    pub(super) ends: Vec<Point>,
    /// The same ends as `pcb.route_bundle` takes them; `None` when one of them belongs to an arc.
    pub(super) joints: Option<Vec<Value>>,
    /// As for [`OpenPair`].
    onward: (i64, i64),
    /// The width of the narrowest track.
    width_nm: i64,
}

/// How the tracks of a group meet open ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Meeting {
    /// The gap to ask for of each [`GapKind`].
    pub(super) gaps_nm: [i64; 3],
    /// Whether the tracks join the ends, or run straight on into them.
    pub(super) ends: bool,
    /// The length they need before the ends to close up or spread to them, and to reach uneven ones.
    pub(super) room_nm: i64,
}

/// The new tracks of a group as they are to meet open ends.
#[derive(Clone, Debug)]
pub(super) struct Wanted {
    /// The width of each track, in the order of the nets.
    pub(super) widths_nm: Vec<i64>,
    /// The gaps asked for between them.
    pub(super) gaps: Gaps,
    /// The least gap of each [`GapKind`] that the nets allow.
    pub(super) clearances_nm: [i64; 3],
    /// How much wider the command lays every gap for rounded bends.
    pub(super) widen_nm: i64,
}

/// Where one of the open ends of a group lies across its tracks, with the new track that meets it.
#[derive(Clone, Copy)]
struct Across {
    beside: f64,
    width_nm: i64,
    net: usize,
}

/// Half of each of the two tracks' widths, the part of their pitch that is no gap.
fn half_widths(pair: &[Across]) -> f64 {
    pair.iter().map(|track| track.width_nm as f64 / 2.).sum()
}

/// How a route is to come to open ends.
#[derive(Clone, Copy)]
pub(super) struct Approach {
    /// How far off their line a last vertex still counts as meant to be on it.
    pub(super) near_nm: i64,
    /// The straight run that leaves room for a bend at either end of it.
    pub(super) lead_nm: i64,
    /// Corners of 90° instead of 45°.
    pub(super) orthogonal: bool,
    /// Turn at once, instead of running straight on first.
    pub(super) flipped: bool,
    /// From pads, the axis straight out between them.
    pub(super) exit: (i64, i64),
}

impl Approach {
    /// The approach of tracks drawn in `style` from pads that lie side by side or above each other.
    /// `fan_nm` is the room the tracks need before the ends to close up or spread to them.
    pub(super) fn new(style: Style, side_by_side: bool, fan_nm: i64) -> Self {
        let Sizes { pitch_nm, span_nm, radius_nm } = style.sizes;
        Self {
            near_nm: pitch_nm / 2,
            // The room for a 90° bend of the outer track, and a little for the fans' rounding.
            lead_nm: radius_nm + span_nm + fan_nm + 10_000,
            orthogonal: style.bend.posture == Posture::Orthogonal,
            flipped: style.bend.flipped,
            exit: if side_by_side { (0, 1) } else { (1, 0) },
        }
    }
}

/// Tracks this close to the line of open ones run straight into them: the two halves are rounded to
/// whole nanometres on their own, and with rounded corners lie a few nanometres farther apart.
const STRAIGHT_NM: f64 = 200.;

/// An end of a track or arc: the direction in which its copper goes on from there, and its width.
#[derive(Clone, Copy)]
struct End {
    /// The track it belongs to and which end of it this is; `None` for an arc.
    track: Option<(Uuid, &'static str)>,
    layer: Uuid,
    at: Point,
    onward: (i64, i64),
    width_nm: i64,
}

/// `(x, y)` as steps of -1, 0 or 1, if it is horizontal, vertical or at 45° to within `slack`.
fn octilinear((x, y): (f64, f64), slack: f64) -> Option<(i64, i64)> {
    let length = x.hypot(y);
    let step = |value: f64| if value.abs() <= slack { 0 } else { value.signum() as i64 };
    if length <= slack {
        return None;
    }
    let straight = x.abs() <= slack || y.abs() <= slack;
    (straight || (x.abs() - y.abs()).abs() <= slack).then(|| (step(x), step(y)))
}

/// How far `to` lies ahead of `from` along `d`, and how far beside it. Both are in steps of `d`'s
/// axes, so on a diagonal they are √2 times the length.
fn along_and_beside(from: Point, to: Point, d: (i64, i64)) -> (i64, i64) {
    let (x, y) = (to.x_nm - from.x_nm, to.y_nm - from.y_nm);
    (x * d.0 + y * d.1, x * d.1 - y * d.0)
}

/// What one of the steps of [`along_and_beside`] counts for along `d`: 1, or √2 on a diagonal.
fn scale(d: (i64, i64)) -> f64 {
    if d.0 != 0 && d.1 != 0 { std::f64::consts::SQRT_2 } else { 1. }
}

/// The places on any layer where both members of `pair` end in the open side by side. None on a board whose copper
/// nets cannot be resolved, such as one with teardrops.
pub(super) fn open_pairs(view: BoardView<'_>, pair: &BoardPair) -> Vec<OpenPair> {
    let ends = open_ends(view, &[pair.positive, pair.negative]);
    let [positive, negative] = ends.as_slice() else { return Vec::new() };
    let mut rows = std::collections::BTreeMap::new();
    for b in negative {
        rows.entry((b.layer, b.onward)).or_insert_with(Vec::new).push(b);
    }
    let mut budget = 65_536_usize;
    let mut found = Vec::new();
    for a in positive {
        let Some(row) = rows.get(&(a.layer, a.onward)) else { continue };
        let Some(left) = budget.checked_sub(row.len()) else { return Vec::new() };
        budget = left;
        for b in row {
            let (ahead, beside) = along_and_beside(a.at, b.at, a.onward);
            let scale = scale(a.onward);
            let width_nm = a.width_nm.min(b.width_nm);
            if ahead.abs() as f64 / scale <= width_nm as f64 {
                found.push(OpenPair {
                    layer: a.layer,
                    ends: [a.at, b.at],
                    onward: a.onward,
                    pitch_nm: (beside.abs() as f64 / scale).round() as i64,
                    width_nm,
                });
            }
        }
    }
    found
}

/// The places on `layer` where tracks of every one of `nets` end in the open side by side: each open
/// end of the first net with one of every other net that goes on in the same direction, chosen by
/// [`compact`]. None on a board whose copper nets cannot be resolved.
pub(super) fn open_groups(view: BoardView<'_>, layer: Uuid, nets: &[usize]) -> Vec<OpenGroup> {
    let mut ends = open_ends(view, nets);
    for ends in &mut ends {
        ends.retain(|end| end.layer == layer);
    }
    let Some((first, others)) = ends.split_first() else { return Vec::new() };
    if first.len().saturating_mul(others.iter().map(Vec::len).sum()) > 65_536 {
        return Vec::new();
    }
    let beside_seed = |seed: &End| {
        let levels: Vec<Vec<End>> = others
            .iter()
            .map(|ends| {
                let level = ends.iter().filter(|end| {
                    let (ahead, beside) = along_and_beside(seed.at, end.at, seed.onward);
                    end.onward == seed.onward && ahead.abs() <= beside.abs() + end.width_nm
                });
                level.copied().collect()
            })
            .collect();
        let group = compact(seed, &levels)?;
        let joint = |end: &End| end.track.map(|(track, at)| serde_json::json!({"track": track, "at": at}));
        Some(OpenGroup {
            ends: group.iter().map(|end| end.at).collect(),
            joints: group.iter().map(joint).collect(),
            onward: seed.onward,
            width_nm: group.iter().map(|end| end.width_nm).min()?,
        })
    };
    first.iter().filter_map(beside_seed).collect()
}

/// Most combinations of level ends that [`compact`] compares; past that each net takes its nearest.
const COMBINATIONS: usize = 64;

/// `seed` and one of `levels` for each other net: the combination that lies narrowest across the
/// direction in which the tracks go on, then nearest to `seed`. A second end of one net beside the
/// group so does not displace the one between its neighbours. With more than [`COMBINATIONS`] to
/// compare, each net takes its end nearest to `seed`. `None` when a net has no end level with `seed`.
fn compact(seed: &End, levels: &[Vec<End>]) -> Option<Vec<End>> {
    if levels.iter().any(Vec::is_empty) {
        return None;
    }
    let distance = |end: &End| super::course::distance2(seed.at, end.at);
    let count = levels.iter().try_fold(1_usize, |count, ends| count.checked_mul(ends.len()).filter(|count| *count <= COMBINATIONS));
    let Some(count) = count else {
        return std::iter::once(Some(*seed)).chain(levels.iter().map(|ends| ends.iter().min_by_key(|end| distance(end)).copied())).collect();
    };
    let cost = |group: &Vec<End>| {
        let across = group.iter().map(|end| along_and_beside(seed.at, end.at, seed.onward).1);
        let (low, high) = across.fold((0, 0), |(low, high), beside| (low.min(beside), high.max(beside)));
        (high - low, group.iter().map(distance).sum::<i128>())
    };
    let combination = |mut index: usize| {
        let mut group = vec![*seed];
        for ends in levels {
            group.push(ends[index % ends.len()]);
            index /= ends.len();
        }
        group
    };
    (0..count).map(combination).min_by_key(cost)
}

/// For each of `nets`, the ends of its tracks and arcs that touch no pad, via or other copper of that
/// net. Nothing when the board's copper nets cannot be resolved.
fn open_ends(view: BoardView<'_>, nets: &[usize]) -> Vec<Vec<End>> {
    let Ok(copper) = view.copper_presentation(false) else { return Vec::new() };
    let places: HashMap<_, _> = nets.iter().copied().enumerate().map(|(index, membership)| (membership, index)).collect();
    let place = |id: &Uuid| copper.routed_members.get(id).and_then(|membership| places.get(membership)).copied();
    let mut copper = vec![NetCopper::default(); nets.len()];
    for track in view.tracks() {
        if let Some(index) = place(&track.id) {
            copper[index].tracks.push(track);
        }
    }
    for arc in view.arc_tracks() {
        if let Some(index) = place(&arc.id)
            && let Ok(geometry) = ArcGeometry::from_track(arc)
        {
            copper[index].arcs.push((arc, geometry));
        }
    }
    for via in view.vias() {
        if let Some(index) = place(&via.id) {
            copper[index].vias.push(via);
        }
    }
    let mut found: Vec<Vec<End>> = copper.iter().map(NetCopper::open_ends).collect();
    if found.iter().any(|ends| !ends.is_empty()) {
        let lands: Vec<_> = view.footprints().flat_map(|footprint| footprint.pads).collect();
        if lands.len().saturating_mul(found.iter().map(Vec::len).sum()) > 2_000_000 {
            return Vec::new();
        }
        for ends in &mut found {
            ends.retain(|end| {
                !lands.iter().any(|pad| {
                    pad.copper_land_on(end.layer).is_some_and(|land| land.contains_point(end.at))
                        || (pad.through_hole && pad.contact_on(end.layer) == Some(end.at))
                })
            });
        }
    }
    found
}

/// The routed copper of one net.
#[derive(Clone, Default)]
struct NetCopper<'a> {
    tracks: Vec<&'a Track>,
    arcs: Vec<(&'a ArcTrack, ArcGeometry)>,
    vias: Vec<&'a Via>,
}

impl NetCopper<'_> {
    /// The ends of the tracks and arcs that touch nothing else of this copper.
    fn open_ends(&self) -> Vec<End> {
        let Self { tracks, arcs, vias } = self;
        let mut ends: Vec<(Uuid, End)> = Vec::new();
        for track in tracks {
            for (at, other, name) in [(track.start, track.end, "start"), (track.end, track.start, "end")] {
                let course = ((other.x_nm - at.x_nm) as f64, (other.y_nm - at.y_nm) as f64);
                // Offset tracks are rounded to whole nanometres.
                if let Some(onward) = octilinear(course, 3.) {
                    ends.push((track.id, End { track: Some((track.id, name)), layer: track.layer, at, onward, width_nm: track.width_nm }));
                }
            }
        }
        for (arc, _) in arcs {
            let clockwise = arc.direction == pcbcraft_engine::board::arc::Direction::Clockwise;
            for (at, ahead) in [(arc.start, 1.), (arc.end, -1.)] {
                let (x, y) = ((at.x_nm - arc.center.x_nm) as f64, (at.y_nm - arc.center.y_nm) as f64);
                let sign = if clockwise { ahead } else { -ahead };
                if let Some(onward) = octilinear((-y * sign, x * sign), 10.) {
                    ends.push((arc.id, End { track: None, layer: arc.layer, at, onward, width_nm: arc.width_nm }));
                }
            }
        }
        // Nearly every end lies exactly on the next item's or on a via, which a lookup tells. Only the few that
        // are left are measured against the rest of the net.
        let mut met: HashMap<(Uuid, i64, i64), usize> = HashMap::new();
        for (_, end) in &ends {
            *met.entry((end.layer, end.at.x_nm, end.at.y_nm)).or_default() += 1;
        }
        let on_via: HashSet<_> = vias.iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
        ends.retain(|(_, End { layer, at, .. })| met[&(*layer, at.x_nm, at.y_nm)] == 1 && !on_via.contains(&(at.x_nm, at.y_nm)));
        if ends.len().saturating_mul(tracks.len() + arcs.len() + vias.len()) > 2_000_000 {
            return Vec::new();
        }
        let free = |id: Uuid, end: &End| {
            let reach = |width_nm: i64| (end.width_nm + width_nm) as f64 / 2.;
            let touched = tracks.iter().any(|track| {
                track.id != id && track.layer == end.layer && {
                    let (along, _) = pcbcraft_engine::board::movement::track_projection(end.at, track);
                    let on = |a: i64, b: i64| a as f64 + (b - a) as f64 * along.clamp(0., 1.);
                    let (x, y) = (on(track.start.x_nm, track.end.x_nm), on(track.start.y_nm, track.end.y_nm));
                    (x - end.at.x_nm as f64).hypot(y - end.at.y_nm as f64) <= reach(track.width_nm)
                }
            }) || arcs.iter().any(|(arc, geometry)| {
                arc.id != id && arc.layer == end.layer && geometry.distance_to_point((end.at.x_nm as f64, end.at.y_nm as f64)) <= reach(arc.width_nm)
            }) || vias.iter().any(|via| super::course::distance2(via.at, end.at) as f64 <= reach(via.diameter_nm).powi(2));
            !touched
        };
        ends.retain(|(id, end)| free(*id, end));
        ends.into_iter().map(|(_, end)| end).collect()
    }
}

/// The point midway between the two outermost of `ends`, level with the one that lies farthest along
/// `onward`, so every new track reaches its end. The origin without ends.
fn middle_of(ends: &[Point], onward: (i64, i64)) -> Point {
    let Some((a, b)) = outermost(ends, onward) else { return Point { x_nm: 0, y_nm: 0 } };
    let mut middle = Point { x_nm: (a.x_nm + b.x_nm).div_euclid(2), y_nm: (a.y_nm + b.y_nm).div_euclid(2) };
    let step = ahead_on(onward, ends.iter().map(|end| along_and_beside(middle, *end, onward).0).max().unwrap_or(0));
    middle.x_nm += onward.0 * step;
    middle.y_nm += onward.1 * step;
    middle
}

/// The two of `ends` that lie farthest apart across `onward`. `None` without ends.
fn outermost(ends: &[Point], onward: (i64, i64)) -> Option<(Point, Point)> {
    let beside = |end: &&Point| along_and_beside(Point { x_nm: 0, y_nm: 0 }, **end, onward).1;
    Some((*ends.iter().min_by_key(beside)?, *ends.iter().max_by_key(beside)?))
}

/// Whether the pointer is on the line between `a` and `b`.
fn snap_distance(a: Point, b: Point, pointer: Pos2, camera: &Camera, rect: Rect) -> Option<f32> {
    let [a, b] = [a, b].map(|end| camera.screen(end, rect));
    let along = if a == b { 0. } else { ((pointer - a).dot(b - a) / (b - a).length_sq()).clamp(0., 1.) };
    let distance = pointer.distance(a + (b - a) * along);
    (distance <= SNAP_PX * 1.5).then_some(distance)
}

impl OpenGroup {
    /// The ends from one side of the tracks to the other, each with its new track.
    fn across(&self, wanted: &Wanted) -> Vec<Across> {
        let (middle, scale) = (self.middle(), scale(self.onward));
        let tracks = self.ends.iter().zip(&wanted.widths_nm).enumerate();
        let mut across: Vec<Across> = tracks
            .map(|(net, (end, width_nm))| Across { beside: along_and_beside(middle, *end, self.onward).1 as f64 / scale, width_nm: *width_nm, net })
            .collect();
        across.sort_unstable_by(|a, b| a.beside.total_cmp(&b.beside));
        across
    }

    /// How the new tracks `wanted` meet these ends.
    ///
    /// Ends about as far apart as the asked gaps would lay the tracks get the gaps that lay them
    /// exactly there: a track only a few nanometres beside an old one would come within the clearance of
    /// its neighbour. The gap of each kind is found separately, so an old half laid with several gaps is
    /// met like one laid with a single gap. Tracks that their start pads keep as far apart as the ends
    /// run straight on whatever gap is asked for; kept farther apart, they close up to the ends. Rounded bends refuse it where
    /// such a gap is below the clearance, unless there are two tracks, which then lie a little
    /// farther apart. Ends farther from that, which tracks join with a
    /// 45° leg, may be up to three times as far across as the new tracks. Refused where another end
    /// lies between the two of a pair, as the command lays those side by side. `None` where the ends are not
    /// offered: too far apart, or at an arc, which a track can only run straight into.
    pub(super) fn meet(&self, wanted: &Wanted) -> Option<Result<Meeting, String>> {
        let Wanted { gaps, clearances_nm, widen_nm, .. } = wanted;
        let (asked_nm, widen_nm) = (gaps.asked_nm, *widen_nm);
        let scale = scale(self.onward);
        let across = self.across(wanted);
        let kind = |pair: &[Across]| gaps.kind(pair[0].net, pair[1].net);
        // How far the ends lie from tracks laid with this pitch between neighbours, and how far across those
        // tracks reach.
        let off = |pitch: &dyn Fn(&[Across]) -> f64| {
            let mut lanes = vec![0.];
            for pair in across.windows(2) {
                lanes.push(lanes[lanes.len() - 1] + pitch(pair));
            }
            let span = lanes.last().copied().unwrap_or(0.);
            (across.iter().zip(&lanes).map(|(end, lane)| (end.beside - (lane - span / 2.)).abs()).fold(0., f64::max), span)
        };
        // The gap of each kind that the ends ask for, the smallest one; `None` where no two ends are that kind
        // of neighbours. Start pads as far apart as two ends lay their tracks there with any gap up to the
        // one between those ends, so such ends only limit the gap.
        let old_nm = |wanted: GapKind, gaps: &Gaps| {
            let smallest = |kept: bool| {
                let old = across.windows(2).filter(|pair| kind(pair) == wanted).filter_map(|pair| {
                    let pitch = pair[1].beside - pair[0].beside;
                    let by_pads = gaps.start_pitch(pair[0].net, pair[1].net).is_some_and(|start| start >= pitch - 2.);
                    (by_pads == kept).then_some(pitch - half_widths(pair))
                });
                old.reduce(f64::min).map(|gap| gap.round() as i64)
            };
            let limit = smallest(true).filter(|gap| *gap < asked_nm[wanted as usize] + widen_nm);
            smallest(false).or(limit)
        };
        // Pads keep their distance from a pair with the gap it is laid with, so that gap comes first.
        let [tracks_nm, pair_nm, wide_nm] = asked_nm;
        let pair_nm = old_nm(GapKind::Pair, gaps).map_or(pair_nm, |old_nm| old_nm - widen_nm);
        let around = gaps.asking([tracks_nm, pair_nm, wide_nm], &wanted.widths_nm);
        let old_nm = GapKind::ALL.map(|kind| old_nm(kind, &around));
        let middle = self.middle();
        let uneven = (self.ends.iter().map(|end| -along_and_beside(middle, *end, self.onward).0).max()? as f64 / scale).ceil() as i64;
        let ends = uneven > self.width_nm;
        if ends && self.joints.is_none() {
            return None;
        }
        let paired = across.iter().filter(|end| gaps.partner(end.net).is_some()).count();
        if paired != 2 * across.windows(2).filter(|pair| kind(pair) == GapKind::Pair).count() {
            return Some(Err("Another track ends between the two of a differential pair here, so the group cannot meet these tracks".into()));
        }
        let asked = |gaps_nm: [i64; 3]| Meeting { gaps_nm, ends, room_nm: if ends { uneven } else { 0 } };
        let want_nm = old_nm.map(|old_nm| old_nm.map(|old_nm| old_nm - widen_nm));
        // By its pitch, not its gap: start pads can keep tracks as far apart as the ends whatever gap is asked for.
        let pitch = |pair: &[Across]| gaps.pitch([pair[0].net, pair[1].net], [pair[0].width_nm, pair[1].width_nm], widen_nm);
        let like_asked = across.windows(2).all(|pair| (pitch(pair) - (pair[1].beside - pair[0].beside)).abs() <= STRAIGHT_NM);
        let laid_nm = [0, 1, 2].map(|kind| old_nm[kind].unwrap_or(asked_nm[kind] + widen_nm));
        // Start pads that keep the tracks farther apart than the ends take them off the ends.
        let laid = |pair: &[Across]| {
            let pitch = laid_nm[kind(pair) as usize] as f64 + half_widths(pair);
            around.start_pitch(pair[0].net, pair[1].net).map_or(pitch, |start| start.max(pitch))
        };
        if like_asked && off(&laid).0 <= 2. {
            let close = (0..3).find(|kind| want_nm[*kind].is_some_and(|want_nm| want_nm <= 0 || want_nm < clearances_nm[*kind]));
            return Some(match close {
                None => Ok(asked([0, 1, 2].map(|kind| want_nm[kind].unwrap_or(asked_nm[kind])))),
                Some(_) if across.len() == 2 => Ok(asked(asked_nm)),
                Some(kind) => Err(format!(
                    "{} are {} nm apart, and rounded bends lay tracks {widen_nm} nm wider apart than the {} nm clearance; route with sharp corners to meet them",
                    ["These tracks", "The two tracks of a pair here", "The tracks with a wider gap here"][kind],
                    laid_nm[kind],
                    clearances_nm[kind]
                )),
            });
        }
        let (off, span) = off(&pitch);
        let extent = across.last()?.beside - across.first()?.beside;
        (self.joints.is_some() && extent <= span * 3.)
            .then(|| Ok(Meeting { gaps_nm: asked_nm, ends: true, room_nm: (off + uneven as f64).ceil() as i64 }))
    }

    /// Where the centerline of the new tracks ends, as for [`OpenPair::middle`].
    pub(super) fn middle(&self) -> Point {
        middle_of(&self.ends, self.onward)
    }

    /// Whether the pointer is on one of the ends or between them.
    pub(super) fn under(&self, pointer: Pos2, camera: &Camera, rect: Rect) -> bool {
        outermost(&self.ends, self.onward).is_some_and(|(a, b)| snap_distance(a, b, pointer, camera, rect).is_some())
    }

    /// The fixed centerline vertices and steps extended to the ends; see [`course_into`]. The tracks are
    /// to be laid `left_nm` to the left of it, so it ends as far to the right of the ends' middle.
    pub(super) fn course(&self, points: &[Point], steps: &[SidewaysStep], approach: Approach, left_nm: f64) -> (Vec<Point>, Vec<SidewaysStep>) {
        // The group has no via anchors. Its last vertex may slide along its run to meet a nearby
        // off-grid row instead of inserting a bend shorter than the span.
        let (mut to, d) = (self.middle(), self.onward);
        // Left of `d` is (d.1, -d.0). The same whole step on both axes keeps a diagonal exact.
        let right = (left_nm / scale(d)).round() as i64;
        (to.x_nm, to.y_nm) = (to.x_nm - d.1 * right, to.y_nm + d.0 * right);
        if let Some(line) = extended_onto(points, steps, to, d, approach.near_nm, false) {
            return (line, steps.to_vec());
        }
        course_into((to, d), points, steps, approach)
    }
}

impl OpenPair {
    /// A straight finish needs no lead segment if it continues or reverses the via arrival direction.
    pub(super) fn straight_from(&self, from: Point, heading: (f64, f64)) -> bool {
        let (ahead, beside) = along_and_beside(from, self.middle(), self.onward);
        ahead > 0 && beside == 0 && octilinear(heading, 0.).is_some_and(|(x, y)| (x, y) == self.onward || (-x, -y) == self.onward)
    }

    /// The positive member must remain on the same side of the run at both ends.
    pub(super) fn matches_order(&self, pads: [Point; 2], fixed: &[Point]) -> bool {
        let [a, b] = pads;
        let [first, next, ..] = fixed else { return true };
        let heading = ((next.x_nm - first.x_nm).signum(), (next.y_nm - first.y_nm).signum());
        let start = along_and_beside(b, a, heading).1;
        let end = along_and_beside(self.ends[1], self.ends[0], self.onward).1;
        (start >= 0) == (end >= 0)
    }

    /// Whether tracks `pitch_nm` apart, centre to centre, run straight into these: each has to land
    /// on the old one.
    pub(super) fn fits(&self, pitch_nm: i64) -> bool {
        (self.pitch_nm - pitch_nm).abs() <= self.width_nm / 2
    }

    /// The point midway between the two ends, level with the one that is farther back, so both new
    /// tracks reach their end.
    pub(super) fn middle(&self) -> Point {
        middle_of(&self.ends, self.onward)
    }

    /// Whether the pointer is on the two ends or between them.
    pub(super) fn distance(&self, pointer: Pos2, camera: &Camera, rect: Rect) -> Option<f32> {
        snap_distance(self.ends[0], self.ends[1], pointer, camera, rect)
    }

    /// The fixed centerline vertices and steps extended to the ends; see [`course_into`].
    pub(super) fn course(&self, points: &[Point], steps: &[SidewaysStep], approach: Approach) -> (Vec<Point>, Vec<SidewaysStep>) {
        course_into((self.middle(), self.onward), points, steps, approach)
    }
}

/// The fixed vertices with the last straight run extended until it meets the line of the open
/// tracks, which arrive along `d` at `to`, and then `to`: for a row that lies at most `near_nm` off
/// that run's line, so the route turns once onto it instead of bending twice over a few
/// micrometres, which tracks side by side can not. With `keep_last` the last vertex is a fixed one:
/// it stays, and the run is only extended forward past it; otherwise it moves along its run either
/// way. `None` when the last run has a sideways step, runs along `d` already, does not reach the
/// row line as allowed, would meet it less than twice `near_nm` before `to`, or would turn there
/// by more than 90°.
fn extended_onto(points: &[Point], steps: &[SidewaysStep], to: Point, d: (i64, i64), near_nm: i64, keep_last: bool) -> Option<Vec<Point>> {
    let [.., before, last] = points else { return None };
    let (ahead, beside) = along_and_beside(*last, to, d);
    if ahead <= 0 || beside == 0 || beside.abs() > near_nm || steps.iter().any(|step| step.at == points.len() - 2) {
        return None;
    }
    let p = octilinear(((last.x_nm - before.x_nm) as f64, (last.y_nm - before.y_nm) as f64), 0.)?;
    let cross = p.0 * d.1 - p.1 * d.0;
    if cross == 0 || beside % cross != 0 {
        return None;
    }
    let t = beside / cross;
    if keep_last && t <= 0 {
        return None;
    }
    let at = Point { x_nm: last.x_nm + p.0 * t, y_nm: last.y_nm + p.1 * t };
    // The last leg needs room for the outer track to turn onto it: at least the pitch, which
    // `near_nm` is half of. Shorter legs take the ordinary course, which keeps a lead.
    if along_and_beside(*before, at, p).0 <= 0 || (along_and_beside(at, to, d).0 as f64) / scale(d) < 2. * near_nm as f64 {
        return None;
    }
    // The turn at `at`, from the run onto the leg to `to`, may not be sharper than 90°.
    if along_and_beside(at, to, p).0 < 0 {
        return None;
    }
    let mut line = if keep_last { points.to_vec() } else { points[..points.len() - 1].to_vec() };
    line.extend([at, to]);
    Some(line)
}

/// The fixed centerline vertices and steps extended to `to`, arriving in the direction `d` in which
/// the open tracks go on from there.
///
/// A sideways step absorbs a small offset without moving a fixed vertex, and a last run across the
/// tracks' line that ends just short of it is extended onto it (see [`extended_onto`]):
/// the grid of the new route seldom meets the one of the old. From elsewhere the route runs
/// straight out of the pads or on from the vertex, turns by 45° and turns again in line with the
/// tracks. Without room for that, or flipped, it bends once, or a second time `lead_nm` before the
/// ends. The command explains a course it cannot follow.
fn course_into(
    (to, d): (Point, (i64, i64)),
    points: &[Point],
    steps: &[SidewaysStep],
    Approach { near_nm, lead_nm, orthogonal, flipped, exit }: Approach,
) -> (Vec<Point>, Vec<SidewaysStep>) {
    let (mut line, mut steps) = (points.to_vec(), steps.to_vec());
    let Some(&last) = line.last() else { return (vec![to], steps) };
    let at = line.len() - 1;
    let (ahead, beside) = along_and_beside(last, to, d);
    let parallel = at.checked_sub(1).is_some_and(|i| along_and_beside(line[i], last, d).1 == 0);
    if ahead > 0 && beside.abs() <= near_nm && (at == 0 || parallel || beside == 0) {
        // Only the unfixed start between the pads can move to meet the centreline.
        if at == 0 {
            line[0] = Point { x_nm: to.x_nm - d.0 * ahead_on(d, ahead), y_nm: to.y_nm - d.1 * ahead_on(d, ahead) };
        } else if beside != 0 {
            // Complete the lateral shift before the row so the last leg enters it straight.
            steps.push(SidewaysStep { at, early: true });
        }
        line.push(to);
        return (line, steps);
    }
    if let Some(line) = extended_onto(&line, &steps, to, d, near_nm, true) {
        return (line, steps);
    }
    let out = match at.checked_sub(1) {
        Some(before) => (last.x_nm - line[before].x_nm, last.y_nm - line[before].y_nm),
        None => {
            let sign = if (to.x_nm - last.x_nm) * exit.0 + (to.y_nm - last.y_nm) * exit.1 < 0 { -1 } else { 1 };
            (exit.0 * sign, exit.1 * sign)
        }
    };
    // Where the line of the open tracks lies behind the way the route leaves `last`, as past a
    // join's stub, reaching it at an angle would turn back: the route turns their way at once and
    // steps sideways onto their line halfway, at once so that it runs straight into the ends,
    // leaving the step as much room ahead as it is wide.
    let dot = |a: (i64, i64), b: (i64, i64)| i128::from(a.0) * i128::from(b.0) + i128::from(a.1) * i128::from(b.1);
    let first = (ahead - beside.abs()) / 2;
    if first > 0 && at > 0 && dot((to.x_nm - last.x_nm, to.y_nm - last.y_nm), out) < 0 && dot(out, d) >= 0 {
        let first = ahead_on(d, first);
        line.push(Point { x_nm: last.x_nm + d.0 * first, y_nm: last.y_nm + d.1 * first });
        steps.push(SidewaysStep { at: at + 1, early: true });
        line.push(to);
        return (line, steps);
    }
    if !orthogonal
        && !flipped
        && let Some(between) = straight_out(last, (out.0.signum(), out.1.signum()), to, d, lead_nm)
    {
        line.extend(between);
        line.push(to);
        return (line, steps);
    }
    let arriving = |from: Point, to: Point| {
        let mut ways = bends(from, to, orthogonal);
        if flipped {
            ways.reverse();
        }
        ways
    };
    let onto = |from: Point, to: Point| octilinear(((to.x_nm - from.x_nm) as f64, (to.y_nm - from.y_nm) as f64), 0.);
    if let Some(bend) = arriving(last, to).into_iter().find(|bend| onto(*bend, to) == Some(d)) {
        line.extend([bend, to]);
        return (line, steps);
    }
    let lead = ahead_on(d, if d.0 != 0 && d.1 != 0 { (lead_nm as f64 * std::f64::consts::SQRT_2).ceil() as i64 } else { lead_nm });
    let before = Point { x_nm: to.x_nm - d.0 * lead, y_nm: to.y_nm - d.1 * lead };
    // The way whose last leg turns least into the open tracks.
    let turn = |bend: &Point| onto(*bend, before).map_or(i64::MIN, |leg| leg.0 * d.0 + leg.1 * d.1);
    let ways = arriving(last, before);
    let best = ways.iter().copied().reduce(|best, next| if turn(&next) > turn(&best) { next } else { best });
    line.extend(best.filter(|bend| *bend != last && *bend != before));
    line.extend([before, to].into_iter().filter(|point| *point != last));
    (line, steps)
}

/// `steps` along `d`, as counted by [`along_and_beside`], on each axis of `d`.
fn ahead_on(d: (i64, i64), steps: i64) -> i64 {
    if d.0 != 0 && d.1 != 0 { steps / 2 } else { steps }
}

/// The two bends of a 45° leg between a run from `from` along `out` and one along `d` to `to`, with at
/// least `lead` before and after it. None unless both directions are horizontal or vertical and that
/// leg takes the route from the one line to the other.
fn straight_out(from: Point, out: (i64, i64), to: Point, d: (i64, i64), lead: i64) -> Option<[Point; 2]> {
    if [out, d].iter().any(|axis| (axis.0 == 0) == (axis.1 == 0)) {
        return None;
    }
    let (ahead, beside) = along_and_beside(from, to, out);
    let (first, last) = if out == d {
        // A step sideways, as near to the ends as it fits.
        (ahead - beside.abs() - lead, lead)
    } else {
        let level = along_and_beside(from, to, d).0;
        let diagonal = ahead.min(level) - lead;
        if diagonal <= 0 {
            return None;
        }
        (ahead - diagonal, level - diagonal)
    };
    (first >= lead).then(|| {
        [Point { x_nm: from.x_nm + out.0 * first, y_nm: from.y_nm + out.1 * first }, Point { x_nm: to.x_nm - d.0 * last, y_nm: to.y_nm - d.1 * last }]
    })
}

/// The two points where a route from `from` to `to` can bend once: with 45° corners straight first
/// or diagonally first, else horizontally or vertically first.
fn bends(from: Point, to: Point, orthogonal: bool) -> Vec<Point> {
    let (x, y) = (to.x_nm - from.x_nm, to.y_nm - from.y_nm);
    if orthogonal {
        return vec![Point { x_nm: to.x_nm, y_nm: from.y_nm }, Point { x_nm: from.x_nm, y_nm: to.y_nm }];
    }
    let diagonal = x.abs().min(y.abs());
    let (dx, dy) = (x.signum() * diagonal, y.signum() * diagonal);
    vec![Point { x_nm: to.x_nm - dx, y_nm: to.y_nm - dy }, Point { x_nm: from.x_nm + dx, y_nm: from.y_nm + dy }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// A run that would meet the row's line only by turning back by more than 90° onto the leg
    /// to the ends is not extended; a 90° turn there is.
    #[test]
    fn an_extension_never_turns_back_sharper_than_a_right_angle() {
        let sharp = extended_onto(&[p(-200_000, 0), p(0, 0)], &[], p(-200_000, 400_000), (-1, 1), 200_000, true);
        assert_eq!(sharp, None, "meeting the row at (200 µm, 0) would turn by 135°");
        let square = extended_onto(&[p(-200_000, 0), p(0, 0)], &[], p(100_000, 300_000), (0, 1), 100_000, true);
        assert_eq!(square, Some(vec![p(-200_000, 0), p(0, 0), p(100_000, 0), p(100_000, 300_000)]));
    }

    /// A last leg shorter than the pitch, twice `near_nm`, leaves the outer track no room to turn
    /// onto it, so the run is not extended there.
    #[test]
    fn an_extension_leaves_the_pitch_before_the_ends() {
        let short = extended_onto(&[p(-200_000, 0), p(0, 0)], &[], p(100_000, 150_000), (0, 1), 100_000, true);
        assert_eq!(short, None);
    }

    /// Tracks of these widths and no pairs, asking for one gap.
    fn uniform(widths_nm: &[i64], gap_nm: i64, widen_nm: i64, clearance_nm: i64) -> Wanted {
        let gaps = Gaps::new([gap_nm; 3], Vec::new(), Vec::new());
        Wanted { widths_nm: widths_nm.to_vec(), gaps, clearances_nm: [clearance_nm; 3], widen_nm }
    }

    /// Open ends 300 µm apart that go on downwards from around (10 mm, 5 mm).
    fn down() -> OpenPair {
        OpenPair {
            layer: Uuid::nil(),
            ends: [p(9_850_000, 5_000_000), p(10_150_000, 5_000_000)],
            onward: (0, 1),
            pitch_nm: 300_000,
            width_nm: 200_000,
        }
    }

    /// Flipped, from pads that lie one above the other.
    const APPROACH: Approach = Approach { near_nm: 150_000, lead_nm: 1_000_000, orthogonal: false, flipped: true, exit: (1, 0) };

    fn course(points: &[Point], orthogonal: bool) -> Vec<Point> {
        let (line, steps) = down().course(points, &[], Approach { orthogonal, ..APPROACH });
        assert!(steps.is_empty());
        line
    }

    /// Whatever the posture, the route arrives from above and bends only as often as it must.
    #[test]
    fn via_return_and_tiny_gap() {
        let row = down();
        assert!(row.straight_from(p(10_000_000, 4_000_000), (0., -1.)));
        assert!(!row.straight_from(p(10_000_000, 4_000_000), (1., 0.)));
        let group = OpenGroup { ends: vec![p(0, 0), p(200_006, 0)], joints: None, onward: (0, 1), width_nm: 200_000 };
        assert!(group.meet(&uniform(&[200_000; 2], 100, 6, 0)).unwrap().unwrap().gaps_nm[0] > 0);
    }
    #[test]
    fn a_route_arrives_in_line_with_the_open_tracks() {
        let end = p(10_000_000, 5_000_000);
        assert_eq!(course(&[p(2_000_000, 1_000_000)], true), [p(2_000_000, 1_000_000), p(10_000_000, 1_000_000), end]);
        assert_eq!(course(&[p(8_000_000, 1_000_000)], false), [p(8_000_000, 1_000_000), p(10_000_000, 3_000_000), end]);
        // With 45° corners a wide and low approach cannot end vertically with one bend.
        let line = course(&[p(2_000_000, 1_000_000)], false);
        assert_eq!(line[line.len() - 2..], [p(10_000_000, 4_000_000), end]);
        assert!(line.windows(2).all(|leg| octilinear(((leg[1].x_nm - leg[0].x_nm) as f64, (leg[1].y_nm - leg[0].y_nm) as f64), 0.).is_some()));
    }

    /// Past a join's stub that overshoots the open tracks' line, the route turns their way at once
    /// and steps sideways onto it halfway instead of turning back at an angle.
    #[test]
    fn a_route_past_the_line_steps_back_onto_it() {
        let fixed = [p(9_000_000, 2_000_000), p(10_400_000, 2_000_000)];
        let (line, steps) = down().course(&fixed, &[], APPROACH);
        assert_eq!(line, [fixed[0], fixed[1], p(10_400_000, 3_300_000), p(10_000_000, 5_000_000)]);
        assert_eq!(steps, [SidewaysStep { at: 2, early: true }]);
    }

    /// Not flipped, a route leaves pads straight and goes on from a vertex as it came, with a 45° leg
    /// between that and the line of the open tracks.
    #[test]
    fn a_route_runs_straight_out_before_it_turns() {
        let end = p(10_000_000, 5_000_000);
        let course = |points: &[Point], exit| down().course(points, &[], Approach { flipped: false, exit, ..APPROACH }).0;
        for (x, first) in [(4_000_000, 7_000_000), (16_000_000, 13_000_000)] {
            let pads = p(x, 1_000_000);
            assert_eq!(course(&[pads], (1, 0)), [pads, p(first, 1_000_000), p(10_000_000, 4_000_000), end]);
        }
        let above = p(9_000_000, 0);
        assert_eq!(course(&[above], (0, 1)), [above, p(9_000_000, 3_000_000), p(10_000_000, 4_000_000), end]);
        let fixed = [p(4_000_000, -1_000_000), p(4_000_000, 0), p(5_000_000, 0)];
        assert_eq!(course(&fixed, (0, 1))[3..], [p(6_000_000, 0), p(10_000_000, 4_000_000), end]);
        // Without room it turns at once.
        let near = p(9_500_000, 1_000_000);
        assert_eq!(course(&[near], (1, 0)), [near, p(10_000_000, 1_500_000), end]);
    }

    /// Fixed vertices stay put, while an unfixed start can move into line with the row.
    #[test]
    fn a_nearby_fixed_vertex_stays_put() {
        let end = p(10_000_000, 5_000_000);
        for last in [p(9_995_000, 1_000_000), p(9_995_000, 2_995_000)] {
            let fixed = [p(2_000_000, 1_000_000), last];
            let line = course(&fixed, true);
            assert!(line.starts_with(&fixed));
            assert_eq!(line.last(), Some(&end));
        }
        let fixed = [p(0, 0), p(0, 1)];
        assert!(down().matches_order(down().ends, &fixed));
        assert!(!down().matches_order([down().ends[1], down().ends[0]], &fixed));
        assert_eq!(course(&[p(10_005_000, 1_000_000)], false), [p(10_000_000, 1_000_000), end]);
        let straight = [p(9_995_000, 1_000_000), p(9_995_000, 2_000_000)];
        let (line, steps) = down().course(&straight, &[], Approach { flipped: false, ..APPROACH });
        assert_eq!((line, steps), (vec![straight[0], straight[1], end], vec![SidewaysStep { at: 1, early: true }]));
    }

    /// The distance between new tracks may differ by half the width of the old ones.
    #[test]
    fn only_tracks_about_as_far_apart_fit() {
        assert!(down().fits(300_000) && down().fits(400_000) && down().fits(200_000));
        assert!(!down().fits(401_000) && !down().fits(199_000));
    }

    /// New tracks run straight into ends that lie as they do, at the gap that lays them exactly there.
    /// Others spread to them, unless they would spread far, and arcs take no tracks that do not run
    /// straight on. Rounded bends meet three tracks at the clearance only where they lie wider apart.
    #[test]
    fn a_group_runs_straight_into_ends_like_its_own_or_spreads_to_them() {
        let group = OpenGroup { ends: vec![p(0, 0), p(800_000, 0), p(300_000, 0)], joints: Some(Vec::new()), onward: (0, 1), width_nm: 200_000 };
        let meeting = |gap_nm, ends, room_nm| Some(Ok(Meeting { gaps_nm: [gap_nm; 3], ends, room_nm }));
        let widths = [200_000, 400_000, 200_000];
        assert_eq!(group.middle(), p(400_000, 0));
        assert_eq!(group.meet(&uniform(&[200_000; 3], 100_000, 0, 100_000)), meeting(100_000, true, 100_000), "the middle track lies 100 µm off");
        let even = OpenGroup { ends: vec![p(0, 0), p(700_000, 0), p(300_000, 0)], ..group.clone() };
        assert_eq!(even.meet(&uniform(&widths, 100_000, 0, 100_000)), meeting(100_000, false, 0));
        assert_eq!(
            even.meet(&uniform(&widths, 100_010, 6, 90_000)),
            Some(Ok(Meeting { gaps_nm: [99_994, 100_010, 100_010], ends: false, room_nm: 0 })),
            "laid exactly where the old ones lie; the gaps of kinds that are not there stay as asked"
        );
        assert!(even.meet(&uniform(&widths, 100_000, 6, 100_000)).unwrap().is_err(), "rounded bends need 6 nm more");
        let pair = OpenGroup { ends: vec![p(0, 0), p(300_000, 0)], ..group.clone() };
        assert_eq!(pair.meet(&uniform(&[200_000; 2], 100_000, 6, 100_000)), meeting(100_000, false, 0), "two tracks can lie wider apart");
        assert_eq!(even.meet(&uniform(&widths, 200_000, 0, 100_000)), meeting(200_000, true, 100_000));
        assert_eq!(even.meet(&uniform(&[50_000; 3], 50_000, 0, 50_000)), None, "more than three times as wide");
        let arcs = OpenGroup { joints: None, ..even.clone() };
        assert_eq!(
            (arcs.meet(&uniform(&widths, 100_000, 0, 100_000)), arcs.meet(&uniform(&widths, 200_000, 0, 100_000))),
            (meeting(100_000, false, 0), None)
        );
        let uneven = OpenGroup { ends: vec![p(0, 0), p(700_000, 500_000), p(300_000, 0)], ..even };
        assert_eq!((uneven.middle(), uneven.meet(&uniform(&widths, 100_000, 0, 100_000))), (p(350_000, 500_000), meeting(100_000, true, 500_000)));
    }

    /// A half laid with one gap within pairs and another between them is met at both gaps, and ends
    /// laid with a single gap are joined with 45° legs. Another net's end within a pair is refused.
    #[test]
    fn pairs_meet_ends_at_both_gaps() {
        // Nets 0 and 2 are a pair, net 1 is single, nets 4 and 3 are a pair; 200 µm wide.
        let ends = [0, 800_000, 300_000, 1_600_000, 1_300_000].map(|x_nm| p(x_nm, 0)).to_vec();
        let group = OpenGroup { ends, joints: Some(Vec::new()), onward: (0, 1), width_nm: 200_000 };
        let partners = vec![Some(2), None, Some(0), Some(4), Some(3)];
        let pairs = |gap_nm, pair_gap_nm| Gaps::new([gap_nm, pair_gap_nm, 900_000], partners.clone(), Vec::new());
        let wanted = Wanted { gaps: pairs(300_000, 100_000), ..uniform(&[200_000; 5], 0, 0, 100_000) };
        let straight = |gap_nm, pair_gap_nm| Some(Ok(Meeting { gaps_nm: [gap_nm, pair_gap_nm, 900_000], ends: false, room_nm: 0 }));
        assert_eq!(group.meet(&wanted), straight(300_000, 100_000));
        assert_eq!(
            group.meet(&Wanted { gaps: pairs(300_100, 99_950), ..wanted.clone() }),
            straight(300_000, 100_000),
            "exactly where the old ones lie"
        );
        let rounded = Wanted { widen_nm: 6, clearances_nm: [90_000; 3], ..wanted.clone() };
        assert_eq!(group.meet(&rounded), straight(299_994, 99_994));
        let error = group.meet(&Wanted { widen_nm: 6, ..wanted.clone() }).unwrap().unwrap_err();
        assert!(error.starts_with("The two tracks of a pair here are 100000 nm apart"), "{error}");
        let joined = group.meet(&Wanted { gaps: pairs(300_000, 150_000), ..wanted.clone() }).unwrap().unwrap();
        assert!(joined.ends && joined.gaps_nm == [300_000, 150_000, 900_000], "{joined:?}");
        let apart = Gaps::new(wanted.gaps.asked_nm, vec![Some(1), Some(0), None, None, None], Vec::new());
        assert!(group.meet(&Wanted { gaps: apart, ..wanted }).unwrap().unwrap_err().contains("between the two of a differential pair"));
    }

    /// Ends laid with a wider gap around one net are met at both gaps. Tracks that their pads keep farther
    /// apart join the same ends by closing up to them, with the room that takes.
    #[test]
    fn wide_gaps_and_kept_spacing_meet_ends() {
        let ends = [0, 400_000, 1_200_000, 2_000_000].map(|x_nm| p(x_nm, 0)).to_vec();
        let group = OpenGroup { ends, joints: Some(Vec::new()), onward: (0, 1), width_nm: 200_000 };
        let gaps = Gaps::new([200_000, 200_000, 600_000], vec![None; 4], vec![false, false, true, false]);
        let wanted = Wanted { gaps, ..uniform(&[200_000; 4], 0, 0, 200_000) };
        let meeting = |ends, room_nm| Some(Ok(Meeting { gaps_nm: [200_000, 200_000, 600_000], ends, room_nm }));
        assert_eq!(group.meet(&wanted), meeting(false, 0));
        let kept = |pitch: f64| {
            let mut gaps = wanted.gaps.clone();
            gaps.keep_starts(&[0., pitch, 2. * pitch, 3. * pitch], &[200_000; 4]);
            Wanted { gaps, ..wanted.clone() }
        };
        assert_eq!(group.meet(&kept(300_000.)), meeting(false, 0), "pads closer together than the gaps change nothing");
        // Pads exactly as far apart as the ends change nothing either, also where the ends are arcs.
        let even = OpenGroup { ends: [0, 400_000, 800_000, 1_200_000].map(|x_nm| p(x_nm, 0)).to_vec(), joints: None, ..group.clone() };
        let all_tracks = |pitch: f64| {
            let mut wanted = kept(pitch);
            wanted.gaps.wide = Vec::new();
            wanted
        };
        assert_eq!(even.meet(&all_tracks(400_000.)), meeting(false, 0));
        assert_eq!(even.meet(&all_tracks(400_100.)), None, "pads farther apart need a fan, which an arc does not take");
        // The pads decide where the tracks lie, so ends much farther apart than the gap are met as well.
        let spread = OpenGroup { ends: [0, 1_000_000, 2_000_000, 3_000_000].map(|x_nm| p(x_nm, 0)).to_vec(), ..even.clone() };
        assert_eq!(spread.meet(&all_tracks(1_000_000.)), meeting(false, 0));
        assert_eq!(spread.meet(&all_tracks(900_000.)), None);
        // Rounded bends laid the old tracks a few nanometres farther apart than the pads. The gap makes up for it.
        let widened = OpenGroup { ends: [0, 1_000_006, 2_000_012, 3_000_018].map(|x_nm| p(x_nm, 0)).to_vec(), ..even.clone() };
        let gaps_nm = widened.meet(&all_tracks(1_000_000.)).unwrap().unwrap().gaps_nm;
        assert_eq!(gaps_nm[GapKind::Tracks as usize] + widened.width_nm, 1_000_006);
        assert_eq!(spread.meet(&Wanted { widen_nm: 6, ..all_tracks(1_000_000.) }), meeting(false, 0), "rounded bends keep the pads' distance");
        // Pads keep the tracks beside a pair as far from it as the gap it is laid with leaves, not the one
        // asked for: the old half has 100 µm in the pair, and 50 nm less is asked for.
        let half = OpenGroup { ends: [0, 1_350_000, 1_650_000, 3_000_000].map(|x_nm| p(x_nm, 0)).to_vec(), ..even.clone() };
        let mut gaps = Gaps::new([200_000, 99_950, 600_000], vec![None, Some(2), Some(1), None], Vec::new());
        gaps.keep_starts(&[0., 1_000_000., 2_000_000., 3_000_000.], &[200_000; 4]);
        let asked = Wanted { gaps, ..wanted.clone() };
        let laid = half.meet(&Wanted { clearances_nm: [100_000; 3], ..asked.clone() }).unwrap().unwrap();
        assert_eq!((laid.gaps_nm[GapKind::Pair as usize], laid.ends), (100_000, false));
        let gaps = asked.gaps.asking(laid.gaps_nm, &[200_000; 4]);
        assert_eq!([[0, 1], [1, 2], [2, 3]].map(|pair| gaps.pitch(pair, [200_000; 2], 0)), [1_350_000., 300_000., 1_350_000.]);
        // Lanes 1 mm apart reach 1.5 mm to either side, and the ends 1 mm.
        assert_eq!(group.meet(&kept(1_000_000.)), meeting(true, 500_000));
    }

    /// A second end of one net level with the group, but outside it, does not take the place of the
    /// one between its neighbours, although it lies nearer to the first net's end.
    #[test]
    fn a_group_takes_the_narrowest_ends() {
        let end = |x_nm| End { track: None, layer: Uuid::nil(), at: p(x_nm, 0), onward: (0, 1), width_nm: 250_000 };
        let levels = [vec![end(-400_000), end(450_000)], vec![end(900_000)]];
        let group = compact(&end(0), &levels).unwrap();
        assert_eq!(group.iter().map(|end| end.at.x_nm).collect::<Vec<_>>(), [0, 450_000, 900_000]);
        assert!(compact(&end(0), &[vec![end(450_000)], Vec::new()]).is_none(), "every net needs an end");
    }

    /// Ends that are not level meet at the one farther back.
    #[test]
    fn uneven_ends_meet_at_the_farther_one() {
        let uneven = OpenPair { ends: [p(9_850_000, 5_000_000), p(10_150_000, 5_100_000)], ..down() };
        assert_eq!(uneven.middle(), p(10_000_000, 5_100_000));
        let diagonal = OpenPair { ends: [p(0, 200_000), p(200_000, 0)], onward: (1, 1), ..down() };
        assert_eq!(diagonal.middle(), p(100_000, 100_000));
    }
}
