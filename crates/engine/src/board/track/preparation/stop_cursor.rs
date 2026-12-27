//! Follow a Stop drag from its last verified position without publishing intermediate probes.
use super::*;
use crate::board::{clearance::ClearanceQuery, footprint_rule_area::Restriction, geometry::Contour, movement::TrackDrag};

mod sweep;

type Offset = (i64, i64);

/// Captured geometry and interval for a connected Stop drag.
#[derive(Clone, Debug)]
pub struct StopCursor {
    pub geometry: Arc<TrackDrag>,
    pub pickup: Point,
    pub target: Offset,
    pub previous_clear: Offset,
    pub remove_loops: bool,
    pub remove_vias: bool,
}

impl PartialEq for StopCursor {
    /// Coalesce requests only when they refer to the same capture and verified interval.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.geometry, &other.geometry)
            && self.pickup == other.pickup
            && self.target == other.target
            && self.previous_clear == other.previous_clear
            && self.remove_loops == other.remove_loops
            && self.remove_vias == other.remove_vias
    }
}

/// Offset and paths belonging to the accepted edit (or to the unchanged pickup).
pub struct StopLanding {
    pub offset: Offset,
    pub paths: Vec<replacements::Replacement>,
}

pub(super) struct Search {
    cursor: StopCursor,
    clear: Offset,
    candidate: Offset,
    current: Option<CopperEditJob>,
    sweep: Option<sweep::Sweep>,
    query: Option<Arc<ClearanceQuery>>,
    best: Option<PreparedCopperEdit>,
    paths: Vec<replacements::Replacement>,
    blocked: Option<Offset>,
    blockers: BTreeSet<String>,
    remaining: u8,
    checked_corridor: bool,
    fallback: bool,
    width_nm: i64,
}

impl Session {
    /// Prepare the captured Stop interval as one cancellable job. Only the accepted edit
    /// can be published under the ordinary copper command and source checks.
    pub fn prepare_stop_cursor_with(&self, context: &CopperPreparation, cursor: StopCursor) -> Result<CopperEditJob, CommandError> {
        self.authorize_command(RESHAPE_TRACKS)?;
        if !context.source.is_current(self) {
            return Err(CommandError::InvalidParams("copper preparation source is stale or belongs to another board".into()));
        }
        let max_offset = 2 * crate::schematic::MAX_CENTER_NM as u64;
        if [cursor.target, cursor.previous_clear].into_iter().any(|(x, y)| x.unsigned_abs().max(y.unsigned_abs()) > max_offset)
            || !crate::wire::valid_point(&cursor.pickup)
        {
            return Err(CommandError::InvalidParams("Stop drag exceeds the board coordinate range.".into()));
        }
        let mut params = json!({"board":context.source.target().board,"mode":"highlight","expected_revision":context.source.revision()});
        if cursor.remove_loops {
            params["remove_loops"] = json!(true);
            params["remove_vias"] = json!(cursor.remove_vias);
        }
        let mut job = Self::copper_job(self.copper_job_policy(), context, RESHAPE_TRACKS, Arc::new(params));
        job.stop = Some(Box::new(Search {
            clear: cursor.previous_clear,
            candidate: cursor.previous_clear,
            width_nm: cursor.geometry.minimum_width_nm(),
            cursor,
            current: None,
            sweep: None,
            query: None,
            best: None,
            paths: Vec::new(),
            blocked: None,
            blockers: BTreeSet::new(),
            remaining: 8,
            checked_corridor: false,
            fallback: false,
        }));
        Ok(job)
    }
}

impl Search {
    /// Test larger moves as a single landing only when rigid translation's enclosing rectangle
    /// has no stationary candidate, forbidden area or unsafe outline clearance anywhere in it.
    /// Otherwise certify each shorter interval and validate its landing.
    fn clear_corridor(&self, query: &ClearanceQuery) -> bool {
        let Some(track) = self.cursor.geometry.isolated_track() else { return false };
        let (mut left, mut right, mut top, mut bottom) = (track.start.x_nm, track.start.x_nm, track.start.y_nm, track.start.y_nm);
        for (x, y) in [self.clear, self.cursor.target, (0, 0)] {
            for p in [track.start, track.end] {
                let point = Point { x_nm: p.x_nm + x, y_nm: p.y_nm + y };
                if !crate::wire::valid_point(&point) {
                    return false;
                }
                left = left.min(point.x_nm);
                right = right.max(point.x_nm);
                top = top.min(point.y_nm);
                bottom = bottom.max(point.y_nm);
            }
        }
        let margin = track.width_nm / 2 + 1;
        let (left, right, top, bottom) = (left - margin, right + margin, top - margin, bottom + margin);
        let sweep = Contour::quadrilateral([(left, top), (right, top), (right, bottom), (left, bottom)].map(|(x_nm, y_nm)| Point { x_nm, y_nm }));
        let layers = [track.layer];
        let id = track.id.to_string();
        let authority = query.authority();
        let Some(view) = authority.view() else { return false };
        let baseline = authority.rules().values;
        let rules = authority.class_rules().map_or(baseline, |rules| rules.limits_for(&id, baseline));
        let Ok(candidates) = query.candidates(&sweep, &layers) else { return false };
        // The track itself is the only candidate allowed, and its nets are the ones an area may let through.
        let nets = candidates.first().map_or(&[][..], |&i| query.objects()[i].intended_nets.as_slice());
        candidates.iter().all(|&i| query.objects()[i].name == id)
            && matches!(authority.restricted_area(&sweep, &layers, Restriction::Tracks, nets), Ok(None))
            && view.outline_edges().allows_copper(&sweep, rules.edge_clearance_nm)
    }

    /// Advance one normal copper validation batch between cancellation checks. The corridor
    /// shortcut still prepares the final edit with the same command validation as every probe.
    pub(super) fn step(mut self: Box<Self>, job: &mut CopperEditJob, budget: usize) -> bool {
        match self.advance(job, budget) {
            Ok(false) => {
                job.stop = Some(self);
                false
            }
            Ok(true) => true,
            Err(error) => {
                job.result = Some(Err(error));
                job.phase = PHASE_DONE;
                true
            }
        }
    }

    /// Finish a sweep or child, refine a blocked interval, or start the next probe.
    fn advance(&mut self, job: &mut CopperEditJob, budget: usize) -> Result<bool, CommandError> {
        if let Some(sweep) = &mut self.sweep {
            let Some(result) = sweep.step(budget) else { return Ok(false) };
            self.sweep = None;
            return match result {
                Ok(()) => self.prepare_landing(job),
                Err(error @ CommandError::CopperCollision { .. }) => {
                    self.record(Err(error))?;
                    Ok(false)
                }
                Err(error) => Err(error),
            };
        }
        if let Some(child) = &mut self.current {
            if !child.step(budget) {
                return Ok(false);
            }
            let result = child.take_result();
            self.current = None;
            self.record(result)?;
        }
        if self.query.is_none() && self.clear != self.cursor.target {
            self.query = match job.context.replacement_source.try_lock() {
                Ok(mut state) => state.step(budget)?,
                Err(TryLockError::WouldBlock) => return Ok(false),
                Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Drag obstacle preparation failed.".into())),
            };
            if self.query.is_none() {
                return Ok(false);
            }
        }
        if !self.checked_corridor
            && let Some(query) = &self.query
            && step_toward(self.clear, self.cursor.target, self.width_nm) != self.cursor.target
        {
            self.checked_corridor = true;
            if self.clear_corridor(query) {
                return self.begin(job, self.cursor.target, false);
            }
        }
        self.checked_corridor = true;
        let next = if self.fallback {
            None
        } else if let Some(blocked) = self.blocked {
            let mid = (self.clear.0.midpoint(blocked.0), self.clear.1.midpoint(blocked.1));
            let probe = self.remaining > 0 && mid != self.clear && mid != blocked;
            self.remaining = self.remaining.saturating_sub(1);
            probe.then_some(mid)
        } else if self.clear == self.cursor.target {
            None
        } else {
            Some(step_toward(self.clear, self.cursor.target, self.width_nm))
        };
        if let Some(next) = next {
            return self.begin(job, next, true);
        }
        if self.clear != (0, 0) && self.best.is_none() && !self.fallback {
            self.fallback = true;
            return self.begin(job, self.clear, false);
        }
        job.finish_prepared()?;
        if let Some(best) = self.best.take() {
            job.result = Some(Ok(best));
        }
        let Some(Ok(edit)) = &mut job.result else {
            return Err(CommandError::Unavailable("Stop sweep preparation did not produce an edit.".into()));
        };
        edit.clearance_collisions.append(&mut self.blockers);
        edit.stop_landing.get_or_insert(StopLanding { offset: self.clear, paths: Vec::new() });
        Ok(true)
    }

    /// Accept only complete validations, saving the ordinary command and candidate for commit.
    /// A terminal non-collision refusal can still settle at an already verified position.
    fn record(&mut self, result: Result<Option<PreparedCopperEdit>, CommandError>) -> Result<(), CommandError> {
        match result {
            Ok(Some(mut edit)) => {
                self.clear = self.candidate;
                edit.stop_landing = Some(StopLanding { offset: self.clear, paths: std::mem::take(&mut self.paths) });
                self.best = Some(edit);
            }
            Err(CommandError::CopperCollision { blockers }) if !self.fallback => {
                if !blockers.is_empty() {
                    self.blockers = blockers;
                }
                self.blocked = Some(self.candidate);
            }
            Err(error) if self.fallback || self.clear == (0, 0) => return Err(error),
            Err(_) => {
                self.blocked = Some(self.candidate);
                self.remaining = 0;
            }
            Ok(None) => return Err(CommandError::Unavailable("Stop sweep validation did not return an edit.".into())),
        }
        Ok(())
    }

    /// Compute the exact drag geometry for a probe and start checking the motion.
    fn begin(&mut self, job: &CopperEditJob, next: Offset, check_sweep: bool) -> Result<bool, CommandError> {
        self.candidate = next;
        self.paths = match self.cursor.geometry.paths_at(next, true, self.cursor.pickup) {
            Ok(paths) => paths,
            Err(error) => {
                self.record(Err(error))?;
                return Ok(false);
            }
        };
        if check_sweep {
            let from = if let Some(landing) = self.best.as_ref().and_then(PreparedCopperEdit::stop_landing) {
                landing.paths.clone()
            } else {
                self.cursor.geometry.paths_at(self.clear, true, self.cursor.pickup)?
            };
            let query = self.query.as_ref().ok_or_else(|| CommandError::Unavailable("Missing Stop sweep query.".into()))?;
            self.sweep = Some(sweep::Sweep::new(query.clone(), from, self.paths.clone()));
            return Ok(false);
        }
        self.prepare_landing(job)
    }

    /// Prepare the landing with ordinary reshape validation once its interval is clear.
    /// Empty paths represent an unchanged pickup and need no reshape command.
    fn prepare_landing(&mut self, job: &CopperEditJob) -> Result<bool, CommandError> {
        if self.paths.is_empty() {
            self.clear = self.candidate;
            self.best = None;
            if self.clear != (0, 0) && self.clear == self.cursor.target {
                self.fallback = true;
            }
            return Ok(false);
        }
        let mut params = (*job.params).clone();
        params["tracks"] = json!(
            self.paths
                .iter()
                .map(|r| Ends {
                    track: r.track,
                    start: r.points[0],
                    end: r.points[r.points.len() - 1],
                    bends: r.points[1..r.points.len() - 1].to_vec(),
                })
                .collect::<Vec<_>>()
        );
        let spec = crate::command(RESHAPE_TRACKS).ok_or_else(|| CommandError::Unknown(RESHAPE_TRACKS.into()))?;
        crate::check_params(spec, &params)?;
        let mut current = Session::copper_job(job.policy(), &job.context, RESHAPE_TRACKS, Arc::new(params));
        current.inspect_vias = job.inspect_vias;
        self.current = Some(current);
        Ok(false)
    }
}

/// Sample at most a half-width apart along the requested direction and never past the target.
fn step_toward(from: Offset, to: Offset, width_nm: i64) -> Offset {
    let dx = (to.0 - from.0) as f64;
    let dy = (to.1 - from.1) as f64;
    let step = (width_nm / 2).max(1) as f64;
    let distance = dx.hypot(dy);
    if distance <= step {
        to
    } else {
        let t = step / distance;
        (from.0 + (dx * t).round() as i64, from.1 + (dy * t).round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::track::tests::{copper_layers, view};

    /// Prepare an unanchored 0.25 mm trace and an optional stationary rail using normal edits.
    fn fixture(rail_y_nm: Option<i64>) -> (Session, CopperPreparation, StopCursor, Uuid) {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let layer = copper_layers(&s)[0];
        let start_x = 2_000_000;
        for y in std::iter::once(0).chain(rail_y_nm) {
            s.apply(
                ADD_TRACKS,
                &json!({
                    "layer":layer,"width_nm":250_000,"expected_revision":s.revision(),
                    "points":[{"x_nm":start_x,"y_nm":y},{"x_nm":10_000_000,"y_nm":y}]
                }),
            )
            .unwrap();
        }
        let view = view(&s);
        let id = view.tracks().iter().find(|track| track.start.y_nm == 0).unwrap().id;
        let geometry = Arc::new(TrackDrag::capture(view, &BTreeSet::from([id]), id).unwrap());
        let context = s.copper_preparation(view.target).unwrap();
        let cursor = StopCursor {
            geometry,
            pickup: Point { x_nm: 6_000_000, y_nm: 0 },
            target: (0, 100_000_000),
            previous_clear: (0, 0),
            remove_loops: false,
            remove_vias: true,
        };
        (s, context, cursor, id)
    }

    /// Record the number of launches of a full validation and verify bounded stepping.
    fn finish(mut job: CopperEditJob) -> (PreparedCopperEdit, usize) {
        let mut steps = 0;
        let mut probes = 0;
        let mut candidate = job.stop.as_ref().unwrap().candidate;
        while !job.step(256) {
            steps += 1;
            assert!(steps < 10_000);
            let search = job.stop.as_ref().unwrap();
            if candidate != search.candidate {
                candidate = search.candidate;
                probes += 1;
            }
        }
        (job.take_result().unwrap().unwrap(), probes)
    }

    /// An empty translation corridor admits the landing without 800 intermediate validations.
    #[test]
    fn stop_clear_100mm_sweep_prepares_only_the_landing() {
        let (mut s, context, cursor, id) = fixture(None);
        let revision = s.revision();
        let target = cursor.target;
        let began = std::time::Instant::now();
        let (edit, probes) = finish(s.prepare_stop_cursor_with(&context, cursor).unwrap());
        eprintln!("100 mm clear Stop sweep: {probes} full validation(s), {:?}", began.elapsed());
        assert_eq!(probes, 1);
        assert_eq!(edit.stop_landing().unwrap().offset, target);
        assert_eq!(s.revision(), revision);
        s.commit_copper_edit(edit).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(view(&s).tracks().iter().find(|track| track.id == id).unwrap().start.y_nm, target.1);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(view(&s).tracks().iter().find(|track| track.id == id).unwrap().start.y_nm, 0);
    }

    /// A clear target beyond a rail is insufficient to skip the swept interval. A second
    /// job for a nearer release stops probing at that endpoint and the old job can be dropped.
    #[test]
    fn stop_sweep_does_not_cross_a_rail_or_overshoot_a_nearer_release() {
        let (s, context, cursor, _) = fixture(Some(530_000));
        let mut abandoned = s.prepare_stop_cursor_with(&context, cursor.clone()).unwrap();
        assert!(!abandoned.step(1));
        drop(abandoned);
        let nearer = (0, 50_000);
        let (edit, probes) = finish(s.prepare_stop_cursor_with(&context, StopCursor { target: nearer, ..cursor.clone() }).unwrap());
        assert_eq!(probes, 1);
        assert_eq!(edit.stop_landing().unwrap().offset, nearer);
        let (edit, probes) = finish(s.prepare_stop_cursor_with(&context, cursor).unwrap());
        assert!(probes > 1);
        let landing = edit.stop_landing().unwrap().offset;
        let clearance = view(&s).effective_rules().values.clearance_nm;
        let boundary = 530_000 - 250_000 - clearance;
        assert!((boundary - 500..=boundary).contains(&landing.1), "unexpected boundary: {landing:?}, expected {boundary}");
        assert!(!edit.drag_clearance_collisions().is_empty());
    }

    /// Both endpoint poses clear the via. The interval must stop at its shallow
    /// clearance violation, including when the track has a fixed return at its other end.
    #[test]
    fn stop_sweep_cannot_pass_between_clear_via_poses() {
        for anchored in [false, true] {
            let (mut s, _, cursor, id) = fixture(None);
            let board = view(&s).target.board;
            let rules = crate::board::rules::Values { clearance_nm: 100_000, ..Default::default() };
            s.apply(crate::SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":s.revision()})).unwrap();
            let track = view(&s).tracks()[0].clone();
            let grazing = Point { x_nm: track.end.x_nm + 374_999, y_nm: 62_500 };
            let via = |s: &mut Session, at| {
                s.apply(ADD_VIA, &json!({"board":board,"at":at,"via_diameter_nm":300_000,"via_drill_nm":150_000,"expected_revision":s.revision()}))
                    .unwrap();
            };
            if anchored {
                via(&mut s, track.start);
            }
            via(&mut s, grazing);
            let view = view(&s);
            let via = view.vias().iter().find(|via| via.at == grazing).unwrap();
            let blocker = via.id.to_string();
            let obstacle = Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
            let geometry = Arc::new(TrackDrag::capture(view, &BTreeSet::from([id]), id).unwrap());
            for (y, clear) in [(0, true), (62_500, false), (125_000, true)] {
                let paths = geometry.paths_at((0, y), true, cursor.pickup).unwrap();
                let original = [track.start, track.end];
                let points = paths.first().map_or(original.as_slice(), |path| path.points.as_slice());
                let gap = points
                    .windows(2)
                    .fold(f64::INFINITY, |gap, leg| gap.min(Contour::capsule(leg[0], leg[1], track.width_nm as f64 / 2.).gap(&obstacle)));
                assert_eq!(gap >= rules.clearance_nm as f64, clear, "anchored={anchored}, offset={y}, gap={gap}");
            }
            let context = s.copper_preparation(view.target).unwrap();
            let cursor = StopCursor { geometry, target: (0, 125_000), ..cursor };
            let revision = s.revision();
            let mut abandoned = s.prepare_stop_cursor_with(&context, cursor.clone()).unwrap();
            while abandoned.stop.as_ref().unwrap().sweep.is_none() {
                assert!(!abandoned.step(1));
            }
            assert!(!abandoned.step(1));
            drop(abandoned);

            let (edit, probes) = finish(s.prepare_stop_cursor_with(&context, cursor).unwrap());
            let landing = edit.stop_landing().unwrap().offset;
            assert!((61_000..=61_634).contains(&landing.1), "anchored={anchored}, unexpected landing {landing:?}");
            assert_eq!(edit.drag_clearance_collisions(), &BTreeSet::from([blocker]));
            assert!(probes <= 9, "anchored={anchored}, unexpected number of tested poses {probes}");
            assert_eq!(s.revision(), revision);
            s.commit_copper_edit(edit).unwrap();
            assert_eq!(s.revision(), revision + 1);
        }
    }

    /// An existing narrow gap can open but cannot get tighter, even for a pointer
    /// target that would land completely beyond the rail.
    #[test]
    fn stop_sweep_opens_existing_tight_clearance() {
        let (s, context, cursor, _) = fixture(Some(270_000));
        let goal = (0, -125_000);
        let (edit, _) = finish(s.prepare_stop_cursor_with(&context, StopCursor { target: goal, ..cursor.clone() }).unwrap());
        assert_eq!(edit.stop_landing().unwrap().offset, goal);
        let (edit, _) = finish(s.prepare_stop_cursor_with(&context, cursor).unwrap());
        assert_eq!(edit.stop_landing().unwrap().offset, (0, 0));
        assert_eq!(edit.drag_clearance_collisions().len(), 1);
    }
}
