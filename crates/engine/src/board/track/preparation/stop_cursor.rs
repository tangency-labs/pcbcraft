//! Follow a Stop drag from its last verified position without publishing intermediate probes.
use super::*;
use crate::board::{clearance::ClearanceQuery, footprint_rule_area::Restriction, geometry::Contour, movement::TrackDrag};

type Offset = (i64, i64);

/// Captured geometry and interval for a connected Stop drag.
#[derive(Clone, Debug)]
pub struct StopCursor {
    pub geometry: Arc<TrackDrag>,
    pub pickup: Point,
    pub target: Offset,
    pub previous_clear: Offset,
}

impl PartialEq for StopCursor {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.geometry, &other.geometry)
            && self.pickup == other.pickup
            && self.target == other.target
            && self.previous_clear == other.previous_clear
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
        let params = json!({"board":context.source.target().board,"mode":"highlight","expected_revision":context.source.revision()});
        let mut job = Self::copper_job(self.defer_net_reconciliation, context, RESHAPE_TRACKS, Arc::new(params));
        job.stop = Some(Box::new(Search {
            clear: cursor.previous_clear,
            candidate: cursor.previous_clear,
            width_nm: cursor.geometry.minimum_width_nm(),
            cursor,
            current: None,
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
    /// If the enclosing rectangle cannot be checked, use the ordinary sampled validation.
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
        query.candidates(&sweep, &layers).is_ok_and(|ids| ids.into_iter().all(|i| query.objects()[i].name == id))
            && matches!(authority.restricted_area(&sweep, &layers, Restriction::Tracks), Ok(None))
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
                job.phase = 5;
                true
            }
        }
    }

    /// Finish a child, refine a blocked interval, or start the next probe in the same job.
    fn advance(&mut self, job: &mut CopperEditJob, budget: usize) -> Result<bool, CommandError> {
        if let Some(child) = &mut self.current {
            if !child.step(budget) {
                return Ok(false);
            }
            let result = child.take_result();
            self.current = None;
            self.record(result)?;
        }
        if !self.checked_corridor
            && self.cursor.geometry.isolated_track().is_some()
            && step_toward(self.clear, self.cursor.target, self.width_nm) != self.cursor.target
        {
            let query = match job.context.replacement_source.try_lock() {
                Ok(mut state) => state.step(budget)?,
                Err(TryLockError::WouldBlock) => return Ok(false),
                Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Drag obstacle preparation failed.".into())),
            };
            let Some(query) = query else { return Ok(false) };
            self.checked_corridor = true;
            if self.clear_corridor(&query) {
                return self.begin(job, self.cursor.target);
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
            return self.begin(job, next);
        }
        if self.clear != (0, 0) && self.best.is_none() && !self.fallback {
            self.fallback = true;
            return self.begin(job, self.clear);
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
            Err(CommandError::CopperCollision { blockers }) if !self.fallback && !blockers.is_empty() => {
                self.blockers = blockers;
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

    /// Compute the exact drag geometry for a probe. Returning to the pickup is a verified
    /// no-op. Every moved candidate goes through the ordinary reshape preparation.
    fn begin(&mut self, job: &CopperEditJob, next: Offset) -> Result<bool, CommandError> {
        self.candidate = next;
        let paths = match self.cursor.geometry.paths_at(next, true, self.cursor.pickup) {
            Ok(paths) => paths,
            Err(error) => {
                self.record(Err(error))?;
                return Ok(false);
            }
        };
        if paths.is_empty() {
            self.clear = next;
            self.best = None;
            if next != (0, 0) && next == self.cursor.target {
                self.fallback = true;
            }
            return Ok(false);
        }
        let mut params = (*job.params).clone();
        params["tracks"] = json!(
            paths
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
        self.paths = paths;
        self.current = Some(Session::copper_job(job.defer_net_reconciliation, &job.context, RESHAPE_TRACKS, Arc::new(params)));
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
        let cursor = StopCursor { geometry, pickup: Point { x_nm: 6_000_000, y_nm: 0 }, target: (0, 100_000_000), previous_clear: (0, 0) };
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
}
