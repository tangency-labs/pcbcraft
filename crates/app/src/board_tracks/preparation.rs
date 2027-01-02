//! View-owned routing preparation. Only the latest captured input can publish a prepared edit.
use super::*;
use crate::{
    PcbApp,
    board_drc::jobs::{Queue, Request},
};
use pcbcraft_engine::{
    Session,
    board::track::preparation::{CopperEditJob, CopperPreparation, PreparedCopperEdit, ShoveCursor, ShoveLanding, StopCursor, StopLanding},
};
use serde_json::Value;

#[derive(Clone, PartialEq)]
struct Key {
    source: ViewInput,
    command: &'static str,
    params: Value,
    history: pcbcraft_engine::board::track::preparation::RouteHistory,
    layer: Option<String>,
    sizes: (i64, i64, i64),
    cursor: Option<RequestCursor>,
}
#[derive(Clone, PartialEq)]
enum RequestCursor {
    LastRoute(LastRoute, bool),
    Shove(ShoveCursor),
    Stop(StopCursor),
}
struct Wanted {
    key: Key,
    generation: u64,
    commit: bool,
    route: Option<RoutePublication>,
}

/// Captured placement geometry belongs to the requesting command, never the live hover.
#[derive(Clone)]
pub(super) struct RoutePublication {
    pub landing: (String, Point),
    pub continuation: Option<Point>,
}
struct Completion {
    source: ViewInput,
    command: &'static str,
    edit: PreparedCopperEdit,
    route: Option<RoutePublication>,
}
struct Ready {
    key: Key,
    edit: PreparedCopperEdit,
    awaiting_preview: bool,
    first_paint: Option<u64>,
    preview_clipped: bool,
}

/// One running route job, one coalesced request and one ready candidate. Context projection
/// is reused while its immutable source remains current; canceled generations never publish.
#[derive(Default)]
pub(super) struct Preparation {
    context: Option<CopperPreparation>,
    queue: Queue<CopperEditJob>,
    wanted: Option<Wanted>,
    ready: Option<Ready>,
    generation: u64,
    notice: Option<String>,
    pub(super) collisions: BTreeSet<String>,
    /// The refused via command and the nets of the zones that contain its point.
    pub(super) zone_choices: Option<(Value, Vec<pcbcraft_engine::board::via_nets::ZoneNetChoice>)>,
    failed: bool,
    retryable_failure: bool,
    pub stale: u64,
    /// New edits handed to the copper worker, so tests can tell a prepared commit from a
    /// synchronous one even when the worker finishes within the same frame.
    #[cfg(test)]
    pub(super) requests: usize,
    /// Keeps finished work from being published, so tests can act while a commit waits.
    #[cfg(test)]
    pub(super) paused: bool,
}
impl std::fmt::Debug for Preparation {
    /// Diagnostics expose lifecycle state, without formatting captured project contents.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoutePreparation").field("queue", &self.queue).field("generation", &self.generation).finish()
    }
}
impl Preparation {
    /// Coalesce previews but refuse changes while a final edit awaits publication. Promoting
    /// the same preview reuses validation, or retries a scheduling failure on explicit commit.
    pub(super) fn request(&mut self, edit: Command, layer: Option<String>, sizes: (i64, i64, i64), commit: bool) -> Result<(), &'static str> {
        // The canvas promotes the ready shove using its original command payload. Keep the
        // cursor that validated that payload, including a possible clamped landing.
        let cursor = self
            .wanted
            .as_ref()
            .filter(|wanted| {
                commit
                    && matches!(wanted.key.cursor, Some(RequestCursor::Shove(_)))
                    && wanted.key.source == edit.source
                    && wanted.key.command == edit.id
                    && wanted.key.params == edit.params
                    && wanted.key.layer == layer
                    && wanted.key.sizes == sizes
            })
            .and_then(|wanted| wanted.key.cursor.clone());
        self.request_copper(edit, layer, sizes, commit, cursor)
    }

    /// Capture a route landing alongside the exact command being prepared. Property edits
    /// use `request` and therefore never acquire the active gesture's publication authority.
    pub(super) fn request_route(
        &mut self,
        edit: Command,
        layer: String,
        sizes: (i64, i64, i64),
        commit: bool,
        route: RoutePublication,
    ) -> Result<(), &'static str> {
        self.request(edit, Some(layer), sizes, commit)?;
        if let Some(wanted) = &mut self.wanted {
            wanted.route = Some(route);
        }
        Ok(())
    }

    /// A matching request can be promoted in place. Any new input invalidates old work before
    /// the next poll, including a changed cursor whose serialized reshape command is identical.
    fn request_copper(
        &mut self,
        edit: Command,
        layer: Option<String>,
        sizes: (i64, i64, i64),
        commit: bool,
        cursor: Option<RequestCursor>,
    ) -> Result<(), &'static str> {
        let key = Key { source: edit.source, command: edit.id, params: edit.params, history: edit.history, layer, sizes, cursor };
        if let Some(wanted) = &mut self.wanted
            && wanted.key == key
        {
            if commit && !wanted.commit && self.retryable_failure {
                self.failed = false;
                self.retryable_failure = false;
                self.notice = None;
            }
            wanted.commit |= commit;
            return Ok(());
        }
        if self.committing() {
            return Err("A copper edit is still preparing; wait for it to finish");
        }
        self.generation = self.generation.wrapping_add(1);
        #[cfg(test)]
        {
            self.requests += 1;
        }
        self.queue.cancel();
        self.ready = None;
        self.wanted = Some(Wanted { key, generation: self.generation, commit, route: None });
        self.notice = None;
        self.collisions.clear();
        self.zone_choices = None;
        self.failed = false;
        self.retryable_failure = false;
        Ok(())
    }
    /// Keep the cursor geometry with its generation so boundary refinement can finish on the copper worker.
    pub(super) fn request_shove(&mut self, edit: Command, layer: Option<String>, sizes: (i64, i64, i64), cursor: ShoveCursor) {
        let _ = self.request_copper(edit, layer, sizes, false, Some(RequestCursor::Shove(cursor)));
    }
    /// Validate a Stop sweep under one generation, with its target in the request key.
    pub(super) fn request_stop(&mut self, edit: Command, layer: Option<String>, sizes: (i64, i64, i64), cursor: StopCursor) {
        let _ = self.request_copper(edit, layer, sizes, false, Some(RequestCursor::Stop(cursor)));
    }
    /// Return the captured endpoint only while its request still matches the control sizes and loop flags.
    pub(super) fn stop_target(&self, sizes: (i64, i64, i64), remove_loops: bool, remove_vias: bool) -> Option<(i64, i64)> {
        let wanted = self.wanted.as_ref().filter(|wanted| wanted.key.sizes == sizes)?;
        match &wanted.key.cursor {
            Some(RequestCursor::Stop(cursor)) if cursor.remove_loops == remove_loops && (!remove_loops || cursor.remove_vias == remove_vias) => {
                Some(cursor.target)
            }
            _ => None,
        }
    }
    /// The verified landing can differ from the requested endpoint when copper blocks the sweep.
    pub(super) fn stop_landing(&self) -> Option<&StopLanding> {
        self.ready.as_ref()?.edit.stop_landing()
    }
    /// Promote a completed Stop sweep without preparing its landing a second time.
    pub(super) fn promote_stop(&mut self) {
        if self.stop_landing().is_some()
            && let Some(wanted) = &mut self.wanted
        {
            wanted.commit = true;
        }
    }
    /// Check whether the current request remains authorized after a ribbon size or loop-toggle change.
    pub(super) fn requested_with_loop_flags(&self, sizes: (i64, i64, i64), remove_loops: bool, remove_vias: bool) -> bool {
        self.wanted.as_ref().is_some_and(|wanted| {
            wanted.key.sizes == sizes
                && (wanted.key.params.get("remove_loops").and_then(Value::as_bool) == Some(true)) == remove_loops
                && (!remove_loops || (wanted.key.params.get("remove_vias").and_then(Value::as_bool) != Some(false)) == remove_vias)
        })
    }
    /// Preview of old segments and vias that committing the current prepared edit would remove.
    pub(super) fn loop_removal_preview(&self) -> Option<pcbcraft_engine::board::track::preparation::LoopRemovalPreview> {
        self.ready
            .as_ref()
            .filter(|ready| self.wanted.as_ref().is_some_and(|w| w.key == ready.key))
            .and_then(|ready| ready.edit.loop_removal_preview())
    }
    /// A fixed finish can introduce a cleanup request without a preceding hover.
    pub(super) fn painted_removals(&mut self, frame: u64) {
        if let Some(ready) = &mut self.ready {
            ready.preview_clipped = false;
            // Allow Escape on the frame following the first visible report. Repeated layout
            // passes in the same frame must not authorize publication.
            if *ready.first_paint.get_or_insert(frame) != frame {
                ready.awaiting_preview = false;
            }
        }
    }
    /// Affected copper extends outside the visible canvas: hold publication and require a fresh
    /// unclipped frame once the operator pans or zooms it into view.
    pub(super) fn clipped_removals(&mut self) {
        if let Some(ready) = &mut self.ready {
            ready.first_paint = None;
            ready.preview_clipped = true;
            if ready.edit.loop_removal_preview().is_some() {
                ready.awaiting_preview = true;
            }
        }
    }
    /// Whether the prepared removal overlay currently extends outside the visible canvas.
    pub(super) fn preview_clipped(&self) -> bool {
        self.ready.as_ref().is_some_and(|ready| ready.preview_clipped)
    }
    #[cfg(test)]
    pub(super) fn painted_preview(&self) -> bool {
        self.ready.as_ref().is_some_and(|ready| ready.first_paint.is_some())
    }
    /// A clamped preview belongs to the same validated edit that is promoted on release.
    pub(super) fn shove_landing(&self) -> Option<&ShoveLanding> {
        self.ready.as_ref()?.edit.shove_landing()
    }
    /// Whether an in-flight post-placement last-route cleanup commit belongs to `source` and must
    /// survive canvas-level `enabled == false` while another tool is merely armed.
    pub(super) fn is_last_route_commit(&self, source: Option<ViewInput>) -> bool {
        self.wanted.as_ref().is_some_and(|wanted| {
            wanted.commit && Some(wanted.key.source) == source && matches!(wanted.key.cursor, Some(RequestCursor::LastRoute(..)))
        })
    }
    /// Revoke publication immediately; worker cancellation remains cooperative and never joins.
    pub(super) fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.wanted = None;
        self.ready = None;
        self.queue.cancel();
        self.notice = None;
        self.collisions.clear();
        self.zone_choices = None;
        self.failed = false;
        self.retryable_failure = false;
    }
    /// A final route awaits authoritative publication, retaining its ghost until completion.
    pub(super) fn committing(&self) -> bool {
        self.wanted.as_ref().is_some_and(|w| w.commit)
    }
    /// Whether the edit to publish is prepared and only held back by `paused`.
    #[cfg(test)]
    pub(super) fn publication_waits(&self) -> bool {
        self.paused && self.ready.as_ref().zip(self.wanted.as_ref()).is_some_and(|(ready, wanted)| wanted.commit && ready.key == wanted.key)
    }
    /// The parameters of the edit that awaits publication.
    pub(super) fn committing_params(&self) -> Option<&Value> {
        self.wanted.as_ref().filter(|wanted| wanted.commit).map(|wanted| &wanted.key.params)
    }
    /// Only a prepared result for the current request may contribute drag geometry.
    pub(super) fn drag_displacements(&self) -> (&[Replacement], &[ViaMove]) {
        self.ready
            .as_ref()
            .filter(|ready| self.wanted.as_ref().is_some_and(|w| w.key == ready.key))
            .map_or((&[], &[]), |ready| (ready.edit.drag_replacements(), ready.edit.drag_vias()))
    }
    /// The engine report of the latest request's validated result, such as a `pcb.route_pair`
    /// dry run. A result for an older request, revision or size choice is never returned: a new
    /// request clears it, and polling cancels work whose source is no longer current.
    pub(super) fn ready_report(&self) -> Option<&Value> {
        self.ready.as_ref().filter(|ready| self.wanted.as_ref().is_some_and(|w| w.key == ready.key)).and_then(|ready| ready.edit.report())
    }
    /// The corners of the latest route that get less than the requested corner radius, with the
    /// radius each gets, once the route is validated. `None` before that and for other edits.
    pub(super) fn ready_reduced_corners(&self) -> Option<Vec<(usize, i64)>> {
        let ready = self.ready.as_ref().filter(|ready| self.wanted.as_ref().is_some_and(|w| w.key == ready.key))?;
        let report = ready.edit.created_report()?;
        let corner = |corner: &Value| Some((usize::try_from(corner["vertex"].as_u64()?).ok()?, corner["radius_nm"].as_i64()?));
        report.get("reduced_corners")?.as_array()?.iter().map(corner).collect()
    }
    /// The rounded joints of the latest route, once it is validated.
    pub(super) fn joint_preview(&self) -> Option<pcbcraft_engine::board::track::preparation::JointPreview> {
        self.ready.as_ref().filter(|ready| self.wanted.as_ref().is_some_and(|w| w.key == ready.key)).and_then(|ready| ready.edit.joint_preview())
    }
    /// A retained canvas path can differ from the geometry the current worker validated.
    pub(super) fn ready_route_points_match(&self, points: &[Point], radius: Option<i64>) -> bool {
        self.ready
            .as_ref()
            .filter(|ready| ready.key.params["corner_radius_nm"].as_i64() == radius)
            .and_then(|ready| ready.key.params["points"].as_array())
            .is_some_and(|prepared| {
                prepared.len() == points.len()
                    && prepared
                        .iter()
                        .zip(points)
                        .all(|(point, expected)| point["x_nm"].as_i64() == Some(expected.x_nm) && point["y_nm"].as_i64() == Some(expected.y_nm))
            })
    }

    /// Whether the latest pointer's candidate has completed the ordinary command validation.
    pub(super) fn ready(&self) -> bool {
        self.ready.is_some() && self.wanted.is_some()
    }
    /// Identifies a completed preview so the canvas can adopt its copper once.
    pub(super) fn ready_generation(&self) -> Option<u64> {
        self.ready().then_some(self.generation)
    }
    /// Whether the latest request is still being planned: neither ready, refused nor canceled.
    pub(super) fn planning(&self) -> bool {
        self.wanted.is_some() && self.ready.is_none() && !self.failed
    }
    /// The current proposed geometry failed validation and cannot be placed.
    pub(super) fn refusal(&self) -> Option<&str> {
        self.notice.as_deref().filter(|_| self.failed)
    }
    /// Expose only the latest command's validation verdict, never a partial candidate.
    fn validation(&self) -> Option<Result<(), String>> {
        if self.failed { Some(Err(self.notice.clone().unwrap_or_else(|| "Route validation failed".into()))) } else { self.ready().then_some(Ok(())) }
    }
    /// Current lifecycle information for the status bar, rather than a validity promise for DRC.
    pub(super) fn status(&self) -> Option<String> {
        if let Some(notice) = &self.notice {
            return Some(notice.clone());
        }
        if self.ready.as_ref().is_some_and(|ready| ready.preview_clipped) {
            return Some(if self.committing() {
                "Loop removal extends outside the view — pan or zoom out to inspect, or press Esc to cancel".into()
            } else {
                "Loop removal extends outside the view".into()
            });
        }
        if self.ready() && !self.collisions.is_empty() {
            return Some("Copper collisions in preview".into());
        }
        self.wanted.as_ref().map(|_| {
            self.queue
                .progress()
                .map_or_else(|| if self.ready() { "Route prepared".into() } else { "Preparing route".into() }, |p| format!("Route: {}", p.stage))
        })
    }
    /// Poll captured work, canceling changed source/layer/size/view authority before publication.
    /// A complete typed candidate is returned only for the current commit generation;
    /// engine refusals become display text only after the captured source is checked.
    fn poll(
        &mut self,
        session: &Session,
        source: Option<ViewInput>,
        target: Option<BoardTarget>,
        layer: Option<&str>,
        sizes: (i64, i64, i64),
        shaping: bool,
    ) -> Option<Result<Completion, String>> {
        let obsolete = self.wanted.as_ref().is_some_and(|w| Some(w.key.source) != source || w.key.layer.as_deref() != layer || w.key.sizes != sizes)
            || self.context.as_ref().is_some_and(|c| !c.source().is_current(session));
        if obsolete {
            self.stale += 1;
            self.cancel();
            self.context = None;
        }
        let completion = self.queue.poll();
        if let Some(completion) = completion
            && self.wanted.as_ref().is_some_and(|w| w.generation == completion.id)
        {
            let wanted = self.wanted.as_ref()?;
            if !completion.source.is_current(session) {
                self.stale += 1;
                self.cancel();
            } else {
                let retryable = completion.retryable();
                let result = completion.report.and_then(|edit| {
                    edit.transpose().map_err(|error| {
                        let message = error.to_string();
                        if let CommandError::ChooseViaNet { choices, .. } = &error {
                            self.zone_choices = Some((wanted.key.params.clone(), choices.clone()));
                        }
                        if let CommandError::CopperCollision { blockers } = error {
                            self.collisions = blockers;
                        }
                        message
                    })
                });
                match result {
                    Ok(Some(edit)) => {
                        self.collisions.clone_from(edit.drag_clearance_collisions());
                        // A cold click can promote a validated preview in place, including on
                        // another layout pass of the same frame. Arm the paint gate before
                        // promotion for both routes and shapes, not just explicit commits.
                        let awaiting_preview = (wanted.key.command == pcbcraft_engine::ADD_TRACKS
                            || shaping && wanted.key.command == pcbcraft_engine::RESHAPE_TRACKS)
                            && edit.loop_removal_preview().is_some();
                        self.ready = Some(Ready { key: wanted.key.clone(), edit, awaiting_preview, first_paint: None, preview_clipped: false });
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let commit = wanted.commit;
                        self.ready = None;
                        self.failed = true;
                        self.retryable_failure = retryable;
                        self.notice = Some(error.clone());
                        if commit {
                            self.wanted = None;
                            return Some(Err(error));
                        }
                    }
                }
            }
        }
        let wanted = self.wanted.as_ref()?;
        if self.failed {
            if wanted.commit {
                self.wanted = None;
                return Some(Err(self.notice.clone().unwrap_or_else(|| "Copper preparation failed".into())));
            }
            return None;
        }
        // Hold back only the publication: the work is still prepared, and dropped when it is stale.
        #[cfg(test)]
        if self.publication_waits() {
            return None;
        }
        if let Some(ready) = self.ready.take() {
            if ready.key == wanted.key && wanted.commit && !ready.awaiting_preview {
                let source = wanted.key.source;
                let route = wanted.route.clone();
                let command = wanted.key.command;
                self.wanted = None;
                self.queue.cancel();
                // Publication retires this source even before the next host poll. A new
                // property edit must capture the published revision rather than inherit it.
                self.context = None;
                return Some(Ok(Completion { source, command, edit: ready.edit, route }));
            }
            self.ready = Some(ready);
        }
        if self.ready.is_none() && !self.queue.busy() {
            let result = (|| {
                let target = target.ok_or("board unavailable")?;
                if self.context.is_none() {
                    self.context = Some(session.copper_preparation(target).map_err(|e| e.to_string())?);
                }
                let context = self.context.as_ref().ok_or("route source unavailable")?;
                let wanted = self.wanted.as_ref().ok_or("route request canceled")?;
                let job = match &wanted.key.cursor {
                    Some(RequestCursor::Shove(cursor)) => session.prepare_shove_cursor_with(context, &wanted.key.params, cursor.clone()),
                    Some(RequestCursor::Stop(cursor)) => session.prepare_stop_cursor_with(context, cursor.clone()),
                    Some(RequestCursor::LastRoute(last, vias)) => session.prepare_last_route_cleanup(context, last, *vias),
                    None if wanted.key.command == pcbcraft_engine::ADD_TRACKS => {
                        session.prepare_interactive_route_with(context, &wanted.key.params).map(|job| job.with_route_history(&wanted.key.history))
                    }
                    None => session.prepare_copper_edit_with(context, wanted.key.command, &wanted.key.params),
                }
                .map_err(|e| e.to_string())?;
                Ok::<_, String>(Request { id: wanted.generation, job })
            })();
            match result {
                Ok(request) => self.queue.submit(request),
                Err(error) => {
                    let commit = self.committing();
                    self.failed = true;
                    self.retryable_failure = false;
                    self.notice = Some(error.clone());
                    if commit {
                        self.wanted = None;
                        return Some(Err(error));
                    }
                }
            }
        }
        None
    }
    /// Whether another UI pass is needed for a pending or retiring worker.
    fn busy(&self) -> bool {
        self.queue.busy() || (self.wanted.is_some() && self.ready.is_none() && !self.failed)
    }
    /// Whether an incremental or background preparation job is currently queued or running.
    #[cfg(all(test, feature = "performance-harness"))]
    pub(super) fn queue_busy(&self) -> bool {
        self.queue.busy()
    }
}
/// Format a brief non-blocking status notice when loop removal preserves an old loop because the
/// new route is narrower or existing copper is protected.
fn loop_preservation_notice(report: &pcbcraft_engine::board::track::LoopRemovalReport) -> Option<String> {
    if report.skipped_copper_collisions {
        return Some("Loop cleanup skipped: free Highlight drag allows copper collisions".into());
    }
    let narrower = report.kept_narrower.len();
    match (narrower > 0, !report.kept_locked.is_empty()) {
        (true, true) => Some("Loop kept: narrower new route and locked or protected copper".into()),
        (true, false) => Some(format!("Loop kept: new route is narrower than {narrower} existing track{}", if narrower == 1 { "" } else { "s" },)),
        (false, true) => Some("Loop kept: locked or protected copper".into()),
        (false, false) => None,
    }
}

impl PcbApp {
    /// Consume completed read-only plans before a new pointer target can supersede them,
    /// releasing a rejected first click while keeping the route tool armed.
    /// Final action adoption/publication stays after input so Escape and focus loss win.
    pub(crate) fn poll_route_previews(&mut self) {
        let blocked = !matches!(self.dialog, crate::Dialog::None) || self.files.busy() || self.project_action_pending() || self.parts.is_modal();
        for view in self.views.all_mut() {
            let source = view.input(&self.session);
            let layer = view.board.active_layer.clone();
            let hidden = layer.as_ref().is_some_and(|layer| view.board.hidden_layers.contains(layer));
            let tracks = &mut view.board.tracks;
            if blocked || hidden {
                tracks.planning.cancel();
            } else {
                tracks.planning.poll_preview(&self.session, source, layer.as_deref(), (tracks.width_nm, tracks.via_diameter_nm, tracks.via_drill_nm));
                if let Some(blocker) = tracks.release_blocked_pickup() {
                    self.message = Some(State::blocked_start_message(&blocker, tracks.width_nm, self.preferences.units));
                }
            }
        }
    }
    /// Only the opaque receipt, never a selection or a command payload, supplies the kept IDs.
    pub(crate) fn prepare_last_route(&mut self, source: ViewInput, last: LastRoute) {
        let tracks = &mut self.views.active.board.tracks;
        let sizes = (tracks.width_nm, tracks.via_diameter_nm, tracks.via_drill_nm);
        let cursor = RequestCursor::LastRoute(last, self.preferences.routing.remove_loops_with_vias);
        let edit = Command::new(source, "last route", Value::Null);
        let layer = self.views.active.board.active_layer.clone();
        if let Err(error) = tracks.preparation.request_copper(edit, layer, sizes, true, Some(cursor)) {
            self.message = Some(error.into());
        }
    }

    /// Route canvas commands through preparation after releasing the immutable painting borrow.
    pub(crate) fn prepare_canvas_copper(&mut self, edit: Command) {
        let tracks = &mut self.views.active.board.tracks;
        let sizes = (tracks.width_nm, tracks.via_diameter_nm, tracks.via_drill_nm);
        if let Err(error) = tracks.preparation.request(edit, self.views.active.board.active_layer.clone(), sizes, true) {
            self.message = Some(error.into());
        }
    }
    /// Publish only current view-owned prepared commands through the shared session transaction.
    /// Polling never waits on a worker, and a source change invalidates other views' pending edits.
    pub(crate) fn poll_copper_preparations(&mut self, ctx: &egui::Context) {
        let mut changed = false;
        let mut zone_menu = None;
        let blocked = self.close_allowed
            || !matches!(self.dialog, crate::Dialog::None)
            || self.files.busy()
            || self.project_action_pending()
            || self.parts.is_modal();
        for view in self.views.all_mut() {
            let source = view.input(&self.session);
            let target = view.board.target;
            let layer = view.board.active_layer.clone();
            let tracks = &mut view.board.tracks;
            if blocked || layer.as_ref().is_some_and(|layer| view.board.hidden_layers.contains(layer)) {
                tracks.planning.cancel();
                tracks.preparation.cancel();
                tracks.retry_route = None;
                tracks.committed = None;
            }
            let sizes = (tracks.width_nm, tracks.via_diameter_nm, tracks.via_drill_nm);
            let validation = tracks.planning.validation_current().then(|| tracks.preparation.validation()).flatten();
            let deferred_finish = tracks.planning.deferred_finish();
            if let Some(result) = tracks.planning.poll(&self.session, source, layer.as_deref(), sizes, validation) {
                match result {
                    Ok(planning::Adoption { points, narrowed, replacements, via_moves, action, repaired_prefix }) => {
                        if let Some(mut draft) = tracks.draft.take().filter(|draft| Some(draft.source) == source) {
                            let circle_entry = matches!(action, planning::Action::CircleEntry { .. });
                            let original = circle_entry.then(|| draft.clone());
                            let fixed_finish = points.len() == draft.points.len();
                            let preserved = draft.preserved_segments.len();
                            let (remove_loops, remove_vias) = draft.pending_cleanup(&points, action.cleanup_held(), deferred_finish);
                            let preserve = draft.adopt_path(points, sizes.0, narrowed);
                            // Backspace from the new leg must return to the repaired head, not the
                            // older snapshot preceding the split. Neither step publishes separately.
                            if let Some(prefix) = repaired_prefix {
                                draft.adopt_repaired_prefix(prefix);
                            }
                            // Adoption can move a latched endpoint without changing the board revision.
                            if draft.replacements != replacements || draft.via_moves != via_moves {
                                tracks.planning.snap = None;
                            }
                            tracks.planning.last_preview = None;
                            self.message = None;
                            match action {
                                planning::Action::Vertex { finish: true, .. } | planning::Action::CircleEntry { .. } => {
                                    draft.adopt_displacements(replacements, via_moves, sizes);
                                    let landing = draft.points.last().copied();
                                    let remove_loops_modifier = action.cleanup_held();
                                    // A later Finish must see the same disabled crossings as if the click
                                    // had already settled. Only a finishing click owns its entire new leg.
                                    if deferred_finish.is_none() {
                                        draft.preserved_segments.truncate(preserved);
                                    }
                                    let edit = if let Some(original) = original {
                                        tracks.prepare_circle_entry(original, draft, (remove_loops, remove_vias))
                                    } else {
                                        let terminal_only = remove_loops_modifier && (fixed_finish || deferred_finish.is_some());
                                        add(tracks, draft, remove_loops, remove_vias, terminal_only)
                                    };
                                    if let Some(mut edit) = edit {
                                        if let Some(target) = target {
                                            edit.params["board"] = json!(target.board);
                                        }
                                        let request = if circle_entry && let (Some(layer), Some(point)) = (layer.clone(), landing) {
                                            tracks.preparation.request_route(
                                                edit,
                                                layer.clone(),
                                                sizes,
                                                true,
                                                RoutePublication { landing: (layer, point), continuation: Some(point) },
                                            )
                                        } else {
                                            tracks.preparation.request(edit, layer.clone(), sizes, true)
                                        };
                                        if let Err(error) = request {
                                            self.message = Some(error.into());
                                        }
                                    } else if circle_entry && let Some(source) = source {
                                        tracks.draft = None;
                                        tracks.radius.placed(source, landing);
                                    }
                                }
                                planning::Action::Vertex { finish: false, .. } | planning::Action::NextSection { .. } => {
                                    draft.adopt_displacements(replacements, via_moves, sizes);
                                    tracks.draft = Some(draft);
                                }
                                planning::Action::Via(next) => {
                                    let index = draft.points.len() - 1;
                                    if index > 0 && !view.board.hidden_layers.contains(&next) && !draft.changes.iter().any(|(at, _)| *at == index) {
                                        draft.changes.push((index, next.clone()));
                                        draft.via_steps.push((index, preserve));
                                        draft.layer = next.clone();
                                        view.board.active_layer = Some(next);
                                    }
                                    draft.adopt_displacements(replacements, via_moves, sizes);
                                    tracks.draft = Some(draft);
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(draft) = &mut tracks.draft {
                            draft.pending_contact = None;
                            draft.pending_preserve = false;
                        }
                        self.message = Some(error);
                    }
                }
                ctx.request_repaint();
            }
            if let Some(blocker) = tracks.release_blocked_pickup() {
                self.message = Some(State::blocked_start_message(&blocker, tracks.width_nm, self.preferences.units));
                ctx.request_repaint();
            }
            let awaiting_preview = (tracks.segment.is_some()
                || tracks.planning.validation_current()
                || tracks.pair.routing()
                || tracks.bundle.routing()
                || tracks.tune.awaiting_preview())
                && !tracks.preparation.ready()
                && tracks.preparation.refusal().is_none();
            let pair_commit = tracks.pair.routing()
                && tracks.preparation.wanted.as_ref().is_some_and(|wanted| {
                    wanted.commit && wanted.key.command == pcbcraft_engine::board::track::ROUTE_PAIR && Some(wanted.key.source) == source
                });
            let shaping = tracks.segment.is_some() || !tracks.committed_paths.is_empty();
            let completion = tracks.preparation.poll(&self.session, source, target, layer.as_deref(), sizes, shaping);
            if let Some(completion) = completion {
                let mut route = None;
                let result = completion.and_then(|completion| {
                    let Completion { source: input, command, edit, route: captured } = completion;
                    route = captured.filter(|_| {
                        matches!(
                            command,
                            pcbcraft_engine::board::radius_route::ROUTE_RADIUS
                                | pcbcraft_engine::board::circular_guide::ROUTE_GUIDE
                                | pcbcraft_engine::ADD_TRACKS
                        )
                    });
                    if Some(input) != source {
                        return Err("route input changed before publication".into());
                    }
                    let loop_report = edit.loop_removal().cloned();
                    let pair_report = (command == pcbcraft_engine::board::track::ROUTE_PAIR).then(|| edit.report().cloned()).flatten();
                    let last =
                        self.session.commit_canvas_edit(edit, self.preferences.routing.post_placement_loop_removal).map_err(|e| e.to_string())?;
                    Ok((command, self.session.revision(), pair_report, loop_report, last))
                });
                tracks.committed = None;
                tracks.committed_paths.clear();
                tracks.committed_move = None;
                match result {
                    Ok((command, revision, pair_report, loop_report, last)) => {
                        if let Some(mut current) = source {
                            current.revision = self.session.revision();
                            let landing = route
                                .as_ref()
                                .map(|r| r.landing.clone())
                                .or_else(|| tracks.retry_route.as_ref().and_then(|d| d.points.last().map(|p| (d.layer.clone(), *p))));
                            if let Some((layer, point)) = landing {
                                tracks.last_route_head = Some((current, layer, point));
                            }
                        }
                        if tracks.radius.active && command != "last route" {
                            if let (Some(route), Some(mut placed_source)) = (route, source) {
                                placed_source.revision = self.session.revision();
                                tracks.draft = None;
                                tracks.radius.placed(placed_source, route.continuation);
                            } else {
                                tracks.radius.reset();
                                tracks.radius.active = false;
                            }
                        }
                        tracks.retry_route = None;
                        // A published pair or group route ends its draft; a refused one keeps it below.
                        let pair_report = pair_report.as_ref().and_then(|report| target.map(|board| (board, revision, report)));
                        tracks.pair.published(pair_report);
                        tracks.bundle.published();
                        tracks.tune.published();
                        self.message = None;
                        // A no-op cleanup publishes no revision. Keep the receipt for a retry
                        // with different via settings, but never carry it across edits or boards.
                        tracks.last_route = last.or_else(|| tracks.last_route.take().filter(|r| r.matches(target, self.session.revision())));
                        if matches!(command, pcbcraft_engine::ADD_TRACKS | pcbcraft_engine::RESHAPE_TRACKS) {
                            self.loop_notice = loop_report.as_ref().and_then(loop_preservation_notice);
                        } else if command == "last route" {
                            self.loop_notice = loop_report.as_ref().and_then(loop_preservation_notice).or_else(|| {
                                let report = loop_report.as_ref().filter(|r| !r.changed())?;
                                Some(if report.kept_vias.is_empty() {
                                    "No redundant loop found on the last route.".into()
                                } else {
                                    "Loop kept: enable Remove loops with vias to retry.".into()
                                })
                            });
                        }
                        changed = true;
                    }
                    Err(error) => {
                        if let Some(draft) = tracks.retry_route.take().filter(|d| Some(d.source) == source) {
                            tracks.planning.snap = None;
                            tracks.draft = Some(draft);
                        }
                        if pair_commit {
                            tracks.pair.notice = Some(error.clone());
                        }
                        // A Via tool click inside zones of several nets asks for the net at that point.
                        match (tracks.preparation.zone_choices.take(), source) {
                            (Some((params, choices)), Some(source)) if tracks.via_tool => {
                                self.message = None;
                                zone_menu = Some((source, params, choices, tracks.via_canvas));
                            }
                            _ => {
                                // A group's refusal is its own, so its next accepted pick clears it.
                                if tracks.bundle.tool {
                                    tracks.bundle.notice = Some(error.clone());
                                }
                                // A refused meander reads as the tune tool's pointer label does.
                                self.message = Some(if tracks.tune.tool { super::tune::readable(&error, tracks.tune.unit) } else { error });
                            }
                        }
                    }
                }
                ctx.request_repaint();
            }
            if tracks.preparation.busy()
                || (tracks.preparation.committing() && !tracks.preparation.preview_clipped())
                || tracks.planning.busy()
                || tracks.planning.committing()
                || awaiting_preview && (tracks.preparation.ready() || tracks.preparation.refusal().is_some())
            {
                ctx.request_repaint();
            }
        }
        if let Some((source, params, choices, canvas)) = zone_menu {
            // The menu belongs to the window that shows the clicked view.
            let host = self.views.owner(source.view()).unwrap_or(self.views.host);
            self.dialog = crate::Dialog::ViaZoneNet(Box::new(crate::board_net_choice::ZoneChoice::new(source, host, params, choices, canvas)));
        }
        if changed {
            self.views.sync(&self.session);
            self.repaint_editors(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_view::{EditorView, ViewId, Workspace};

    #[test]
    fn mixed_loop_notice_explains_both_protections() {
        let report = pcbcraft_engine::board::track::LoopRemovalReport {
            kept_narrower: vec![uuid::Uuid::from_u128(1)],
            kept_locked: vec![uuid::Uuid::from_u128(2)],
            ..Default::default()
        };
        let notice = loop_preservation_notice(&report).unwrap();
        assert!(notice.contains("narrower") && notice.contains("locked or protected copper"));
    }

    /// Build through normal engine commands and bind a view with its own input identity.
    fn fixture() -> (Session, EditorView, String) {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let mut view = EditorView::new(ViewId(10));
        view.bind_opened_project(&s);
        view.switch(Workspace::Board, &s);
        let target = s.project().unwrap().board_target().unwrap();
        let layer =
            s.project().unwrap().board_view(target).unwrap().layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id.to_string();
        view.board.active_layer = Some(layer.clone());
        (s, view, layer)
    }
    /// Make pointer generations distinguishable by their final X coordinate.
    fn command(s: &Session, view: &EditorView, layer: &str, x: i64) -> Command {
        Command::new(
            view.input(s).unwrap(),
            pcbcraft_engine::ADD_TRACKS,
            json!({"board":view.board.target.unwrap().board,"layer":layer,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":x,"y_nm":0}],"expected_revision":s.revision()}),
        )
    }
    /// Poll the deterministic browser scheduler with the same authority used by the live host.
    fn poll(p: &mut Preparation, s: &Session, view: &EditorView, layer: &str) -> Option<Result<Completion, String>> {
        p.poll(s, view.input(s), view.board.target, Some(layer), (250_000, 600_000, 300_000), false)
    }
    /// Only scheduler failures retry on explicit promotion; invalid geometry remains cached.
    #[test]
    fn explicit_commit_retries_scheduling_failure_without_retrying_invalid_geometry() {
        for retryable in [false, true] {
            let (s, view, layer) = fixture();
            let mut p = Preparation::default();
            p.request(command(&s, &view, &layer, 1_000_000), Some(layer.clone()), (250_000, 600_000, 300_000), false).unwrap();
            // Reproduce the state left by a terminal preview completion. The native capacity
            // regression separately verifies that the scheduler marks that error retryable.
            p.failed = true;
            p.retryable_failure = retryable;
            p.notice = Some("preview failed".into());
            p.request(command(&s, &view, &layer, 1_000_000), Some(layer.clone()), (250_000, 600_000, 300_000), true).unwrap();
            let mut result = None;
            for _ in 0..30 {
                if let Some(done) = poll(&mut p, &s, &view, &layer) {
                    result = Some(done);
                    break;
                }
            }
            assert_eq!(result.unwrap().is_ok(), retryable);
        }
    }

    /// A second commit and pointer preview cannot replace an accepted property edit. Once it
    /// publishes, a new edit uses the updated model, so paired via dimensions are retained.
    #[test]
    fn pending_property_commit_is_owned_and_cannot_be_replaced() {
        let (mut s, mut view, layer) = fixture();
        s.apply(
            pcbcraft_engine::ADD_VIA,
            &json!({"at":{"x_nm":0,"y_nm":0},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
        )
        .unwrap();
        view.bind_opened_project(&s);
        view.switch(Workspace::Board, &s);
        let id = s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().vias()[0].id;
        let edit = |s: &Session, pad, drill| {
            Command::new(
                view.input(s).unwrap(),
                pcbcraft_engine::SET_VIA_SIZE,
                json!({"vias":[id],"via_diameter_nm":pad,"via_drill_nm":drill,"expected_revision":s.revision()}),
            )
        };
        let mut state = State::default();
        state.preparation.request(edit(&s, 800_000, 300_000), Some(layer.clone()), (250_000, 600_000, 300_000), true).unwrap();
        assert!(state.busy(), "a released edit keeps canvas ownership while preparing");
        let generation = state.preparation.generation;
        for commit in [true, false] {
            assert!(state.preparation.request(edit(&s, 600_000, 400_000), Some(layer.clone()), (250_000, 600_000, 300_000), commit).is_err());
            assert_eq!(state.preparation.generation, generation);
        }
        let revision = s.revision();
        for _ in 0..30 {
            if let Some(result) = poll(&mut state.preparation, &s, &view, &layer) {
                s.commit_copper_edit(result.unwrap().edit).unwrap();
                break;
            }
        }
        assert_eq!(s.revision(), revision + 1);
        let via = &s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().vias()[0];
        assert_eq!((via.diameter_nm, via.drill_nm), (800_000, 300_000));
        state.preparation.request(edit(&s, via.diameter_nm, 400_000), Some(layer.clone()), (250_000, 600_000, 300_000), true).unwrap();
        for _ in 0..30 {
            if let Some(result) = poll(&mut state.preparation, &s, &view, &layer) {
                s.commit_copper_edit(result.unwrap().edit).unwrap();
                break;
            }
        }
        assert_eq!(s.revision(), revision + 2);
        let via = &s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().vias()[0];
        assert_eq!((via.diameter_nm, via.drill_nm), (800_000, 400_000));
    }

    /// Pointer replacement discards completed but unconsumed older work, reuses the source context,
    /// retains bounded state and promotes only the latest ready preview to one final transaction.
    #[test]
    fn coalesced_preview_and_out_of_order_completion_publish_only_latest() {
        let (mut s, view, layer) = fixture();
        let mut p = Preparation::default();
        p.request(command(&s, &view, &layer, 1_000_000), Some(layer.clone()), (250_000, 600_000, 300_000), false).unwrap();
        poll(&mut p, &s, &view, &layer);
        // Leave the active request unconsumed while replacing its publication generation.
        // Even a finished worker is obsolete before the next host poll.
        for x in 2..100 {
            p.request(command(&s, &view, &layer, x * 1_000_000), Some(layer.clone()), (250_000, 600_000, 300_000), false).unwrap();
        }
        assert!(p.ready.is_none());
        for _ in 0..30 {
            assert!(poll(&mut p, &s, &view, &layer).is_none());
        }
        assert!(p.ready());
        let revision = s.revision();
        p.request(command(&s, &view, &layer, 99_000_000), Some(layer.clone()), (250_000, 600_000, 300_000), true).unwrap();
        let Completion { edit, .. } = poll(&mut p, &s, &view, &layer).unwrap().unwrap();
        s.commit_copper_edit(edit).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().tracks()[0].end.x_nm, 99_000_000);
    }

    /// Changed points reject old reductions and a pending replacement immediately invalidates the ready result.
    #[test]
    fn a_retargeted_route_drops_the_previous_corner_reductions() {
        let (s, view, layer) = fixture();
        let mut state = State::default();
        let sizes = (250_000, 600_000, 300_000);
        let points = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 1_000_000 }];
        let edit = |points| {
            let mut edit = command(&s, &view, &layer, 1_000_000);
            edit.params["points"] = json!(points);
            edit.params["corner_radius_nm"] = json!(2_000_000);
            edit
        };
        state.preparation.request(edit(points), Some(layer.clone()), sizes, false).unwrap();
        for _ in 0..30 {
            assert!(poll(&mut state.preparation, &s, &view, &layer).is_none());
            if state.preparation.ready() {
                break;
            }
        }
        let reduced = state.preparation.ready_reduced_corners().expect("short path has a validated reduction");
        assert_eq!(reduced.len(), 1);
        state.reduced_corners = (state.preparation.ready_generation(), reduced.clone());
        assert!(state.known_corners(&points).is_empty());
        state.corner_radius.nm = 2_000_000;
        assert_eq!(state.known_corners(&points), reduced);
        let mut longer = points;
        longer[2].y_nm = 4_000_000;
        assert!(state.known_corners(&longer).is_empty());
        state.preparation.request(edit(longer), Some(layer), sizes, false).unwrap();
        assert!(state.known_corners(&points).is_empty(), "the old result is invalidated before the new route is ready");
    }

    /// Changing only the Stop endpoint invalidates a queued farther hover. The closer
    /// release promotes its prepared landing without a second trip through the worker.
    #[test]
    fn stop_release_revokes_the_farther_hover_generation() {
        let (mut s, mut view, layer) = fixture();
        let pickup = Point { x_nm: 500_000, y_nm: 0 };
        let add = command(&s, &view, &layer, 1_000_000);
        s.apply(add.id, &add.params).unwrap();
        view.bind_opened_project(&s);
        view.switch(Workspace::Board, &s);
        let board = view.board.target.unwrap();
        let board_view = s.project().unwrap().board_view(board).unwrap();
        let track = board_view.tracks()[0].id;
        let geometry = Arc::new(pcbcraft_engine::board::movement::TrackDrag::capture(board_view, &BTreeSet::from([track]), track).unwrap());
        let mut p = Preparation::default();
        let sizes = (250_000, 600_000, 300_000);
        let edit =
            || Command::new(view.input(&s).unwrap(), pcbcraft_engine::RESHAPE_TRACKS, json!({"board":board.board,"expected_revision":s.revision()}));
        let hover = StopCursor { geometry, pickup, target: (0, 125_000), previous_clear: (0, 0), remove_loops: false, remove_vias: true };
        p.request_stop(edit(), Some(layer.clone()), sizes, hover.clone());
        assert!(poll(&mut p, &s, &view, &layer).is_none());
        let old_generation = p.generation;
        p.request_stop(edit(), Some(layer.clone()), sizes, StopCursor { target: (0, 50_000), ..hover });
        assert_ne!(p.generation, old_generation);
        for _ in 0..30 {
            assert!(poll(&mut p, &s, &view, &layer).is_none());
            if p.ready() {
                break;
            }
        }
        assert_eq!(p.stop_landing().unwrap().offset, (0, 50_000));
        let completions = p.queue.completed;
        p.promote_stop();
        let Completion { edit, .. } = poll(&mut p, &s, &view, &layer).unwrap().unwrap();
        assert_eq!(p.queue.completed, completions);
        s.commit_copper_edit(edit).unwrap();
        assert_eq!(s.project().unwrap().board_view(board).unwrap().tracks()[0].start.y_nm, 50_000);
    }

    /// Both cursor offsets influence a clamped shove even when the anchored path is identical.
    #[test]
    fn shove_cursor_changes_replace_running_and_ready_work_for_identical_paths() {
        let (mut s, mut view, layer) = fixture();
        let start = Point { x_nm: 0, y_nm: 0 };
        let end = Point { x_nm: 0, y_nm: 5_080_000 };
        s.apply(pcbcraft_engine::ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":[start,end],"expected_revision":s.revision()}))
            .unwrap();
        for at in [start, end] {
            s.apply(pcbcraft_engine::ADD_VIA, &json!({"at":at,"expected_revision":s.revision()})).unwrap();
        }
        view.bind_opened_project(&s);
        view.switch(Workspace::Board, &s);
        let board = view.board.target.unwrap();
        let board_view = s.project().unwrap().board_view(board).unwrap();
        let track = board_view.tracks()[0].id;
        let geometry = Arc::new(pcbcraft_engine::board::movement::TrackDrag::capture(board_view, &BTreeSet::from([track]), track).unwrap());
        let pickup = Point { x_nm: 0, y_nm: 2_540_000 };
        let mut cursor = ShoveCursor { geometry, pickup, slide: false, target: (1_270_000, 0), previous_clear: (0, 0), pixel_nm: 25_000 };
        let paths = cursor.geometry.paths_at(cursor.target, cursor.slide, pickup).unwrap();
        let points = &paths[0].points;
        let reshape = || {
            Command::new(
                view.input(&s).unwrap(),
                pcbcraft_engine::RESHAPE_TRACKS,
                json!({"board":board.board,"tracks":[{"track":track,"start":points[0],"end":points[points.len()-1],"bends":points[1..points.len()-1]}],"mode":"shove","expected_revision":s.revision()}),
            )
        };
        let mut p = Preparation::default();
        let sizes = (250_000, 600_000, 300_000);
        p.request_shove(reshape(), Some(layer.clone()), sizes, cursor.clone());
        assert!(poll(&mut p, &s, &view, &layer).is_none());
        assert!(p.queue.busy());
        let first = p.generation;

        cursor.target.1 = 300_000;
        assert_eq!(cursor.geometry.paths_at(cursor.target, cursor.slide, pickup).unwrap(), paths);
        p.request_shove(reshape(), Some(layer.clone()), sizes, cursor.clone());
        assert_ne!(p.generation, first, "the changed target supersedes the running job");
        for _ in 0..80 {
            assert!(poll(&mut p, &s, &view, &layer).is_none());
        }
        let ready = p.ready_generation().unwrap();
        p.request_shove(reshape(), Some(layer.clone()), sizes, cursor.clone());
        assert_eq!(p.ready_generation(), Some(ready), "the same cursor reuses ready work");

        cursor.previous_clear = (635_000, 0);
        p.request_shove(reshape(), Some(layer.clone()), sizes, cursor);
        assert!(p.ready_generation().is_none(), "the changed clear bound supersedes the ready edit");
        assert_ne!(p.generation, ready);
        for _ in 0..80 {
            assert!(poll(&mut p, &s, &view, &layer).is_none());
        }
        let ready = p.ready_generation().unwrap();
        p.request(reshape(), Some(layer.clone()), sizes, true).unwrap();
        assert_eq!(p.ready_generation(), Some(ready), "release promotes the current shove cursor");
        assert!(poll(&mut p, &s, &view, &layer).unwrap().is_ok());
    }

    /// Escape, focus loss, a different view, local width/layer changes and an intervening MCP edit
    /// revoke publication, including work already complete on the worker.
    #[test]
    fn canceled_or_changed_view_authority_never_publishes() {
        for mode in 0..7 {
            let (mut s, mut view, layer) = fixture();
            view.board
                .tracks
                .preparation
                .request(command(&s, &view, &layer, 1_000_000), Some(layer.clone()), (250_000, 600_000, 300_000), true)
                .unwrap();
            // Take preparation out briefly to exercise the owner API without aliasing the view.
            let mut p = std::mem::take(&mut view.board.tracks.preparation);
            poll(&mut p, &s, &view, &layer);
            view.board.tracks.preparation = p;
            match mode {
                0 => {
                    assert!(view.board.tracks.escape());
                }
                1 => view.release_input(),
                2 => {
                    s.apply("project.rename", &json!({"name":"MCP changed"})).unwrap();
                }
                3 => {
                    let snapshot = s.snapshot().unwrap();
                    s.open_snapshot(snapshot);
                }
                _ => {}
            }
            let mut p = std::mem::take(&mut view.board.tracks.preparation);
            for _ in 0..30 {
                let result = if mode == 4 {
                    p.poll(&s, view.input(&s), view.board.target, Some(&layer), (500_000, 600_000, 300_000), false)
                } else if mode == 5 {
                    p.poll(&s, view.input(&s), view.board.target, Some("different-layer"), (250_000, 600_000, 300_000), false)
                } else if mode == 6 {
                    let mut other = EditorView::new(ViewId(11));
                    other.bind_opened_project(&s);
                    other.switch(Workspace::Board, &s);
                    poll(&mut p, &s, &other, &layer)
                } else {
                    poll(&mut p, &s, &view, &layer)
                };
                assert!(result.is_none());
            }
            assert!(!p.busy());
            assert!(s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap().tracks().is_empty());
        }
    }
}
