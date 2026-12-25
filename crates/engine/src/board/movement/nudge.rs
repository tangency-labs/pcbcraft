use super::{BTreeMap, BTreeSet, CommandError, MovePlan, Point, Project, Uuid, dragged_ends, invalid};
use crate::board::{
    route::{Posture, elbow},
    track::{Track, Via, replacements::Replacement},
};
use geo_index::rtree::{RTree, RTreeBuilder, RTreeIndex, sort::HilbertSort};
use std::sync::Arc;

/// A copper capsule fits in its centerline envelope expanded by its own radius. Including both
/// radii admits every pair that can touch, including exact tangencies and odd-nanometre widths.
fn copper_bounds(track: &Track) -> [f64; 4] {
    let (a, b) = (track.start, track.end);
    let radius = track.width_nm as f64 / 2.;
    [a.x_nm.min(b.x_nm) as f64 - radius, a.y_nm.min(b.y_nm) as f64 - radius, a.x_nm.max(b.x_nm) as f64 + radius, a.y_nm.max(b.y_nm) as f64 + radius]
}

/// Immutable source geometry: one packed index of the unselected tracks, built once per plan or
/// gesture and never rebuilt as the candidate moves. It holds positions into the source track
/// list, so the same index serves every query against that list.
pub(super) struct StationaryTracks {
    indices: Vec<usize>,
    tree: Option<RTree<f64>>,
}

impl std::fmt::Debug for StationaryTracks {
    /// Report the indexed count, not the packed tree.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StationaryTracks").field("indexed", &self.indices.len()).finish()
    }
}

impl StationaryTracks {
    /// Index the tracks outside `selected`; empty when nothing is selected. Refuses more
    /// stationary tracks than the index can address.
    pub(super) fn new(tracks: &[Track], selected: &BTreeSet<Uuid>) -> Result<Self, CommandError> {
        if selected.is_empty() {
            return Ok(Self { indices: Vec::new(), tree: None });
        }
        let indices: Vec<_> = tracks.iter().enumerate().filter(|(_, t)| !selected.contains(&t.id)).map(|(i, _)| i).collect();
        let count = u32::try_from(indices.len()).map_err(|_| invalid("Too many stationary tracks to nudge this selection."))?;
        let tree = (count != 0).then(|| {
            let mut builder = RTreeBuilder::<f64>::new(count);
            for &i in &indices {
                let [x_min, y_min, x_max, y_max] = copper_bounds(&tracks[i]);
                builder.add(x_min, y_min, x_max, y_max);
            }
            #[cfg(test)]
            tests::record_index_build(indices.len());
            builder.finish::<HilbertSort>()
        });
        Ok(Self { indices, tree })
    }

    /// Stationary tracks of `tracks` (the list the index was built from) whose copper bounds
    /// meet `dragged`'s, in source order.
    fn candidates<'a>(&'a self, tracks: &'a [Track], dragged: &Track) -> impl Iterator<Item = &'a Track> + 'a {
        let [x_min, y_min, x_max, y_max] = copper_bounds(dragged);
        let mut hits = self.tree.as_ref().map_or_else(Vec::new, |tree| tree.search(x_min, y_min, x_max, y_max));
        // Keep source order; dragged_ends still makes the exact layer and geometry decisions.
        hits.sort_unstable();
        #[cfg(test)]
        tests::record_query(hits.len());
        hits.into_iter().map(move |i| &tracks[self.indices[i as usize]])
    }
}

/// The track context a contact-preserving copper move preview needs, captured once per gesture:
/// each selected track with the stationary tracks near it, and the stationary tracks that end on
/// a selected via. Each frame then costs the local neighbours, not a scan of the board.
#[derive(Clone, Debug, Default)]
pub struct ContactPreview {
    legs: Vec<(Track, Vec<Track>)>,
    attached: Vec<Track>,
    /// The selected vias, by position.
    anchors: BTreeMap<(i64, i64), Vec<Via>>,
}

impl ContactPreview {
    /// Capture the context for moving `selected` tracks and vias. `None` when no unselected track
    /// ends exactly on a selected via's centre: the move is then rigid and needs no preview.
    pub fn capture(tracks: &[Track], vias: &[Via], selected: &BTreeSet<Uuid>) -> Result<Option<Self>, CommandError> {
        let mut anchors: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for via in vias.iter().filter(|via| selected.contains(&via.id)) {
            anchors.entry((via.at.x_nm, via.at.y_nm)).or_default().push(via.clone());
        }
        let on_anchor = |track: &&Track| [track.start, track.end].into_iter().any(|end| anchored(&anchors, end, track.layer));
        let attached: Vec<Track> = tracks.iter().filter(|track| !selected.contains(&track.id)).filter(on_anchor).cloned().collect();
        if attached.is_empty() {
            return Ok(None);
        }
        let stationary = StationaryTracks::new(tracks, selected)?;
        let legs = tracks
            .iter()
            .filter(|track| selected.contains(&track.id))
            .map(|track| (track.clone(), stationary.candidates(tracks, track).filter(|other| other.layer == track.layer).cloned().collect()))
            .collect();
        Ok(Some(Self { legs, attached, anchors }))
    }

    /// Track ends the move by `offset` draws, keyed by track, matching `pcb.move_items` with
    /// `preserve_contacts`: each selected track moves through [`dragged_ends`], so unselected
    /// neighbours touching it follow (and a held end pivots), and unselected track ends on a moved
    /// via follow the via. The first change proposed for an end wins, as agreeing junctions merge
    /// in the command. Locks, detachment and shorts are left to the command.
    pub fn ends(&self, offset: (i64, i64)) -> BTreeMap<Uuid, [Point; 2]> {
        let originals: BTreeMap<Uuid, [Point; 2]> = self
            .legs
            .iter()
            .flat_map(|(track, near)| std::iter::once(track).chain(near))
            .chain(&self.attached)
            .map(|track| (track.id, [track.start, track.end]))
            .collect();
        let mut out = BTreeMap::new();
        let mut propose = |id: Uuid, ends: [Point; 2]| {
            let Some(original) = originals.get(&id) else { return };
            let entry = out.entry(id).or_insert(*original);
            for index in 0..2 {
                if entry[index] == original[index] {
                    entry[index] = ends[index];
                }
            }
        };
        for (dragged, near) in &self.legs {
            for (id, start, end) in dragged_ends(dragged, near.iter(), offset) {
                propose(id, [start, end]);
            }
        }
        let shift = |point: Point, layer: Uuid| match anchored(&self.anchors, point, layer) {
            true => Point { x_nm: point.x_nm.saturating_add(offset.0), y_nm: point.y_nm.saturating_add(offset.1) },
            false => point,
        };
        for track in &self.attached {
            let ends = [shift(track.start, track.layer), shift(track.end, track.layer)];
            if ends != [track.start, track.end] {
                propose(track.id, ends);
            }
        }
        out
    }
}

/// Whether one of the vias `anchors` lists at `point` has copper on `layer`.
fn anchored(anchors: &BTreeMap<(i64, i64), Vec<Via>>, point: Point, layer: Uuid) -> bool {
    anchors.get(&(point.x_nm, point.y_nm)).is_some_and(|vias| vias.iter().any(|via| via.reaches(layer)))
}

/// Merge constraints from different moving objects without choosing an arbitrary winner at a junction.
fn merge(merged: &mut Point, original: Point, proposal: Point) -> Result<(), CommandError> {
    if proposal != original {
        if *merged != original && *merged != proposal {
            return Err(invalid("This move asks a copper junction to follow in two different ways."));
        }
        *merged = proposal;
    }
    Ok(())
}

/// Geometry captured at pickup for dragging a connected set of track segments.
#[derive(Clone, Debug)]
pub struct TrackDrag {
    members: Vec<(Track, Vec<Track>, [bool; 2])>,
    corners: Vec<SlideCorner>,
    clearance_nm: i64,
    strict_45: bool,
}

#[derive(Clone, Debug)]
struct SlideCorner {
    joint: Point,
    run: Point,
    other: Point,
    ends: [(Uuid, bool); 2],
}

impl TrackDrag {
    /// Choose strict 45° geometry for this gesture. When set, a single octilinear segment
    /// between two free legs slides along them and never squares a corner; see [`Self::paths_at`].
    /// Off by default, which keeps the ordinary drag geometry.
    pub fn with_strict_45(mut self, strict: bool) -> Self {
        self.strict_45 = strict;
        self
    }

    /// Whether this gesture asked for strict 45° geometry.
    pub fn strict_45(&self) -> bool {
        self.strict_45
    }

    /// The narrowest selected track bounds Stop's probe spacing.
    pub(in crate::board) fn minimum_width_nm(&self) -> i64 {
        self.members.iter().map(|(track, _, _)| track.width_nm).min().unwrap_or(1)
    }

    /// A lone unanchored track without neighbors moves by pure translation at every offset.
    pub(in crate::board) fn isolated_track(&self) -> Option<&Track> {
        match self.members.as_slice() {
            [(track, neighbors, [false, false])] if neighbors.is_empty() && !track.locked => Some(track),
            _ => None,
        }
    }

    /// Return source-owned paths for the current drag. An octilinear segment can slide
    /// at ordinary corners or insert returns to its fixed contacts while keeping the
    /// translated pickup on its span. Compound selections retain their endpoint motion
    /// and can add a return on an unselected octilinear boundary leg.
    /// A landing outside the board coordinate range is rejected.
    /// With strict 45° geometry, a single octilinear segment between two free legs follows
    /// only the pointer's movement across it: its ends slide along the legs, a closing span
    /// keeps one track width between 45° pairs, and the shape stops changing before a leg is
    /// used up. Other selections keep the geometry above.
    pub fn paths_at(&self, offset: (i64, i64), slide: bool, pickup: Point) -> Result<Vec<Replacement>, CommandError> {
        if offset == (0, 0) {
            return Ok(Vec::new());
        }
        if self.strict_45
            && let [(primary, neighbors, anchors)] = self.members.as_slice()
            && let Some(paths) = super::strict::paths(primary, neighbors, *anchors, offset, self.clearance_nm)
        {
            return Ok(paths);
        }
        if let [(track, _, [true, true])] = self.members.as_slice() {
            return Ok(anchored_path(track, offset, pickup, self.clearance_nm)?
                .map(|points| Replacement { track: track.id, points })
                .into_iter()
                .collect());
        }
        if let [(primary, neighbors, anchors)] = self.members.as_slice()
            && Posture::Diagonal.allows(primary.start, primary.end)
            && let Some(paths) = local_drag(primary, neighbors, *anchors, offset, pickup)?
        {
            return Ok(paths);
        }
        let ends = if slide { self.slide(offset)? } else { self.at(offset)? };
        if !ends.iter().all(|(_, start, end)| [start, end].into_iter().all(crate::wire::valid_point)) {
            return Err(invalid("This drag cannot keep the track ends within the board coordinate range."));
        }
        if self.members.len() > 1 && ends.iter().any(|&(_, start, end)| !Posture::Diagonal.allows(start, end)) {
            return Ok(self.group_paths(ends));
        }
        Ok(ends.into_iter().map(|(track, start, end)| Replacement { track, points: vec![start, end] }).collect())
    }

    /// Preserve the selected run and any shared/interior joints. Only reshape a
    /// boundary leg when its single moved end follows an exact selected endpoint.
    fn group_paths(&self, ends: Vec<(Uuid, Point, Point)>) -> Vec<Replacement> {
        // `at` and `slide` emit selected tracks first and in capture order.
        let mut boundary = BTreeMap::new();
        for ((source, neighbors, _), &(_, start, end)) in self.members.iter().zip(&ends) {
            if !Posture::Diagonal.allows(source.start, source.end) || !Posture::Diagonal.allows(start, end) {
                continue;
            }
            for follower in neighbors {
                if follower.locked || !Posture::Diagonal.allows(follower.start, follower.end) {
                    continue;
                }
                let joint = match (source.start, source.end) {
                    (a, _) if [follower.start, follower.end].contains(&a) => (a, start, end),
                    (_, b) if [follower.start, follower.end].contains(&b) => (b, end, start),
                    _ => continue,
                };
                boundary.entry(follower.id).and_modify(|entry| *entry = None).or_insert(Some((follower, joint)));
            }
        }
        ends.into_iter()
            .map(|(track, start, end)| {
                let mut points = vec![start, end];
                if !Posture::Diagonal.allows(start, end)
                    && start != end
                    && let Some(Some((source, (original, moved, onward)))) = boundary.get(&track)
                {
                    if *original == source.start && *moved == start && source.end == end {
                        points = drag_return(end, start, *original, *onward, true);
                        points.reverse();
                    } else if *original == source.end && *moved == end && source.start == start {
                        points = drag_return(start, end, *original, *onward, true);
                    }
                }
                Replacement { track, points }
            })
            .collect()
    }

    /// Keep the grabbed segment first so the shove solver uses its direction.
    /// A fixed copper contact on one selected endpoint anchors its entire same-layer joint.
    pub fn capture(view: crate::board::view::BoardView<'_>, selected: &BTreeSet<Uuid>, grabbed: Uuid) -> Result<Self, CommandError> {
        let tracks = view.tracks();
        let lands: Vec<_> = crate::board::track::lands(view).into_iter().map(|land| (land.contour(), land.layers)).collect();
        let stationary = StationaryTracks::new(tracks, selected)?;
        let mut members: Vec<_> = tracks
            .iter()
            .filter(|t| selected.contains(&t.id))
            .map(|t| {
                let mut neighbors: Vec<_> = stationary.candidates(tracks, t).filter(|other| other.layer == t.layer).cloned().collect();
                neighbors.sort_unstable_by_key(|other| other.id);
                let anchors = [t.start, t.end].map(|end| {
                    lands.iter().any(|(shape, layers)| layers.contains(&t.layer) && shape.overlaps_segment(end, end, t.width_nm as f64 / 2.))
                        || view.vias().iter().filter(|via| via.reaches(t.layer)).any(|via| {
                            let dx = i128::from(via.at.x_nm) - i128::from(end.x_nm);
                            let dy = i128::from(via.at.y_nm) - i128::from(end.y_nm);
                            4 * (dx * dx + dy * dy) <= i128::from(via.diameter_nm + t.width_nm).pow(2)
                        })
                });
                (t.clone(), neighbors, anchors)
            })
            .collect();
        let index = members.iter().position(|(t, _, _)| t.id == grabbed).ok_or_else(|| invalid("Unknown dragged track."))?;
        members.swap(0, index);
        let joint_key = |layer, p: Point| (layer, p.x_nm, p.y_nm);
        let mut joints = BTreeMap::<_, (usize, bool)>::new();
        for (track, _, anchors) in &members {
            for (point, anchored) in [track.start, track.end].into_iter().zip(anchors) {
                let (count, fixed) = joints.entry(joint_key(track.layer, point)).or_default();
                *count += 1;
                *fixed |= *anchored;
            }
        }
        for (track, neighbors, _) in &members {
            for point in [track.start, track.end] {
                let (count, fixed) = joints.entry(joint_key(track.layer, point)).or_default();
                if *count > 1 && !*fixed {
                    *fixed = super::segment::end_held_by(track, point, neighbors.iter());
                }
            }
        }
        let mut corners = Vec::new();
        for (track, neighbors, anchored) in &mut members {
            *anchored = [track.start, track.end].map(|point| joints[&joint_key(track.layer, point)].1);
            if anchored.contains(&true) {
                continue;
            }
            for (end, joint, run) in [(false, track.start, track.end), (true, track.end, track.start)] {
                if joints[&joint_key(track.layer, joint)].0 != 1 {
                    continue;
                }
                let mut attached = neighbors.iter().filter(|n| n.start == joint || n.end == joint);
                let Some(neighbor) = attached.next() else { continue };
                if attached.next().is_some() {
                    continue;
                }
                let other = if neighbor.start == joint { neighbor.end } else { neighbor.start };
                if slide_joint(joint, run, other, (0, 0)).is_none() {
                    continue;
                }
                corners.push(SlideCorner { joint, run, other, ends: [(track.id, end), (neighbor.id, neighbor.end == joint)] });
            }
        }
        Ok(Self { members, corners, clearance_nm: view.effective_rules().values.clearance_nm, strict_45: false })
    }

    /// Both sides of the selected run have stationary legs that can preserve
    /// their direction while the selected copper slides.
    pub fn has_sliding_corners(&self) -> bool {
        self.corners.len() >= 2
    }

    /// Slide a connected run in a crowded channel by keeping the adjoining
    /// straight legs on their original lines. Ordinary endpoint motion still
    /// applies to anchored ends, near-parallel junctions and overflowing intersections.
    pub fn slide(&self, offset: (i64, i64)) -> Result<Vec<(Uuid, Point, Point)>, CommandError> {
        let mut ends = self.at(offset)?;
        let indices: BTreeMap<_, _> = ends.iter().enumerate().map(|(i, t)| (t.0, i)).collect();
        for corner in &self.corners {
            let Some(expected) = checked_shift(corner.joint, offset) else { continue };
            let Some(point) = slide_joint(corner.joint, corner.run, corner.other, offset) else { continue };
            let [(track, at_end), (neighbor, other_end)] = corner.ends;
            let (Some(&i), Some(&j)) = (indices.get(&track), indices.get(&neighbor)) else { continue };
            if (if at_end { ends[i].2 } else { ends[i].1 }) != expected || (if other_end { ends[j].2 } else { ends[j].1 }) != expected {
                continue;
            }
            if at_end {
                ends[i].2 = point
            } else {
                ends[i].1 = point
            }
            if other_end { ends[j].2 = point } else { ends[j].1 = point }
        }
        Ok(ends)
    }

    /// Combine each selected segment's motion with its unselected boundary legs.
    pub fn at(&self, offset: (i64, i64)) -> Result<Vec<(Uuid, Point, Point)>, CommandError> {
        let mut selected = Vec::new();
        let mut followers = BTreeMap::new();
        for (track, neighbors, anchors) in &self.members {
            let mut edits = super::segment::dragged_ends_with_anchors(track, neighbors.iter(), offset, *anchors).into_iter();
            let primary = edits.next().ok_or_else(|| invalid("Both ends of this segment are anchored."))?;
            selected.push(primary);
            for (id, start, end) in edits {
                let source = crate::board::track::drag_source(neighbors, id)?;
                let ends = followers.entry(id).or_insert((source.start, source.end));
                merge(&mut ends.0, source.start, start)?;
                merge(&mut ends.1, source.end, end)?;
            }
        }
        selected.extend(followers.into_iter().map(|(id, (start, end))| (id, start, end)));
        Ok(selected)
    }
}

/// Reshape a single octilinear run and its exact endpoint joints. The straight
/// endpoint-motion path remains the fallback for branches touching its interior.
/// Oblique followers retain their authored bearing at the fixed end.
fn local_drag(
    primary: &Track,
    neighbors: &[Track],
    anchors: [bool; 2],
    offset: (i64, i64),
    pickup: Point,
) -> Result<Option<Vec<Replacement>>, CommandError> {
    let mut edits = super::segment::dragged_ends_with_anchors(primary, neighbors.iter(), offset, anchors).into_iter();
    let Some((_, start, end)) = edits.next() else { return Ok(None) };
    let original = [primary.start, primary.end];
    let mut moved = [start, end];
    let fixed = [start == original[0], end == original[1]];
    let mut legs = Vec::new();
    let mut incidence = [0; 2];
    for (id, start, end) in edits {
        let source = crate::board::track::drag_source(neighbors, id)?;
        let Some((joint, far, reverse)) = endpoint_follower(original, source, start, end) else { return Ok(None) };
        if source.locked {
            return Ok(None);
        }
        incidence[joint] += 1;
        legs.push((id, joint, far, reverse));
    }
    let (station, _) = super::segment::track_projection(pickup, primary);
    let direction = ((original[1].x_nm - original[0].x_nm).signum(), (original[1].y_nm - original[0].y_nm).signum());
    let length = (original[1].x_nm - original[0].x_nm).abs().max((original[1].y_nm - original[0].y_nm).abs());
    let walked = (station * length as f64).round() as i64;
    let shifted = |at: Point| Point { x_nm: at.x_nm.saturating_add(offset.0), y_nm: at.y_nm.saturating_add(offset.1) };
    let span_at = |steps: i64| shifted(Point { x_nm: original[0].x_nm + steps * direction.0, y_nm: original[0].y_nm + steps * direction.1 });
    let picked = span_at(walked);
    let within = |a: Point, b: Point, c: Point| {
        let dot = |from: Point, to: Point| (to.x_nm - from.x_nm) * direction.0 + (to.y_nm - from.y_nm) * direction.1;
        dot(a, c) >= 0 && dot(c, b) >= 0
    };
    if ![picked, start, end].iter().all(crate::wire::valid_point) {
        return Err(invalid("This drag cannot keep the pickup and track ends within the board coordinate range."));
    }
    for &(_, joint, far, _) in &legs {
        if incidence[joint] != 1 {
            continue;
        }
        if let Some(point) = slide_joint(original[joint], original[1 - joint], far, offset)
            && crate::wire::valid_point(&point)
            && on_drag_line(original[joint], far, point)
            && on_drag_line(span_at(0), span_at(length), point)
        {
            let mut clipped = moved;
            clipped[joint] = point;
            if within(if fixed[0] { picked } else { clipped[0] }, if fixed[1] { picked } else { clipped[1] }, picked) {
                moved = clipped;
            }
        }
    }
    let mut span = moved;
    let lead = offset.0.unsigned_abs().max(offset.1.unsigned_abs()).min(length as u64) as i64;
    if fixed[0] {
        span[0] = span_at(lead.min(walked));
    }
    if fixed[1] {
        span[1] = span_at(length - lead.min(length - walked));
    }
    let mut points = drag_return(original[0], span[0], original[1], span[1], fixed[0]);
    let return_path = drag_return(original[1], span[1], original[0], span[0], fixed[1]);
    points.extend(return_path.into_iter().rev());
    points.dedup();
    if points.len() < 2 || !points.iter().all(crate::wire::valid_point) {
        return Ok(None);
    }
    let mut paths = vec![Replacement { track: primary.id, points }];
    for (track, joint, far, reverse) in legs {
        let old_joint = original[joint];
        let new_joint = moved[joint];
        let mut points = if Posture::Diagonal.allows(far, old_joint) {
            drag_return(far, new_joint, old_joint, span[1 - joint], true)
        } else if on_drag_line(far, old_joint, new_joint) && (old_joint.x_nm - far.x_nm).signum() == (new_joint.x_nm - far.x_nm).signum() {
            vec![far, new_joint]
        } else {
            oblique_return(far, old_joint, new_joint, span[1 - joint])
        };
        if points.len() < 2 {
            return Ok(None);
        }
        if !reverse {
            points.reverse();
        }
        paths.push(Replacement { track, points });
    }
    Ok(Some(paths))
}

/// Test exact centerline alignment. Rounding a fractional intersection must
/// never change the bearing of the original stationary or translated line.
fn on_drag_line(a: Point, b: Point, p: Point) -> bool {
    i128::from(b.x_nm - a.x_nm) * i128::from(p.y_nm - a.y_nm) == i128::from(b.y_nm - a.y_nm) * i128::from(p.x_nm - a.x_nm)
}

/// Retain a positive length of intentional oblique copper on its original
/// lattice line, leaving room for the connector to meet the translated run.
fn oblique_return(far: Point, old_joint: Point, joint: Point, onward: Point) -> Vec<Point> {
    let (dx, dy) = (old_joint.x_nm - far.x_nm, old_joint.y_nm - far.y_nm);
    let (mut stations, mut remainder) = (dx.abs(), dy.abs());
    while remainder != 0 {
        (stations, remainder) = (remainder, stations % remainder);
    }
    let (x_step, y_step) = (dx / stations, dy / stations);
    let stride = x_step.abs().max(y_step.abs());
    let movement = (joint.x_nm - old_joint.x_nm).abs().max((joint.y_nm - old_joint.y_nm).abs());
    // Trimming twice the changed offset reserves space to turn back toward the
    // pickup without replacing the remote oblique leg with a snapped one.
    let trim = ((2 * movement + stride - 1) / stride).min(stations - 1);
    let corner = Point { x_nm: old_joint.x_nm - trim * x_step, y_nm: old_joint.y_nm - trim * y_step };
    let mut points = vec![far];
    points.extend(drag_return(corner, joint, old_joint, onward, true));
    points
}

/// Identify a follower whose far station stays fixed and whose moved end
/// coincides with an endpoint of the picked segment.
fn endpoint_follower(original: [Point; 2], source: &Track, start: Point, end: Point) -> Option<(usize, Point, bool)> {
    if source.start != start && source.end == end {
        original.iter().position(|&point| point == source.start).map(|joint| (joint, end, false))
    } else if source.end != end && source.start == start {
        original.iter().position(|&point| point == source.end).map(|joint| (joint, start, true))
    } else {
        None
    }
}

/// Prefer the elbow that continues the old line at its fixed end, provided
/// it meets the dragged span without an acute reversal.
fn drag_return(fixed: Point, joint: Point, original: Point, onward: Point, anchored: bool) -> Vec<Point> {
    if !anchored {
        return vec![joint];
    }
    let direction = |from: Point, to: Point| ((to.x_nm - from.x_nm).signum(), (to.y_nm - from.y_nm).signum());
    let (x, y) = direction(fixed, original);
    let preferred = elbow(fixed, joint, Posture::Diagonal, x != 0 && y != 0);
    let alternate = elbow(fixed, joint, Posture::Diagonal, x == 0 || y == 0);
    let score = |points: &[Point]| {
        if points.len() < 2 {
            return (true, 0);
        }
        let (u, v) = direction(points[points.len() - 2], joint);
        let (a, b) = direction(joint, onward);
        let (first_x, first_y) = direction(fixed, points[1]);
        (u * a + v * b >= 0, x * first_x + y * first_y)
    };
    if score(&alternate) > score(&preferred) { alternate } else { preferred }
}

/// An anchored track uses the normal component of pointer movement. Connect the offset
/// span with approximately 45-degree returns while reserving its middle on short runs.
fn anchored_path(track: &Track, (x, y): (i64, i64), pickup: Point, clearance_nm: i64) -> Result<Option<Vec<Point>>, CommandError> {
    let dx = (track.end.x_nm - track.start.x_nm) as f64;
    let dy = (track.end.y_nm - track.start.y_nm) as f64;
    let length = dx.hypot(dy);
    let (u, v) = (dx / length, dy / length);
    let normal = y as f64 * u - x as f64 * v;
    let (nx, ny) = ((-normal * v).round() as i64, (normal * u).round() as i64);
    if (nx, ny) == (0, 0) {
        return Ok(None);
    }
    let diagonal = dx.abs() == dy.abs();
    let corner_offset = length / 2.;
    if diagonal && (normal.abs() - corner_offset).abs() <= 0.5 {
        let corner = if (dx * dy).signum() == normal.signum() {
            Point { x_nm: track.start.x_nm, y_nm: track.end.y_nm }
        } else {
            Point { x_nm: track.end.x_nm, y_nm: track.start.y_nm }
        };
        return Ok(Some(vec![track.start, corner, track.end]));
    }
    let span = (track.width_nm + clearance_nm + 2) as f64;
    let lead =
        if diagonal { normal.abs().min((length - normal.abs()).max(0.)) } else { normal.abs().min(length / 3.).min((length - span).max(0.) / 2.) };
    let (mut station, _) = super::segment::track_projection(pickup, track);
    if diagonal {
        // Both returns meet at the corner regardless of pickup. Fade the
        // off-center bias as they approach that shared point.
        station = 0.5 + (station - 0.5) * (1. - normal.abs() / corner_offset).max(0.);
    }
    let translated = |anchor: Point, along: f64| Point {
        x_nm: anchor.x_nm.saturating_add((u * along).round() as i64).saturating_add(nx),
        y_nm: anchor.y_nm.saturating_add((v * along).round() as i64).saturating_add(ny),
    };
    let front = translated(track.start, lead.min(length * station));
    let back = translated(track.end, -lead.min(length * (1. - station)));
    if ![front, back].iter().all(crate::wire::valid_point) {
        return Err(invalid("This offset cannot keep a bounded middle span between the fixed track ends."));
    }
    let mut points = if Posture::Diagonal.allows(track.start, track.end) {
        let mut points = elbow(track.start, front, Posture::Diagonal, false);
        points.extend(elbow(back, track.end, Posture::Diagonal, true));
        points
    } else {
        vec![track.start, front, back, track.end]
    };
    points.dedup();
    if points.iter().any(|p| !crate::wire::valid_point(p)) || points.windows(2).any(|leg| leg[0] == leg[1]) {
        return Err(invalid("This offset cannot keep a bounded middle span between the fixed track ends."));
    }
    Ok(Some(points))
}

/// Translate a point only when both coordinates remain representable.
fn checked_shift(point: Point, (x, y): (i64, i64)) -> Option<Point> {
    Some(Point { x_nm: point.x_nm.checked_add(x)?, y_nm: point.y_nm.checked_add(y)? })
}

/// Intersect the offset run with the original adjoining line. Refuse nearly
/// parallel lines, intersections past the adjoining end and overflowing coordinates.
fn slide_joint(joint: Point, run: Point, neighbor: Point, offset: (i64, i64)) -> Option<Point> {
    let direction = ((run.x_nm - joint.x_nm) as f64, (run.y_nm - joint.y_nm) as f64);
    let side = ((neighbor.x_nm - joint.x_nm) as f64, (neighbor.y_nm - joint.y_nm) as f64);
    let cross = |a: (f64, f64), b: (f64, f64)| a.0 * b.1 - a.1 * b.0;
    let det = cross(side, direction);
    if det.abs() < 0.5 * direction.0.hypot(direction.1) * side.0.hypot(side.1) || det == 0. {
        return None;
    }
    let along = cross((offset.0 as f64, offset.1 as f64), direction) / det;
    if along >= 1. {
        return None;
    }
    let x = i64::try_from((along * side.0).round() as i128).ok()?;
    let y = i64::try_from((along * side.1).round() as i128).ok()?;
    checked_shift(joint, (x, y))
}

impl MovePlan {
    /// The plan's stationary-track index over the source `tracks`, built on first use and kept
    /// for every later preview or command of this plan.
    fn stationary(&self, tracks: &[Track]) -> Result<&StationaryTracks, CommandError> {
        self.stationary.get_or_init(|| StationaryTracks::new(tracks, &self.items.tracks).map_err(|error| error.to_string())).as_ref().map_err(invalid)
    }

    /// Adapt the normal move candidate using the same straight-track drag as D. Selected neighbors
    /// move together rather than following one another. Unselected endpoints merge proposals from
    /// tracks, carried pads, and vias with an explicit coincident endpoint. A selected leg held at
    /// both ends refuses the entire step; one held end pivots, as with D. The caller validates
    /// locks and all initial direct copper contacts on the resulting candidate.
    pub(super) fn reshape_tracks(&self, next: &mut Project, delta: Point) -> Result<BTreeSet<Uuid>, CommandError> {
        if self.items.tracks.is_empty() && self.items.vias.is_empty() {
            return Ok(BTreeSet::new());
        }
        let view = self.source.board_view(self.target).ok_or_else(|| invalid("Board is unavailable."))?;
        let tracks = view.tracks();
        let ends: BTreeMap<_, _> = tracks.iter().enumerate().map(|(i, track)| (track.id, i)).collect();
        let stationary = self.stationary(tracks)?;
        let board = Arc::make_mut(&mut next.board);
        for dragged in tracks.iter().filter(|t| self.items.tracks.contains(&t.id)) {
            let edits = dragged_ends(dragged, stationary.candidates(tracks, dragged), (delta.x_nm, delta.y_nm));
            if edits.is_empty() {
                // Both ends meet the middle of unselected copper. Refuse the whole step rather than
                // leave this leg behind while the rest of the selection moves.
                return Err(invalid("A selected track is held at both ends by other copper and cannot move. Select the copper holding it too."));
            }
            for (id, start, end) in edits {
                let Some(&index) = ends.get(&id) else { return Err(invalid("Unknown copper neighbor.")) };
                let (original, moved) = (&tracks[index], &mut board.tracks[index]);
                if id == dragged.id {
                    if let Some((carry_start, carry_end)) = self.carried.get(&id)
                        && (*carry_start && start != moved.start || *carry_end && end != moved.end)
                    {
                        return Err(invalid("A held track end cannot follow its moving pad."));
                    }
                    (moved.start, moved.end) = (start, end);
                } else {
                    merge(&mut moved.start, original.start, start)?;
                    merge(&mut moved.end, original.end, end)?;
                }
            }
        }
        let mut moved_vias: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (old, new) in view.vias().iter().zip(&board.vias).filter(|(old, new)| old.at != new.at) {
            moved_vias.entry((old.at.x_nm, old.at.y_nm)).or_default().push((old, new.at));
        }
        for (original, moved) in tracks.iter().zip(&mut board.tracks) {
            for (old, at) in [(original.start, &mut moved.start), (original.end, &mut moved.end)] {
                let vias = moved_vias.get(&(old.x_nm, old.y_nm)).into_iter().flatten();
                for &(_, new) in vias.filter(|(via, _)| via.reaches(original.layer)) {
                    if self.items.tracks.contains(&original.id) && *at != new {
                        return Err(invalid("A held track end cannot follow its moving via."));
                    }
                    merge(at, old, new)?;
                }
            }
        }
        Ok(tracks.iter().zip(&board.tracks).filter_map(|(old, new)| (old != new).then_some(old.id)).collect())
    }
}

#[cfg(test)]
mod tests;
