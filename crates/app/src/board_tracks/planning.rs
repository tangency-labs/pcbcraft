//! View-owned walkaround requests. Painting may retain old valid geometry, never its authority.
use super::*;
use crate::board_drc::jobs::{Queue, Request as Queued};
use pcbcraft_engine::{
    Session,
    board::route::{Outcome, Plan, PlanningContext, PlanningJob, Posture, Request},
};

/// A click fixes one target; pointer motion cannot replace it before its plan is adopted.
#[derive(Clone, Debug)]
pub(super) enum Action {
    /// Commit an ordinary route approach before continuing along its selected guide.
    CircleEntry,
    Vertex {
        finish: bool,
    },
    /// Commit only the first previewed section; with one section, match a click's finish rule.
    NextSection {
        finish_if_single: bool,
    },
    Via(String),
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    source: ViewInput,
    board: BoardTarget,
    request: Request,
    prefix: Vec<Point>,
    prefix_widths: Option<Vec<i64>>,
    changes: Vec<(usize, String)>,
    sizes: (i64, i64, i64),
}
/// A fully planned and validated local step, ready for adoption by its owning gesture.
#[derive(Debug)]
pub(super) struct Adoption {
    pub points: Vec<Point>,
    pub narrowed: Option<NarrowedLeg>,
    pub replacements: Vec<Replacement>,
    pub via_moves: Vec<ViaMove>,
    pub action: Action,
    pub repaired_prefix: Option<DisplacementSnapshot>,
}
struct Wanted {
    key: Key,
    generation: u64,
    action: Option<Action>,
    /// Explicit finish arriving while the captured vertex is still validating.
    finish_requested: bool,
    /// Retargeted to a preview's first leg; only a two-point single-leg plan may adopt.
    first_section_replan: bool,
    /// Target request waiting for a dirty-prefix repair at `head` to supply displacements.
    repair_followup: Option<Key>,
}
#[derive(Clone)]
struct Ready {
    key: Key,
    plan: Plan,
}
impl Ready {
    fn first_section_key(&self) -> Key {
        let mut key = self.key.clone();
        key.request.target = self.plan.points[1];
        key.request.previous = self.plan.points[..2].to_vec();
        key
    }

    /// Extend the fixed prefix with this plan, omitting its duplicate route head.
    fn points(&self) -> Vec<Point> {
        let mut points = self.key.prefix.clone();
        points.extend(self.plan.points.iter().copied().skip(1));
        points
    }
}

/// How a planned section bends on its way to the target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Bend {
    /// 45° or 90° corners.
    pub(super) posture: Posture,
    /// The other leg comes first: the diagonal one at 45°, the vertical one at 90°.
    pub(super) flipped: bool,
}

/// Retain one coalesced search, reusable obstacle preparation and the latest valid preview.
#[derive(Default)]
pub(super) struct Planning {
    context: Option<PlanningContext>,
    /// Input owner whose context was checked by the current frame before any inline work.
    inline_source: Option<ViewInput>,
    queue: Queue<PlanningJob>,
    wanted: Option<Wanted>,
    /// Latest completion owns placement eligibility, even when it contains no path.
    ready: Option<Ready>,
    /// Last drawable legal path survives a blocked/exhausted replacement under the same source.
    visible: Option<Ready>,
    /// Cached head-repair displacements for the current dirty prefix.
    repaired: Option<Ready>,
    // Display only: never substitute this probe for the validated click request.
    first_probe: Option<PlanningJob>,
    first_result: Option<Option<Plan>>,
    generation: u64,
    /// Generation whose displayed geometry was submitted for full command preparation.
    prepared_generation: Option<u64>,
    submitted: bool,
    error: Option<String>,
    retryable: bool,
}
impl std::fmt::Debug for Planning {
    /// Show lifecycle occupancy without formatting captured project data.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoutePlanning").field("queue", &self.queue).finish()
    }
}
impl Planning {
    /// Cancel adoption immediately, independently of when the worker acknowledges cancellation.
    pub(super) fn cancel(&mut self) {
        self.queue.cancel();
        self.inline_source = None;
        self.wanted = None;
        self.ready = None;
        self.visible = None;
        self.repaired = None;
        self.first_probe = None;
        self.first_result = None;
        self.prepared_generation = None;
        self.submitted = false;
        self.error = None;
        self.retryable = false;
        self.generation = self.generation.wrapping_add(1);
    }
    /// Freeze a clicked target until its matching plan completes, or coalesce pointer previews.
    pub(super) fn request(&mut self, draft: &Draft, board: BoardTarget, at: Point, bend: Bend, sizes: (i64, i64, i64), action: Option<Action>) {
        if self.committing() {
            return;
        }
        let (Ok(layer), Ok(start_layer)) = (Uuid::parse_str(&draft.layer), Uuid::parse_str(&draft.start)) else {
            self.cancel();
            return;
        };
        let head = draft.points.last().copied().unwrap_or(at);
        let request = Request {
            mode: draft.mode,
            merge_same_net: draft.merge_same_net,
            fixed: {
                let mut pieces: Vec<_> = draft
                    .points
                    .windows(2)
                    .zip(segment_layers(&draft.start, &draft.changes, draft.points.len()))
                    .enumerate()
                    .filter_map(|(i, (p, layer))| {
                        Uuid::parse_str(layer).ok().map(|layer| pcbcraft_engine::board::route::FixedCopper::Segment {
                            start: p[0],
                            end: p[1],
                            layer,
                            width_nm: draft.segment_widths.as_ref().map_or(sizes.0, |widths| widths[i]),
                        })
                    })
                    .collect();
                pieces.extend(
                    draft
                        .changes
                        .iter()
                        .map(|(at, _)| pcbcraft_engine::board::route::FixedCopper::Via { at: draft.points[*at], diameter_nm: sizes.1 }),
                );
                pieces
            },
            replacements: draft.replacements.clone(),
            via_moves: draft.via_moves.clone(),
            head,
            target: at,
            layer,
            origin: draft.points.first().copied().map(|point| (point, start_layer)),
            width_nm: sizes.0,
            posture: bend.posture,
            flipped: bend.flipped,
            previous: Vec::new(),
        };
        let mut key = Key {
            source: draft.source,
            board,
            request,
            prefix: draft.points.clone(),
            prefix_widths: draft.segment_widths.clone(),
            changes: draft.changes.clone(),
            sizes,
        };
        // Hints are semantic continuity, not another input generation. Reuse them only from
        // this exact head/layer/size/posture and source, never across a vertex or via.
        if let Some(ready) = &self.visible
            && ready.key.source == key.source
            && ready.key.prefix == key.prefix
            && ready.key.prefix_widths == key.prefix_widths
            && ready.key.changes == key.changes
            && ready.key.sizes == key.sizes
            && ready.key.request.posture == bend.posture
            && ready.key.request.flipped == bend.flipped
            && ready.key.request.layer == layer
        {
            key.request.previous = ready.plan.points.clone();
        }
        // Only the repair may use the old shove policy. Keep its exact inputs as a cache
        // key so cursor motion can reuse the result without borrowing another prefix's moves.
        let mut repair_followup = None;
        if let Some(mode) = draft.shove_prefix_dirty {
            let mut repair = key.clone();
            repair.request.mode = mode;
            repair.request.target = head;
            repair.request.previous.clear();
            if at == head {
                key = repair;
            } else if let Some(cached) = self.repaired.as_ref().filter(|r| r.key == repair) {
                key.request.replacements.clone_from(&cached.plan.replacements);
                key.request.via_moves.clone_from(&cached.plan.via_moves);
            } else {
                repair_followup = Some(std::mem::replace(&mut key, repair));
            }
        }
        if let Some(wanted) = &mut self.wanted {
            // The previous hint may change after a completion, with no actual pointer change.
            let hint = std::mem::replace(&mut key.request.previous, wanted.key.request.previous.clone());
            if wanted.key == key && wanted.repair_followup.is_some() == repair_followup.is_some() {
                wanted.repair_followup = repair_followup;
                if action.is_some() {
                    if self.retryable {
                        self.error = None;
                        self.retryable = false;
                        self.submitted = false;
                    }
                    wanted.finish_requested = false;
                    wanted.first_section_replan = false;
                }
                wanted.action = action.or(wanted.action.take());
                return;
            }
            key.request.previous = hint;
        }
        self.queue.cancel();
        self.generation = self.generation.wrapping_add(1);
        self.wanted =
            Some(Wanted { key, generation: self.generation, action, finish_requested: false, first_section_replan: false, repair_followup });
        self.ready = None;
        self.prepared_generation = None;
        self.submitted = false;
        self.error = None;
        self.retryable = false;
        self.start_inline();
    }
    /// Advance a warm cached query inline up to the bounded frame step limit; cold geometry stays
    /// queued for the worker.
    fn start_inline(&mut self) {
        if let (Some(context), Some(wanted)) = (&self.context, &self.wanted)
            && self.inline_source == Some(wanted.key.source)
            && context.source().target() == wanted.key.board
            && context.source().revision() == wanted.key.source.revision
        {
            match context.try_prepare_cached(wanted.key.request.clone(), wanted.key.request.mode.default_probe_budget()) {
                Ok(Some(mut job)) => {
                    self.submitted = true;
                    if job.step(8) {
                        let key = wanted.key.clone();
                        self.accept(key, job.take_result().map_err(|e| e.to_string()));
                    } else {
                        self.queue.submit(Queued { id: wanted.generation, job });
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.submitted = true;
                }
            }
        }
    }
    /// Latch a next-section action onto the current displayed preview when the pointer has moved off
    /// the canvas (for example to click the status-bar button). Returns false when no current
    /// preview matches `draft` or the displayed preview is no longer current for the active target.
    pub(super) fn request_next_section_on_current(
        &mut self,
        draft: &Draft,
        sizes: (i64, i64, i64),
        bend: Bend,
        last_preview: Option<(Point, bool)>,
    ) -> bool {
        if self.committing() {
            return false;
        }
        let Ok(layer) = Uuid::parse_str(&draft.layer) else {
            return false;
        };
        let Some(wanted) = &mut self.wanted else {
            return false;
        };
        if wanted.key.source != draft.source
            || wanted.key.prefix != draft.points
            || wanted.key.changes != draft.changes
            || wanted.key.sizes != sizes
            || wanted.key.request.layer != layer
            || wanted.key.request.posture != bend.posture
            || wanted.key.request.flipped != bend.flipped
            || wanted.key.request.mode != draft.mode
            || wanted.key.request.merge_same_net != draft.merge_same_net
        {
            return false;
        }
        let displayed_current = self.ready.as_ref().is_some_and(|ready| ready.key == wanted.key)
            && self.visible.as_ref().is_some_and(|visible| visible.key == wanted.key);
        let retry_displayed_first_leg = self.retryable
            && wanted.first_section_replan
            && self.visible.as_ref().is_some_and(|visible| {
                visible.key.source == wanted.key.source
                    && visible.key.prefix == wanted.key.prefix
                    && visible.key.changes == wanted.key.changes
                    && visible.key.sizes == wanted.key.sizes
                    && visible.key.request.layer == wanted.key.request.layer
                    && visible.key.request.posture == wanted.key.request.posture
                    && visible.key.request.flipped == wanted.key.request.flipped
                    && visible.key.request.mode == wanted.key.request.mode
                    && visible.key.request.merge_same_net == wanted.key.request.merge_same_net
                    && visible.plan.points.get(1) == Some(&wanted.key.request.target)
            });
        if !displayed_current && !retry_displayed_first_leg {
            return false;
        }
        if self.retryable {
            self.error = None;
            self.retryable = false;
            self.submitted = false;
        }
        wanted.finish_requested = false;
        wanted.action = Some(if wanted.first_section_replan {
            Action::Vertex { finish: false }
        } else {
            let finish_if_single = last_preview.is_some_and(|(target, contacted)| contacted && target == wanted.key.request.target);
            Action::NextSection { finish_if_single }
        });
        true
    }
    /// A final click owns its target; Escape and view invalidation still cancel it.
    pub(super) fn committing(&self) -> bool {
        self.wanted.as_ref().is_some_and(|w| w.action.is_some())
    }
    /// Retain Enter/double-click finishing while an already captured vertex is still pending.
    /// Via actions keep their separate layer-transition intent.
    pub(super) fn finish_pending_vertex(&mut self) {
        if let Some(wanted) = &mut self.wanted
            && matches!(wanted.action, Some(Action::Vertex { .. } | Action::NextSection { .. }))
        {
            wanted.finish_requested = true;
        }
    }
    /// Whether the displayed path resolves the current target or its explicit legal adjustment.
    /// Adjusted endpoints can fix ordinary vertices; they cannot authorize a via at the cursor.
    pub(super) fn current_ready(&self) -> bool {
        matches!((&self.wanted, &self.ready), (Some(w), Some(r)) if w.repair_followup.is_none()
            && w.key == r.key
            && (r.plan.outcome == Outcome::Reached || r.plan.adjusted_target.is_some() && !matches!(w.action.as_ref(), Some(Action::Via(_))))
            && (!(w.first_section_replan && w.action.is_some()) || r.plan.points.len() == 2))
    }
    /// Bind validation to the current planning generation after its exact geometry is submitted.
    pub(super) fn mark_preparation_requested(&mut self) {
        if self.current_ready() {
            self.prepared_generation = self.wanted.as_ref().map(|wanted| wanted.generation);
        }
    }
    /// Older prepared geometry cannot validate a newly solved pointer or latched click.
    pub(super) fn validation_current(&self) -> bool {
        self.current_ready() && self.wanted.as_ref().is_some_and(|wanted| self.prepared_generation == Some(wanted.generation))
    }
    /// Distinguish an invalid pickup from a legal start whose current target is obstructed.
    /// Only a current terminal result can revoke the initial click, never a stale preview.
    /// Returns the address of the copper that makes the captured head illegal, for the refusal
    /// message, empty when the head is blocked without a named object such as the board edge.
    pub(super) fn start_blocker(&self) -> Option<String> {
        let (wanted, ready) = (self.wanted.as_ref()?, self.ready.as_ref()?);
        (wanted.key == ready.key && ready.plan.start_blocked && matches!(ready.plan.outcome, Outcome::Blocked { .. }))
            .then(|| ready.plan.start_blocker.clone().unwrap_or_default())
    }
    /// Exact points a current reached request will adopt, including a one-point plan at
    /// the fixed head. Retained display geometry never supplies validation authority.
    pub(super) fn current_path(&self) -> Option<Vec<Point>> {
        self.ready.as_ref().filter(|_| self.current_ready()).map(Ready::points)
    }
    /// Validate the same replacements the current result will adopt, including a
    /// reached plan at the fixed head whose old visible preview is still on screen.
    pub(super) fn current_plan(&self) -> Option<&Plan> {
        self.ready.as_ref().filter(|_| self.current_ready()).map(|ready| &ready.plan)
    }

    /// Status distinguishes a solved route from blocked/exhausted work without certifying DRC.
    pub(super) fn status(&self) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        let wanted = self.wanted.as_ref()?;
        let ready = self.ready.as_ref().filter(|r| r.key == wanted.key);
        if let Some(leg) = ready.and_then(|r| r.plan.narrowed) {
            return Some(format!("Route planned; neck-down {:.6} mm", leg.width_nm as f64 / 1_000_000.));
        }
        Some(
            match ready.map(|r| r.plan.outcome) {
                Some(Outcome::Reached) => "Route planned",
                Some(Outcome::Blocked { .. }) => "Route blocked",
                Some(Outcome::Incomplete) => "Route search incomplete",
                Some(Outcome::Canceled | Outcome::Stale) => "Route canceled",
                None => "Planning route",
            }
            .into(),
        )
    }
    /// Retain displayed geometry under its captured source and fixed prefix.
    pub(super) fn preview(&self, draft: &Draft, width: i64) -> (Vec<Point>, Option<Vec<i64>>) {
        let mut path = draft.points.clone();
        let plan = self.displayed(draft, width);
        if let Some(plan) = plan {
            path.extend(plan.points.iter().copied().skip(1));
        }
        let widths = draft.widths(path.len(), width, plan.and_then(|plan| plan.narrowed));
        (path, widths)
    }

    /// Only a reached tail represents copper. Check the retained display, not a newer request.
    pub(super) fn guide_only(&self, draft: &Draft, width: i64) -> bool {
        self.displayed(draft, width).is_some_and(|plan| plan.outcome != Outcome::Reached)
    }

    /// A superseded result may still draw a path while replanning but cannot flag old blockers.
    pub(super) fn collisions(&self) -> Option<&BTreeSet<String>> {
        let ready = self.ready.as_ref()?;
        self.wanted.as_ref().filter(|wanted| wanted.key == ready.key && !ready.plan.collisions.is_empty())?;
        Some(&ready.plan.collisions)
    }
    /// Return displacement geometry only for the displayed route's source, prefix and sizes.
    /// Retained geometry cannot authorize placement without current full-path validation.
    fn displayed(&self, draft: &Draft, width: i64) -> Option<&Plan> {
        self.visible
            .as_ref()
            .filter(|ready| {
                ready.key.source == draft.source
                    && ready.key.prefix == draft.points
                    && ready.key.prefix_widths == draft.segment_widths
                    && ready.key.changes == draft.changes
                    && ready.key.request.width_nm == width
                    && ready.key.request.layer.to_string() == draft.layer
                    && ready.key.request.mode == draft.mode
                    && ready.key.request.merge_same_net == draft.merge_same_net
            })
            .map(|ready| &ready.plan)
    }
    /// Base displacements for `draft`: the cached head-repair result when a dirty split prefix has
    /// already been repaired, otherwise the draft's adopted displacements.
    fn base_displacements<'a>(&'a self, draft: &'a Draft, width: i64) -> (&'a [Replacement], &'a [ViaMove]) {
        if let Some(repaired) = self.repaired.as_ref().filter(|r| {
            draft.shove_prefix_dirty.is_some()
                && r.key.source == draft.source
                && r.key.prefix == draft.points
                && r.key.prefix_widths == draft.segment_widths
                && r.key.changes == draft.changes
                && r.key.request.width_nm == width
                && r.key.request.layer.to_string() == draft.layer
                && r.key.request.merge_same_net == draft.merge_same_net
        }) {
            return (&repaired.plan.replacements, &repaired.plan.via_moves);
        }
        (&draft.replacements, &draft.via_moves)
    }
    /// Track and via previews share the same source and gesture eligibility.
    pub(super) fn displacements<'a>(&'a self, draft: &'a Draft, width: i64) -> (&'a [Replacement], &'a [ViaMove]) {
        self.displayed(draft, width).map_or_else(|| self.base_displacements(draft, width), |plan| (&plan.replacements, &plan.via_moves))
    }
    /// Probe the same retargeted request as a next-section click, at most one inline
    /// planning slice per frame. While pending, never advertise a tail shove as current.
    pub(super) fn probe_first(&mut self) -> bool {
        let Some(ready) = &self.visible else { return false };
        if self.first_result.is_some() || ready.plan.points.len() < 3 || !ready.key.request.mode.shoves() {
            return false;
        }
        if self.first_probe.is_none() {
            let Some(context) = &self.context else { return false };
            let request = ready.first_section_key().request;
            match context.try_prepare_cached(request, ready.key.request.mode.default_probe_budget()) {
                Ok(Some(job)) => self.first_probe = Some(job),
                Ok(None) => return true,
                Err(_) => {
                    self.first_result = Some(None);
                    return false;
                }
            }
        }
        let Some(job) = &mut self.first_probe else { return false };
        if !job.step(8) {
            return true;
        }
        self.first_result = Some(
            job.take_result()
                .ok()
                .flatten()
                .filter(|plan| plan.points.len() == 2 && (plan.outcome == Outcome::Reached || plan.adjusted_target.is_some())),
        );
        self.first_probe = None;
        false
    }

    pub(super) fn immediate<'a>(&'a self, draft: &'a Draft, width: i64, first_only: bool) -> (&'a [Replacement], &'a [ViaMove]) {
        if first_only && draft.mode.shoves() && self.displayed(draft, width).is_some_and(|plan| plan.points.len() >= 3) {
            return self
                .first_result
                .as_ref()
                .and_then(Option::as_ref)
                .map_or_else(|| self.base_displacements(draft, width), |plan| (&plan.replacements, &plan.via_moves));
        }
        self.displacements(draft, width)
    }

    /// Consume only completed read-only results before paint, preserving input cancellation
    /// priority over placement. No candidate is adopted and no project mutation occurs here.
    pub(super) fn poll_preview(&mut self, session: &Session, source: Option<ViewInput>, layer: Option<&str>, sizes: (i64, i64, i64)) {
        if self
            .wanted
            .as_ref()
            .is_some_and(|w| Some(w.key.source) != source || Some(w.key.request.layer.to_string()).as_deref() != layer || w.key.sizes != sizes)
            || self
                .context
                .as_ref()
                .is_some_and(|c| !c.source().is_current(session) || self.wanted.as_ref().is_some_and(|w| w.key.board != c.source().target()))
        {
            self.cancel();
            self.context = None;
        }
        if let Some(completion) = self.queue.poll()
            && let Some(wanted) = &mut self.wanted
            && wanted.generation == completion.id
            && completion.source.is_current(session)
        {
            let key = wanted.key.clone();
            self.retryable = completion.retryable();
            self.accept(key, completion.report);
        }
        self.inline_source = self.context.as_ref().filter(|context| context.source().is_current(session)).and(source);
    }
    /// Keep the current verdict distinct from display-only fallback geometry on every path.
    fn accept(&mut self, key: Key, result: Result<Option<Plan>, String>) {
        match result {
            Ok(Some(plan)) => {
                if let Some(wanted) = self.wanted.as_mut().filter(|w| w.key == key)
                    && let Some(followup) = &mut wanted.repair_followup
                {
                    if plan.outcome != Outcome::Reached || plan.points != [key.request.head] {
                        self.error = Some("Cannot repair the shortened route prefix".into());
                        return;
                    }
                    followup.request.replacements.clone_from(&plan.replacements);
                    followup.request.via_moves.clone_from(&plan.via_moves);
                    self.repaired = Some(Ready { key, plan });
                    std::mem::swap(&mut wanted.key, followup);
                    wanted.repair_followup = None;
                    self.generation = self.generation.wrapping_add(1);
                    wanted.generation = self.generation;
                    self.prepared_generation = None;
                    self.submitted = false;
                    return;
                }
                let ready = Ready { key, plan };
                let draws_leg = ready.plan.points.len() >= 2 && matches!(ready.plan.outcome, Outcome::Reached | Outcome::Blocked { .. });
                let clear_highlight = ready.key.request.mode == Mode::Highlight && ready.plan.outcome == Outcome::Reached;
                if draws_leg || clear_highlight {
                    self.first_probe = None;
                    self.first_result = None;
                    self.visible = Some(ready.clone());
                }
                self.ready = Some(ready);
            }
            Ok(None) => self.error = Some("Route canceled".into()),
            Err(error) => self.error = Some(error),
        }
    }
    /// Poll without waiting; reject stale source/layer/size before consuming any completion.
    pub(super) fn poll(
        &mut self,
        session: &Session,
        source: Option<ViewInput>,
        layer: Option<&str>,
        sizes: (i64, i64, i64),
        validation: Option<Result<(), String>>,
    ) -> Option<Result<Adoption, String>> {
        self.poll_preview(session, source, layer, sizes);
        let mut validation = validation.filter(|_| self.validation_current());
        let wanted = self.wanted.as_mut()?;
        if let Some(error) = &self.error {
            wanted.finish_requested = false;
            if !self.retryable {
                wanted.first_section_replan = false;
            }
            return wanted.action.take().map(|_| Err(error.clone()));
        }
        if let Some(ready) = &self.ready
            && ready.key == wanted.key
        {
            wanted.action.as_ref()?;
            let next_section = !wanted.first_section_replan && matches!(wanted.action.as_ref(), Some(Action::NextSection { .. }));
            let adjusted =
                ready.plan.adjusted_target.is_some() && matches!(wanted.action.as_ref(), Some(Action::Vertex { .. } | Action::NextSection { .. }));
            // In Highlight mode a multi-section preview can be blocked only on a later leg;
            // allow re-targeting to the first section so its own legality decides.
            let highlight_first_leg =
                next_section && ready.key.request.mode == Mode::Highlight && !ready.plan.start_blocked && ready.plan.points.len() >= 3;
            if ready.plan.outcome != Outcome::Reached && !adjusted && !highlight_first_leg {
                wanted.action = None;
                wanted.finish_requested = false;
                wanted.first_section_replan = false;
                return Some(Err(self.status().unwrap_or_default()));
            }
            if next_section {
                if ready.plan.points.len() < 2 {
                    wanted.action = None;
                    wanted.finish_requested = false;
                    return Some(Err("No previewed section to place.".into()));
                }
                if ready.plan.points.len() >= 3 {
                    // Re-plan and validate only the first previewed leg so later sections, their
                    // displacements and any subsequent via/layer changes are never committed.
                    let finish = wanted.finish_requested;
                    let next_key = ready.first_section_key();
                    self.queue.cancel();
                    self.generation = self.generation.wrapping_add(1);
                    self.wanted = Some(Wanted {
                        key: next_key,
                        generation: self.generation,
                        action: Some(Action::Vertex { finish }),
                        finish_requested: finish,
                        first_section_replan: true,
                        repair_followup: None,
                    });
                    self.prepared_generation = None;
                    self.submitted = false;
                    self.error = None;
                    self.retryable = false;
                    // Discard full-path validation so the single-section path validates on its own.
                    validation = None;
                    self.start_inline();
                }
            }
            let wanted = self.wanted.as_mut()?;
            if let Some(ready) = &self.ready
                && ready.key == wanted.key
            {
                let adjusted = ready.plan.adjusted_target.is_some()
                    && matches!(wanted.action.as_ref(), Some(Action::Vertex { .. } | Action::NextSection { .. }));
                if ready.plan.outcome != Outcome::Reached && !adjusted {
                    wanted.action = None;
                    wanted.finish_requested = false;
                    wanted.first_section_replan = false;
                    return Some(Err(self.status().unwrap_or_default()));
                }
                if wanted.first_section_replan && ready.plan.points.len() != 2 {
                    wanted.action = None;
                    wanted.finish_requested = false;
                    wanted.first_section_replan = false;
                    return Some(Err(if ready.plan.points.len() < 2 {
                        "No previewed section to place.".into()
                    } else {
                        "First section cannot be placed as a single leg.".into()
                    }));
                }
                let points = ready.points();
                if points.len() > MAX_PATH_POINTS {
                    wanted.action = None;
                    wanted.finish_requested = false;
                    wanted.first_section_replan = false;
                    return Some(Err("Route has too many vertices".into()));
                }
                if points.len() >= 2 {
                    match validation {
                        None => return None,
                        Some(Err(error)) => {
                            wanted.action = None;
                            wanted.finish_requested = false;
                            wanted.first_section_replan = false;
                            return Some(Err(error));
                        }
                        Some(Ok(())) => {}
                    }
                }
                let mut action = wanted.action.take()?;
                if let Action::NextSection { finish_if_single } = action {
                    action = Action::Vertex { finish: if adjusted { wanted.finish_requested } else { wanted.finish_requested || finish_if_single } };
                } else if adjusted {
                    // The actual endpoint is clear of the contacted object, so this fixes a bend
                    // without automatically terminating on copper beneath the blocked cursor.
                    action = Action::Vertex { finish: wanted.finish_requested };
                } else if wanted.finish_requested {
                    action = Action::Vertex { finish: true };
                }
                self.wanted = None;
                return Some(Ok(Adoption {
                    points,
                    narrowed: ready.plan.narrowed,
                    repaired_prefix: self.repaired.take().filter(|r| r.key.prefix == ready.key.prefix && r.key.sizes == sizes).map(|r| {
                        DisplacementSnapshot {
                            points: r.key.prefix.len(),
                            changes: r.key.changes.len(),
                            replacements: r.plan.replacements,
                            via_moves: r.plan.via_moves,
                        }
                    }),
                    replacements: ready.plan.replacements.clone(),
                    via_moves: ready.plan.via_moves.clone(),
                    action,
                }));
            }
        }
        let wanted = self.wanted.as_mut()?;
        if !self.submitted && !self.queue.busy() {
            let result = (|| {
                if self.context.is_none() {
                    self.context = Some(session.route_planning(wanted.key.board).map_err(|e| e.to_string())?);
                    self.inline_source = Some(wanted.key.source);
                }
                let context = self.context.as_ref().ok_or("Route source unavailable")?;
                session
                    .prepare_route_plan(context, wanted.key.request.clone(), wanted.key.request.mode.default_probe_budget())
                    .map_err(|e| e.to_string())
            })();
            match result {
                Ok(job) => {
                    self.queue.submit(Queued { id: wanted.generation, job });
                    self.submitted = true;
                }
                Err(error) => self.error = Some(error),
            }
        }
        None
    }
    /// The pending via is validated together with its path before the layer transition.
    pub(super) fn via_layer(&self) -> Option<&str> {
        match self.wanted.as_ref()?.action.as_ref()? {
            Action::Via(layer) => Some(layer),
            _ => None,
        }
    }
    /// Pending via layer only when `preview(draft, width)` targets the current reached via
    /// request, preventing a pending via from attaching to a stale displayed path's endpoint
    /// while a new via target is still planning.
    pub(super) fn preview_via_layer(&self, draft: &Draft, width: i64) -> Option<&str> {
        let layer = self.via_layer()?;
        if !self.current_ready() {
            return None;
        }
        let wanted = self.wanted.as_ref()?;
        let matches_displayed = match self.visible.as_ref().filter(|_| self.displayed(draft, width).is_some()) {
            Some(visible) => visible.key == wanted.key,
            None => self.ready.as_ref().is_some_and(|ready| ready.plan.points.len() <= 1),
        };
        matches_displayed.then_some(layer)
    }
    /// Request frames while searching or retiring a superseded worker, never after an error.
    pub(super) fn busy(&self) -> bool {
        self.queue.busy() || (self.wanted.is_some() && !self.submitted && self.error.is_none())
    }
    /// Whether an incremental or background planning job is currently queued or running.
    #[cfg(all(test, feature = "performance-harness"))]
    pub(super) fn queue_busy(&self) -> bool {
        self.queue.busy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_view::{EditorView, ViewId, Workspace};

    /// A command-created two-layer board and a revision-bound view, with a free route head.
    fn fixture() -> (Session, EditorView, Draft) {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let mut view = EditorView::new(ViewId(10));
        view.bind_opened_project(&s);
        view.switch(Workspace::Board, &s);
        let layer = s
            .project()
            .unwrap()
            .board_view(view.board.target.unwrap())
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == LayerPurpose::Copper)
            .unwrap()
            .id
            .to_string();
        view.board.active_layer = Some(layer.clone());
        let draft = Draft {
            source: view.input(&s).unwrap(),
            mode: Default::default(),
            shove_prefix_dirty: None,
            merge_same_net: false,
            via_moves: Vec::new(),
            replacements: Vec::new(),
            displacement_history: vec![DisplacementSnapshot::origin()],
            contact: None,
            start: layer.clone(),
            layer,
            points: vec![Point { x_nm: 0, y_nm: 0 }],
            segment_widths: None,
            narrowed_steps: Vec::new(),
            changes: Vec::new(),
            clearance_nm: 200_000,
            via_rules: None,
        };
        (s, view, draft)
    }

    /// A blocked guide can end on the destination without contributing copper to the ratsnest.
    #[test]
    fn blocked_guide_keeps_live_ratsnest_at_fixed_head() {
        let (s, view, mut draft) = fixture();
        let sizes = (250_000, 600_000, 300_000);
        let head = Point { x_nm: 1_000_000, y_nm: 0 };
        let goal = Point { x_nm: 5_000_000, y_nm: 0 };
        for with_prefix in [false, true] {
            if with_prefix {
                draft.points.push(head);
            }
            let mut state = State { draft: Some(draft.clone()), width_nm: sizes.0, ..Default::default() };
            let fixed = with_prefix.then(|| state.live_route_preview().unwrap());
            state.planning.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
            for _ in 0..100 {
                state.planning.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
                if state.planning.ready.is_some() {
                    break;
                }
            }
            assert_eq!(state.live_route_preview().unwrap().tip, goal);
            // Keep the same points and a reached ready result; only the displayed verdict changes.
            let last_legal = *draft.points.last().unwrap();
            state.planning.visible.as_mut().unwrap().plan.outcome = Outcome::Blocked { last_legal };
            assert_eq!(draft.displayed_route(&state.planning, sizes.0).path.last(), Some(&goal));
            assert_eq!(state.live_route_preview(), fixed);
        }
    }

    /// Radius alone changes the live cache key; transient arc IDs do not change it on repaint.
    #[test]
    fn rounded_route_cache_key_tracks_the_displayed_radius() {
        let (_, _, mut draft) = fixture();
        draft.points.extend([Point { x_nm: 10_000_000, y_nm: 0 }, Point { x_nm: 10_000_000, y_nm: 10_000_000 }]);
        let mut state = State { draft: Some(draft), width_nm: 250_000, ..Default::default() };
        state.corner_radius.select(4_000_000).unwrap();
        let rounded = state.live_route_preview().unwrap();
        assert_eq!(rounded.arcs.len(), 1);
        assert_eq!(rounded.segments[0].2.x_nm, 6_000_000);
        assert_eq!(rounded, state.live_route_preview().unwrap());
        state.corner_radius.select(1_000_000).unwrap();
        let smaller = state.live_route_preview().unwrap();
        assert_eq!(smaller.tip, rounded.tip);
        assert_ne!(smaller, rounded);
    }

    /// The checkbox revokes old previews, follows the request/commit, and cannot alter fixed vertices.
    #[test]
    fn same_net_merge_policy_is_captured_and_locked_with_the_gesture() {
        let (_, view, mut draft) = fixture();
        draft.mode = Mode::Shove;
        let mut state = State { draft: Some(draft), ..Default::default() };
        assert!(!state.merge_same_net);
        let sizes = (250_000, 600_000, 300_000);
        let at = Point { x_nm: 5_000_000, y_nm: 0 };
        state.planning.request(state.draft.as_ref().unwrap(), view.board.target.unwrap(), at, Bend::default(), sizes, None);
        assert!(!state.planning.wanted.as_ref().unwrap().key.request.merge_same_net);
        assert!(state.select_same_net_merge(true));
        assert!(state.planning.wanted.is_none());
        state.planning.request(state.draft.as_ref().unwrap(), view.board.target.unwrap(), at, Bend::default(), sizes, None);
        assert!(state.planning.wanted.as_ref().unwrap().key.request.merge_same_net);
        state.draft.as_mut().unwrap().points.push(at);
        assert!(!state.select_same_net_merge(false));
        assert!(state.draft.as_ref().unwrap().merge_same_net);
        let draft = state.draft.take().unwrap();
        let command = add(&mut state, draft).unwrap();
        assert_eq!(command.params["merge_same_net"], true);
    }

    /// Retain the exact widths after adoption and use them for both paint and the editor's
    /// revision-bound commit. Backspace removes the two generated bends with the clicked end.
    #[test]
    fn narrowed_editor_path_preserves_preview_and_commit_widths() {
        let (_, _, mut draft) = fixture();
        let points = [0, 100_000, 500_000, 1_000_000].map(|x_nm| Point { x_nm, y_nm: 0 }).to_vec();
        let narrowed = Some(NarrowedLeg { index: 1, width_nm: 200_000 });
        draft.adopt_path(points.clone(), 300_000, narrowed);
        let mut state = State { width_nm: 350_000, ..Default::default() };
        let widths = [300_000, 200_000, 300_000];
        assert_eq!(state.planning.preview(&draft, state.width_nm), (points.clone(), Some(widths.to_vec())));
        let command = add(&mut state, draft.clone()).unwrap();
        assert_eq!(command.params["points"], json!(points));
        assert_eq!(command.params["segment_widths_nm"], json!(widths));
        assert_eq!(command.params["expected_revision"], json!(draft.source.revision));
        assert!(state.committed.as_ref().unwrap().segments.iter().map(|segment| segment.3).eq(widths));
        draft.back_vertex();
        assert_eq!(draft.points, points[..1]);
        assert!(draft.segment_widths.is_none());
    }

    /// Replacements keep only the latest target; a click freezes it even before preparation.
    #[test]
    fn coalesced_search_freezes_the_clicked_target_and_preserves_old_valid_preview() {
        let (s, view, draft) = fixture();
        let mut p = Planning::default();
        let sizes = (250_000, 600_000, 300_000);
        let a = Point { x_nm: 1_000_000, y_nm: 0 };
        let b = Point { x_nm: 5_000_000, y_nm: 0 };
        p.request(&draft, view.board.target.unwrap(), a, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(())));
            if p.current_ready() {
                break;
            }
        }
        assert!(p.current_ready());
        p.mark_preparation_requested();
        assert!(p.validation_current());
        assert_eq!(p.preview(&draft, sizes.0).0.last(), Some(&a));
        // Exercise the deferred branch even when this clear target could finish inline.
        p.inline_source = None;
        p.request(&draft, view.board.target.unwrap(), b, Bend::default(), sizes, Some(Action::Vertex { finish: true }));
        assert!(!p.current_ready());
        assert!(!p.validation_current());
        assert_eq!(p.preview(&draft, sizes.0).0.last(), Some(&a));
        p.request(&draft, view.board.target.unwrap(), Point { x_nm: 9_000_000, y_nm: 0 }, Bend::default(), sizes, None);
        let mut result = None;
        for _ in 0..100 {
            p.mark_preparation_requested();
            if let Some(done) = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))) {
                result = Some(done);
                break;
            }
        }
        let Adoption { points, action, .. } = result.unwrap().unwrap();
        assert_eq!(points.last(), Some(&b));
        assert!(matches!(action, Action::Vertex { finish: true }));
        assert_eq!(s.revision(), draft.source.revision);
    }

    /// Cancel, view release, layer/size changes, shared edits and reopen revoke final clicks.
    #[test]
    fn canceled_and_obsolete_searches_never_adopt_their_click() {
        for (mode, warm) in (0..6).flat_map(|mode| [(mode, false), (mode, true)]) {
            let (mut s, mut view, draft) = fixture();
            let mut p = Planning::default();
            let sizes = (250_000, 600_000, 300_000);
            if warm {
                p.request(&draft, view.board.target.unwrap(), Point { x_nm: 1_000_000, y_nm: 0 }, Bend::default(), sizes, None);
                for _ in 0..100 {
                    p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
                    if p.current_ready() {
                        break;
                    }
                }
                assert!(p.current_ready());
            }
            p.request(
                &draft,
                view.board.target.unwrap(),
                Point { x_nm: 5_000_000, y_nm: 0 },
                Bend::default(),
                sizes,
                Some(Action::Vertex { finish: true }),
            );
            // Warm planning may finish inline, but still cannot adopt before validation.
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            match mode {
                0 => p.cancel(),
                1 => view.release_input(),
                2 => view.board.active_layer = None,
                3 => {}
                4 => {
                    s.apply("project.rename", &json!({"name":"Shared edit"})).unwrap();
                }
                _ => {
                    let snapshot = s.snapshot().unwrap();
                    s.open_snapshot(snapshot);
                }
            }
            for _ in 0..100 {
                p.mark_preparation_requested();
                assert!(
                    p.poll(
                        &s,
                        view.input(&s),
                        view.board.active_layer.as_deref(),
                        if mode == 3 { (500_000, 600_000, 300_000) } else { sizes },
                        Some(Ok(()))
                    )
                    .is_none()
                );
            }
            assert!(!p.committing());
            assert!(s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().tracks().is_empty());
        }
    }

    /// A geometric plan alone cannot fix a vertex; downstream full-path validation owns adoption.
    #[test]
    fn clicked_target_waits_for_full_path_validation_and_reports_its_failure() {
        let (s, view, draft) = fixture();
        let mut p = Planning::default();
        let sizes = (250_000, 600_000, 300_000);
        let target = Point { x_nm: 5_000_000, y_nm: 0 };
        p.request(&draft, view.board.target.unwrap(), target, Bend::default(), sizes, Some(Action::Vertex { finish: true }));
        for _ in 0..100 {
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
        }
        assert!(p.current_ready());
        assert!(p.committing());
        assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).is_none(), "unbound old validation cannot fix this target");
        p.mark_preparation_requested();
        let failure = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Err("Class conflict".into()))).unwrap().unwrap_err();
        assert_eq!(failure, "Class conflict");
        assert!(!p.committing());
        assert!(s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().tracks().is_empty());
    }

    /// An exhausted real engine search cannot erase the last legal ghost or authorize a click.
    #[test]
    fn exhausted_search_preserves_visible_path_without_making_it_current() {
        let (s, view, draft) = fixture();
        let mut p = Planning::default();
        let sizes = (250_000, 600_000, 300_000);
        let good = Point { x_nm: 2_000_000, y_nm: 0 };
        p.request(&draft, view.board.target.unwrap(), good, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.current_ready() {
                break;
            }
        }
        assert!(p.current_ready());
        let visible = p.preview(&draft, sizes.0);
        assert_eq!(visible.0.last(), Some(&good));
        // Retain the old display while the deliberately exhausted replacement is deferred.
        p.inline_source = None;
        p.request(&draft, view.board.target.unwrap(), Point { x_nm: 5_000_000, y_nm: 0 }, Bend::default(), sizes, None);
        // Use an actual exhausted engine job; only its caller-supplied budget differs.
        let wanted = p.wanted.as_ref().unwrap();
        let job = s.prepare_route_plan(p.context.as_ref().unwrap(), wanted.key.request.clone(), 1).unwrap();
        p.queue.submit(Queued { id: wanted.generation, job });
        p.submitted = true;
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.status().as_deref() == Some("Route search incomplete") {
                break;
            }
        }
        assert_eq!(p.status().as_deref(), Some("Route search incomplete"));
        assert!(!p.current_ready());
        assert!(p.current_path().is_none(), "display fallback cannot authorize validation");
        assert_eq!(p.preview(&draft, sizes.0), visible, "a failed search must not erase legal geometry");
        p.request(
            &draft,
            view.board.target.unwrap(),
            Point { x_nm: 5_000_000, y_nm: 0 },
            Bend::default(),
            sizes,
            Some(Action::Vertex { finish: true }),
        );
        assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().is_err());
        assert!(s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().tracks().is_empty());
        p.cancel();
        assert_eq!(p.preview(&draft, sizes.0).0, draft.points);
    }

    /// Returning to the fixed head retains the old ghost but validates and adopts only
    /// the prefix. Pending requests supply no candidate.
    #[test]
    fn one_point_reached_plan_keeps_display_separate_from_adoption() {
        let (s, view, mut draft) = fixture();
        let head = Point { x_nm: 2_000_000, y_nm: 0 };
        draft.points.push(head);
        draft.mode = Mode::Shove;
        let mut p = Planning::default();
        let sizes = (250_000, 600_000, 300_000);
        let target = Point { x_nm: 5_000_000, y_nm: 0 };
        p.request(&draft, view.board.target.unwrap(), target, Bend::default(), sizes, None);
        assert!(p.current_path().is_none());
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.current_ready() {
                break;
            }
        }
        assert_eq!(p.current_path().unwrap().last(), Some(&target));
        let visible = p.preview(&draft, sizes.0);
        p.visible.as_mut().unwrap().plan.replacements.push(Replacement { track: Uuid::from_u128(1), points: vec![head, target] });
        let next = s
            .project()
            .unwrap()
            .board_view(view.board.target.unwrap())
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper && layer.id.to_string() != draft.layer)
            .unwrap()
            .id
            .to_string();
        p.request(&draft, view.board.target.unwrap(), head, Bend::default(), sizes, Some(Action::Via(next.clone())));
        for _ in 0..100 {
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            if p.current_ready() {
                break;
            }
        }
        assert!(p.current_ready());
        assert_eq!(p.ready.as_ref().unwrap().plan.points, vec![head]);
        assert_eq!(p.preview(&draft, sizes.0), visible);
        assert_eq!(p.current_path(), Some(draft.points.clone()));
        assert_eq!(p.displacements(&draft, sizes.0).0.len(), 1);
        let validation_replacements = p.current_plan().unwrap().replacements.clone();
        assert!(validation_replacements.is_empty());
        p.mark_preparation_requested();
        let adopted = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, draft.points);
        assert_eq!(adopted.replacements, validation_replacements);
        assert!(matches!(adopted.action, Action::Via(layer) if layer == next));
        assert!(p.current_path().is_none());
    }

    #[test]
    fn first_section_probe_distinguishes_vias_on_each_leg() {
        use pcbcraft_chrome::board::PreviewState;
        let pt = |x_nm, y_nm| Point { x_nm, y_nm };
        for (at, first) in [(pt(3_000_000, -300_000), true), (pt(6_300_000, 3_000_000), false)] {
            let (mut s, view, mut draft) = fixture();
            s.apply(pcbcraft_engine::ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
                .unwrap();
            draft.source = view.input(&s).unwrap();
            draft.mode = Mode::ShoveVias;
            let mut p = Planning::default();
            let sizes = (250_000, 600_000, 300_000);
            let goal = pt(6_000_000, 6_000_000);
            p.request(&draft, view.board.target.unwrap(), goal, Bend { posture: Posture::Orthogonal, flipped: false }, sizes, None);
            for _ in 0..1000 {
                p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
                if p.current_ready() {
                    break;
                }
            }
            assert_eq!(p.current_path().unwrap(), [draft.points[0], pt(6_000_000, 0), goal]);
            for _ in 0..1000 {
                if !p.probe_first() {
                    break;
                }
            }
            assert!(matches!(p.first_result, Some(Some(_))));
            let full = p.immediate(&draft, sizes.0, false).1;
            let now = p.immediate(&draft, sizes.0, true).1;
            assert_eq!(full.len(), 1);
            assert_eq!(now.len(), usize::from(first));
            let ink = shove_ink(full, now, &[], |m| m.via, true);
            assert_eq!(ink[&full[0].via].last().unwrap().1, if first { PreviewState::CommitHatched } else { PreviewState::DeferredDimmed });
        }
    }

    /// NextSection on a multi-section preview retargets to only the first leg, discards
    /// full-path validation until the single-section path validates, and keeps routing open.
    #[test]
    fn place_next_section_retargets_and_revalidates_only_the_first_section() {
        let (s, view, draft) = fixture();
        let mut p = Planning::default();
        let sizes = (250_000, 600_000, 300_000);
        let goal = Point { x_nm: 5_000_000, y_nm: 2_000_000 };
        p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.current_ready() {
                break;
            }
        }
        let full = p.current_path().unwrap();
        assert_eq!(full.len(), 3, "elbow should produce two sections: {full:?}");
        let first_end = full[1];
        p.mark_preparation_requested();
        assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, true))));
        // Even with full-path validation Ok, retargeting must require fresh validation of the single leg.
        assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).is_none());
        assert!(!p.validation_current(), "full-path validation cannot authorize the single-section target");
        for _ in 0..100 {
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            if p.current_ready() {
                break;
            }
        }
        assert_eq!(p.current_path(), Some(vec![draft.points[0], first_end]));
        p.mark_preparation_requested();
        let adopted = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, vec![draft.points[0], first_end]);
        assert!(matches!(adopted.action, Action::Vertex { finish: false }));
    }

    /// Retrying a first-section replan after a retryable failure must bind the retained contact
    /// flag to the planning target, while preserving finishing for a matching contacted target
    /// and for explicit Enter.
    #[test]
    fn next_section_retry_binds_contact_flag_to_planning_target() {
        let (s, view, draft) = fixture();
        let sizes = (250_000, 600_000, 300_000);
        let goal = Point { x_nm: 5_000_000, y_nm: 2_000_000 };

        // 1) Multi-section preview ending on copper B -> replan targets A -> retryable worker
        // failure -> second button click off canvas must treat mismatched last_preview (B, true)
        // as uncontacted and keep routing open at A.
        let mut p = Planning::default();
        p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.current_ready() {
                break;
            }
        }
        let full = p.current_path().unwrap();
        assert_eq!(full.len(), 3);
        let first_end = full[1];
        assert_ne!(first_end, goal);
        p.inline_source = None;
        assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, true))));
        assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
        assert_eq!(p.wanted.as_ref().unwrap().key.request.target, first_end);

        // Simulate a retryable worker-capacity failure on the queued first-section replan.
        p.queue.cancel();
        p.error = Some("Route planning worker saturated".into());
        p.retryable = true;
        let err = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).unwrap().unwrap_err();
        assert!(err.contains("saturated"));
        assert!(!p.committing());
        assert_eq!(p.wanted.as_ref().unwrap().key.request.target, first_end);

        // Second button click while pointer stays off canvas (last_preview still holds (goal, true)).
        assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, true))));
        for _ in 0..100 {
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            if p.current_ready() {
                break;
            }
        }
        assert_eq!(p.current_path(), Some(vec![draft.points[0], first_end]));
        p.mark_preparation_requested();
        let adopted = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, vec![draft.points[0], first_end]);
        assert!(matches!(adopted.action, Action::Vertex { finish: false }), "mismatched contact flag must not finish at first_end");

        // 2) Matching contacted single-section target preserves finishing.
        let mut single = Planning::default();
        let straight = Point { x_nm: 3_000_000, y_nm: 0 };
        single.request(&draft, view.board.target.unwrap(), straight, Bend::default(), sizes, None);
        for _ in 0..100 {
            single.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if single.current_ready() {
                break;
            }
        }
        assert_eq!(single.current_path(), Some(vec![draft.points[0], straight]));
        assert!(single.request_next_section_on_current(&draft, sizes, Bend::default(), Some((straight, true))));
        single.mark_preparation_requested();
        let adopted = single.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, vec![draft.points[0], straight]);
        assert!(matches!(adopted.action, Action::Vertex { finish: true }), "matching contacted single section must still finish");

        // 3) Explicit Enter during the retried first-section action still finishes.
        let mut with_enter = Planning::default();
        with_enter.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
        for _ in 0..100 {
            with_enter.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if with_enter.current_ready() {
                break;
            }
        }
        with_enter.inline_source = None;
        assert!(with_enter.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, true))));
        assert!(with_enter.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
        with_enter.queue.cancel();
        with_enter.error = Some("Route planning worker saturated".into());
        with_enter.retryable = true;
        assert!(with_enter.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).unwrap().is_err());
        assert!(with_enter.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, true))));
        with_enter.finish_pending_vertex();
        for _ in 0..100 {
            assert!(with_enter.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            if with_enter.current_ready() {
                break;
            }
        }
        with_enter.mark_preparation_requested();
        let adopted = with_enter.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, vec![draft.points[0], first_end]);
        assert!(matches!(adopted.action, Action::Vertex { finish: true }), "explicit Enter must still finish");
    }

    /// Off-canvas Place next section must refuse when the displayed preview is no longer current
    /// for the active planning target, so it cannot latch an unshown target's first section.
    #[test]
    fn next_section_on_current_refuses_stale_displayed_preview() {
        let (s, view, draft) = fixture();
        let mut p = Planning::default();
        let sizes = (250_000, 600_000, 300_000);
        let a = Point { x_nm: 2_000_000, y_nm: 2_000_000 };
        let b = Point { x_nm: 6_000_000, y_nm: 1_000_000 };

        p.request(&draft, view.board.target.unwrap(), a, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.current_ready() {
                break;
            }
        }
        assert!(p.current_ready());
        assert_eq!(p.preview(&draft, sizes.0).0.last(), Some(&a));

        // Start planning target B while preview A remains displayed.
        p.inline_source = None;
        p.request(&draft, view.board.target.unwrap(), b, Bend::default(), sizes, None);
        assert!(!p.current_ready());
        assert_eq!(p.preview(&draft, sizes.0).0.last(), Some(&a));
        assert!(
            !p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((b, false))),
            "must refuse while target B is still planning behind displayed preview A"
        );
        assert!(!p.committing());

        // Exhausted search for B leaves preview A visible; button must still refuse.
        let wanted = p.wanted.as_ref().unwrap();
        let job = s.prepare_route_plan(p.context.as_ref().unwrap(), wanted.key.request.clone(), 1).unwrap();
        p.queue.submit(Queued { id: wanted.generation, job });
        p.submitted = true;
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.status().as_deref() == Some("Route search incomplete") {
                break;
            }
        }
        assert_eq!(p.preview(&draft, sizes.0).0.last(), Some(&a));
        assert!(
            !p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((b, false))),
            "must refuse when displayed preview A is not current for exhausted target B"
        );
        assert!(!p.committing());
    }

    /// A refused Finish track in Highlight mode must not leak finish intent into a subsequent
    /// Place next section reusing the same preview, while explicit Enter during the new action
    /// still finishes.
    #[test]
    fn refused_highlight_finish_does_not_leak_into_next_section() {
        let (mut s, view, mut draft) = fixture();
        let revision = s.revision();
        s.apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({
                "layer": draft.layer,
                "width_nm": 500_000,
                "points": [
                    {"x_nm": 4_000_000, "y_nm": -1_000_000},
                    {"x_nm": 4_000_000, "y_nm": 4_000_000}
                ],
                "expected_revision": revision
            }),
        )
        .unwrap();
        draft.source = view.input(&s).unwrap();
        draft.mode = Mode::Highlight;

        let sizes = (250_000, 600_000, 300_000);
        let goal = Point { x_nm: 5_000_000, y_nm: 2_000_000 };

        // Test both off-canvas button (`request_next_section_on_current`) and on-canvas (`request`).
        for use_on_current in [true, false] {
            let mut p = Planning::default();
            p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
            for _ in 0..100 {
                p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
                if p.ready.is_some() {
                    break;
                }
            }
            let ready = p.ready.as_ref().expect("blocked highlight plan should complete");
            assert!(matches!(ready.plan.outcome, Outcome::Blocked { .. }));
            assert!(!ready.plan.start_blocked);
            assert_eq!(ready.plan.points.len(), 3, "later leg blocked in Highlight mode: {:?}", ready.plan.points);
            let first_end = ready.plan.points[1];

            // Finish track on this blocked preview is refused.
            p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, Some(Action::Vertex { finish: true }));
            p.finish_pending_vertex();
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).unwrap().is_err());
            assert!(!p.committing());

            // Reusing the same preview for Place next section must leave routing open.
            if use_on_current {
                assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, false))));
            } else {
                p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, Some(Action::NextSection { finish_if_single: false }));
            }
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            for _ in 0..100 {
                assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
                if p.current_ready() {
                    break;
                }
            }
            assert_eq!(p.current_path(), Some(vec![draft.points[0], first_end]));
            p.mark_preparation_requested();
            let adopted = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
            assert_eq!(adopted.points, vec![draft.points[0], first_end]);
            assert!(
                matches!(adopted.action, Action::Vertex { finish: false }),
                "stale refused finish must not leak into Place next section (use_on_current={use_on_current})"
            );
        }

        // Explicit Enter during the new Place next section action still finishes.
        let mut p = Planning::default();
        p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.ready.is_some() {
                break;
            }
        }
        let first_end = p.ready.as_ref().unwrap().plan.points[1];
        p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, Some(Action::Vertex { finish: true }));
        p.finish_pending_vertex();
        assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).unwrap().is_err());

        assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, false))));
        p.finish_pending_vertex();
        assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
        for _ in 0..100 {
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            if p.current_ready() {
                break;
            }
        }
        p.mark_preparation_requested();
        let adopted = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, vec![draft.points[0], first_end]);
        assert!(matches!(adopted.action, Action::Vertex { finish: true }), "explicit Enter during Place next section must still finish");
    }

    /// A first-section replan must adopt only a single-leg (two-point) plan: a bent replan such as
    /// `[H, C, A]` or a degenerate one-point result must be refused, including across retries,
    /// without leaking that restriction onto a subsequent normal click.
    #[test]
    fn first_section_replan_requires_exactly_one_leg() {
        let (s, view, draft) = fixture();
        let sizes = (250_000, 600_000, 300_000);
        let head = draft.points[0];
        let goal = Point { x_nm: 5_000_000, y_nm: 2_000_000 };

        // Helper that reaches the multi-section preview `[H, A, B]` and retargets to `A`.
        let retarget = || {
            let mut p = Planning::default();
            p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
            for _ in 0..100 {
                p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
                if p.current_ready() {
                    break;
                }
            }
            let base_plan = p.ready.as_ref().unwrap().plan.clone();
            assert_eq!(base_plan.points.len(), 3, "elbow preview should have two sections: {:?}", base_plan.points);
            let first_end = base_plan.points[1];
            p.inline_source = None;
            assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, false))));
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            p.queue.cancel();
            let replan_key = p.wanted.as_ref().unwrap().key.clone();
            assert_eq!(replan_key.request.target, first_end);
            (p, replan_key, base_plan, first_end)
        };

        // 1) Reached bent replan `[H, C, A]` (3 points / 2 legs) is refused, never adopted.
        let (mut p, replan_key, mut bent_plan, first_end) = retarget();
        let bend = Point { x_nm: first_end.x_nm / 2, y_nm: 1_000_000 };
        bent_plan.outcome = Outcome::Reached;
        bent_plan.points = vec![head, bend, first_end];
        p.accept(replan_key.clone(), Ok(Some(bent_plan.clone())));
        assert!(!p.current_ready(), "bent first-section replan must not become validation-ready");
        assert!(p.current_path().is_none());
        let err = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap_err();
        assert_eq!(err, "First section cannot be placed as a single leg.");
        assert!(!p.committing());

        // After refusal, a normal click at the same target may still adopt the bent route.
        p.request(&draft, view.board.target.unwrap(), first_end, Bend::default(), sizes, Some(Action::Vertex { finish: false }));
        assert!(p.current_ready());
        p.mark_preparation_requested();
        let adopted = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, vec![head, bend, first_end]);
        assert!(matches!(adopted.action, Action::Vertex { finish: false }));

        // 2) Degenerate one-point replan `[H]` (0 legs) is also refused.
        let (mut p, replan_key, mut zero_leg_plan, _) = retarget();
        zero_leg_plan.outcome = Outcome::Reached;
        zero_leg_plan.points = vec![head];
        p.accept(replan_key, Ok(Some(zero_leg_plan)));
        assert!(!p.current_ready());
        assert!(p.current_path().is_none());
        let err = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap_err();
        assert_eq!(err, "No previewed section to place.");
        assert!(!p.committing());

        // 3) Retry after a retryable worker failure keeps the single-leg requirement: a bent
        // retried result is refused rather than adopted or retargeted onto the unpreviewed bend.
        let (mut p, replan_key, _, first_end) = retarget();
        p.error = Some("Route planning worker saturated".into());
        p.retryable = true;
        assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).unwrap().is_err());
        assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, false))));
        assert!(p.committing());
        p.accept(replan_key, Ok(Some(bent_plan)));
        assert!(!p.current_ready());
        let err = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap_err();
        assert_eq!(err, "First section cannot be placed as a single leg.");
        assert!(!p.committing());
        assert_eq!(p.wanted.as_ref().unwrap().key.request.target, first_end, "retry refusal must not retarget onto an unpreviewed bend");
    }

    /// A pending via must attach only when the displayed preview path matches the current reached
    /// via request, never to a stale displayed path's endpoint while a new target is planning.
    #[test]
    fn pending_via_does_not_attach_to_stale_displayed_route_preview() {
        let (s, view, draft) = fixture();
        let back = s
            .project()
            .unwrap()
            .board_view(view.board.target.unwrap())
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == LayerPurpose::Copper && l.id.to_string() != draft.layer)
            .unwrap()
            .id
            .to_string();
        let sizes = (250_000, 600_000, 300_000);
        let goal_a = Point { x_nm: 5_000_000, y_nm: 0 };
        let goal_b = Point { x_nm: 8_000_000, y_nm: 3_000_000 };

        let mut p = Planning::default();
        p.request(&draft, view.board.target.unwrap(), goal_a, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.current_ready() {
                break;
            }
        }
        assert!(p.current_ready());
        assert_eq!(p.preview(&draft, sizes.0).0.last(), Some(&goal_a));

        // Request a via at B without completing it inline: visible still holds A while wanted is B.
        p.inline_source = None;
        p.request(&draft, view.board.target.unwrap(), goal_b, Bend::default(), sizes, Some(Action::Via(back.clone())));
        assert_eq!(p.via_layer(), Some(back.as_str()));
        assert_eq!(p.preview(&draft, sizes.0).0.last(), Some(&goal_a));
        assert_eq!(p.preview_via_layer(&draft, sizes.0), None, "pending via must not attach to stale endpoint A");
        assert!(draft.displayed_route(&p, sizes.0).changes.is_empty(), "neither paint pass should see a via at A");

        // Once B's plan is current and displayed, the pending via attaches to B.
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.current_ready() {
                break;
            }
        }
        assert!(p.current_ready());
        assert_eq!(p.preview(&draft, sizes.0).0.last(), Some(&goal_b));
        assert_eq!(p.preview_via_layer(&draft, sizes.0), Some(back.as_str()), "pending via should attach once B is displayed");
        let route = draft.displayed_route(&p, sizes.0);
        assert_eq!(route.changes, [(route.path.len() - 1, back.clone())]);
        assert_eq!(route.path.last(), Some(&goal_b));

        // A one-point via request at a fixed vertex leaves stale multi-point `visible` on screen;
        // preview_via_layer must refuse to attach the via to that stale tail's endpoint, while
        // allowing a one-point via when no stale tail is displayed (preview ends at `head`).
        let mut draft2 = draft.clone();
        let head = Point { x_nm: 2_000_000, y_nm: 0 };
        draft2.points.push(head);
        draft2.mode = Mode::Shove;
        let mut p2 = Planning::default();
        p2.request(&draft2, view.board.target.unwrap(), goal_b, Bend::default(), sizes, None);
        for _ in 0..100 {
            p2.poll(&s, view.input(&s), Some(&draft2.layer), sizes, None);
            if p2.current_ready() {
                break;
            }
        }
        assert!(p2.current_ready());
        p2.request(&draft2, view.board.target.unwrap(), head, Bend::default(), sizes, Some(Action::Via(back.clone())));
        for _ in 0..100 {
            p2.poll(&s, view.input(&s), Some(&draft2.layer), sizes, None);
            if p2.current_ready() {
                break;
            }
        }
        assert!(p2.current_ready());
        assert_eq!(p2.preview(&draft2, sizes.0).0.last(), Some(&goal_b));
        assert_eq!(p2.preview_via_layer(&draft2, sizes.0), None, "stale displayed tail must not receive fixed-head via");

        let mut p3 = Planning::default();
        p3.request(&draft2, view.board.target.unwrap(), head, Bend::default(), sizes, Some(Action::Via(back.clone())));
        for _ in 0..100 {
            p3.poll(&s, view.input(&s), Some(&draft2.layer), sizes, None);
            if p3.current_ready() {
                break;
            }
        }
        assert!(p3.current_ready());
        assert_eq!(p3.preview(&draft2, sizes.0).0.last(), Some(&head));
        assert_eq!(p3.preview_via_layer(&draft2, sizes.0), Some(back.as_str()), "fixed-head via attaches when preview ends at head");
    }

    /// Switching routing mode mid-route keeps fixed vertices, widths, layer changes, and
    /// already-adopted displacements, forwards them to subsequent planning requests and `ADD_TRACKS`,
    /// keeps `merge_same_net` locked, and still refuses mode changes while committing.
    #[test]
    fn mid_route_mode_switch_keeps_prefix_and_displacements_while_locking_merge_policy() {
        let (_, view, mut draft) = fixture();
        draft.mode = Mode::Shove;
        draft.merge_same_net = true;
        let pts = [
            Point { x_nm: 0, y_nm: 0 },
            Point { x_nm: 2_000_000, y_nm: 0 },
            Point { x_nm: 4_000_000, y_nm: 1_000_000 },
            Point { x_nm: 6_000_000, y_nm: 1_000_000 },
        ];
        draft.points = pts.to_vec();
        let repl =
            Replacement { track: Uuid::from_u128(42), points: vec![Point { x_nm: 0, y_nm: 5_000_000 }, Point { x_nm: 8_000_000, y_nm: 5_000_000 }] };
        let via_move = ViaMove { via: Uuid::from_u128(99), at: Point { x_nm: 3_000_000, y_nm: 4_000_000 } };
        draft.replacements = vec![repl.clone()];
        draft.via_moves = vec![via_move];

        let mut state = State { draft: Some(draft), mode: Mode::Shove, merge_same_net: true, ..Default::default() };
        let sizes = (250_000, 600_000, 300_000);
        let goal = Point { x_nm: 9_000_000, y_nm: 1_000_000 };

        // Same-net merge policy stays locked once a prefix exists, while routing mode can switch.
        assert!(!state.can_change_policy());
        assert!(state.can_change_mode());
        assert!(!state.select_same_net_merge(false));
        assert!(state.select_mode(Mode::Walkaround));

        let active = state.draft.as_ref().unwrap();
        assert_eq!(active.mode, Mode::Walkaround);
        assert_eq!(active.points, pts);
        assert_eq!(active.replacements.as_slice(), std::slice::from_ref(&repl));
        assert_eq!(active.via_moves, [via_move]);

        // Planning in Walkaround forwards the kept displacements in the Request.
        state.planning.request(active, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
        let req = &state.planning.wanted.as_ref().unwrap().key.request;
        assert_eq!(req.mode, Mode::Walkaround);
        assert_eq!(req.fixed.len(), 3);
        assert_eq!(req.replacements.as_slice(), std::slice::from_ref(&repl));
        assert_eq!(req.via_moves, [via_move]);

        // A latched committing action refuses mode switches until completed or canceled.
        state.planning.wanted.as_mut().unwrap().action = Some(Action::Vertex { finish: true });
        assert!(!state.can_change_mode());
        assert!(!state.select_mode(Mode::Shove));

        // Final ADD_TRACKS payload keeps replacements, via_moves, and merge_same_net even in Walkaround.
        let draft = state.draft.take().unwrap();
        let command = add(&mut state, draft).unwrap();
        assert_eq!(command.params["points"], json!(pts));
        assert_eq!(command.params["replacements"], json!([repl]));
        assert_eq!(command.params["via_moves"], json!([via_move]));
        assert_eq!(command.params["merge_same_net"], true);
    }

    /// Backspace rolls displacements back to the matching adoption snapshot, keeps
    /// `shove_prefix_dirty` set across repeated Backspaces inside a split shove adoption and
    /// across a switch to Walkaround, rolls back via-placement displacements, and preserves
    /// earlier via moves in `Planning::request`.
    #[test]
    fn mixed_mode_backspace_rolls_back_displacements_and_preserves_prior_via_moves() {
        let (_, view, mut draft) = fixture();
        draft.mode = Mode::ShoveVias;
        let sizes = (250_000, 600_000, 300_000);
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let (p0, p1, p2, p3, p4) = (p(0, 0), p(2_000_000, 0), p(4_000_000, 1_000_000), p(6_000_000, 1_000_000), p(8_000_000, 1_000_000));
        let follower = Replacement { track: Uuid::from_u128(11), points: vec![p(1_000_000, 2_000_000), p(1_000_000, 4_000_000)] };
        let via_move = ViaMove { via: Uuid::from_u128(22), at: p(1_000_000, 4_000_000) };
        let rail = Replacement { track: Uuid::from_u128(33), points: vec![p(3_000_000, 5_000_000), p(7_000_000, 5_000_000)] };

        // Step 1 (ShoveVias): single leg moving a via and its follower track.
        draft.adopt_path(vec![p0, p1], sizes.0, None);
        draft.adopt_displacements(vec![follower.clone()], vec![via_move]);

        // Step 2 (Shove): 3-segment adoption adding a track replacement.
        let mut state = State { draft: Some(draft), mode: Mode::ShoveVias, ..Default::default() };
        assert!(state.select_mode(Mode::Shove));
        {
            let active = state.draft.as_mut().unwrap();
            active.adopt_path(vec![p0, p1, p2, p3, p4], sizes.0, None);
            active.adopt_displacements(vec![follower.clone(), rail.clone()], vec![via_move]);
        }

        // First Backspace splits the 3-segment adoption: rolls back to Step 1's snapshot,
        // marks the prefix dirty, and keeps prior via_moves in Planning::request.
        {
            let active = state.draft.as_mut().unwrap();
            active.back_vertex();
            active.rollback_displacements();
            assert_eq!(active.points, vec![p0, p1, p2, p3]);
            assert_eq!(active.replacements.as_slice(), std::slice::from_ref(&follower));
            assert_eq!(active.via_moves, [via_move]);
            assert_eq!(active.shove_prefix_dirty, Some(Mode::Shove));
        }
        state.planning.request(state.draft.as_ref().unwrap(), view.board.target.unwrap(), p3, Bend::default(), sizes, None);
        let req = &state.planning.wanted.as_ref().unwrap().key.request;
        assert_eq!(req.mode, Mode::Shove);
        assert_eq!(req.replacements.as_slice(), std::slice::from_ref(&follower));
        assert_eq!(req.via_moves, [via_move]);

        // Second Backspace while still inside the split adoption keeps `shove_prefix_dirty` set.
        {
            let active = state.draft.as_mut().unwrap();
            active.back_vertex();
            active.rollback_displacements();
            assert_eq!(active.points, vec![p0, p1, p2]);
            assert_eq!(active.shove_prefix_dirty, Some(Mode::Shove));
        }

        // Switching to Walkaround while dirty must NOT clear `shove_prefix_dirty`.
        assert!(state.select_mode(Mode::Walkaround));
        let active = state.draft.as_mut().unwrap();
        assert_eq!(active.shove_prefix_dirty, Some(Mode::Shove));
        assert_eq!(active.replacements.as_slice(), std::slice::from_ref(&follower));
        assert_eq!(active.via_moves, [via_move]);

        // Backspace again lands exactly on Step 1's adoption boundary -> clean again.
        active.back_vertex();
        active.rollback_displacements();
        assert_eq!(active.points, vec![p0, p1]);
        assert_eq!(active.shove_prefix_dirty, None);
        assert_eq!(active.replacements.as_slice(), std::slice::from_ref(&follower));
        assert_eq!(active.via_moves, [via_move]);

        // Placing a layer-change via with extra displacement and undoing it restores Step 1 cleanly.
        active.changes.push((1, "back".into()));
        active.adopt_displacements(vec![follower.clone(), rail], vec![via_move]);
        active.changes.pop();
        active.rollback_displacements();
        assert_eq!(active.shove_prefix_dirty, None);
        assert_eq!(active.replacements.as_slice(), std::slice::from_ref(&follower));
        assert_eq!(active.via_moves, [via_move]);

        // Backspace to the origin clears all displacements cleanly.
        active.back_vertex();
        active.rollback_displacements();
        assert_eq!(active.points, vec![p0]);
        assert_eq!(active.shove_prefix_dirty, None);
        assert!(active.replacements.is_empty());
        assert!(active.via_moves.is_empty());
    }

    /// A failed dirty-prefix repair must not overwrite `draft.mode` or `state.mode`:
    /// both the selected menu policy and the continuation stay in Walkaround.
    #[test]
    fn refused_dirty_repair_preserves_selected_draft_mode() {
        let (session, view, mut draft) = fixture();
        draft.mode = Mode::Shove;
        let sizes = (250_000, 600_000, 300_000);
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let (p0, p1, p2, p3) = (p(0, 0), p(2_000_000, 0), p(4_000_000, 0), p(6_000_000, 0));
        let rail = Replacement { track: Uuid::from_u128(77), points: vec![p(0, 5_000_000), p(8_000_000, 5_000_000)] };
        draft.adopt_path(vec![p0, p1, p2], sizes.0, None);
        draft.adopt_displacements(vec![rail], Vec::new());

        let mut state = State { draft: Some(draft), mode: Mode::Shove, ..Default::default() };
        {
            let active = state.draft.as_mut().unwrap();
            active.back_vertex();
            active.rollback_displacements();
            assert_eq!(active.shove_prefix_dirty, Some(Mode::Shove));
        }
        assert!(state.select_mode(Mode::Walkaround));
        assert_eq!(state.policy().0, Mode::Walkaround);
        assert_eq!(state.draft.as_ref().unwrap().mode, Mode::Walkaround);

        // Request a head repair in Shove mode without mutating draft.mode, then refuse it.
        let active = state.draft.as_ref().unwrap();
        state.planning.request(active, view.board.target.unwrap(), p1, Bend::default(), sizes, Some(Action::Vertex { finish: true }));
        let repair_key = state.planning.wanted.as_ref().unwrap().key.clone();
        assert_eq!(repair_key.request.mode, Mode::Shove);
        state.planning.accept(repair_key, Err("Blocked repair".into()));
        let result = state.planning.poll(&session, view.input(&session), Some(&active.layer), sizes, None);
        assert!(matches!(result, Some(Err(_))));

        // Selected mode in both menu policy and live draft remains Walkaround.
        assert_eq!(state.policy().0, Mode::Walkaround);
        assert_eq!(state.draft.as_ref().unwrap().mode, Mode::Walkaround);

        // Retry without undoing the dirty prefix. The actual continuation must use Walkaround.
        state.planning.request(active, view.board.target.unwrap(), p3, Bend::default(), sizes, None);
        for _ in 0..100 {
            state.planning.poll(&session, view.input(&session), Some(&active.layer), sizes, None);
            if state.planning.current_ready() {
                break;
            }
        }
        assert_eq!(state.planning.current_path(), Some(vec![p0, p1, p3]));
        assert_eq!(state.planning.wanted.as_ref().unwrap().key.request.mode, Mode::Walkaround);
    }

    /// When a dirty split prefix has been repaired, `immediate(..., true)` uses the repaired
    /// prefix displacements instead of leaking stale/empty `draft.replacements`, and `cancel()`
    /// clears `repaired`, `first_probe`, and `first_result`.
    #[test]
    fn dirty_prefix_repair_immediate_uses_repaired_displacements() {
        let (mut session, view, mut draft) = fixture();
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let sizes = (250_000, 600_000, 300_000);
        let rail_pts = [p(-2_000_000, 1_000_000), p(12_000_000, 1_000_000)];
        session
            .apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({"layer": draft.layer, "width_nm": sizes.0, "points": rail_pts, "expected_revision": session.revision()}),
            )
            .unwrap();
        let rail_id = session.project().unwrap().boards().next().unwrap().tracks()[0].id;
        draft.source = view.input(&session).unwrap();
        draft.mode = Mode::Shove;
        let (p0, p1, p2) = (p(0, 0), p(1_000_000, 1_000_000), p(4_000_000, 1_000_000));
        let stale = Replacement { track: rail_id, points: vec![p(-2_000_000, 2_000_000), p(12_000_000, 2_000_000)] };
        draft.adopt_path(vec![p0, p1, p2], sizes.0, None);
        draft.adopt_displacements(vec![stale], Vec::new());
        draft.back_vertex();
        draft.rollback_displacements();
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::Shove));
        assert!(draft.replacements.is_empty());

        let mut planning = Planning::default();
        let goal = p(5_000_000, 3_000_000);
        // In Shove mode with a multi-section preview and no first_result yet, immediate(..., true)
        // must fall back to the repaired prefix displacements rather than empty draft.replacements.
        planning.request(&draft, view.board.target.unwrap(), goal, Bend { posture: Posture::Orthogonal, flipped: false }, sizes, None);
        for _ in 0..1000 {
            planning.poll(&session, view.input(&session), Some(&draft.layer), sizes, None);
            if planning.current_ready() {
                break;
            }
        }
        assert!(planning.repaired.is_some());
        assert!(planning.current_path().unwrap().len() >= 4);
        assert!(planning.first_result.is_none());
        let repaired_rail = planning.repaired.as_ref().unwrap().plan.replacements.clone();
        assert!(repaired_rail.iter().any(|r| r.track == rail_id));
        assert_eq!(planning.immediate(&draft, sizes.0, true).0, repaired_rail.as_slice());

        // Switching to Walkaround keeps the repaired displacements in immediate(..., true) even
        // though Walkaround does not run first-section shove probes.
        draft.mode = Mode::Walkaround;
        planning.request(&draft, view.board.target.unwrap(), goal, Bend { posture: Posture::Orthogonal, flipped: false }, sizes, None);
        for _ in 0..1000 {
            planning.poll(&session, view.input(&session), Some(&draft.layer), sizes, None);
            if planning.current_ready() {
                break;
            }
        }
        assert!(!planning.probe_first());
        assert_eq!(planning.immediate(&draft, sizes.0, true).0, repaired_rail.as_slice());

        planning.cancel();
        assert!(planning.repaired.is_none());
        assert!(planning.first_probe.is_none());
        assert!(planning.first_result.is_none());
    }
}
