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
    CircleEntry {
        remove_loops_modifier: bool,
    },
    Vertex {
        finish: bool,
        remove_loops_modifier: bool,
    },
    /// Commit only the first previewed section; with one section, match a click's finish rule.
    NextSection {
        finish_if_single: bool,
    },
    Via(String),
}

impl Action {
    /// Modifier captured by the placement itself, before a possible later Finish.
    pub(super) fn cleanup_held(&self) -> bool {
        match self {
            Self::Vertex { remove_loops_modifier, .. } | Self::CircleEntry { remove_loops_modifier } => *remove_loops_modifier,
            Self::NextSection { .. } | Self::Via(_) => false,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    source: ViewInput,
    board: BoardTarget,
    request: Request,
    /// A head-only solve for a shortened prefix, with or without a continuation.
    repair: bool,
    /// The draft's fixed vertices, which identify the gesture step this request belongs to.
    prefix: Vec<Point>,
    /// The fixed vertices the plan continues from: `prefix`, or `prefix` with its last vertices
    /// slid along their own leg by [`slid_prefix`]. Display, validation and adoption all use these.
    fixed_points: Vec<Point>,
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
#[derive(Clone, Copy)]
enum ExplicitFinish {
    /// Double-click or menu Finish owns the whole leg, even at an adjusted endpoint.
    Placement,
    /// An independent Finish may arrive before we know if the click reached copper.
    Later(FinishPolicy),
}
struct Wanted {
    key: Key,
    generation: u64,
    action: Option<Action>,
    finish: Option<ExplicitFinish>,
    /// Retargeted to a preview's first leg; only a two-point single-leg plan may adopt.
    first_section_replan: bool,
    /// Target request waiting for a dirty-prefix repair at `head` to supply displacements.
    repair_followup: Option<Key>,
}
impl Wanted {
    fn clear_finish(&mut self) {
        self.finish = None;
    }

    /// Use a later explicit policy only for continuing placements, including automatic
    /// contact attempts adjusted short of their target.
    fn deferred_finish(&self, adjusted: bool) -> Option<FinishPolicy> {
        let ExplicitFinish::Later(policy) = self.finish? else { return None };
        match self.action.as_ref()? {
            // An automatic finish that fell short is just a continuing bend.
            Action::Vertex { finish, .. } if adjusted || !finish => Some(policy),
            Action::NextSection { finish_if_single } if adjusted || !finish_if_single => Some(policy),
            _ => None,
        }
    }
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
        let mut points = self.key.fixed_points.clone();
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
    /// Contact memory belongs to the fixed geometry, which can change on an inline or queued repair.
    pub(super) snap: Option<LatchedSnap>,
    /// Last hovered target for the off-canvas Place next section button.
    pub(super) last_preview: Option<(Point, bool)>,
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
    /// Clear the latched magnetic snap target and last hovered preview target so contact
    /// snapping cannot reuse copper positions invalidated by a rollback, repair, or reset.
    pub(super) fn clear_contacts(&mut self) {
        self.snap = None;
        self.last_preview = None;
    }

    /// Cancel adoption immediately, independently of when the worker acknowledges cancellation.
    pub(super) fn cancel(&mut self) {
        self.queue.cancel();
        self.inline_source = None;
        self.wanted = None;
        self.ready = None;
        self.visible = None;
        if self.repaired.take().is_some() {
            self.clear_contacts();
        }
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
        // A split shove must repair the same head the pointer snapped against. Sliding it toward
        // the target could move that contact away again. Normal slides resume after adoption.
        let locked = if draft.shove_prefix_dirty.is_some() { draft.points.len() } else { draft.locked_prefix.min(draft.points.len()) };
        let fixed_points = slid_prefix(&draft.points, &draft.changes, at, bend.posture, sizes.0)
            .filter(|slid| {
                slid[..locked] == draft.points[..locked] && draft.contacts.iter().all(|(index, _)| slid.get(*index) == draft.points.get(*index))
            })
            .unwrap_or_else(|| draft.points.clone());
        let head = fixed_points.last().copied().unwrap_or(at);
        let request = Request {
            mode: draft.mode,
            merge_same_net: draft.merge_same_net,
            fixed: {
                let mut pieces: Vec<_> = fixed_points
                    .windows(2)
                    .zip(segment_layers(&draft.start, &draft.changes, fixed_points.len()))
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
                        .map(|(at, _)| pcbcraft_engine::board::route::FixedCopper::Via { at: fixed_points[*at], diameter_nm: sizes.1 }),
                );
                pieces
            },
            replacements: draft.replacements.clone(),
            via_moves: draft.via_moves.clone(),
            head,
            target: at,
            layer,
            origin: fixed_points.first().copied().map(|point| (point, start_layer)),
            width_nm: sizes.0,
            posture: bend.posture,
            flipped: bend.flipped,
            previous: Vec::new(),
        };
        let mut key = Key {
            source: draft.source,
            board,
            request,
            repair: false,
            prefix: draft.points.clone(),
            fixed_points,
            prefix_widths: draft.segment_widths.clone(),
            changes: draft.changes.clone(),
            sizes,
        };
        // Hints are semantic continuity, not another input generation. Reuse them only from
        // this exact head/layer/size/posture and source, never across a vertex or via.
        if let Some(ready) = &self.visible
            && ready.key.source == key.source
            && ready.key.prefix == key.prefix
            && ready.key.fixed_points == key.fixed_points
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
            repair.repair = true;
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
                    self.prepared_generation = None;
                    wanted.clear_finish();
                    wanted.first_section_replan = false;
                }
                wanted.action = action.or(wanted.action.take());
                return;
            }
            key.request.previous = hint;
        }
        self.queue.cancel();
        self.generation = self.generation.wrapping_add(1);
        self.wanted = Some(Wanted { key, generation: self.generation, action, finish: None, first_section_replan: false, repair_followup });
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
        wanted.clear_finish();
        wanted.action = Some(if wanted.first_section_replan {
            Action::Vertex { finish: false, remove_loops_modifier: false }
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
    /// A next-section replan becomes a Vertex but still represents the captured partial click.
    pub(super) fn pending_first_only(&self) -> Option<bool> {
        let wanted = self.wanted.as_ref()?;
        Some(matches!(wanted.action.as_ref()?, Action::NextSection { .. }) || wanted.first_section_replan)
    }
    /// Only hover samples live keys. A pending click owns both positive and negative intent.
    pub(super) fn pending_modifier(&self) -> Option<bool> {
        let wanted = self.wanted.as_ref()?;
        let action = wanted.action.as_ref()?;
        Some(self.deferred_finish().map_or_else(|| action.cleanup_held(), |finish| finish.modifier))
    }
    /// An explicit finish after a nonfinishing click revises the terminal contact, not
    /// closures earlier on the captured leg. Keep this distinction through a section replan.
    pub(super) fn deferred_finish(&self) -> Option<FinishPolicy> {
        let wanted = self.wanted.as_ref()?;
        let adjusted = self.ready.as_ref().is_some_and(|r| r.key == wanted.key && r.plan.adjusted_target.is_some());
        wanted.deferred_finish(adjusted)
    }
    /// Bind Finish to this placement so later key changes cannot replace its policy.
    pub(super) fn mark_finishing_click(&mut self) {
        if let Some(wanted) = &mut self.wanted {
            wanted.finish = Some(ExplicitFinish::Placement);
        }
    }
    /// Retain Enter/double-click finishing while an already captured vertex is still pending.
    /// Via actions keep their separate layer-transition intent.
    pub(super) fn finish_pending_vertex(&mut self, policy: FinishPolicy) {
        if let Some(wanted) = &mut self.wanted
            && wanted.finish.is_none()
            && matches!(wanted.action, Some(Action::Vertex { .. } | Action::NextSection { .. }))
        {
            self.prepared_generation = None;
            wanted.finish = Some(ExplicitFinish::Later(policy));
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
    /// Retain displayed geometry under its captured source and fixed prefix. A displayed plan
    /// brings the fixed vertices it continues from, which [`slid_prefix`] may have moved, so the
    /// painted path is the one a click adopts.
    pub(super) fn preview(&self, draft: &Draft, width: i64) -> (Vec<Point>, Option<Vec<i64>>) {
        let ready = self.displayed_ready(draft, width);
        let path = ready.map_or_else(|| draft.points.clone(), Ready::points);
        let widths = draft.widths(path.len(), width, ready.and_then(|ready| ready.plan.narrowed));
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
        self.displayed_ready(draft, width).map(|ready| &ready.plan)
    }
    /// The retained result behind [`Self::displayed`], with the key it was planned for.
    fn displayed_ready(&self, draft: &Draft, width: i64) -> Option<&Ready> {
        self.visible.as_ref().filter(|ready| {
            ready.key.source == draft.source
                && ready.key.prefix == draft.points
                && ready.key.prefix_widths == draft.segment_widths
                && ready.key.changes == draft.changes
                && ready.key.request.width_nm == width
                && ready.key.request.layer.to_string() == draft.layer
                && ready.key.request.mode == draft.mode
                && ready.key.request.merge_same_net == draft.merge_same_net
        })
    }
    /// Return the cached dirty-prefix repair only when it matches `draft`'s dirty shove mode,
    /// source authority, prefix geometry, `fixed_points`, widths, layer changes, active layer,
    /// merge policy, and base displacements.
    fn matching_repair(&self, draft: &Draft, width: i64, fixed_points: &[Point]) -> Option<&Ready> {
        self.repaired.as_ref().filter(|r| {
            draft.shove_prefix_dirty == Some(r.key.request.mode)
                && r.key.source == draft.source
                && r.key.prefix == draft.points
                && r.key.fixed_points.as_slice() == fixed_points
                && r.key.prefix_widths == draft.segment_widths
                && r.key.changes == draft.changes
                && r.key.request.width_nm == width
                && r.key.request.layer.to_string() == draft.layer
                && r.key.request.merge_same_net == draft.merge_same_net
                && r.key.request.replacements == draft.replacements
                && r.key.request.via_moves == draft.via_moves
        })
    }
    /// A hover may slide the last corner or shove more copper. Neither is a fixed snap target.
    /// Until the unslid head has a matching repair the rollback snapshot is not authoritative.
    pub(super) fn snap_displacements<'a>(
        &'a self,
        draft: &'a Draft,
        bend: Bend,
        sizes: (i64, i64, i64),
    ) -> Option<(&'a [Replacement], &'a [ViaMove])> {
        if draft.shove_prefix_dirty.is_none() {
            return Some((&draft.replacements, &draft.via_moves));
        }
        let repaired = self.matching_repair(draft, sizes.0, &draft.points)?;
        let key = &repaired.key;
        (key.sizes == sizes && key.request.posture == bend.posture && key.request.flipped == bend.flipped)
            .then_some((&repaired.plan.replacements, &repaired.plan.via_moves))
    }
    /// Painting may show a slid preview or fall back to the last adopted geometry during repair.
    fn base_displacements<'a>(&'a self, draft: &'a Draft, width: i64) -> (&'a [Replacement], &'a [ViaMove]) {
        let fixed_points = self.displayed_ready(draft, width).map_or(draft.points.as_slice(), |ready| ready.key.fixed_points.as_slice());
        if let Some(repaired) = self.matching_repair(draft, width, fixed_points) {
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
                if key.repair {
                    if plan.outcome != Outcome::Reached || plan.points != [key.request.head] {
                        self.error = Some("Cannot repair the shortened route prefix".into());
                        return;
                    }
                    self.clear_contacts();
                }
                if let Some(wanted) = self.wanted.as_mut().filter(|w| w.key == key)
                    && let Some(followup) = &mut wanted.repair_followup
                {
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
                if ready.key.repair {
                    self.repaired = Some(ready.clone());
                }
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
            wanted.clear_finish();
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
                wanted.clear_finish();
                wanted.first_section_replan = false;
                return Some(Err(self.status().unwrap_or_default()));
            }
            if next_section {
                if ready.plan.points.len() < 2 {
                    wanted.action = None;
                    wanted.clear_finish();
                    return Some(Err("No previewed section to place.".into()));
                }
                if ready.plan.points.len() >= 3 {
                    // Re-plan and validate only the first previewed leg so later sections, their
                    // displacements and any subsequent via/layer changes are never committed.
                    let finish = wanted.finish;
                    let next_key = ready.first_section_key();
                    self.queue.cancel();
                    self.generation = self.generation.wrapping_add(1);
                    self.wanted = Some(Wanted {
                        key: next_key,
                        generation: self.generation,
                        action: Some(Action::Vertex { finish: false, remove_loops_modifier: false }),
                        finish,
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
                    wanted.clear_finish();
                    wanted.first_section_replan = false;
                    return Some(Err(self.status().unwrap_or_default()));
                }
                if wanted.first_section_replan && ready.plan.points.len() != 2 {
                    wanted.action = None;
                    wanted.clear_finish();
                    wanted.first_section_replan = false;
                    return Some(Err(if ready.plan.points.len() < 2 {
                        "No previewed section to place.".into()
                    } else {
                        "First section cannot be placed as a single leg.".into()
                    }));
                }
                let points = ready.points();
                if let Err(error) = pcbcraft_engine::board::track::validate_path_point_count(points.len()) {
                    wanted.action = None;
                    wanted.clear_finish();
                    wanted.first_section_replan = false;
                    return Some(Err(error));
                }
                if points.len() >= 2 {
                    match validation {
                        None => return None,
                        Some(Err(error)) => {
                            wanted.action = None;
                            wanted.clear_finish();
                            wanted.first_section_replan = false;
                            return Some(Err(error));
                        }
                        Some(Ok(())) => {}
                    }
                }
                let deferred = wanted.deferred_finish(adjusted);
                let mut action = wanted.action.take()?;
                let explicit = wanted.finish.is_some();
                let remove_loops_modifier = deferred.map_or_else(|| action.cleanup_held(), |finish| finish.modifier);
                if let Action::NextSection { finish_if_single } = action {
                    let finish = explicit || (!adjusted && finish_if_single);
                    action = Action::Vertex { finish, remove_loops_modifier };
                } else if adjusted {
                    // The actual endpoint is clear of the contacted object, so this fixes a bend
                    // without automatically terminating on copper beneath the blocked cursor.
                    action = Action::Vertex { finish: explicit, remove_loops_modifier };
                } else if explicit {
                    action = Action::Vertex { finish: true, remove_loops_modifier };
                }
                self.wanted = None;
                if self.repaired.is_some() {
                    self.snap = None;
                    self.last_preview = None;
                }
                return Some(Ok(Adoption {
                    points,
                    narrowed: ready.plan.narrowed,
                    repaired_prefix: self
                        .repaired
                        .take()
                        .filter(|r| {
                            r.key.prefix == ready.key.prefix
                                && r.key.fixed_points == ready.key.fixed_points
                                && r.key.prefix_widths == ready.key.prefix_widths
                                && r.key.changes == ready.key.changes
                                && r.key.sizes == sizes
                        })
                        .map(|r| {
                            let segs = r.key.fixed_points.len().saturating_sub(1);
                            DisplacementSnapshot {
                                points: r.key.fixed_points,
                                changes: r.key.changes.len(),
                                segment_widths: r.key.prefix_widths.unwrap_or_else(|| vec![r.key.sizes.0; segs]),
                                via_sizes: (r.key.sizes.1, r.key.sizes.2),
                                shove_mode: r.key.request.mode.shoves().then_some(r.key.request.mode),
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

/// The unit lattice step of a horizontal, vertical or 45° leg from `a` to `b`, such as `(1, -1)`.
/// `None` for a zero-length leg or one at any other angle, such as a step of a followed circle.
fn lattice_step(a: Point, b: Point) -> Option<(i64, i64)> {
    let (dx, dy) = (b.x_nm - a.x_nm, b.y_nm - a.y_nm);
    Posture::Diagonal.allows(a, b).then_some((dx.signum(), dy.signum()))
}

/// The fixed vertices `points` with their last vertices slid so the posture leg to `to` is one
/// straight or 45° segment, when that leg would otherwise have a part shorter than `tolerance_nm`:
/// a sideways step of less than a track width just before a pad or a lined-up point.
///
/// The leg's short part is dropped as in the group's centerline (a short 45° part leaves the
/// straight direction, a short straight part leaves the 45° one). The vertices that already run in
/// that direction up to the head move with the corner before them, which slides along its own
/// incoming leg until the run lies on the line through `to`. Every earlier leg keeps its
/// direction and the vertex count is unchanged. Returns `None`, so the caller keeps `points`, when
/// the leg needs no change, there is no fixed leg to slide along (one fixed vertex, or a straight
/// run back to the start), a moved vertex carries a via, the corner's leg is not horizontal,
/// vertical or 45°, the slide is not a whole number of nanometres, or it would reverse the corner's
/// leg or carry the head past `to`.
fn slid_prefix(points: &[Point], changes: &[(usize, String)], to: Point, posture: Posture, tolerance_nm: i64) -> Option<Vec<Point>> {
    let &head = points.last()?;
    if head == to || posture.allows(head, to) {
        return None;
    }
    let (dx, dy) = (to.x_nm - head.x_nm, to.y_nm - head.y_nm);
    let (adx, ady) = (dx.abs(), dy.abs());
    let minor = adx.min(ady);
    let run = if minor < tolerance_nm {
        if adx > ady { (dx.signum(), 0) } else { (0, dy.signum()) }
    } else if posture == Posture::Diagonal && adx.max(ady) - minor < tolerance_nm {
        (dx.signum(), dy.signum())
    } else {
        return None;
    };
    // The corner is the last vertex whose incoming leg does not already run in that direction.
    let mut corner = points.len() - 1;
    while corner > 0 && lattice_step(points[corner - 1], points[corner]) == Some(run) {
        corner -= 1;
    }
    if corner == 0 || changes.iter().any(|(at, _)| *at >= corner) {
        return None;
    }
    let along = lattice_step(points[corner - 1], points[corner])?;
    let cross = |a: (i64, i64), b: (i64, i64)| a.0 * b.1 - a.1 * b.0;
    let turn = cross(along, run);
    // Signed distance of the corner from the line through `to`, in multiples of the turn.
    let off = cross((points[corner].x_nm - to.x_nm, points[corner].y_nm - to.y_nm), run);
    if turn == 0 || off % turn != 0 {
        return None;
    }
    let slide = -off / turn;
    let leg = (points[corner].x_nm - points[corner - 1].x_nm).abs().max((points[corner].y_nm - points[corner - 1].y_nm).abs());
    let moved = |point: Point| Point { x_nm: point.x_nm + slide * along.0, y_nm: point.y_nm + slide * along.1 };
    let new_head = moved(head);
    let ahead = (to.x_nm - new_head.x_nm) * run.0 + (to.y_nm - new_head.y_nm) * run.1;
    if leg + slide <= 0 || ahead <= 0 {
        return None;
    }
    let mut slid = points.to_vec();
    for point in &mut slid[corner..] {
        *point = moved(*point);
    }
    Some(slid)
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
            displacement_history: vec![DisplacementSnapshot::origin(Point { x_nm: 0, y_nm: 0 })],
            locked_prefix: 0,
            contact: None,
            route_net: RouteNet::default(),
            start: layer.clone(),
            layer,
            points: vec![Point { x_nm: 0, y_nm: 0 }],
            segment_widths: None,
            narrowed_steps: Vec::new(),
            pending_contact: None,
            pending_preserve: false,
            pending_remove_vias: true,
            preserved_segments: Vec::new(),
            via_steps: Vec::new(),
            contacts: Vec::new(),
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
        let command = add(&mut state, draft, false, true, false).unwrap();
        assert_eq!(command.params["merge_same_net"], true);
    }

    /// Only the combined prefix and continuation count; the first overflow never awaits preparation.
    #[test]
    fn route_finish_names_the_first_excess_vertex_before_preparation() {
        let (s, view, mut draft) = fixture();
        let source = view.input(&s);
        let sizes = (250_000, 600_000, 300_000);
        let maximum = MAX_PATH_POINTS;
        for count in [maximum, maximum + 1] {
            draft.points = (0..count - 1).map(|index| Point { x_nm: index as i64 * 250_000, y_nm: 0 }).collect();
            let head = *draft.points.last().unwrap();
            let target = Point { x_nm: head.x_nm + 250_000, y_nm: 0 };
            let mut planning = Planning::default();
            planning.request(
                &draft,
                view.board.target.unwrap(),
                target,
                Bend::default(),
                sizes,
                Some(Action::Vertex { finish: true, remove_loops_modifier: false }),
            );
            let key = planning.wanted.as_ref().unwrap().key.clone();
            planning.accept(
                key,
                Ok(Some(Plan {
                    adjusted_target: None,
                    start_blocked: false,
                    start_blocker: None,
                    narrowed: None,
                    replacements: Vec::new(),
                    via_moves: Vec::new(),
                    shove: None,
                    points: vec![head, target],
                    outcome: Outcome::Reached,
                    blocker: None,
                    collisions: Default::default(),
                    probes: 0,
                })),
            );
            let result = planning.poll(&s, source, Some(&draft.layer), sizes, None);
            if count == maximum {
                assert!(result.is_none(), "a fitting route must wait for validation");
                planning.mark_preparation_requested();
                let adoption = planning.poll(&s, source, Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
                assert_eq!(adoption.points.len(), count);
                assert!(matches!(adoption.action, Action::Vertex { finish: true, remove_loops_modifier: false }));
            } else {
                assert_eq!(result.unwrap().unwrap_err(), format!("limit path_points ({maximum}) exceeded: count {count}"));
            }
            assert!(!planning.committing());
            assert_eq!(s.revision(), draft.source.revision);
        }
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
        let command = add(&mut state, draft.clone(), false, false, false).unwrap();
        assert_eq!(command.params["points"], json!(points));
        assert_eq!(command.params["segment_widths_nm"], json!(widths));
        assert_eq!(command.params["expected_revision"], json!(draft.source.revision));
        assert!(state.committed.as_ref().unwrap().segments.iter().map(|segment| segment.3).eq(widths));
        draft.back_vertex();
        assert_eq!(draft.points, points[..1]);
        assert!(draft.segment_widths.is_none());
    }

    /// A missed contact cannot bind an override, and backing up restores the prior net.
    #[test]
    fn destination_policy_follows_accepted_contacts_only() {
        let (session, view, mut draft) = fixture();
        let board = view.board.target.unwrap();
        let mut appearance = Appearance::default();
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        appearance.set_net_loop_override(board, a, NetLoopOverride::AllowLoops).unwrap();
        appearance.set_net_loop_override(board, b, NetLoopOverride::RemoveLoops).unwrap();
        let goal = Point { x_nm: 5_000_000, y_nm: 2_000_000 };
        let stage = |draft: &mut Draft, id| {
            let net = RouteNet { net_id: Some(id), ..Default::default() };
            draft.stage_contact(goal, Some(net), board, &appearance, RoutingPreferences::default());
        };
        let start = draft.points[0];
        let bend = Point { x_nm: goal.x_nm, y_nm: 0 };
        stage(&mut draft, a);
        let mut planner = Planning::default();
        let sizes = (250_000, 600_000, 300_000);
        let finish = Action::Vertex { finish: true, remove_loops_modifier: true };
        planner.request(&draft, board, goal, Bend::default(), sizes, Some(finish));
        let refusal = (0..100)
            .find_map(|_| {
                planner.mark_preparation_requested();
                planner.poll(&session, view.input(&session), Some(&draft.layer), sizes, Some(Err("blocked".into())))
            })
            .unwrap();
        assert_eq!(refusal.unwrap_err(), "blocked");
        assert!(!draft.route_net.identified());
        assert!(!planner.committing());
        stage(&mut draft, b);
        assert!(!draft.pending_contact.as_ref().unwrap().1);
        stage(&mut draft, a);
        draft.adopt_path(vec![start, bend], 250_000, None);
        assert!(!draft.route_net.identified()); // Shift fell short.
        assert!(draft.contacts.is_empty());
        stage(&mut draft, a);
        draft.adopt_path(vec![start, bend, goal], 250_000, None);
        assert_eq!(draft.route_net.net_id, Some(a));
        assert_eq!(draft.preserved_segments, [1]);
        draft.back_vertex();
        assert!(!draft.route_net.identified());
        stage(&mut draft, b);
        draft.adopt_path(vec![start, bend, goal], 250_000, None);
        assert_eq!(draft.route_net.net_id, Some(b));
        assert!(draft.preserved_segments.is_empty());
    }

    /// Every leg of the adopted path uses the original track's connectivity, not the old
    /// centerline. Unassigned routes can still snap to joints but not unrelated bodies.
    #[test]
    fn adopted_shove_contacts_use_replacement_legs_and_source_island() {
        let (mut session, view, mut draft) = fixture();
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let old = [p(0, 0), p(10_000_000, 0)];
        session
            .apply(
                pcbcraft_engine::ADD_TRACKS,
                &json!({"layer": draft.layer, "width_nm": 250_000, "points": old, "expected_revision": session.revision()}),
            )
            .unwrap();
        let board = session.project().unwrap().board_view(view.board.target.unwrap()).unwrap();
        let id = board.tracks()[0].id;
        let conn = Connectivity {
            copper: board.copper().unwrap(),
            names_pending: false,
            nets: Default::default(),
            net_ids: Vec::new(),
            net_memberships: Vec::new(),
            pad_nets: Default::default(),
            zone_nets: Default::default(),
        };
        let path = [p(0, 3_000_000), p(4_000_000, 3_000_000), p(4_000_000, 9_000_000)];
        draft.adopt_displacements(vec![Replacement { track: id, points: path.to_vec() }], Vec::new(), (250_000, 600_000, 300_000));
        let camera = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 800.));
        let at = |draft: &Draft, point| {
            let pointer = camera.screen(point, rect);
            let fixed = SnapDraft { draft, displacements: Some((&draft.replacements, &draft.via_moves)) };
            draft_target(Some(fixed), pointer, &camera, rect, board, (&draft.layer, false), Some(&conn)).0
        };
        let body = p(4_000_000, 6_000_000);
        assert!(at(&draft, body).contact.is_none());
        draft.route_net = RouteNet::from_contact(Some(&RouteContact::Copper(id)), Some(&conn));
        for point in [old[0], old[1], p(5_000_000, 0)] {
            assert!(at(&draft, point).contact.is_none());
        }
        for point in path {
            let snap = at(&draft, point);
            assert_eq!(snap.contact, Some(RouteContact::Copper(id)));
            assert_eq!(snap.point, point);
            assert!(!snap.mid_segment);
        }
        for point in [p(2_000_000, 3_000_000), body] {
            let snap = at(&draft, point);
            assert_eq!(snap.contact, Some(RouteContact::Copper(id)));
            assert!(snap.mid_segment);
        }
    }

    /// Guide and body targets both recheck the latch before choosing a net policy.
    #[test]
    fn deferred_contact_rechecks_the_magnetic_latch_for_guide_and_body_hits() {
        let (session, view, mut draft) = fixture();
        let target = view.board.target.unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let mut appearance = Appearance::default();
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        appearance.set_net_loop_override(target, a, NetLoopOverride::AllowLoops).unwrap();
        appearance.set_net_loop_override(target, b, NetLoopOverride::RemoveLoops).unwrap();
        let layer = draft.layer.clone();
        let start = draft.points[0];
        let goal = Point { x_nm: 5_000_000, y_nm: 0 };
        let net = RouteNet { net_id: Some(a), membership: Some(1), ..Default::default() };
        draft.stage_contact(goal, Some(net), target, &appearance, RoutingPreferences::default());
        let mut state = State { draft: Some(draft), ..Default::default() };
        let camera = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 800.));
        let foreign = Point { x_nm: 8_000_000, y_nm: 0 };
        let pointer = camera.screen(foreign, rect);
        let pad = RouteContact::Pad { net: None, membership: Some(2), footprint: "R2".into(), number: "1".into() };
        state.snap_target((foreign, Some(pad)), pointer, &camera, rect, &layer);
        let over_contact =
            |state: &State| state.contact_under_pointer(pointer, &camera, rect, board, &layer, false, state.draft.as_ref().unwrap(), None);
        assert!(over_contact(&state));
        let draft = state.draft.as_mut().unwrap();
        assert!(draft.adopt_path(vec![start, goal], 250_000, None));
        assert!(!over_contact(&state));
        state.draft.as_mut().unwrap().back_vertex();
        assert!(over_contact(&state));
        let draft = state.draft.as_mut().unwrap();
        let net = RouteNet { net_id: Some(b), membership: Some(3), ..Default::default() };
        draft.stage_contact(goal, Some(net), target, &appearance, RoutingPreferences::default());
        assert!(!draft.adopt_path(vec![start, goal], 250_000, None));
        let body = Point { x_nm: foreign.x_nm, y_nm: 200_000 };
        let hit = SnapResult { point: body, contact: Some(RouteContact::Copper(b)), mid_segment: true };
        let snapped = state.snap_route_target(hit, pointer, &camera, rect, &layer, None);
        assert!(snapped.mid_segment);
        assert_eq!(snapped.point, body);
        assert!(state.planning.snap.is_none());
    }

    /// A later modifier finish releases the pending landing, not earlier closures.
    #[test]
    fn modifier_finish_while_contact_is_pending_releases_only_its_incoming_span() {
        let (s, view, mut draft) = fixture();
        let sizes = (250_000, 600_000, 300_000);
        draft.points.push(Point { x_nm: 2_000_000, y_nm: 0 });
        draft.contacts.push((1, RouteNet::default()));
        draft.preserved_segments.push(0);
        let goal = Point { x_nm: 2_000_000, y_nm: 5_000_000 };
        draft.pending_contact = Some((goal, true, RouteNet::default()));
        let mut p = Planning::default();
        p.request(
            &draft,
            view.board.target.unwrap(),
            goal,
            Bend::default(),
            sizes,
            Some(Action::Vertex { finish: false, remove_loops_modifier: false }),
        );
        assert_eq!(p.pending_modifier(), Some(false));
        p.finish_pending_vertex(FinishPolicy { modifier: true, ..Default::default() });
        p.finish_pending_vertex(FinishPolicy::default());
        assert_eq!(p.pending_modifier(), Some(true));
        let adopted = (0..100)
            .find_map(|_| {
                p.mark_preparation_requested();
                p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(())))
            })
            .unwrap()
            .unwrap();
        let Action::Vertex { finish: true, remove_loops_modifier } = adopted.action else { panic!("expected finish") };
        draft.adopt_path(adopted.points, sizes.0, adopted.narrowed);
        assert_eq!(draft.preserved_segments, [0, 1]);
        let command = draft.route_command(json!({}), remove_loops_modifier);
        assert_eq!(command.history.preserved_segments, [0, 1]);
        assert_eq!(command.history.terminal_segment, Some(1));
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
        p.request(&draft, view.board.target.unwrap(), b, Bend::default(), sizes, Some(Action::Vertex { finish: true, remove_loops_modifier: false }));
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
        assert!(matches!(action, Action::Vertex { finish: true, .. }));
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
                Some(Action::Vertex { finish: true, remove_loops_modifier: false }),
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
        p.request(
            &draft,
            view.board.target.unwrap(),
            target,
            Bend::default(),
            sizes,
            Some(Action::Vertex { finish: true, remove_loops_modifier: false }),
        );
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
            Some(Action::Vertex { finish: true, remove_loops_modifier: false }),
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

    /// Probe only displacements on the first leg, even with vias on later legs.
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
            let shift = egui::Modifiers::SHIFT;
            let both = shift | egui::Modifiers::ALT;
            let manual = RoutingPreferences { modifier_loop_removal: true, ..Default::default() };
            let continued = RoutingPreferences {
                continue_past_contact_modifier: manual.remove_loops_modifier,
                remove_loops_modifier: manual.continue_past_contact_modifier,
                ..Default::default()
            };
            let ctrl_shift = shift | egui::Modifiers::CTRL;
            let custom = RoutingPreferences { remove_loops_modifier: crate::preferences::RouteClickModifier::CtrlShift, ..manual };
            for (keys, routing, partial) in [(shift, manual, true), (both, manual, false), (both, continued, false), (ctrl_shift, custom, false)] {
                let mut state = State::default();
                let ctx = egui::Context::default();
                ctx.input_mut(|i| i.modifiers = keys);
                state.prepare_first_shove(&ctx, routing, true);
                assert_eq!(state.first_only(), partial);
                assert_eq!(state.first_only(), places_next_section(keys, routing));
                assert_eq!(p.immediate(&draft, sizes.0, state.first_only()).1.len(), if partial { now.len() } else { full.len() });
                state.next_section_menu_hovered = true;
                assert!(state.first_only());
            }
            let ink = shove_ink(full, now, &[], |m| m.via, true);
            assert_eq!(ink[&full[0].via].last().unwrap().1, if first { PreviewState::CommitHatched } else { PreviewState::DeferredDimmed });
            let mut state = State { planning: p, ..Default::default() };
            let ctx = egui::Context::default();
            for (action, remaining, partial) in [
                (Action::Vertex { finish: true, remove_loops_modifier: true }, shift, false),
                (Action::Vertex { finish: false, remove_loops_modifier: false }, shift, false),
                (Action::NextSection { finish_if_single: false }, egui::Modifiers::NONE, true),
            ] {
                state.planning.request(
                    &draft,
                    view.board.target.unwrap(),
                    goal,
                    Bend { posture: Posture::Orthogonal, flipped: false },
                    sizes,
                    Some(action),
                );
                ctx.input_mut(|i| i.modifiers = remaining);
                state.prepare_first_shove(&ctx, manual, true);
                assert_eq!(state.first_only(), partial);
                let moves = state.planning.immediate(&draft, sizes.0, state.first_only()).1;
                assert_eq!(moves.len(), usize::from(first || !partial));
                state.planning.wanted.as_mut().unwrap().action = None;
            }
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
        assert!(matches!(adopted.action, Action::Vertex { finish: false, .. }));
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
        assert!(matches!(adopted.action, Action::Vertex { finish: false, .. }), "mismatched contact flag must not finish at first_end");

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
        assert!(matches!(adopted.action, Action::Vertex { finish: true, .. }), "matching contacted single section must still finish");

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
        with_enter.finish_pending_vertex(FinishPolicy::default());
        for _ in 0..100 {
            assert!(with_enter.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).is_none());
            if with_enter.current_ready() {
                break;
            }
        }
        with_enter.mark_preparation_requested();
        let adopted = with_enter.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, vec![draft.points[0], first_end]);
        assert!(matches!(adopted.action, Action::Vertex { finish: true, .. }), "explicit Enter must still finish");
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
        for (use_on_current, enter) in [(true, false), (false, false), (true, true), (false, true)] {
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
            p.request(
                &draft,
                view.board.target.unwrap(),
                goal,
                Bend::default(),
                sizes,
                Some(Action::Vertex { finish: true, remove_loops_modifier: false }),
            );
            p.finish_pending_vertex(FinishPolicy { modifier: true, ..Default::default() });
            assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).unwrap().is_err());
            assert!(!p.committing());

            // Only a fresh Enter may finish the next section; neither retry requests cleanup.
            if use_on_current {
                assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, false))));
            } else {
                p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, Some(Action::NextSection { finish_if_single: false }));
            }
            if enter {
                p.finish_pending_vertex(FinishPolicy::default());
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
                matches!(adopted.action, Action::Vertex { finish, remove_loops_modifier: false } if finish == enter),
                "stale refused finish must not leak into Place next section (use_on_current={use_on_current}, enter={enter})"
            );
        }

        // A modified Enter during the new action survives its first-section replan.
        let mut p = Planning::default();
        p.request(&draft, view.board.target.unwrap(), goal, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.ready.is_some() {
                break;
            }
        }
        let first_end = p.ready.as_ref().unwrap().plan.points[1];
        p.request(
            &draft,
            view.board.target.unwrap(),
            goal,
            Bend::default(),
            sizes,
            Some(Action::Vertex { finish: true, remove_loops_modifier: false }),
        );
        p.finish_pending_vertex(FinishPolicy::default());
        assert!(p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None).unwrap().is_err());

        assert!(p.request_next_section_on_current(&draft, sizes, Bend::default(), Some((goal, false))));
        p.finish_pending_vertex(FinishPolicy { modifier: true, ..Default::default() });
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
        assert!(matches!(adopted.action, Action::Vertex { finish: true, remove_loops_modifier: true }));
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
        p.request(
            &draft,
            view.board.target.unwrap(),
            first_end,
            Bend::default(),
            sizes,
            Some(Action::Vertex { finish: false, remove_loops_modifier: false }),
        );
        assert!(p.current_ready());
        p.mark_preparation_requested();
        let adopted = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))).unwrap().unwrap();
        assert_eq!(adopted.points, vec![head, bend, first_end]);
        assert!(matches!(adopted.action, Action::Vertex { finish: false, .. }));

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
        state.planning.wanted.as_mut().unwrap().action = Some(Action::Vertex { finish: true, remove_loops_modifier: false });
        assert!(!state.can_change_mode());
        assert!(!state.select_mode(Mode::Shove));

        // Final ADD_TRACKS payload keeps replacements, via_moves, and merge_same_net even in Walkaround.
        let draft = state.draft.take().unwrap();
        let command = add(&mut state, draft, false, false, false).unwrap();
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
        draft.adopt_displacements(vec![follower.clone()], vec![via_move], sizes);

        // Step 2 (Shove): 3-segment adoption adding a track replacement.
        let mut state = State { draft: Some(draft), mode: Mode::ShoveVias, ..Default::default() };
        assert!(state.select_mode(Mode::Shove));
        {
            let active = state.draft.as_mut().unwrap();
            active.adopt_path(vec![p0, p1, p2, p3, p4], sizes.0, None);
            active.adopt_displacements(vec![follower.clone(), rail.clone()], vec![via_move], sizes);
        }

        // First Backspace splits the 3-segment adoption: rolls back to Step 1's snapshot,
        // marks the prefix dirty, and keeps prior via_moves in Planning::request.
        {
            let active = state.draft.as_mut().unwrap();
            active.back_vertex();
            active.rollback_displacements(sizes);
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
            active.rollback_displacements(sizes);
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
        active.rollback_displacements(sizes);
        assert_eq!(active.points, vec![p0, p1]);
        assert_eq!(active.shove_prefix_dirty, None);
        assert_eq!(active.replacements.as_slice(), std::slice::from_ref(&follower));
        assert_eq!(active.via_moves, [via_move]);

        // Placing a layer-change via with extra displacement and undoing it restores Step 1 cleanly.
        active.changes.push((1, "back".into()));
        active.adopt_displacements(vec![follower.clone(), rail], vec![via_move], sizes);
        active.changes.pop();
        active.rollback_displacements(sizes);
        assert_eq!(active.shove_prefix_dirty, None);
        assert_eq!(active.replacements.as_slice(), std::slice::from_ref(&follower));
        assert_eq!(active.via_moves, [via_move]);

        // Backspace to the origin clears all displacements cleanly.
        active.back_vertex();
        active.rollback_displacements(sizes);
        assert_eq!(active.points, vec![p0]);
        assert_eq!(active.shove_prefix_dirty, None);
        assert!(active.replacements.is_empty());
        assert!(active.via_moves.is_empty());
    }

    /// Changing global width or via dimensions after adopting a snapshot prevents Backspace from
    /// treating that snapshot as clean, keeping `shove_prefix_dirty` set so the retained prefix
    /// is repaired at its current dimensions.
    #[test]
    fn rollback_displacements_marks_dirty_when_width_or_via_size_changes() {
        let (_, _, mut draft) = fixture();
        draft.mode = Mode::Shove;
        let narrow = (250_000, 600_000, 300_000);
        let wide = (500_000, 600_000, 300_000);
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let (p0, p1, p2) = (p(0, 0), p(2_000_000, 0), p(4_000_000, 0));
        let rail = Replacement { track: Uuid::from_u128(91), points: vec![p(0, 1_000_000), p(6_000_000, 1_000_000)] };

        // Step 1: adopt a 0.25 mm Shove prefix that needs no displacement.
        draft.adopt_path(vec![p0, p1], narrow.0, None);
        draft.adopt_displacements(Vec::new(), Vec::new(), narrow);

        // Step 2: widen to 0.50 mm and adopt a continuation that displaces a rail beside the prefix.
        draft.adopt_path(vec![p0, p1, p2], wide.0, None);
        draft.adopt_displacements(vec![rail.clone()], Vec::new(), wide);

        // Backspace to p1 under 0.50 mm: the 0.25 mm snapshot must NOT be treated as clean.
        draft.back_vertex();
        draft.rollback_displacements(wide);
        assert_eq!(draft.points, vec![p0, p1]);
        assert!(draft.replacements.is_empty());
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::Shove));

        // Even with no displacements in Step 2, widening invalidates Step 1's snapshot.
        let (_, _, mut draft) = fixture();
        draft.mode = Mode::Shove;
        draft.adopt_path(vec![p0, p1], narrow.0, None);
        draft.adopt_displacements(Vec::new(), Vec::new(), narrow);
        draft.adopt_path(vec![p0, p1, p2], wide.0, None);
        draft.adopt_displacements(Vec::new(), Vec::new(), wide);
        draft.back_vertex();
        draft.rollback_displacements(wide);
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::Shove));

        // Changing via dimensions after placing a layer-change via also invalidates its snapshot.
        let (_, _, mut draft) = fixture();
        draft.mode = Mode::ShoveVias;
        let big_via = (250_000, 800_000, 400_000);
        let via_move = ViaMove { via: Uuid::from_u128(92), at: p(1_000_000, 2_000_000) };
        draft.adopt_path(vec![p0, p1], narrow.0, None);
        draft.changes.push((1, "back".into()));
        draft.adopt_displacements(Vec::new(), Vec::new(), narrow);
        draft.adopt_path(vec![p0, p1, p2], big_via.0, None);
        draft.adopt_displacements(Vec::new(), vec![via_move], big_via);
        draft.back_vertex();
        draft.rollback_displacements(big_via);
        assert_eq!(draft.points, vec![p0, p1]);
        assert_eq!(draft.changes.len(), 1);
        assert!(draft.via_moves.is_empty());
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::ShoveVias));

        // After two clear narrow Shove adoptions, switching to Walkaround, widening, and
        // Backspacing must retain the originating Shove repair policy without changing draft.mode.
        let (_, _, mut draft) = fixture();
        draft.mode = Mode::Shove;
        draft.adopt_path(vec![p0, p1], narrow.0, None);
        draft.adopt_displacements(Vec::new(), Vec::new(), narrow);
        draft.adopt_path(vec![p0, p1, p2], narrow.0, None);
        draft.adopt_displacements(Vec::new(), Vec::new(), narrow);
        draft.mode = Mode::Walkaround;
        draft.back_vertex();
        draft.rollback_displacements(wide);
        assert_eq!(draft.mode, Mode::Walkaround);
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::Shove));

        // Same for a clear ShoveVias prefix with a fixed via, switched to Walkaround before
        // resizing the via and Backspacing.
        let (_, _, mut draft) = fixture();
        draft.mode = Mode::ShoveVias;
        draft.adopt_path(vec![p0, p1], narrow.0, None);
        draft.changes.push((1, "back".into()));
        draft.adopt_displacements(Vec::new(), Vec::new(), narrow);
        draft.adopt_path(vec![p0, p1, p2], narrow.0, None);
        draft.adopt_displacements(Vec::new(), Vec::new(), narrow);
        draft.mode = Mode::Walkaround;
        draft.back_vertex();
        draft.rollback_displacements(big_via);
        assert_eq!(draft.mode, Mode::Walkaround);
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::ShoveVias));

        // Neither a new policy nor moves belonging only to the removed leg authorize shove
        // for an entirely non-shoving prefix.
        for initial in [Mode::Walkaround, Mode::Highlight] {
            let (_, _, mut draft) = fixture();
            draft.mode = initial;
            draft.adopt_path(vec![p0, p1], narrow.0, None);
            draft.adopt_displacements(Vec::new(), Vec::new(), narrow);
            draft.mode = Mode::ShoveVias;
            draft.adopt_path(vec![p0, p1, p2], narrow.0, None);
            draft.adopt_displacements(vec![rail.clone()], vec![via_move], narrow);
            draft.back_vertex();
            draft.rollback_displacements(wide);
            assert_eq!(draft.mode, Mode::ShoveVias);
            assert_eq!(draft.shove_prefix_dirty, None);
            assert!(draft.via_moves.is_empty() && draft.replacements.is_empty());
        }

        // Changing width or via size directly via State::select_width / State::select_via
        // invalidates adopted displacements without requiring Backspace, and restoring the
        // original dimensions recovers the snapshot cleanly.
        let (_, _, mut draft) = fixture();
        draft.mode = Mode::Shove;
        draft.adopt_path(vec![p0, p1], narrow.0, None);
        draft.adopt_displacements(vec![rail.clone()], Vec::new(), narrow);
        let mut state = State {
            draft: Some(draft),
            mode: Mode::Shove,
            width_nm: narrow.0,
            via_diameter_nm: narrow.1,
            via_drill_nm: narrow.2,
            ..Default::default()
        };
        assert!(state.select_mode(Mode::Walkaround));
        state.select_width(wide.0);
        let active = state.draft.as_ref().unwrap();
        assert_eq!(active.shove_prefix_dirty, Some(Mode::Shove));
        assert!(active.replacements.is_empty());
        state.select_width(narrow.0);
        let active = state.draft.as_ref().unwrap();
        assert_eq!(active.shove_prefix_dirty, None);
        assert_eq!(active.replacements, vec![rail]);

        // Via-size change invalidates a ShoveVias prefix that has a fixed via.
        let (_, _, mut draft) = fixture();
        draft.mode = Mode::ShoveVias;
        draft.adopt_path(vec![p0, p1], narrow.0, None);
        draft.changes.push((1, "back".into()));
        draft.adopt_displacements(Vec::new(), vec![via_move], narrow);
        let mut state = State {
            draft: Some(draft),
            mode: Mode::ShoveVias,
            width_nm: narrow.0,
            via_diameter_nm: narrow.1,
            via_drill_nm: narrow.2,
            ..Default::default()
        };
        assert!(state.select_mode(Mode::Walkaround));
        state.select_via(big_via.1, big_via.2);
        let active = state.draft.as_ref().unwrap();
        assert_eq!(active.shove_prefix_dirty, Some(Mode::ShoveVias));
        assert!(active.via_moves.is_empty());
    }

    /// A repaired boundary keeps the original policy when a later resize invalidates it.
    #[test]
    fn rollback_displacements_after_repair_uses_the_original_policy() {
        let (session, view, mut draft) = fixture();
        let sizes = (250_000, 600_000, 300_000);
        let (origin, head, end) = (pt(0, 0), pt(2_000_000, 0), pt(4_000_000, 0));
        draft.mode = Mode::ShoveVias;
        draft.adopt_path(vec![origin, head, end], sizes.0, None);
        draft.adopt_displacements(Vec::new(), Vec::new(), sizes);
        draft.mode = Mode::Walkaround;
        draft.back_vertex();
        draft.rollback_displacements(sizes);
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::ShoveVias));
        let mut planning = Planning::default();
        let click = Action::Vertex { finish: false, remove_loops_modifier: false };
        planning.request(&draft, view.board.target.unwrap(), end, Bend::default(), sizes, Some(click));
        let step = (0..1000)
            .find_map(|_| {
                planning.mark_preparation_requested();
                planning.poll(&session, view.input(&session), Some(&draft.layer), sizes, Some(Ok(())))
            })
            .unwrap()
            .unwrap();
        draft.adopt_path(step.points, sizes.0, step.narrowed);
        draft.adopt_repaired_prefix(step.repaired_prefix.unwrap());
        draft.adopt_displacements(step.replacements, step.via_moves, sizes);
        draft.back_vertex();
        draft.rollback_displacements((500_000, sizes.1, sizes.2));
        assert_eq!(draft.points, [origin, head]);
        assert_eq!(draft.mode, Mode::Walkaround);
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::ShoveVias));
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
        draft.adopt_displacements(vec![rail], Vec::new(), sizes);

        let mut state = State { draft: Some(draft), mode: Mode::Shove, ..Default::default() };
        {
            let active = state.draft.as_mut().unwrap();
            active.back_vertex();
            active.rollback_displacements(sizes);
            assert_eq!(active.shove_prefix_dirty, Some(Mode::Shove));
        }
        assert!(state.select_mode(Mode::Walkaround));
        assert_eq!(state.policy().0, Mode::Walkaround);
        assert_eq!(state.draft.as_ref().unwrap().mode, Mode::Walkaround);

        // Request a head repair in Shove mode without mutating draft.mode, then refuse it.
        let active = state.draft.as_ref().unwrap();
        state.planning.request(
            active,
            view.board.target.unwrap(),
            p1,
            Bend::default(),
            sizes,
            Some(Action::Vertex { finish: true, remove_loops_modifier: false }),
        );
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

    /// A split move is not yet authoritative at click time. The head repair must clear both
    /// kinds of contact memory and become the only source for ordinary and Alt gestures.
    #[test]
    fn dirty_prefix_contacts_wait_for_repair_and_forget_the_old_latch() {
        let (mut session, view, mut draft) = fixture();
        let original = pt(3_000_000, 0);
        session.apply(pcbcraft_engine::ADD_VIA, &json!({"at":original,"expected_revision":session.revision()})).unwrap();
        let target = view.board.target.unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let id = board.vias()[0].id;
        draft.source = view.input(&session).unwrap();
        draft.mode = Mode::ShoveVias;
        let head = pt(6_000_000, 0);
        draft.adopt_path(vec![pt(0, 0), head, pt(7_000_000, 1_000_000)], 250_000, None);
        draft.adopt_displacements(Vec::new(), vec![ViaMove { via: id, at: pt(3_000_000, 1_000_000) }], (250_000, 600_000, 300_000));
        draft.back_vertex();
        draft.rollback_displacements((250_000, 600_000, 300_000));
        assert_eq!(draft.shove_prefix_dirty, Some(Mode::ShoveVias));
        let layer = draft.layer.clone();
        let mut state = State { draft: Some(draft), ..Default::default() };
        assert!(state.select_mode(Mode::Walkaround));
        let sizes = (state.width_nm, state.via_diameter_nm, state.via_drill_nm);
        let mut camera = Camera::default();
        camera.set_zoom(5.0);
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 800.));
        let pointer = camera.screen(original, rect);
        let hit = |state: &State, point| {
            let pos = camera.screen(point, rect);
            let snap = draft_target(state.snap_draft(), pos, &camera, rect, board, (&layer, false), None).0;
            let gesture = state.contact_under_pointer(pos, &camera, rect, board, &layer, false, state.draft.as_ref().unwrap(), None);
            assert_eq!(gesture, snap.contact.is_some());
            snap
        };
        let old = RouteContact::Copper(id);
        state.snap_target((original, Some(old.clone())), pointer, &camera, rect, &layer);
        let pending = hit(&state, original);
        assert!(state.snap_route_target(pending, pointer, &camera, rect, &layer, None).contact.is_none());
        // Exercise both an off-head continuation repair and a direct head-only preview.
        for goal in [pt(8_000_000, 2_000_000), head] {
            state.planning.cancel();
            state.snap_target((original, Some(old.clone())), pointer, &camera, rect, &layer);
            state.planning.last_preview = Some((original, true));
            state.planning.request(state.draft.as_ref().unwrap(), target, goal, state.bend(), sizes, None);
            for _ in 0..1000 {
                state.planning.poll(&session, view.input(&session), Some(&layer), sizes, None);
                if state.planning.repaired.is_some() {
                    break;
                }
            }
            let moved = state.planning.repaired.as_ref().unwrap().plan.via_moves[0].at;
            assert_ne!(moved, original);
            assert!(state.planning.snap.is_none());
            assert!(state.planning.last_preview.is_none());
            assert!(hit(&state, original).contact.is_none());
            assert_eq!(hit(&state, moved).contact, Some(old.clone()));
            state.diagonal_first = !state.diagonal_first;
            assert!(hit(&state, moved).contact.is_none(), "changed posture needs its own repair");
            state.diagonal_first = !state.diagonal_first;
        }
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
        draft.adopt_displacements(vec![stale], Vec::new(), sizes);
        draft.back_vertex();
        draft.rollback_displacements(sizes);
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

    fn pt(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    /// The reported jog: a 45° approach turns into a run that ends a sideways step of less than
    /// a track width away from the pad centre. The corner slides along its 45° leg so the run
    /// enters the pad straight, also when a vertex was clicked on the run after the corner.
    #[test]
    fn slid_prefix_runs_straight_into_an_end_off_by_less_than_a_width() {
        let width = 250_000;
        let corner = [pt(0, 0), pt(1_000_000, 1_000_000)];
        let pad = pt(5_000_000, 1_100_000);
        assert_eq!(slid_prefix(&corner, &[], pad, Posture::Diagonal, width), Some(vec![pt(0, 0), pt(1_100_000, 1_100_000)]));
        let clicked = [pt(0, 0), pt(1_000_000, 1_000_000), pt(1_500_000, 1_000_000)];
        assert_eq!(
            slid_prefix(&clicked, &[], pad, Posture::Diagonal, width),
            Some(vec![pt(0, 0), pt(1_100_000, 1_100_000), pt(1_600_000, 1_100_000)]),
            "the clicked vertex moves with the corner"
        );
        // A straight part shorter than a width leaves one 45° segment.
        assert_eq!(
            slid_prefix(&[pt(-1_000_000, 0), pt(0, 0)], &[], pt(1_100_000, 1_000_000), Posture::Diagonal, width),
            Some(vec![pt(-1_000_000, 0), pt(100_000, 0)])
        );
        // With 90° corners a short horizontal part goes.
        assert_eq!(
            slid_prefix(&[pt(0, 0), pt(1_000_000, 0)], &[], pt(1_100_000, 5_000_000), Posture::Orthogonal, width),
            Some(vec![pt(0, 0), pt(1_100_000, 0)])
        );
    }

    /// Today's posture stays where sliding would not help or would change more than the corner.
    #[test]
    fn slid_prefix_keeps_real_jogs_vias_and_short_legs() {
        let width = 250_000;
        let corner = [pt(0, 0), pt(1_000_000, 1_000_000)];
        assert_eq!(slid_prefix(&corner, &[], pt(5_000_000, 1_500_000), Posture::Diagonal, width), None, "a real jog is kept");
        assert_eq!(slid_prefix(&corner, &[], pt(5_000_000, 1_000_000), Posture::Diagonal, width), None, "already straight");
        assert_eq!(slid_prefix(&[pt(0, 0)], &[], pt(5_000_000, 100_000), Posture::Diagonal, width), None, "the start stays on its pad");
        let straight = [pt(0, 0), pt(1_000_000, 0)];
        assert_eq!(slid_prefix(&straight, &[], pt(5_000_000, 100_000), Posture::Diagonal, width), None, "no corner to slide");
        let via = vec![(1, "layer".to_owned())];
        assert_eq!(slid_prefix(&corner, &via, pt(5_000_000, 1_100_000), Posture::Diagonal, width), None, "a via does not move");
        let short = [pt(0, 0), pt(50_000, 50_000)];
        assert_eq!(slid_prefix(&short, &[], pt(5_000_000, -50_000), Posture::Diagonal, width), None, "the corner's leg would reverse");
        let arc_step = [pt(0, 0), pt(1_000_000, 300_000)];
        assert_eq!(slid_prefix(&arc_step, &[], pt(5_000_000, 400_000), Posture::Diagonal, width), None, "a leg at another angle");
    }

    /// The slid corner is the one painted, validated and adopted by a click on the end.
    #[test]
    fn a_click_adopts_the_slid_corner_it_previewed() {
        let (s, view, mut draft) = fixture();
        draft.points.push(pt(1_000_000, 1_000_000));
        let sizes = (250_000, 600_000, 300_000);
        let end = pt(5_000_000, 1_100_000);
        let expected = vec![pt(0, 0), pt(1_100_000, 1_100_000), end];
        let mut p = Planning::default();
        p.request(&draft, view.board.target.unwrap(), end, Bend::default(), sizes, None);
        for _ in 0..100 {
            p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
            if p.current_ready() {
                break;
            }
        }
        assert_eq!(p.preview(&draft, sizes.0).0, expected);
        assert_eq!(p.current_path(), Some(expected.clone()));
        p.request(
            &draft,
            view.board.target.unwrap(),
            end,
            Bend::default(),
            sizes,
            Some(Action::Vertex { finish: true, remove_loops_modifier: false }),
        );
        let mut result = None;
        for _ in 0..100 {
            p.mark_preparation_requested();
            if let Some(done) = p.poll(&s, view.input(&s), Some(&draft.layer), sizes, Some(Ok(()))) {
                result = Some(done);
                break;
            }
        }
        let Adoption { points, .. } = result.unwrap().unwrap();
        assert_eq!(points, expected);
    }

    /// Continuing past a same-net contact must not slide the contacted vertex off its copper,
    /// while an ordinary clicked corner in the same place still slides.
    #[test]
    fn a_corner_on_a_contact_stays_put_when_the_route_continues() {
        let (_, view, mut draft) = fixture();
        let contact = pt(1_000_000, 1_000_000);
        draft.points.push(contact);
        let sizes = (250_000, 600_000, 300_000);
        let end = pt(5_000_000, 1_100_000);
        let mut p = Planning::default();
        p.request(&draft, view.board.target.unwrap(), end, Bend::default(), sizes, None);
        assert_eq!(p.wanted.as_ref().unwrap().key.request.head, pt(1_100_000, 1_100_000));
        draft.contacts.push((1, Default::default()));
        p.request(&draft, view.board.target.unwrap(), end, Bend::default(), sizes, None);
        assert_eq!(p.wanted.as_ref().unwrap().key.request.head, contact);
        assert_eq!(p.wanted.as_ref().unwrap().key.fixed_points, draft.points);
    }

    /// Switching routing mode mid-route locks the pre-switch vertices against `slid_prefix`, while
    /// preserving ordinary slide behavior on vertices placed after the mode switch.
    #[test]
    fn mid_route_mode_switch_locks_pre_switch_vertices_from_sliding_while_later_legs_still_slide() {
        let (_, view, mut draft) = fixture();
        draft.mode = Mode::Shove;
        let sizes = (250_000, 600_000, 300_000);
        let pre_switch = vec![pt(0, 0), pt(1_000_000, 0), pt(2_000_000, 1_000_000), pt(3_000_000, 1_000_000)];
        draft.adopt_path(pre_switch.clone(), sizes.0, None);

        let mut state = State { draft: Some(draft), mode: Mode::Shove, ..Default::default() };
        assert!(state.select_mode(Mode::Walkaround));
        let target = pt(5_000_000, 1_100_000);
        state.planning.request(state.draft.as_ref().unwrap(), view.board.target.unwrap(), target, Bend::default(), sizes, None);
        let key = &state.planning.wanted.as_ref().unwrap().key;
        assert_eq!(key.fixed_points, pre_switch, "pre-switch vertices must not slide on an offset continuation");
        assert_eq!(key.request.head, pt(3_000_000, 1_000_000));

        // Later legs placed after the mode switch still slide normally when only post-switch vertices move.
        let mut extended = pre_switch.clone();
        extended.push(pt(4_000_000, 2_000_000));
        state.draft.as_mut().unwrap().adopt_path(extended.clone(), sizes.0, None);
        let later_target = pt(6_000_000, 2_100_000);
        state.planning.request(state.draft.as_ref().unwrap(), view.board.target.unwrap(), later_target, Bend::default(), sizes, None);
        let later_key = &state.planning.wanted.as_ref().unwrap().key;
        assert_eq!(&later_key.fixed_points[..pre_switch.len()], pre_switch.as_slice());
        assert_eq!(later_key.fixed_points[4], pt(4_100_000, 2_100_000), "post-switch corner should still slide");
    }

    /// After a via the next section starts at the via on the new layer and, with nothing in the
    /// way, runs the plain two-leg posture to the pointer: neither the earlier stub on the other
    /// layer nor the via itself makes it detour. Its corner is the posture's, not the via.
    #[test]
    fn the_section_after_a_via_runs_the_posture_from_the_via() {
        let (s, view, mut draft) = fixture();
        let back = s
            .project()
            .unwrap()
            .board_view(view.board.target.unwrap())
            .unwrap()
            .layers()
            .into_iter()
            .filter(|l| l.purpose == LayerPurpose::Copper)
            .map(|l| l.id.to_string())
            .find(|id| *id != draft.start)
            .unwrap();
        let via = pt(2_000_000, 0);
        draft.points.push(via);
        draft.changes.push((1, back.clone()));
        draft.layer = back;
        let sizes = (250_000, 600_000, 300_000);
        let mut p = Planning::default();
        for (target, tail) in [
            (pt(6_000_000, 0), vec![pt(6_000_000, 0)]),
            (pt(6_000_000, 3_000_000), vec![pt(3_000_000, 0), pt(6_000_000, 3_000_000)]),
            (pt(4_000_000, -2_000_000), vec![pt(4_000_000, -2_000_000)]),
        ] {
            p.request(&draft, view.board.target.unwrap(), target, Bend::default(), sizes, None);
            assert_eq!(p.wanted.as_ref().unwrap().key.request.head, via, "the section starts at the via");
            for _ in 0..100 {
                p.poll(&s, view.input(&s), Some(&draft.layer), sizes, None);
                if p.current_ready() {
                    break;
                }
            }
            let expected: Vec<_> = [pt(0, 0), via].into_iter().chain(tail).collect();
            assert_eq!(p.current_path(), Some(expected.clone()), "to {target:?}");
            assert_eq!(p.preview(&draft, sizes.0).0, expected);
        }
    }
}
