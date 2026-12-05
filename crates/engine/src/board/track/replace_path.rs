//! Replace one connected run of track segments with a new path between the same two ends.
//!
//! The candidate removes the run and adds the new segments in one private edit, so the
//! shared copper preparation validates the board as it will be after the replacement: the
//! new copper must not join another net or enter a footprint rule area that forbids it, and
//! publication is one undo step.
use super::*;

/// Replace one connected run of track segments with a new polyline between the same two free
/// ends, in one undo step.
pub const REPLACE_TRACK_PATH: &str = "pcb.replace_track_path";

/// The run's tracks in chain order, with the two free ends the chain starts and stops at.
struct Run {
    /// Track IDs from `ends.0` to `ends.1`.
    order: Vec<Uuid>,
    ends: (Point, Point),
    layer: Uuid,
    /// The shared width, or `None` when the run mixes widths.
    width_nm: Option<i64>,
}

/// Format a point for refusal messages.
fn at(point: Point) -> String {
    format!("({}, {})", point.x_nm, point.y_nm)
}

/// Resolve `ids` to one simple chain of unlocked tracks on one layer. Consecutive segments must
/// share an exact end point; overlap elsewhere along a segment does not join the chain. Refuse an
/// empty, duplicate or unknown ID, a locked segment, a second layer, a branch (three or more ends
/// at one point), a closed loop and a set that splits into separate pieces, naming the problem.
fn resolve_run(tracks: &[Track], ids: &[Uuid]) -> Result<Run, CommandError> {
    let unique: BTreeSet<Uuid> = ids.iter().copied().collect();
    if ids.is_empty() || unique.len() != ids.len() {
        return Err(CommandError::InvalidParams("`tracks` must list each track of the run once".into()));
    }
    let mut run = Vec::with_capacity(ids.len());
    for id in ids {
        let index = tracks.binary_search_by_key(id, |track| track.id).map_err(|_| CommandError::NotFound(format!("unknown track {id}")))?;
        let track = &tracks[index];
        if track.locked {
            return Err(locks::locked("Track", track.id));
        }
        run.push(track);
    }
    let layer = run[0].layer;
    if run.iter().any(|track| track.layer != layer) {
        return Err(CommandError::InvalidParams("the run's tracks must all lie on one copper layer".into()));
    }
    let mut at_point: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    for (index, track) in run.iter().enumerate() {
        for end in [track.start, track.end] {
            at_point.entry((end.x_nm, end.y_nm)).or_default().push(index);
        }
    }
    if let Some((&(x_nm, y_nm), _)) = at_point.iter().find(|(_, touching)| touching.len() > 2) {
        return Err(CommandError::InvalidParams(format!("the run branches at {}; name the tracks of one unbranched run", at(Point { x_nm, y_nm }))));
    }
    let free: Vec<Point> = at_point.iter().filter(|(_, touching)| touching.len() == 1).map(|(&(x_nm, y_nm), _)| Point { x_nm, y_nm }).collect();
    let [first, last] = free[..] else {
        return Err(CommandError::InvalidParams(if free.is_empty() {
            "the run is a closed loop; name an open run with two free ends".into()
        } else {
            "the tracks do not form one connected run; consecutive segments must share an end point".into()
        }));
    };
    // Walk from one free end; a set that splits into pieces leaves tracks unvisited.
    let mut order = Vec::with_capacity(run.len());
    let mut visited = vec![false; run.len()];
    let mut point = first;
    while let Some(&next) = at_point[&(point.x_nm, point.y_nm)].iter().find(|&&index| !visited[index]) {
        visited[next] = true;
        order.push(run[next].id);
        point = if run[next].start == point { run[next].end } else { run[next].start };
    }
    if order.len() != run.len() {
        return Err(CommandError::InvalidParams("the tracks do not form one connected run; consecutive segments must share an end point".into()));
    }
    let width_nm = Some(run[0].width_nm).filter(|width| run.iter().all(|track| track.width_nm == *width));
    Ok(Run { order, ends: (first, last), layer, width_nm })
}

/// Remove the addressed run from `tracks` and append the new path's segments, recording their
/// fresh IDs in `added`. The path's first and last points must be the run's two free ends
/// exactly, in either order. `layer` and `width_nm` default to the run's own; a run of mixed
/// widths needs `width_nm`. Every pad, track, arc or via the run touched must still touch the
/// new path, so a narrower width or another layer cannot silently drop a connection. Returns the reply envelope `{"replace_track_path": …}`, whose
/// `removed` lists the run in chain order and `added` the new IDs in path order (empty on a dry
/// run); preparation adds `revision` on completion. A board-authored net shared by the whole
/// run is carried to the new segments; a run of mixed assignments is refused. Counts,
/// geometry and copper layers are checked again by the caller's candidate validation.
pub(super) fn replace(project: &Project, tracks: &mut Vec<Track>, params: &Value, added: &mut BTreeSet<Uuid>) -> Result<Replaced, CommandError> {
    let ids: Vec<Uuid> = param(params, "tracks")?;
    let run = resolve_run(tracks, &ids)?;
    let points: Vec<Point> = param(params, "points")?;
    if !(2..=MAX_PATH_POINTS).contains(&points.len()) || points.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(CommandError::InvalidParams(format!("a path needs 2 to {MAX_PATH_POINTS} points with distinct neighbors")));
    }
    if let Some(point) = points.iter().find(|point| !crate::wire::valid_point(point)) {
        return Err(CommandError::InvalidParams(format!("path point {} is out of range", at(*point))));
    }
    let (first, last) = (points[0], points[points.len() - 1]);
    if (first, last) != run.ends && (last, first) != run.ends {
        return Err(CommandError::InvalidParams(format!(
            "the path must start and end exactly at the run's free ends {} and {}; it runs from {} to {}",
            at(run.ends.0),
            at(run.ends.1),
            at(first),
            at(last)
        )));
    }
    let layer = if params.get("layer").is_some() { param(params, "layer")? } else { run.layer };
    if !copper_layer_ids(project).contains(&layer) {
        return Err(CommandError::InvalidParams("tracks must stay on a copper layer of the board setup".into()));
    }
    let width_nm = match (params.get("width_nm"), run.width_nm) {
        (Some(_), _) => param(params, "width_nm")?,
        (None, Some(width)) => width,
        (None, None) => return Err(CommandError::InvalidParams("the run mixes track widths; pass `width_nm` for the new path".into())),
    };
    let view = project
        .board_view(project.resolve_board(params.get("board").and_then(Value::as_str))?)
        .ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let old: Vec<&Track> =
        run.order.iter().filter_map(|id| view.tracks().binary_search_by_key(id, |t| t.id).ok().map(|i| &view.tracks()[i])).collect();
    keep_contacts(&run_contacts(view, &old)?, &points, layer, width_nm)?;
    let assigned = authored_net(project, &run.order)?;
    validate_counts(tracks.len() - run.order.len() + points.len() - 1, project.board.vias.len()).map_err(CommandError::InvalidParams)?;
    let removed: BTreeSet<Uuid> = run.order.iter().copied().collect();
    tracks.retain(|track| !removed.contains(&track.id));
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let mut path = Vec::with_capacity(points.len() - 1);
    for pair in points.windows(2) {
        let id = crate::fresh_id()?;
        added.insert(id);
        path.push(id);
        tracks.push(Track { id, locked: false, layer, width_nm, start: pair[0], end: pair[1] });
    }
    let origins = assigned.map(|original| path.iter().map(|&fragment| (fragment, original)).collect());
    let report = json!({"replace_track_path": {
        "dry_run": dry_run,
        "removed": run.order,
        "added": if dry_run { Vec::new() } else { path },
        "segments": points.len() - 1,
        "layer": layer,
        "width_nm": width_nm,
    }});
    Ok(Replaced { report, origins })
}

/// The replacement's reply and, when the run carries a board-authored net, the origin map that
/// gives every new segment that net through [`super::super::local_nets::LocalNets::with_track_fragments`].
pub(super) struct Replaced {
    pub(super) report: Value,
    /// New segment ID to a run segment carrying the shared authored net.
    pub(super) origins: Option<BTreeMap<Uuid, Uuid>>,
}

/// The run segment whose board-authored net every new segment should inherit, or `None` when
/// no segment of the run has one. A run whose segments carry different authored nets, or only
/// some of which carry one, is refused: the new path could not keep both.
fn authored_net(project: &Project, run: &[Uuid]) -> Result<Option<Uuid>, CommandError> {
    let nets = &project.board.local_nets;
    let Some(&first) = run.first() else { return Ok(None) };
    let net = nets.copper(first);
    if let Some(other) = run.iter().find(|&&id| nets.copper(id) != net) {
        return Err(CommandError::InvalidParams(format!(
            "the run mixes board net assignments (track {first} and track {other} differ); replace runs that share one assignment"
        )));
    }
    Ok(net.map(|_| first))
}

/// One piece of copper outside the run that the run touches, with the layers it occupies.
struct Contact {
    /// How a refusal names it, such as `pad 2 of footprint-7` or `via <uuid>`.
    name: String,
    /// `None` for a through via, which meets every copper layer.
    layers: Option<Vec<Uuid>>,
    shape: CopperShape,
    bounds: [f64; 4],
}

/// Whether two axis-aligned `[min_x, min_y, max_x, max_y]` boxes meet.
fn boxes_meet(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// The round-ended outlines of straight segments of one width, with their boxes.
fn capsules(segments: impl Iterator<Item = (Point, Point)>, half: f64) -> Vec<(CopperShape, [f64; 4])> {
    segments
        .map(|(a, b)| {
            let shape = CopperShape::Linear(PadContour::capsule(a, b, half));
            let bounds = shape.bounds();
            (shape, bounds)
        })
        .collect()
}

/// Collect the pads, other straight and arc tracks and vias that the run's segments touch, by
/// the island builder's own layer and contact tests. The run's own segments are excluded, and
/// only copper near the run's bounding box is projected. Every layer group of a touched pad is
/// included, so [`keep_contacts`] can accept a path that meets that pad on another layer. Zone fills are not islands here and
/// are left to refill and DRC. Invalid arc geometry is an error, as for island building.
fn run_contacts(view: BoardView<'_>, run: &[&Track]) -> Result<Vec<Contact>, CommandError> {
    let layer = run[0].layer;
    let old: Vec<_> = run.iter().flat_map(|t| capsules(std::iter::once((t.start, t.end)), t.width_nm as f64 / 2.)).collect();
    let reach = old.iter().map(|(_, b)| *b).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]).unwrap_or_default();
    let ids: BTreeSet<Uuid> = run.iter().map(|t| t.id).collect();
    let mut candidates = Vec::new();
    for track in view.tracks().iter().filter(|t| t.layer == layer && !ids.contains(&t.id)) {
        let shape = CopperShape::Linear(PadContour::capsule(track.start, track.end, track.width_nm as f64 / 2.));
        candidates.push((format!("track {}", track.id), Some(vec![track.layer]), shape));
    }
    for arc in view.arc_tracks().iter().filter(|a| a.layer == layer) {
        let shape = CopperShape::Arc(ArcGeometry::from_track(arc).map_err(CommandError::InvalidParams)?);
        candidates.push((format!("arc track {}", arc.id), Some(vec![arc.layer]), shape));
    }
    for via in view.vias() {
        candidates.push((format!("via {}", via.id), None, CopperShape::Linear(PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.))));
    }
    let pad_name = |land: &Land| format!("pad {} of {}", land.key.1, land.key.0);
    let lands = lands_from_footprints(view.footprints_meeting(reach));
    for land in lands.iter().filter(|land| land.layers.contains(&layer)) {
        candidates.push((pad_name(land), Some(land.layers.clone()), CopperShape::Linear(land.contour())));
    }
    let mut contacts: Vec<Contact> = candidates
        .into_iter()
        .filter_map(|(name, layers, shape)| {
            let bounds = shape.bounds();
            (boxes_meet(bounds, reach) && old.iter().any(|(segment, b)| boxes_meet(*b, bounds) && segment.touches(&shape))).then_some(Contact {
                name,
                layers,
                shape,
                bounds,
            })
        })
        .collect();
    // A touched pad may keep its contact through its land on another layer, such as a plated
    // pad's separate back-side land when the path moves to the back.
    let touched: BTreeSet<String> = contacts.iter().map(|c| c.name.clone()).collect();
    for land in lands.iter().filter(|land| !land.layers.contains(&layer) && touched.contains(&pad_name(land))) {
        let shape = CopperShape::Linear(land.contour());
        let bounds = shape.bounds();
        contacts.push(Contact { name: pad_name(land), layers: Some(land.layers.clone()), shape, bounds });
    }
    Ok(contacts)
}

/// Refuse a path that would leave copper the run touched: each contact must still meet a new
/// segment on `layer`, at the new width. A pad split into layer groups counts as kept when any
/// of its groups is touched. Names the first lost contact.
fn keep_contacts(contacts: &[Contact], points: &[Point], layer: Uuid, width_nm: i64) -> Result<(), CommandError> {
    let new = capsules(points.windows(2).map(|pair| (pair[0], pair[1])), width_nm as f64 / 2.);
    let touched = |contact: &Contact| {
        contact.layers.as_ref().is_none_or(|layers| layers.contains(&layer))
            && new.iter().any(|(segment, b)| boxes_meet(*b, contact.bounds) && segment.touches(&contact.shape))
    };
    let kept: BTreeSet<&str> = contacts.iter().filter(|c| touched(c)).map(|c| c.name.as_str()).collect();
    if let Some(lost) = contacts.iter().find(|c| !kept.contains(c.name.as_str())) {
        return Err(CommandError::InvalidParams(format!(
            "the new path would no longer touch {}, which the run touches; keep the run's width and route the path over it",
            lost.name
        )));
    }
    Ok(())
}

impl Session {
    /// Replace a run through the shared copper preparation job and publish at most one authored
    /// change. A dry run validates the same candidate and changes nothing. Returns `revision`
    /// and the `replace_track_path` report; a refusal leaves board, revision and history unchanged.
    pub(crate) fn replace_track_path(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(REPLACE_TRACK_PATH, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Track path preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Track path preparation returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
