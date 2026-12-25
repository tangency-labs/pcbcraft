//! Strict 45° geometry for a connected Shove drag. An octilinear segment slides along its two
//! adjoining legs, and no changed track may gain a square or sharper corner.
use super::{Point, Uuid};
use crate::board::track::{Track, replacements::Replacement};
use std::collections::BTreeMap;

/// Span coordinates of one dragged octilinear segment: `s` runs along it from its start and `h`
/// across it. Both are whole numbers of `scale`-th lattice steps, so a diagonal span keeps
/// exact nanometre points while every 45° line stays at one `s` step per `h` step.
struct Frame {
    origin: Point,
    along: (i64, i64),
    across: (i64, i64),
    scale: i64,
}

impl Frame {
    /// The frame of `track`, or `None` when it has no length or is not octilinear.
    fn new(track: &Track) -> Option<Self> {
        let (dx, dy) = (track.end.x_nm - track.start.x_nm, track.end.y_nm - track.start.y_nm);
        if (dx, dy) == (0, 0) || dx != 0 && dy != 0 && dx.abs() != dy.abs() {
            return None;
        }
        let along = (dx.signum(), dy.signum());
        Some(Self { origin: track.start, along, across: (-along.1, along.0), scale: along.0 * along.0 + along.1 * along.1 })
    }

    /// Span coordinates of a board point.
    fn of(&self, p: Point) -> (i64, i64) {
        let (x, y) = (p.x_nm - self.origin.x_nm, p.y_nm - self.origin.y_nm);
        (x * self.along.0 + y * self.along.1, x * self.across.0 + y * self.across.1)
    }

    /// The board point at span coordinates `(s, h)`, or `None` off the nanometre lattice or
    /// outside the board coordinate range.
    fn point(&self, (s, h): (i64, i64)) -> Option<Point> {
        let x = s.checked_mul(self.along.0)?.checked_add(h.checked_mul(self.across.0)?)?;
        let y = s.checked_mul(self.along.1)?.checked_add(h.checked_mul(self.across.1)?)?;
        if x % self.scale != 0 || y % self.scale != 0 {
            return None;
        }
        let point = Point { x_nm: self.origin.x_nm.checked_add(x / self.scale)?, y_nm: self.origin.y_nm.checked_add(y / self.scale)? };
        crate::wire::valid_point(&point).then_some(point)
    }
}

/// One adjoining track seen from its joint with the dragged span.
struct Leg<'a> {
    track: &'a Track,
    /// The end that stays where it is.
    far: Point,
    /// One step from the joint toward `far`, in span coordinates. The `h` part is never zero;
    /// the `s` part is zero for a leg square to the span.
    step: (i64, i64),
    /// Steps from the joint to `far`.
    reach: i64,
}

/// The leg `source` forms at one end of the span, with that end's index. `None` when the
/// track is locked, touches both span ends or neither, or is not at 45° or 90° to the span.
fn leg<'a>(frame: &Frame, joints: [Point; 2], source: &'a Track) -> Option<(usize, Leg<'a>)> {
    let at = |p: Point| joints.iter().position(|joint| *joint == p);
    let (joint, far) = match (at(source.start), at(source.end)) {
        (Some(joint), None) => (joint, source.end),
        (None, Some(joint)) => (joint, source.start),
        _ => return None,
    };
    let (from, to) = (frame.of(joints[joint]), frame.of(far));
    let (ds, dh) = (to.0 - from.0, to.1 - from.1);
    if source.locked || dh == 0 || ds != 0 && ds.abs() != dh.abs() {
        return None;
    }
    Some((joint, Leg { track: source, far, step: (ds.signum(), dh.signum()), reach: dh.abs() }))
}

/// Source paths for dragging `primary` by `offset` with every bend kept at 45°.
///
/// Applies when both ends are free and each joins exactly one unlocked leg at 45° or 90°;
/// `None` otherwise, so the caller keeps its ordinary geometry. Only the part of `offset`
/// across the span moves it. Each end slides along its leg's line, so the span can shorten
/// until its two legs are one track width plus `clearance_nm` apart. Past that point the span
/// keeps that length and each closing leg gains a 45° pair: it leaves its line square to the
/// span, then turns back onto its own direction to meet the span end. The drag stops,
/// returning the last such shape, before a leg would shrink below that length or while a
/// 45° pair of that size does not fit. An empty list means nothing can move.
pub(super) fn paths(primary: &Track, neighbors: &[Track], anchors: [bool; 2], offset: (i64, i64), clearance_nm: i64) -> Option<Vec<Replacement>> {
    let frame = Frame::new(primary)?;
    let mut edits = super::segment::dragged_ends_with_anchors(primary, neighbors.iter(), offset, anchors).into_iter();
    let (_, start, end) = edits.next()?;
    if start == primary.start || end == primary.end {
        return None;
    }
    let joints = [primary.start, primary.end];
    let mut found = [None, None];
    for (id, _, _) in edits {
        let (joint, leg) = leg(&frame, joints, crate::board::track::drag_source(neighbors, id).ok()?)?;
        if found[joint].replace(leg).is_some() {
            return None;
        }
    }
    let [Some(first), Some(second)] = found else { return None };
    let legs = [first, second];
    let length = frame.of(primary.end).0;
    let joint_s = [0, length];
    // A diagonal span keeps whole nanometres only at even coordinates.
    let even = |value: i64| value - value % frame.scale;
    // The copper on either side of a short piece must keep its clearance, as the anchored
    // drag's middle span does. `min` is that length across the span; along a diagonal span the
    // same count of steps is shorter, so the span and a square drop use `min_span`.
    let min = (primary.width_nm.max(1) + clearance_nm.max(0) + 3) / 2 * 2;
    let min_span = min * frame.scale;
    let across = i128::from(offset.0) * i128::from(frame.across.0) + i128::from(offset.1) * i128::from(frame.across.1);
    let mut h = even(i64::try_from(across.clamp(-(1 << 40), 1 << 40)).ok()?);
    for leg in &legs {
        // Moving toward a leg's far end uses that leg up. Keep the shortest piece of it.
        let room = even((leg.reach - min).max(0));
        if h * leg.step.1 > room {
            h = room * leg.step.1;
        }
    }
    if h == 0 {
        return Some(Vec::new());
    }
    let slide = |travel: i64| [0, 1].map(|j: usize| joint_s[j] + travel * legs[j].step.1 * legs[j].step.0);
    let mut ends = slide(h);
    let closing = [ends[0] > 0, ends[1] < length];
    let closing_count = i64::from(closing[0]) + i64::from(closing[1]);
    let mut jogs = [None, None];
    if closing_count > 0 && ends[1] - ends[0] < min_span {
        let widening: i64 = (0..2).filter(|&j| !closing[j]).map(|j| (ends[j] - joint_s[j]).abs()).sum();
        // The farthest travel that still leaves the span its shortest length.
        let hold = even(((length + widening - min_span) / closing_count).clamp(0, h.abs()));
        let held = slide(hold * h.signum());
        // A 45° pair needs a leg that lengthens toward the span, room on its line to turn and
        // a square drop long enough to be a real segment.
        let fits = h.abs() - hold >= min_span && (0..2).all(|j| !closing[j] || h * legs[j].step.1 < 0 && min - hold <= legs[j].reach - min);
        if fits {
            for j in (0..2).filter(|&j| closing[j]) {
                let (step, turn) = (legs[j].step, min - hold);
                ends[j] = held[j];
                jogs[j] = Some([(joint_s[j] + turn * step.0, turn * step.1), (held[j] + min * step.0, h + min * step.1)]);
            }
        } else if hold == 0 {
            return Some(Vec::new());
        } else {
            (h, ends) = (hold * h.signum(), held);
        }
    }
    if ends[1] <= ends[0] {
        return None;
    }
    let span = [frame.point((ends[0], h))?, frame.point((ends[1], h))?];
    let mut out = vec![Replacement { track: primary.id, points: span.to_vec() }];
    for (j, leg) in legs.iter().enumerate() {
        let mut points = vec![leg.far];
        for corner in jogs[j].into_iter().flatten() {
            points.push(frame.point(corner)?);
        }
        points.push(span[j]);
        points.dedup();
        if points.len() < 2 {
            return None;
        }
        if leg.track.start != leg.far {
            points.reverse();
        }
        out.push(Replacement { track: leg.track.id, points });
    }
    Some(out)
}

/// Whether the copper leaving `at` toward `a` and toward `b` turns by 90° or more.
fn square(at: Point, a: Point, b: Point) -> bool {
    let (ax, ay) = (i128::from(a.x_nm) - i128::from(at.x_nm), i128::from(a.y_nm) - i128::from(at.y_nm));
    let (bx, by) = (i128::from(b.x_nm) - i128::from(at.x_nm), i128::from(b.y_nm) - i128::from(at.y_nm));
    (ax, ay) != (0, 0) && (bx, by) != (0, 0) && ax * bx + ay * by >= 0
}

/// Each end of a path with the point next to it.
fn stubs(points: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    let first = points.first().zip(points.get(1));
    let last = points.last().zip(points.len().checked_sub(2).and_then(|i| points.get(i)));
    first.into_iter().chain(last).map(|(at, inner)| (*at, *inner))
}

/// The first track of `changed`, by ID, that has more square or sharper corners after the edit
/// than before it.
///
/// `tracks` is the source board in ID order. Each row of `changed` is the full new path of one
/// source track; a later row for the same track replaces an earlier one. A track's corners are
/// the bends inside its path and the turns it makes with every other track on its layer that
/// ends exactly at one of its ends. A square corner that only moves is not new.
pub(in crate::board) fn gained_square_corner(tracks: &[Track], changed: &[Replacement]) -> Option<Uuid> {
    type Ends = BTreeMap<(Uuid, i64, i64), Vec<(Uuid, Point)>>;
    let paths: BTreeMap<Uuid, &[Point]> = changed.iter().map(|row| (row.track, row.points.as_slice())).collect();
    // Only ends at a point a changed track touches, before or after, can form its corners.
    let mut before: Ends = Ends::new();
    for track in tracks.iter().filter(|track| paths.contains_key(&track.id)) {
        for at in [track.start, track.end].into_iter().chain(paths.get(&track.id).into_iter().flat_map(|points| stubs(points).map(|(at, _)| at))) {
            before.entry((track.layer, at.x_nm, at.y_nm)).or_default();
        }
    }
    let mut after = before.clone();
    for track in tracks {
        let source = [track.start, track.end];
        let moved = paths.get(&track.id).copied().unwrap_or(&source[..]);
        for (ends, points) in [(&mut before, &source[..]), (&mut after, moved)] {
            for (at, inner) in stubs(points) {
                if let Some(joined) = ends.get_mut(&(track.layer, at.x_nm, at.y_nm)) {
                    joined.push((track.id, inner));
                }
            }
        }
    }
    let corners = |ends: &Ends, track: &Track, points: &[Point]| {
        let inside = points.windows(3).filter(|bend| square(bend[1], bend[0], bend[2])).count();
        let joined: usize = stubs(points)
            .map(|(at, inner)| {
                let others = ends.get(&(track.layer, at.x_nm, at.y_nm)).map_or(&[][..], Vec::as_slice);
                others.iter().filter(|(other, toward)| *other != track.id && square(at, inner, *toward)).count()
            })
            .sum();
        inside + joined
    };
    paths.iter().find_map(|(id, points)| {
        let track = tracks.binary_search_by_key(id, |track| track.id).ok().map(|index| &tracks[index])?;
        (corners(&after, track, points) > corners(&before, track, &[track.start, track.end])).then_some(*id)
    })
}

#[cfg(test)]
mod tests;
