//! Route-shape transitions retain fixed vertices and use ordinary validated publication.
use super::*;

impl State {
    /// A modifier release is a shape change only, so its mouse release cannot place copper.
    /// Explicit exits suppress recapture until the modifier is released. Accepted worker
    /// commits finish before returning to the ordinary router at their published endpoint.
    pub(super) fn auto_circle(&mut self, ui: &Ui, response: &Response, camera: &Camera, input: radius::Input<'_>) -> Result<bool, String> {
        if !self.auto_follow_circle && !self.radius.temporary() && !self.auto_follow_suppressed {
            return Ok(false);
        }
        let modifiers = ui.input(|i| i.modifiers);
        if !modifiers.alt {
            self.auto_follow_suppressed = false;
        }
        if !self.auto_follow_circle && !self.radius.temporary() {
            return Ok(false);
        }
        let held = modifiers.alt && !modifiers.ctrl && !modifiers.shift && !modifiers.command;
        let exit_follow = self.radius.temporary() && self.follow_exit_requested(held);
        if !input.enabled || response.context_menu_opened() || egui::Popup::is_any_open(ui.ctx()) {
            return Ok(false);
        }
        let (Some(source), Some(layer)) = (input.source, input.active) else { return Ok(false) };
        if self.radius.temporary() {
            if exit_follow {
                let resumed = self.resume_route(input.view, source, layer)?;
                if held {
                    self.auto_follow_suppressed = false;
                }
                return Ok(resumed);
            }
            return Ok(false);
        }
        if !held
            || self.auto_follow_suppressed
            || !self.auto_follow_circle
            || !self.tool
            || self.committing()
            || !can_route(input.view, input.active, input.hidden)
        {
            return Ok(false);
        }
        let head = self
            .draft
            .as_ref()
            .filter(|d| d.source == source && d.layer == layer)
            .and_then(|d| d.points.last().copied())
            .or_else(|| self.last_route_head.as_ref().filter(|(captured, l, _)| *captured == source && l == layer).map(|(_, _, p)| *p));
        let Some(head) = head else { return Ok(false) };
        let Some(pointer) = response.hover_pos() else { return Ok(false) };
        if let Some(circle) = self.radius.auto_candidate(input, camera, response.rect, pointer, head, self.width_nm) {
            self.follow_circle();
            self.radius.select_automatic(source, layer, circle);
            if let Err(error) = self.radius.preserve_radius(head, self.width_nm) {
                self.resume_route(input.view, source, layer)?;
                return Err(error);
            }
        }
        Ok(false)
    }

    /// Remember modifier release across an accepted worker commit, including a new Alt press
    /// before publication. The pending edit retains ownership until its completion.
    fn follow_exit_requested(&mut self, held: bool) -> bool {
        self.auto_follow_released |= !held;
        (self.auto_follow_released || !self.auto_follow_circle || self.auto_follow_suppressed) && !self.committing()
    }

    /// Construct both fresh pickups and resumed arc endpoints through the same class defaults.
    pub(super) fn new_draft(
        &mut self,
        view: BoardView<'_>,
        source: ViewInput,
        layer: &str,
        at: Point,
        contact: Option<RouteContact>,
    ) -> Result<Draft, String> {
        let id = Uuid::parse_str(layer).map_err(|_| "Unknown routing layer.".to_owned())?;
        let (clearance_nm, via_rules) = self.contact_defaults(view, at, Some(id), false).map_err(|e| e.to_string())?;
        Ok(Draft {
            source,
            mode: self.mode,
            shove_prefix_dirty: false,
            merge_same_net: self.merge_same_net,
            via_moves: Vec::new(),
            replacements: Vec::new(),
            contact,
            start: layer.to_owned(),
            layer: layer.to_owned(),
            points: vec![at],
            segment_widths: None,
            narrowed_steps: Vec::new(),
            changes: Vec::new(),
            clearance_nm,
            via_rules,
        })
    }

    /// Leave the previous pointer/Via tool while retaining an ordinary route's clicked vertices,
    /// layer changes and displacement intent until its approach to the circle is validated.
    pub(crate) fn follow_circle(&mut self) {
        if self.committing() {
            return;
        }
        self.planning.cancel();
        self.preparation.cancel();
        self.preview_target = None;
        self.last_preview = None;
        self.radius.reset();
        self.auto_follow_released = false;
        self.via_tool = false;
        self.via_target = None;
        self.via_choices = None;
        self.radius.active = true;
        self.radius.guided = true;
        self.radius.set_approaching(self.draft.is_some());
        self.tool = false;
    }

    /// Retain the clicked prefix while its adopted approach is unpublished. Cancellation and
    /// refusal restore the original endpoint; only the captured entry commit advances it.
    pub(super) fn prepare_circle_entry(&mut self, original: Draft, adopted: Draft) -> Option<Command> {
        if let Some(point) = adopted.points.last().copied() {
            self.radius.entry_prepared(point);
        }
        self.draft = Some(original.clone());
        let edit = add(self, adopted);
        if edit.is_some() {
            self.retry_route = Some(original);
        }
        edit
    }

    /// Resume at the last committed curve endpoint, or restore an uncommitted approach draft.
    /// An unplaced arc preview never becomes the new route's starting point.
    pub(crate) fn resume_route(&mut self, view: BoardView<'_>, source: ViewInput, layer: &str) -> Result<bool, String> {
        if !self.radius.active || !self.radius.guided || self.committing() {
            return Ok(false);
        }
        let draft = if self.radius.approaching() {
            self.draft.clone().filter(|d| d.source == source && d.layer == layer)
        } else if let Some(draft) = self.draft.as_ref().filter(|d| d.source == source && d.layer == layer) {
            Some(draft.clone())
        } else if let Some(point) = self
            .radius
            .head(source, layer)
            .or_else(|| self.last_route_head.as_ref().filter(|(captured, l, _)| *captured == source && l == layer).map(|(_, _, p)| *p))
        {
            Some(self.new_draft(view, source, layer, point, None)?)
        } else {
            None
        };
        self.planning.cancel();
        self.preparation.cancel();
        self.auto_follow_suppressed |= self.auto_follow_circle || self.radius.temporary();
        self.radius.reset();
        self.radius.active = false;
        self.preview_target = None;
        self.last_preview = None;
        self.draft = draft;
        self.tool = true;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_view::{EditorView, ViewId, Workspace};

    /// Cancel an accepted approach before its worker can publish it. The retained draft
    /// survives, while its pending commit and ghost copper lose their authority.
    #[test]
    fn circular_entry_cancel_preserves_the_unpublished_prefix() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let mut view = EditorView::new(ViewId(777));
        view.bind_opened_project(&session);
        view.switch(Workspace::Board, &session);
        let target = view.board.target.unwrap();
        let board = session.project().unwrap().board_view(target).unwrap();
        let layer = board.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id.to_string();
        let source = view.input(&session).unwrap();
        let before = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        let mut state = State::default();
        let mut draft = state.new_draft(board, source, &layer, Point { x_nm: 0, y_nm: 8_000_000 }, None).unwrap();
        draft.points.push(Point { x_nm: 4_000_000, y_nm: 8_000_000 });
        state.draft = Some(draft.clone());
        state.follow_circle();
        let mut adopted = draft.clone();
        adopted.points.push(Point { x_nm: 6_000_000, y_nm: 8_000_000 });
        let edit = state.prepare_circle_entry(draft.clone(), adopted).unwrap();
        state.preparation.request(edit, Some(layer), (state.width_nm, state.via_diameter_nm, state.via_drill_nm), true).unwrap();
        assert!(state.committing());
        assert!(state.escape());
        assert!(!state.committing());
        assert!(state.tool);
        assert!(!state.radius.active);
        assert_eq!(state.fixed_route_points(), Some(draft.points.as_slice()));
        assert!(state.committed.is_none());
        assert!(state.retry_route.is_none());
        assert_eq!(before, pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap());
    }
    /// A release during a pending commit survives a second Alt press, and switching from
    /// Via to Follow circle leaves only one tool armed.
    #[test]
    fn circular_follow_latches_release_and_replaces_via_tool() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let mut view = EditorView::new(ViewId(778));
        view.bind_opened_project(&session);
        view.switch(Workspace::Board, &session);
        let layer = session
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == LayerPurpose::Copper)
            .unwrap()
            .id
            .to_string();
        let mut state = State::default();
        state.start_via();
        state.follow_circle();
        assert!(!state.via_tool);
        assert!(state.radius.active && state.radius.guided);
        let source = view.input(&session).unwrap();
        state
            .preparation
            .request(
                Command::new(
                    source,
                    pcbcraft_engine::ADD_TRACKS,
                    json!({"layer":layer,"points":[{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0}],"expected_revision":session.revision()}),
                ),
                Some(layer),
                (state.width_nm, state.via_diameter_nm, state.via_drill_nm),
                true,
            )
            .unwrap();
        assert!(!state.follow_exit_requested(false));
        assert!(!state.follow_exit_requested(true));
        state.preparation.cancel();
        assert!(state.follow_exit_requested(true));
    }
}
