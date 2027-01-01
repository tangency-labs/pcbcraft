//! Replace one connected run of track segments with a new path between the same two ends.
//!
//! The candidate removes the run and adds the new segments in one private edit, so the
//! shared copper preparation validates the board as it will be after the replacement: the
//! new copper must not join another net or enter a footprint rule area that forbids it, and
//! publication is one undo step.
use super::{meander::PathArc, *};
use crate::board::{arc::ArcTrack, clearance::index::Tree};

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
/// run); preparation adds `revision` on completion. A board-authored net shared by the whole
/// run is carried to the new segments; a run of mixed assignments is refused. Contact
/// preservation is not checked here: the returned [`ContactCheck`] runs it in the copper job's
/// budgeted phases. Counts, geometry and copper layers are checked again by the caller's
/// candidate validation.
///
/// A pair length tuning passes `runs` instead of `tracks` and `points`: two or more runs, each
/// `{"tracks", "points"}`, replaced in order in the same edit so they are one undo step. This
/// key is internal: the public command's schema does not accept it. The runs must keep one layer
/// and width, which one contact check covers, each run keeping only the contacts its own old
/// tracks touched; their reports are listed under `runs`. `tracks`
/// is re-sorted by UUID after each run, since [`resolve_run`] looks tracks up by binary search.
///
/// A length tuning with half circles also passes `arcs`, beside `points`: the pieces of the path
/// that are circular ([`PathArc`]), by ascending segment. They become circular tracks, returned in
/// [`Replaced::arcs`] for the caller to add; this key is internal too.
pub(super) fn replace(project: &Project, tracks: &mut Vec<Track>, params: &Value, added: &mut BTreeSet<Uuid>) -> Result<Replaced, CommandError> {
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let Some(runs) = params.get("runs") else {
        let run = replace_run(project, tracks, params, dry_run, added)?;
        let contacts = ContactCheck::new(vec![(run.old, run.shapes)], run.run_layer, run.layer);
        return Ok(Replaced { report: json!({"replace_track_path": run.report}), origins: run.origins, arcs: run.arcs, contacts });
    };
    let runs: Vec<Value> = serde_json::from_value(runs.clone()).map_err(|_| CommandError::InvalidParams("`runs` must be a list of runs".into()))?;
    let mut done: Vec<RunReplacement> = Vec::with_capacity(runs.len());
    for run in &runs {
        done.push(replace_run(project, tracks, run, dry_run, added)?);
        // A replaced run appends its new segments unsorted; the next run's lookup searches the
        // tracks by UUID, so restore their order first.
        tracks.sort_unstable_by_key(|track| track.id);
    }
    let Some(first) = done.first() else {
        return Err(CommandError::InvalidParams("`runs` must list at least one run".into()));
    };
    if done.iter().any(|run| (run.run_layer, run.layer, run.width_nm) != (first.run_layer, first.layer, first.width_nm)) {
        return Err(CommandError::InvalidParams("the runs must share one layer and width".into()));
    }
    let (run_layer, layer) = (first.run_layer, first.layer);
    let sides = done.iter_mut().map(|run| (std::mem::take(&mut run.old), std::mem::take(&mut run.shapes))).collect();
    let contacts = ContactCheck::new(sides, run_layer, layer);
    let arcs = done.iter_mut().flat_map(|run| std::mem::take(&mut run.arcs)).collect();
    let mut origins: Option<BTreeMap<Uuid, Uuid>> = None;
    for run in &mut done {
        if let Some(map) = run.origins.take() {
            origins.get_or_insert_with(BTreeMap::new).extend(map);
        }
    }
    let reports: Vec<Value> = done.into_iter().map(|run| run.report).collect();
    Ok(Replaced { report: json!({"replace_track_path": {"dry_run": dry_run, "runs": reports}}), origins, arcs, contacts })
}

/// One run replaced by [`replace_run`]: its report, the origin map of a carried authored net,
/// the removed tracks, and the new path's circular tracks, and its outline with its layer and width
/// for the contact check.
struct RunReplacement {
    report: Value,
    origins: Option<BTreeMap<Uuid, Uuid>>,
    old: Vec<Track>,
    run_layer: Uuid,
    arcs: Vec<ArcTrack>,
    /// The outline of each piece of the new path.
    shapes: Vec<PadContour>,
    layer: Uuid,
    width_nm: i64,
}

/// Replace the run `params` addresses (`tracks`, `points`, optional `layer` and `width_nm`) in
/// `tracks`, as [`replace`] describes for one run. Refuses a path of the wrong size or with equal
/// neighbours, a point out of range, ends that are not the run's free ends, a non-copper layer, a
/// run of mixed widths without `width_nm`, mixed authored nets and a board over its counts.
fn replace_run(
    project: &Project,
    tracks: &mut Vec<Track>,
    params: &Value,
    dry_run: bool,
    added: &mut BTreeSet<Uuid>,
) -> Result<RunReplacement, CommandError> {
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
    let assigned = authored_net(project, &run.order)?;
    let curved: Vec<PathArc> = if params.get("arcs").is_some() { param(params, "arcs")? } else { Vec::new() };
    let curved: BTreeMap<usize, PathArc> = curved.into_iter().map(|arc| (arc.segment, arc)).collect();
    // Curved pieces become circular tracks, which have a limit of their own.
    let straight = (0..points.len() - 1).filter(|segment| !curved.contains_key(segment)).count();
    validate_counts(tracks.len() - run.order.len() + straight, project.board.vias.len()).map_err(CommandError::InvalidParams)?;
    let removed: BTreeSet<Uuid> = run.order.iter().copied().collect();
    let old: Vec<Track> = tracks.iter().filter(|track| removed.contains(&track.id)).cloned().collect();
    tracks.retain(|track| !removed.contains(&track.id));
    let mut path = Vec::with_capacity(points.len() - 1);
    let mut arcs = Vec::with_capacity(curved.len());
    let mut shapes = Vec::with_capacity(points.len() - 1);
    for (segment, pair) in points.windows(2).enumerate() {
        let id = crate::fresh_id()?;
        added.insert(id);
        path.push(id);
        let (start, end) = (pair[0], pair[1]);
        if let Some(PathArc { center, direction, .. }) = curved.get(&segment).copied() {
            let arc = ArcTrack { id, layer, width_nm, center, start, end, direction };
            shapes.push(PadContour::circular(&arc)?);
            arcs.push(arc);
        } else {
            shapes.push(PadContour::capsule(start, end, width_nm as f64 / 2.));
            tracks.push(Track { id, locked: false, layer, width_nm, start, end });
        }
    }
    let origins = assigned.map(|original| path.iter().map(|&fragment| (fragment, original)).collect());
    let report = json!({
        "dry_run": dry_run,
        "removed": run.order,
        "added": if dry_run { Vec::new() } else { path },
        "segments": points.len() - 1,
        "layer": layer,
        "width_nm": width_nm,
    });
    Ok(RunReplacement { report, origins, old, run_layer: run.layer, arcs, shapes, layer, width_nm })
}

/// The replacement's reply and, when the run carries a board-authored net, the origin map that
/// gives every new segment that net through [`super::super::local_nets::LocalNets::with_track_fragments`].
pub(super) struct Replaced {
    pub(super) report: Value,
    /// New segment ID to a run segment carrying the shared authored net.
    pub(super) origins: Option<BTreeMap<Uuid, Uuid>>,
    /// The new path's circular tracks, not yet on the board.
    pub(super) arcs: Vec<ArcTrack>,
    /// The budgeted check that the new path keeps the run's copper contacts.
    pub(super) contacts: ContactCheck,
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
    /// The run whose old tracks touched it, by index into the replaced runs; only that run's new
    /// path can keep it.
    run: usize,
    /// `None` for a through via, which meets every copper layer.
    layers: Option<Vec<Uuid>>,
    shape: PadContour,
    bounds: [f64; 4],
}

/// Whether two axis-aligned `[min_x, min_y, max_x, max_y]` boxes meet.
fn boxes_meet(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// Round-ended outlines of track pieces, with a bounds index over them.
struct Segments {
    shapes: Vec<PadContour>,
    /// The run each shape belongs to, by index into the replaced runs.
    runs: Vec<usize>,
    index: Tree,
}

impl Segments {
    /// Index the outlines of `segments`, each with the run it belongs to.
    fn new(segments: impl Iterator<Item = (PadContour, usize)>) -> Self {
        let (shapes, runs): (Vec<PadContour>, Vec<usize>) = segments.unzip();
        let index = Tree::new(shapes.iter().map(PadContour::bounds).collect());
        Self { shapes, runs, index }
    }

    /// The box around every segment, or `None` without segments.
    fn reach(&self) -> Option<[f64; 4]> {
        self.shapes.iter().map(PadContour::bounds).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
    }
}

/// The board item a [`Probe`] is testing. Its name and layers are built only on a hit.
enum Subject {
    /// A track outside the run on the run's layer, with its outline.
    Track(Uuid, PadContour),
    /// A via with copper on the run's layer, with its outline and the layers it reaches, `None`
    /// for all of them.
    Via(Uuid, PadContour, Option<Vec<Uuid>>),
    /// A projected land on the run's layer, by index into the lands, with its outline.
    Land(usize, PadContour),
    /// A recorded contact tested against the new path, by index into the contacts.
    Kept(usize),
}

/// One item's candidate segments, tested one per budget unit so that an item whose box meets
/// many segments resumes across steps instead of overrunning one.
struct Probe {
    subject: Subject,
    candidates: Vec<usize>,
    next: usize,
}

/// Where a [`ContactCheck`] is in its scan.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Tracks,
    Arcs,
    Vias,
    Lands,
    /// Other layer groups of touched pads, which a path on another layer may keep.
    PadGroups,
    Keep,
    /// The scan for the first contact the new path does not keep, in contact order.
    Lost,
    Done,
}

/// A budgeted check that the new path keeps every pad, track and via the run touched, by the
/// island builder's own layer and contact tests. It scans the source board's straight and
/// circular tracks, vias and
/// projected lands in order; each item is one unit of work, plus one per exact shape test, and
/// only the run segments whose boxes meet an item are tested, through a bounds index. Those
/// tests and the final scan for a lost contact resume across steps, so one step does about its
/// budget of work however many segments an item meets. The new path's side shares the budget.
/// The run's own segments are excluded. Zone fills are not islands here and are left to refill
/// and DRC. Circular source tracks use their analytic contour in the same budgeted scan.
pub(super) struct ContactCheck {
    run: BTreeSet<Uuid>,
    run_layer: Uuid,
    old: Segments,
    reach: [f64; 4],
    new: Segments,
    layer: Uuid,
    stage: Stage,
    next: usize,
    /// The item whose candidate segments are still being tested, if any.
    probe: Option<Probe>,
    contacts: Vec<Contact>,
    /// Each touched pad and the run that touched it first.
    touched_pads: BTreeMap<(String, String), usize>,
    /// The kept contacts by run and name, so a pad split into layer groups is kept by any group.
    kept: BTreeSet<(usize, String)>,
}

impl ContactCheck {
    /// Prepare the check for `runs`, each its old tracks on `run_layer` and the outlines of its new
    /// path on `layer`: one run for an ordinary replacement, one per track when a pair is
    /// replaced together. A contact belongs to the run whose old track touched it first in the
    /// scan and counts as kept only when that run's own new path touches it, so one track's new
    /// path never stands in for the other's. Builds only the two segment indexes; no board item
    /// is scanned yet.
    fn new(runs: Vec<(Vec<Track>, Vec<PadContour>)>, run_layer: Uuid, layer: Uuid) -> Self {
        let old_segments = Segments::new(
            runs.iter()
                .enumerate()
                .flat_map(|(run, (old, _))| old.iter().map(move |t| (PadContour::capsule(t.start, t.end, t.width_nm as f64 / 2.), run))),
        );
        let reach = old_segments.reach().unwrap_or_default();
        let ids = runs.iter().flat_map(|(old, _)| old.iter().map(|t| t.id)).collect();
        let new = Segments::new(runs.into_iter().enumerate().flat_map(|(run, (_, shapes))| shapes.into_iter().map(move |shape| (shape, run))));
        Self {
            run: ids,
            run_layer,
            old: old_segments,
            reach,
            new,
            layer,
            stage: Stage::Tracks,
            next: 0,
            probe: None,
            contacts: Vec::new(),
            touched_pads: BTreeMap::new(),
            kept: BTreeSet::new(),
        }
    }

    /// Start testing an item on the run's side whose outline is in `subject`. An item whose box
    /// misses the run, or meets no run segment's box, is settled at once. Costs one unit, plus
    /// one per run segment the box lookup returns, since collecting and ordering those matches
    /// grows with their number; the caller's step then yields once that spends its budget.
    fn consider(&mut self, subject: Subject) -> usize {
        let (Subject::Track(_, shape) | Subject::Via(_, shape, _) | Subject::Land(_, shape)) = &subject else { return 1 };
        let bounds = shape.bounds();
        if !boxes_meet(bounds, self.reach) {
            return 1;
        }
        let candidates = self.old.index.candidates(bounds, 0.);
        let cost = 1 + candidates.len();
        if !candidates.is_empty() {
            self.probe = Some(Probe { subject, candidates, next: 0 });
        }
        cost
    }

    /// Test the pending probe's candidates, one unit each, for at most `budget` units. On the
    /// first touching segment the hit is recorded: a run-side item becomes a contact (a land also
    /// marks its pad as touched) and a [`Subject::Kept`] contact is marked kept. The probe ends on
    /// a hit or once every candidate missed. Returns the units spent.
    fn resume(&mut self, lands: &[Land], budget: usize) -> usize {
        let Some(probe) = self.probe.as_mut() else { return 0 };
        let (segments, shape) = match &probe.subject {
            Subject::Track(_, shape) | Subject::Via(_, shape, _) | Subject::Land(_, shape) => (&self.old, shape),
            Subject::Kept(index) => (&self.new, &self.contacts[*index].shape),
        };
        let (mut spent, mut hit) = (0, None);
        while spent < budget && hit.is_none() && probe.next < probe.candidates.len() {
            let segment = probe.candidates[probe.next];
            hit = segments.shapes[segment].touches(shape).then(|| segments.runs[segment]);
            probe.next += 1;
            spent += 1;
        }
        if hit.is_none() && probe.next < probe.candidates.len() {
            return spent;
        }
        let Some(Probe { subject, .. }) = self.probe.take() else { return spent };
        if let Some(run) = hit {
            match subject {
                Subject::Track(id, shape) => self.record(format!("track {id}"), run, Some(vec![self.run_layer]), shape),
                Subject::Via(id, shape, layers) => self.record(format!("via {id}"), run, layers, shape),
                Subject::Land(index, shape) => {
                    let land = &lands[index];
                    self.touched_pads.entry(land.key.clone()).or_insert(run);
                    self.record(format!("pad {} of {}", land.key.1, land.key.0), run, Some(land.layers.clone()), shape);
                }
                Subject::Kept(index) => {
                    let contact = &self.contacts[index];
                    self.kept.insert((contact.run, contact.name.clone()));
                }
            }
        }
        spent
    }

    /// Add a contact that run `run`'s old tracks touch.
    fn record(&mut self, name: String, run: usize, layers: Option<Vec<Uuid>>, shape: PadContour) {
        let bounds = shape.bounds();
        self.contacts.push(Contact { name, run, layers, shape, bounds });
    }

    /// Advance the scan by about `budget` units over the source board `view` and its projected
    /// `lands`, which must be the same board the run was resolved on. Returns `Ok(true)` once
    /// every contact is known to be kept, `Ok(false)` while work remains, and refuses a path
    /// that would leave copper the run touched, naming the first lost contact in scan order. A
    /// pad split into layer groups counts as kept when any of its groups is touched.
    pub(super) fn step(&mut self, view: BoardView<'_>, lands: &[Land], budget: usize) -> Result<bool, CommandError> {
        let pad_name = |key: &(String, String)| format!("pad {} of {}", key.1, key.0);
        let mut remaining = budget.max(1);
        while remaining > 0 && self.stage != Stage::Done {
            if self.probe.is_some() {
                remaining = remaining.saturating_sub(self.resume(lands, remaining).max(1));
                continue;
            }
            let index = self.next;
            self.next += 1;
            let spent = match self.stage {
                Stage::Tracks => match view.tracks().get(index) {
                    Some(track) if track.layer == self.run_layer && !self.run.contains(&track.id) => {
                        self.consider(Subject::Track(track.id, PadContour::capsule(track.start, track.end, track.width_nm as f64 / 2.)))
                    }
                    Some(_) => 1,
                    None => self.advance(Stage::Arcs),
                },
                Stage::Arcs => match view.arc_tracks().get(index) {
                    Some(arc) if arc.layer == self.run_layer => self.consider(Subject::Track(arc.id, PadContour::circular(arc)?)),
                    Some(_) => 1,
                    None => self.advance(Stage::Vias),
                },
                Stage::Vias => match view.vias().get(index) {
                    Some(via) if via.reaches(self.run_layer) => {
                        let contour = PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
                        self.consider(Subject::Via(via.id, contour, via.span_layers()))
                    }
                    Some(_) => 1,
                    None => self.advance(Stage::Lands),
                },
                Stage::Lands => match lands.get(index) {
                    Some(land) if land.layers.contains(&self.run_layer) => self.consider(Subject::Land(index, land.contour())),
                    Some(_) => 1,
                    None => self.advance(Stage::PadGroups),
                },
                Stage::PadGroups => match lands.get(index) {
                    Some(land) if !land.layers.contains(&self.run_layer) => match self.touched_pads.get(&land.key) {
                        Some(&run) => {
                            self.record(pad_name(&land.key), run, Some(land.layers.clone()), land.contour());
                            1
                        }
                        None => 1,
                    },
                    Some(_) => 1,
                    None => self.advance(Stage::Keep),
                },
                Stage::Keep => match self.contacts.get(index) {
                    Some(contact) if contact.layers.as_ref().is_none_or(|layers| layers.contains(&self.layer)) => {
                        let mut candidates = self.new.index.candidates(contact.bounds, 0.);
                        candidates.retain(|&segment| self.new.runs[segment] == contact.run);
                        let cost = 1 + candidates.len();
                        if !candidates.is_empty() {
                            self.probe = Some(Probe { subject: Subject::Kept(index), candidates, next: 0 });
                        }
                        cost
                    }
                    Some(_) => 1,
                    None => self.advance(Stage::Lost),
                },
                Stage::Lost => match self.contacts.get(index) {
                    Some(lost) if !self.kept.contains(&(lost.run, lost.name.clone())) => {
                        return Err(CommandError::InvalidParams(format!(
                            "the new path would no longer touch {}, which the run touches; keep the run's width and route the path over it",
                            lost.name
                        )));
                    }
                    Some(_) => 1,
                    None => self.advance(Stage::Done),
                },
                Stage::Done => 0,
            };
            remaining = remaining.saturating_sub(spent.max(1));
        }
        Ok(self.stage == Stage::Done)
    }

    /// Move to `stage` and restart its cursor; costs one unit.
    fn advance(&mut self, stage: Stage) -> usize {
        self.stage = stage;
        self.next = 0;
        1
    }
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
