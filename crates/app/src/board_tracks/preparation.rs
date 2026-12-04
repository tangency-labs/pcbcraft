//! View-owned routing preparation. Only the latest captured input can publish a prepared edit.
use super::*;
use crate::{
    PcbApp,
    board_drc::jobs::{Queue, Request},
};
use pcbcraft_engine::{
    Session,
    board::track::preparation::{CopperEditJob, CopperPreparation, PreparedCopperEdit, ShoveCursor, ShoveLanding},
};
use serde_json::Value;

#[derive(Clone, PartialEq)]
struct Key {
    source: ViewInput,
    command: &'static str,
    params: Value,
    layer: Option<String>,
    sizes: (i64, i64, i64),
}
struct Wanted {
    shove: Option<ShoveCursor>,
    key: Key,
    generation: u64,
    commit: bool,
}
struct Ready {
    key: Key,
    edit: PreparedCopperEdit,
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
    failed: bool,
    retryable_failure: bool,
    pub stale: u64,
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
        let key = Key { source: edit.source, command: edit.id, params: edit.params, layer, sizes };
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
        self.queue.cancel();
        self.ready = self.ready.take().filter(|ready| ready.key == key);
        self.wanted = Some(Wanted { shove: None, key, generation: self.generation, commit });
        self.notice = None;
        self.collisions.clear();
        self.failed = false;
        self.retryable_failure = false;
        Ok(())
    }
    /// Keep the cursor geometry with its generation so boundary refinement can finish on the copper worker.
    pub(super) fn request_shove(&mut self, edit: Command, layer: Option<String>, sizes: (i64, i64, i64), cursor: ShoveCursor) {
        if self.request(edit, layer, sizes, false).is_ok()
            && let Some(wanted) = &mut self.wanted
        {
            wanted.shove = Some(cursor);
        }
    }
    /// A clamped preview belongs to the same validated edit that is promoted on release.
    pub(super) fn shove_landing(&self) -> Option<&ShoveLanding> {
        self.ready.as_ref()?.edit.shove_landing()
    }
    /// Revoke publication immediately; worker cancellation remains cooperative and never joins.
    pub(super) fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.wanted = None;
        self.ready = None;
        self.queue.cancel();
        self.notice = None;
        self.collisions.clear();
        self.failed = false;
        self.retryable_failure = false;
    }
    /// A final route awaits authoritative publication, retaining its ghost until completion.
    pub(super) fn committing(&self) -> bool {
        self.wanted.as_ref().is_some_and(|w| w.commit)
    }
    /// Only a prepared result for the current request may contribute drag geometry.
    pub(super) fn drag_displacements(&self) -> (&[Replacement], &[ViaMove]) {
        self.ready
            .as_ref()
            .filter(|ready| self.wanted.as_ref().is_some_and(|w| w.key == ready.key))
            .map_or((&[], &[]), |ready| (ready.edit.drag_replacements(), ready.edit.drag_vias()))
    }
    /// Whether the latest pointer's candidate has completed the ordinary command validation.
    pub(super) fn ready(&self) -> bool {
        self.ready.is_some() && self.wanted.is_some()
    }
    /// Identifies a completed preview so the canvas can adopt its copper once.
    pub(super) fn ready_generation(&self) -> Option<u64> {
        self.ready().then_some(self.generation)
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
    ) -> Option<Result<(ViewInput, PreparedCopperEdit), String>> {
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
                        if let CommandError::CopperCollision { blockers } = error {
                            self.collisions = blockers;
                        }
                        message
                    })
                });
                match result {
                    Ok(Some(edit)) => {
                        self.collisions.clone_from(edit.drag_clearance_collisions());
                        self.ready = Some(Ready { key: wanted.key.clone(), edit });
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
        if let Some(ready) = self.ready.take() {
            if ready.key == wanted.key && wanted.commit {
                let source = wanted.key.source;
                self.wanted = None;
                self.queue.cancel();
                // Publication retires this source even before the next host poll. A new
                // property edit must capture the published revision rather than inherit it.
                self.context = None;
                return Some(Ok((source, ready.edit)));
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
                let job = if let Some(cursor) = &wanted.shove {
                    session.prepare_shove_cursor_with(context, &wanted.key.params, cursor.clone())
                } else if wanted.key.command == pcbcraft_engine::ADD_TRACKS {
                    session.prepare_interactive_route_with(context, &wanted.key.params)
                } else {
                    session.prepare_copper_edit_with(context, wanted.key.command, &wanted.key.params)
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
                if tracks.release_blocked_pickup() {
                    self.message = Some("Track start is blocked; choose another point.".into());
                }
            }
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
            if let Some(result) = tracks.planning.poll(&self.session, source, layer.as_deref(), sizes, validation) {
                match result {
                    Ok(planning::Adoption { points, replacements, via_moves, action }) => {
                        if let Some(mut draft) = tracks.draft.take().filter(|draft| Some(draft.source) == source) {
                            draft.points = points;
                            draft.replacements = replacements;
                            draft.via_moves = via_moves;
                            draft.shove_prefix_dirty = false;
                            match action {
                                planning::Action::Vertex { finish: true } => {
                                    if let Some(mut edit) = add(tracks, draft) {
                                        if let Some(target) = target {
                                            edit.params["board"] = json!(target.board);
                                        }
                                        if let Err(error) = tracks.preparation.request(edit, layer.clone(), sizes, true) {
                                            self.message = Some(error.into());
                                        }
                                    }
                                }
                                planning::Action::Vertex { finish: false } => tracks.draft = Some(draft),
                                planning::Action::Via(next) => {
                                    let index = draft.points.len() - 1;
                                    if index > 0 && !view.board.hidden_layers.contains(&next) && !draft.changes.iter().any(|(at, _)| *at == index) {
                                        draft.changes.push((index, next.clone()));
                                        draft.layer = next.clone();
                                        view.board.active_layer = Some(next);
                                    }
                                    tracks.draft = Some(draft);
                                }
                            }
                        }
                    }
                    Err(error) => self.message = Some(error),
                }
                ctx.request_repaint();
            }
            if tracks.release_blocked_pickup() {
                self.message = Some("Track start is blocked; choose another point.".into());
                ctx.request_repaint();
            }
            let awaiting_preview = (tracks.segment.is_some() || tracks.planning.validation_current())
                && !tracks.preparation.ready()
                && tracks.preparation.refusal().is_none();
            let completion = tracks.preparation.poll(&self.session, source, target, layer.as_deref(), sizes);
            if let Some(completion) = completion {
                let result = completion.and_then(|(input, edit)| {
                    if Some(input) != source {
                        return Err("route input changed before publication".into());
                    }
                    self.session.commit_copper_edit(edit).map_err(|e| e.to_string())
                });
                tracks.committed = None;
                tracks.committed_paths.clear();
                tracks.committed_move = None;
                match result {
                    Ok(_) => {
                        tracks.retry_route = None;
                        self.message = None;
                        changed = true;
                    }
                    Err(error) => {
                        if let Some(draft) = tracks.retry_route.take().filter(|d| Some(d.source) == source) {
                            tracks.draft = Some(draft);
                        }
                        self.message = Some(error);
                    }
                }
                ctx.request_repaint();
            }
            if tracks.preparation.busy()
                || tracks.planning.busy()
                || awaiting_preview && (tracks.preparation.ready() || tracks.preparation.refusal().is_some())
            {
                ctx.request_repaint();
            }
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
    fn poll(p: &mut Preparation, s: &Session, view: &EditorView, layer: &str) -> Option<Result<(ViewInput, PreparedCopperEdit), String>> {
        p.poll(s, view.input(s), view.board.target, Some(layer), (250_000, 600_000, 300_000))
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
                s.commit_copper_edit(result.unwrap().1).unwrap();
                break;
            }
        }
        assert_eq!(s.revision(), revision + 1);
        let via = &s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().vias()[0];
        assert_eq!((via.diameter_nm, via.drill_nm), (800_000, 300_000));
        state.preparation.request(edit(&s, via.diameter_nm, 400_000), Some(layer.clone()), (250_000, 600_000, 300_000), true).unwrap();
        for _ in 0..30 {
            if let Some(result) = poll(&mut state.preparation, &s, &view, &layer) {
                s.commit_copper_edit(result.unwrap().1).unwrap();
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
        let (_, edit) = poll(&mut p, &s, &view, &layer).unwrap().unwrap();
        s.commit_copper_edit(edit).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(s.project().unwrap().board_view(view.board.target.unwrap()).unwrap().tracks()[0].end.x_nm, 99_000_000);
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
                    p.poll(&s, view.input(&s), view.board.target, Some(&layer), (500_000, 600_000, 300_000))
                } else if mode == 5 {
                    p.poll(&s, view.input(&s), view.board.target, Some("different-layer"), (250_000, 600_000, 300_000))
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
