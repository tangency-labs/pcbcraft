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
/// widths needs `width_nm`. Returns the reply envelope `{"replace_track_path": …}`, whose
/// `removed` lists the run in chain order and `added` the new IDs in path order (empty on a dry
/// run); preparation adds `revision` on completion. Counts,
/// geometry and copper layers are checked again by the caller's candidate validation.
pub(super) fn replace(project: &Project, tracks: &mut Vec<Track>, params: &Value, added: &mut BTreeSet<Uuid>) -> Result<Value, CommandError> {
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
    Ok(json!({"replace_track_path": {
        "dry_run": dry_run,
        "removed": run.order,
        "added": if dry_run { Vec::new() } else { path },
        "segments": points.len() - 1,
        "layer": layer,
        "width_nm": width_nm,
    }}))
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
