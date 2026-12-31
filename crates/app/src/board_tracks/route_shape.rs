//! Route-shape transitions retain fixed vertices and use ordinary validated publication.
use super::*;

impl State {
    /// A modifier release is a shape change only, so its mouse release cannot place copper.
    /// Explicit exits suppress recapture until the modifier is released. Accepted worker
    /// commits finish before returning to the ordinary router at their published endpoint.
    /// A configured contact gesture (such as continue-past-contact or placement-modifier loop
    /// removal) over an eligible contact takes precedence over automatic circle pickup,
    /// including when Alt was held before the pointer reached the contact.
    pub(super) fn auto_circle(
        &mut self,
        ui: &Ui,
        response: &Response,
        camera: &Camera,
        input: radius::Input<'_>,
        routing: RoutingPreferences,
    ) -> Result<bool, String> {
        if !self.auto_follow_circle && !self.radius.temporary() && !self.auto_follow_suppressed {
            return Ok(false);
        }
        let current_modifiers = ui.input(|i| i.modifiers);
        if !current_modifiers.alt {
            self.auto_follow_suppressed = false;
        }
        if !self.auto_follow_circle && !self.radius.temporary() {
            return Ok(false);
        }
        let place = response.clicked() || response.drag_stopped_by(PointerButton::Primary);
        let released = place
            .then(|| {
                ui.input(|i| {
                    i.events.iter().rev().find_map(|event| match event {
                        egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers } => Some((*pos, *modifiers)),
                        _ => None,
                    })
                })
            })
            .flatten();
        let modifiers = released.map_or(current_modifiers, |(_, m)| m);
        let held = modifiers.alt && !modifiers.ctrl && !modifiers.shift && !modifiers.command;
        let exit_follow = self.radius.temporary() && self.follow_exit_requested(held);
        if !input.enabled || response.context_menu_opened() || egui::Popup::is_any_open(ui.ctx()) {
            return Ok(false);
        }
        let (Some(source), Some(layer)) = (input.source, input.active) else { return Ok(false) };
        let pointer = if place {
            released.map(|(pos, _)| pos).or_else(|| response.interact_pointer_pos()).or_else(|| response.hover_pos())
        } else {
            response.hover_pos()
        }
        .filter(|p| response.rect.contains(*p));
        let contact_gesture = routing.continue_past_contact_modifier.matches(modifiers)
            || (routing.modifier_loop_removal && routing.remove_loops_modifier.matches(modifiers));
        let over_contact = contact_gesture
            && !self.committing()
            && pointer.is_some_and(|pointer| {
                self.draft.as_ref().filter(|d| d.source == source && d.layer == layer).is_some_and(|draft| {
                    self.contact_under_pointer(pointer, camera, response.rect, input.view, layer, !modifiers.ctrl, draft, input.connectivity)
                })
            });
        if self.radius.temporary() {
            // A chord change and its release can arrive together. Hand the click back to
            // ordinary placement instead of consuming it as a modifier-only guide exit.
            if exit_follow && !(place && over_contact) {
                return self.resume_follow(input.view, source, layer, held, input.connectivity);
            }
            if over_contact {
                self.yield_temporary_follow_for_contact();
                return Ok(false);
            }
            return Ok(false);
        }
        if !held
            || over_contact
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
        let Some(pointer) = pointer else { return Ok(false) };
        if let Some(circle) = self.radius.auto_candidate(input, camera, response.rect, pointer, head, self.width_nm) {
            self.follow_circle();
            self.radius.select_automatic(source, layer, circle);
            if let Err(error) = self.radius.preserve_radius(head, self.width_nm) {
                self.resume_route(input.view, source, layer, input.connectivity)?;
                return Err(error);
            }
        }
        Ok(false)
    }

    /// Yield temporary Alt circle-following back to the active ordinary route when a configured
    /// contact gesture takes precedence over a contact, keeping the draft intact for this frame.
    fn yield_temporary_follow_for_contact(&mut self) {
        self.planning.cancel();
        self.preparation.cancel();
        self.radius.reset();
        self.radius.active = false;
        self.auto_follow_released = false;
        self.preview_target = None;
        self.planning.last_preview = None;
        self.tool = true;
    }

    /// Remember modifier release across an accepted worker commit, including a new Alt press
    /// before publication. The pending edit retains ownership until its completion.
    fn follow_exit_requested(&mut self, held: bool) -> bool {
        self.auto_follow_released |= !held;
        (self.auto_follow_released || !self.auto_follow_circle || self.auto_follow_suppressed) && !self.committing()
    }

    /// A genuinely new hold can recapture after pending publication; explicit cancellation
    /// keeps suppression until physical Alt release, regardless of the current held state.
    fn resume_follow(
        &mut self,
        view: BoardView<'_>,
        source: ViewInput,
        layer: &str,
        held: bool,
        connectivity: Option<&Connectivity>,
    ) -> Result<bool, String> {
        let fresh_hold = self.auto_follow_released && held && !self.auto_follow_suppressed;
        let resumed = self.resume_route(view, source, layer, connectivity)?;
        if fresh_hold {
            self.auto_follow_suppressed = false;
        }
        Ok(resumed)
    }

    /// Construct both fresh pickups and resumed arc endpoints through the same class defaults. The
    /// reduced corners known from the route before are forgotten.
    pub(super) fn new_draft(
        &mut self,
        view: BoardView<'_>,
        source: ViewInput,
        layer: &str,
        at: Point,
        contact: Option<RouteContact>,
        connectivity: Option<&Connectivity>,
    ) -> Result<Draft, String> {
        let id = Uuid::parse_str(layer).map_err(|_| "Unknown routing layer.".to_owned())?;
        self.reduced_corners = Default::default();
        let (clearance_nm, via_rules) = self.contact_defaults(view, at, Some(id), false).map_err(|e| e.to_string())?;
        let route_net = RouteNet::from_contact(contact.as_ref(), connectivity);
        Ok(Draft {
            source,
            mode: self.mode,
            shove_prefix_dirty: None,
            merge_same_net: self.merge_same_net,
            via_moves: Vec::new(),
            replacements: Vec::new(),
            displacement_history: vec![DisplacementSnapshot::origin(at)],
            locked_prefix: 0,
            contact,
            route_net,
            start: layer.to_owned(),
            layer: layer.to_owned(),
            points: vec![at],
            segment_widths: None,
            narrowed_steps: Vec::new(),
            pending_contact: None,
            pending_preserve: false,
            pending_remove_vias: true,
            preserved_segments: Vec::new(),
            via_steps: Vec::new(),
            contacts: Vec::new(),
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
        self.planning.last_preview = None;
        self.radius.reset();
        self.auto_follow_released = false;
        self.via_tool = false;
        self.via_target = None;
        self.via_choices = None;
        self.pair.cancel();
        self.bundle.cancel();
        self.radius.active = true;
        self.radius.guided = true;
        self.radius.set_approaching(self.draft.is_some());
        self.tool = false;
    }

    /// Retain the clicked prefix while its adopted approach is unpublished. Cancellation and
    /// refusal restore the original endpoint; only the captured entry commit advances it.
    pub(super) fn prepare_circle_entry(&mut self, original: Draft, adopted: Draft, cleanup: (bool, bool)) -> Option<Command> {
        if let Some(point) = adopted.points.last().copied() {
            self.radius.entry_prepared(point);
        }
        self.draft = Some(original.clone());
        let edit = add(self, adopted, cleanup.0, cleanup.1, false);
        if edit.is_some() {
            self.retry_route = Some(original);
        }
        edit
    }

    /// Resume at the last committed curve endpoint, or restore an uncommitted approach draft.
    /// An unplaced arc preview never becomes the new route's starting point.
    pub(crate) fn resume_route(
        &mut self,
        view: BoardView<'_>,
        source: ViewInput,
        layer: &str,
        connectivity: Option<&Connectivity>,
    ) -> Result<bool, String> {
        if !self.radius.active || !self.radius.guided || self.committing() {
            return Ok(false);
        }
        let draft = if self.radius.approaching() {
            self.draft.clone().filter(|d| d.source == source && d.layer == layer)
        } else if let Some(draft) = self.draft.as_ref().filter(|d| d.source == source && d.layer == layer) {
            Some(draft.clone())
        } else if let Some(point) = self.last_route_head.as_ref().filter(|(captured, l, _)| *captured == source && l == layer).map(|(_, _, p)| *p) {
            let contact = copper_contact_at(view, layer, point);
            Some(self.new_draft(view, source, layer, point, contact, connectivity)?)
        } else {
            None
        };
        self.planning.cancel();
        self.preparation.cancel();
        self.auto_follow_suppressed |= self.auto_follow_circle || self.radius.temporary();
        self.radius.reset();
        self.radius.active = false;
        self.preview_target = None;
        self.planning.last_preview = None;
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
        let mut draft = state.new_draft(board, source, &layer, Point { x_nm: 0, y_nm: 8_000_000 }, None, None).unwrap();
        draft.points.push(Point { x_nm: 4_000_000, y_nm: 8_000_000 });
        state.draft = Some(draft.clone());
        state.follow_circle();
        let mut adopted = draft.clone();
        adopted.points.push(Point { x_nm: 6_000_000, y_nm: 8_000_000 });
        let edit = state.prepare_circle_entry(draft.clone(), adopted, (false, false)).unwrap();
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
    /// An unplaced manual pickup never becomes the ordinary router's head, and an explicit
    /// Alt cancellation remains suppressed. A new hold after release restores published copper.
    #[test]
    fn circular_resume_uses_published_authority_and_keeps_cancel_suppression() {
        let mut s = pcbcraft_engine::Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let mut editor = EditorView::new(ViewId(780));
        editor.bind_opened_project(&s);
        editor.switch(Workspace::Board, &s);
        let source = editor.input(&s).unwrap();
        let view = s.project().unwrap().board_view(editor.board.target.unwrap()).unwrap();
        let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id.to_string();
        let circle = pcbcraft_engine::board::circular_guide::Circle {
            board: view.target,
            address: pcbcraft_engine::board::circular_guide::Address::Drawing { drawing: Uuid::from_u128(1) },
            center: Point { x_nm: 0, y_nm: 0 },
            radius_nm: 3_000_000.,
            physical_hole: false,
            material_inside: None,
            label: String::new(),
            layer: None,
        };
        let pickup = Point { x_nm: 4_000_000, y_nm: 0 };
        let published = Point { x_nm: 0, y_nm: 4_000_000 };
        let mut state = State::default();
        state.follow_circle();
        state.radius.select_automatic(source, &layer, circle.clone());
        state.radius.preserve_radius(pickup, 250_000).unwrap();
        state.escape();
        state.resume_follow(view, source, &layer, true, None).unwrap();
        assert!(state.fixed_route_points().is_none());
        assert!(state.auto_follow_suppressed);
        state.follow_circle();
        state.radius.select_automatic(source, &layer, circle);
        state.radius.preserve_radius(pickup, 250_000).unwrap();
        state.last_route_head = Some((source, layer.clone(), published));
        state.auto_follow_suppressed = false;
        state.auto_follow_released = true;
        state.resume_follow(view, source, &layer, true, None).unwrap();
        assert_eq!(state.fixed_route_points(), Some([published].as_slice()));
        assert!(!state.auto_follow_suppressed);
    }

    /// Resuming ordinary routing after a published curve recovers the endpoint's copper contact
    /// and resolves `RouteNet` against current connectivity rather than leaving it empty or stale.
    #[test]
    fn circular_resume_recovers_endpoint_contact_and_current_net_identity() {
        let mut s = pcbcraft_engine::Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        for index in 0..2 {
            let rev = s.revision();
            s.apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index*10_000_000,"y_nm":0,"expected_revision":rev}))
                .unwrap();
            let symbol = s.project().unwrap().symbols().last().unwrap().id();
            let rev = s.revision();
            s.apply(
                pcbcraft_engine::PLACE_FOOTPRINT,
                &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":index*15_240_000,"y_nm":0,"expected_revision":rev}),
            )
            .unwrap();
        }
        let symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
        let rev = s.revision();
        s.apply(
            pcbcraft_engine::CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"},"expected_revision":rev}),
        )
        .unwrap();
        let rev = s.revision();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":rev}))
            .unwrap();
        let rev = s.revision();
        s.apply(pcbcraft_engine::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":rev})).unwrap();

        let mut editor = EditorView::new(ViewId(781));
        editor.bind_opened_project(&s);
        editor.switch(Workspace::Board, &s);
        let target = editor.board.target.unwrap();
        let (layer_id, pad_a) = {
            let board = s.project().unwrap().board_view(target).unwrap();
            let layer = board.setup().unwrap().copper_stack().next().unwrap().layer;
            let fp0 = board.footprints().next().unwrap();
            let pad = fp0.pads.into_iter().find(|pad| pad.number == "2").unwrap().center;
            (layer, pad)
        };
        let layer = layer_id.to_string();
        let corner = Point { x_nm: pad_a.x_nm, y_nm: -4_000_000 };
        let published = Point { x_nm: pad_a.x_nm + 2_000_000, y_nm: -4_000_000 };
        let rev = s.revision();
        s.apply(
            pcbcraft_engine::ADD_TRACKS,
            &json!({"board":target.board,"layer":layer,"width_nm":250_000,"points":[pad_a, corner, published],"expected_revision":rev}),
        )
        .unwrap();

        let source = editor.input(&s).unwrap();
        let board = s.project().unwrap().board_view(target).unwrap();
        let connectivity = editor.board.copper_connectivity(board, Some(source), true).unwrap();
        let end_track = board.tracks().iter().find(|t| t.end == published || t.start == published).unwrap().id;
        let expected_net = connectivity.copper_net(&end_track).expect("connected track net");
        let expected_island = connectivity.copper.island_for(&end_track);

        let mut state = State::default();
        state.follow_circle();
        state.last_route_head = Some((source, layer.clone(), published));
        assert!(state.resume_route(board, source, &layer, Some(&connectivity)).unwrap());
        let draft = state.draft.as_ref().expect("resumed draft");
        assert_eq!(draft.points, vec![published]);
        assert_eq!(draft.contact, Some(RouteContact::Copper(end_track)));
        assert_eq!(draft.route_net.net_id, Some(expected_net));
        assert_eq!(draft.route_net.island, expected_island);
    }
}
