//! Circular source pickup and two-endpoint routing; engine geometry owns all tangencies.
use super::*;
use pcbcraft_engine::board::circular_guide::{self, Circle, Plan, Spec};

#[derive(Debug)]
pub(super) struct Guide {
    catalog: Option<(ViewInput, Vec<Circle>)>,
    selected: Option<(ViewInput, String, Circle)>,
    /// An explicit pickup is unfinished until placement; a retained guide alone is idle.
    pub(super) pending_pickup: bool,
    pub(super) from: Option<Point>,
    landing: Option<Point>,
    offset: Option<(bool, f64)>,
    pub(super) next_start: Option<Point>,
    pub(super) approaching: bool,
    pub(super) temporary: bool,
    hovered: Option<Circle>,
    preview: Option<Plan>,
    text: String,
    unit: units::Unit,
    clearance_nm: i64,
    inside: bool,
    clockwise: Option<bool>,
    error: Option<String>,
}
impl Default for Guide {
    fn default() -> Self {
        Self {
            catalog: None,
            selected: None,
            pending_pickup: false,
            from: None,
            landing: None,
            offset: None,
            next_start: None,
            approaching: false,
            temporary: false,
            hovered: None,
            preview: None,
            text: "0.5 mm".into(),
            unit: units::Unit::Mm,
            clearance_nm: 500_000,
            inside: false,
            clockwise: None,
            error: None,
        }
    }
}
impl Guide {
    /// Release all captured source authority while retaining placement preferences.
    pub(super) fn reset(&mut self) {
        self.approaching = false;
        self.temporary = false;
        self.catalog = None;
        self.selected = None;
        self.pending_pickup = false;
        self.hovered = None;
        self.from = None;
        self.landing = None;
        self.offset = None;
        self.next_start = None;
        self.preview = None;
        self.error = None;
    }
    /// The same visible source picker serves explicit selection and optional Alt pickup.
    /// Automatic pickup first filters by route-head clearance; manual picking has no head constraint.
    /// Catalog geometry is captured once per revision, never projected afresh per pointer frame.
    pub(super) fn candidate(
        &mut self,
        input: Input<'_>,
        camera: &Camera,
        rect: Rect,
        pointer: egui::Pos2,
        automatic: Option<(Point, i64)>,
    ) -> Option<Circle> {
        let source = input.source?;
        if self.catalog.as_ref().is_none_or(|(old, _)| *old != source) {
            self.catalog = Some((source, circular_guide::circles(input.view)));
        }
        let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
        self.catalog
            .as_ref()?
            .1
            .iter()
            .filter(|c| c.physical_hole && c.layer.is_none() || c.layer.is_some_and(|l| !input.hidden.contains(&l.to_string())))
            .filter_map(|c| {
                if let Some((head, width)) = automatic {
                    Self::offset_for(c, head, width).ok()?;
                }
                let center = camera.screen(c.center, rect);
                let radius = c.radius_nm as f32 * scale;
                if automatic.is_some() && !rect.intersects(Rect::from_center_size(center, egui::vec2(radius * 2., radius * 2.))) {
                    return None;
                }
                let radial = pointer.distance(center);
                let distance = (radial - radius).abs();
                (automatic.is_some() || distance <= 10.).then_some((distance, c))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, c)| c.clone())
    }
    pub(super) fn select(&mut self, source: ViewInput, layer: &str, circle: Circle) {
        self.selected = Some((source, layer.to_owned(), circle));
        self.error = None;
    }
    /// Recompute edge clearance for a changed width while holding the captured centerline radius.
    fn preserved_clearance(&self, width: i64) -> Option<i64> {
        let (inside, radius) = self.offset?;
        let circle = &self.selected.as_ref()?.2;
        let gap = if inside { circle.radius_nm - radius } else { radius - circle.radius_nm };
        let clearance = gap - width as f64 / 2.;
        (clearance >= 0. && clearance <= pcbcraft_engine::schematic::MAX_CENTER_NM as f64).then_some(clearance.round() as i64)
    }
    /// Return the current arc candidate endpoint, falling back to a prepared straight entry
    /// when no arc endpoint exists. Neither proves publication; capture it with the requested edit.
    pub(super) fn landing(&self) -> Option<(String, Point)> {
        let (_, layer, _) = self.selected.as_ref()?;
        self.landing.or(self.next_start).map(|point| (layer.clone(), point))
    }
    /// Temporary follow preserves the actual route-head radius, independently of the
    /// explicit manual clearance and the physical side forced by another guide.
    pub(super) fn preserve_radius(&mut self, head: Point, width: i64) -> Result<(), String> {
        let (_, _, circle) = self.selected.as_ref().ok_or("Select a guide first.")?;
        let (inside, radius) = Self::offset_for(circle, head, width)?;
        self.offset = Some((inside, radius));
        self.from = Some(head);
        self.approaching = false;
        Ok(())
    }
    /// Reject automatic guides that cannot preserve the route head on their physical copper side.
    fn offset_for(circle: &Circle, head: Point, width: i64) -> Result<(bool, f64), String> {
        let radius = ((head.x_nm - circle.center.x_nm) as f64).hypot((head.y_nm - circle.center.y_nm) as f64);
        if !(1. ..=pcbcraft_engine::schematic::MAX_CENTER_NM as f64).contains(&radius) {
            return Err("The route head needs a supported nonzero guide radius.".into());
        }
        pcbcraft_engine::board::radius_route::check_centerline_radius(width, radius).map_err(|error| error.to_string())?;
        let inside = circle.material_inside.unwrap_or(radius < circle.radius_nm);
        let gap = if inside { circle.radius_nm - radius } else { radius - circle.radius_nm };
        let clearance = gap - width as f64 / 2.;
        if !clearance.is_finite() || clearance < 0. || clearance > pcbcraft_engine::schematic::MAX_CENTER_NM as f64 {
            return Err("The route endpoint must be on the copper side of the guide with room for its width.".into());
        }
        let reconstructed = circle.radius_nm + if inside { -1. } else { 1. } * (clearance.round() + width as f64 / 2.);
        if !(1. ..=pcbcraft_engine::schematic::MAX_CENTER_NM as f64).contains(&reconstructed) {
            return Err("The preserved radius cannot be represented at this width.".into());
        }
        pcbcraft_engine::board::radius_route::check_centerline_radius(width, reconstructed).map_err(|error| error.to_string())?;
        Ok((inside, radius))
    }
    /// Only this view's successful publication advances the captured revision. Other edits
    /// still invalidate the source in `interact`, rather than silently retaining authority.
    pub(super) fn placed(&mut self, source: ViewInput, continuation: Option<Point>) {
        if let Some((captured, _, _)) = &mut self.selected {
            *captured = source;
        }
        self.catalog = None;
        self.pending_pickup = false;
        self.from = continuation;
        self.next_start = None;
        self.approaching = false;
        self.preview = None;
        self.error = None;
    }
    /// Escape steps backward through endpoint, source selection and tool exit.
    pub(super) fn escape(&mut self) -> bool {
        self.preview = None;
        self.error = None;
        if self.from.take().is_some() {
            return true;
        }
        self.pending_pickup = false;
        self.selected.take().is_some()
    }
    /// Use the shared length and menu controls, retaining unit meaning on unit changes.
    pub(super) fn controls(&mut self, ui: &mut Ui, unit: units::Unit) {
        if self.unit != unit {
            if let Ok(nm) = units::parse_length(&self.text, self.unit) {
                self.text = units::edit_label(nm, unit);
            }
            self.unit = unit;
        }
        if let Some((_, radius)) = self.offset {
            ui.label("Route-center offset");
            let offset = self.selected.as_ref().map(|(_, _, c)| (radius - c.radius_nm).abs()).unwrap_or_default();
            let mut text = units::edit_label(offset.round() as i64, unit);
            let response = pcbcraft_chrome::rule_form::length_field(ui, &mut text, false, "Current route offset");
            pcbcraft_chrome::automation::publish(ui, &response, "router:guide:current_offset");
        } else {
            ui.label("Guide to copper-edge clearance");
            let r = pcbcraft_chrome::rule_form::length_field(ui, &mut self.text, true, "Guide clearance");
            pcbcraft_chrome::automation::publish(ui, &r, "router:guide:clearance");
            match units::parse_length(&self.text, unit) {
                Ok(nm) if (0..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(&nm) => {
                    self.clearance_nm = nm;
                    self.error = None;
                }
                _ => self.error = Some("Enter a nonnegative guide clearance.".into()),
            }
        }
        let fixed_side = self.offset.map(|(side, _)| side).or_else(|| self.selected.as_ref().and_then(|(_, _, c)| c.material_inside));
        let mut side = fixed_side.unwrap_or(self.inside);
        ui.add_enabled_ui(fixed_side.is_none(), |ui| {
            menu::named_choice(ui, "Side", &mut side, &[(false, "outside", "Outside"), (true, "inside", "Inside")], "router:guide:side");
        });
        if fixed_side.is_none() {
            self.inside = side;
        }
        menu::named_choice(
            ui,
            "Sweep",
            &mut self.clockwise,
            &[(None, "auto", "Automatic"), (Some(true), "clockwise", "Clockwise"), (Some(false), "counterclockwise", "Counterclockwise")],
            "router:guide:sweep",
        );
        ui.label(if self.selected.is_none() {
            "Select a circular edge, hole or graphic."
        } else if self.approaching {
            "Pick where the track meets the circle."
        } else if self.from.is_none() {
            "Pick the track start."
        } else {
            "Pick the destination."
        });
        if let Some(plan) = &self.preview {
            ui.label(format!("Centerline radius: {}", units::edit_label(plan.radius_nm.round() as i64, unit)));
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    }
}

/// Cache source candidates once per revision, then capture a visible circumference. The start
/// and destination snap to existing copper, while the analytic solver calculates tangent joins.
pub(super) fn interact(
    ui: &mut Ui,
    response: &Response,
    camera: &Camera,
    state: &mut State,
    input: Input<'_>,
    routing: RoutingPreferences,
) -> Interaction {
    enum Action {
        Resume,
        Edit(ShapeAction),
    }
    let Input { view, active, hidden, source, enabled, popup_suspended, connectivity, per_net_remove_loops } = input;
    let mut out = Interaction { consumed: true, ..Default::default() };
    if enabled && let (Some(source), Some(layer)) = (source, active) {
        let action = menu::named_context(response, format!("canvas_menu:{}:circle", source.view().0), |ui| {
            if MenuItem::new("Route normally").tool_icon(ToolIcon::Track).shortcut("X").enabled(!state.committing()).show(ui) {
                return Some(Action::Resume);
            }
            if state.radius.approaching() {
                return shape_menu(ui, routing, &state.loop_toggle_key, per_net_remove_loops).map(Action::Edit);
            }
            MenuItem::new("Cancel").icon(MenuIcon::Close).shortcut("Esc").show(ui).then_some(Action::Edit(ShapeAction::Cancel))
        })
        .and_then(|menu| menu.inner);
        if let Some(action) = action {
            match action {
                Action::Resume => {
                    if let Err(error) = state.resume_route(view, source, layer, connectivity) {
                        out.error = Some(error);
                    }
                }
                Action::Edit(ShapeAction::Cancel) => {
                    state.escape();
                }
                Action::Edit(toggle) => {
                    out.toggle_auto_remove_loops = toggle == ShapeAction::ToggleAutoCleanup;
                    out.toggle_remove_loops_with_vias = toggle == ShapeAction::ToggleRemoveLoopsWithVias;
                    state.invalidate_preview_preparation();
                }
            }
            return out;
        }
        if response.context_menu_opened() || response.secondary_clicked() {
            return out;
        }
    }
    let guide = &mut state.radius.guide;
    if guide.selected.as_ref().is_some_and(|(old, layer, c)| {
        Some(*old) != source || Some(layer.as_str()) != active || c.layer.is_some_and(|l| hidden.contains(&l.to_string()))
    }) {
        let temporary = guide.temporary;
        if guide.approaching {
            state.draft = None;
            state.retry_route = None;
            state.committed = None;
        }
        guide.reset();
        if temporary {
            state.radius.active = false;
            state.tool = true;
            state.auto_follow_suppressed = true;
        }
        state.planning.cancel();
        state.preparation.cancel();
        return out;
    }
    if !enabled {
        if (popup_suspended && (state.preparation.committing() || state.planning.committing())) || state.preparation.is_last_route_commit(source) {
            return out;
        }
        if guide.approaching {
            state.retry_route = None;
            state.committed = None;
        }
        state.planning.cancel();
        state.preparation.cancel();
        return out;
    }
    if state.preparation.committing() || state.planning.committing() {
        return out;
    }
    let (Some(source), Some(layer), Some(pointer)) = (source, active, response.hover_pos()) else { return out };
    let clicked = response.clicked_by(PointerButton::Primary);
    if guide.selected.is_none() {
        let candidate = guide.candidate(input, camera, response.rect, pointer, None);
        guide.hovered = candidate.clone();
        if clicked {
            if let Some(circle) = candidate {
                guide.select(source, layer, circle);
                guide.pending_pickup = true;
            } else {
                out.error = Some("Select a circular edge, hole or graphic.".into());
            }
        }
        return out;
    }
    let Some((captured, _, circle)) = guide.selected.as_ref() else { return out };
    let target = route_target(pointer, camera, response.rect, view, layer, !ui.input(|i| i.modifiers.ctrl), true, None, None);
    let (point, contact) = (target.point, target.contact);
    // A width change can invalidate a captured fractional radius even when rounding
    // the guide clearance to whole nanometres would put it back on the boundary.
    if let Some((_, radius)) = guide.offset
        && let Err(error) = pcbcraft_engine::board::radius_route::check_centerline_radius(state.width_nm, radius)
    {
        guide.preview = None;
        guide.landing = None;
        guide.next_start = None;
        state.preview_target = None;
        state.preparation.cancel();
        out.error = geometry_refusal(response, error, clicked);
        return out;
    }
    // Validate text here as well as in the settings panel, which may be closed.
    let clearance = if guide.offset.is_some() {
        guide.preserved_clearance(state.width_nm)
    } else {
        units::parse_length(&guide.text, guide.unit).ok().filter(|n| (0..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(n))
    };
    let Some(clearance_nm) = clearance else {
        guide.preview = None;
        guide.landing = None;
        guide.next_start = None;
        state.preview_target = None;
        state.preparation.cancel();
        if clicked {
            out.error = Some(
                if guide.offset.is_some() { "This width does not fit the route's preserved offset." } else { "Enter a nonnegative guide clearance." }
                    .into(),
            );
        }
        return out;
    };
    let mut spec = Spec {
        from: guide.from.unwrap_or(point),
        to: point,
        clearance_nm,
        inside: guide.offset.map(|(inside, _)| inside).unwrap_or(circle.material_inside.unwrap_or(guide.inside)),
        clockwise: guide.clockwise.unwrap_or(true),
        layer: Uuid::parse_str(layer).unwrap_or_default(),
        width_nm: state.width_nm,
    };
    if guide.from.is_none() || guide.approaching {
        let snapped = contact.is_some() && !guide.approaching;
        match circular_guide::pointer_pickup(circle, &spec, camera.unsnapped(pointer, response.rect)) {
            // Snapped starts keep the copper contact, not the projected pointer position.
            Ok(point) if !snapped => spec.to = point,
            Ok(_) => {}
            Err(error) if snapped && !matches!(error, pcbcraft_engine::CommandError::RadiusTooSmall { .. }) => {}
            Err(error) => {
                guide.preview = None;
                state.preview_target = None;
                state.planning.cancel();
                state.preparation.cancel();
                out.error = geometry_refusal(response, error, clicked);
                return out;
            }
        }
    }
    if guide.approaching {
        let Some(draft) = &state.draft else {
            return out;
        };
        if draft.source != source || draft.layer != layer {
            guide.reset();
            state.draft = None;
            state.planning.cancel();
            state.preparation.cancel();
            return out;
        }
        state.preview_target = Some((spec.to, false));
        state.planning.request(
            draft,
            view.target,
            spec.to,
            state.bend(),
            (state.width_nm, state.via_diameter_nm, state.via_drill_nm),
            clicked.then(|| planning::Action::CircleEntry {
                remove_loops_modifier: routing.modifier_loop_removal && routing.remove_loops_modifier.matches(primary_release_modifiers(ui)),
            }),
        );
        return out;
    }
    let Some(from) = guide.from else {
        if clicked {
            guide.from = Some(spec.to);
        }
        return out;
    };
    spec.from = from;
    let candidate = if contact.is_none() {
        circular_guide::plan_pointer(circle, &spec, camera.unsnapped(pointer, response.rect), guide.clockwise.is_none()).map(|(chosen, plan)| {
            spec = chosen;
            plan
        })
    } else if guide.clockwise.is_some() {
        circular_guide::plan(circle, &spec)
    } else {
        circular_guide::plan_best(circle, &spec)
    };
    match candidate {
        Ok(plan) => {
            guide.preview = Some(plan);
            guide.next_start = contact.is_none().then_some(spec.to);
            guide.landing = Some(spec.to);
            guide.error = None;
        }
        Err(error) => {
            guide.preview = None;
            guide.landing = None;
            guide.next_start = None;
            state.preview_target = None;
            state.preparation.cancel();
            out.error = geometry_refusal(response, error, clicked);
            return out;
        }
    }
    state.preview_target = Some((spec.to, contact.is_some()));
    let mut params = json!({"board":view.target.board,"expected_revision":captured.revision,"guide":circle.address,"layer":layer,
        "from":from,"to":spec.to,"clearance_nm":spec.clearance_nm,"width_nm":spec.width_nm,"inside":spec.inside,"clockwise":spec.clockwise});
    if guide.clockwise.is_none()
        && contact.is_some()
        && let Some(object) = params.as_object_mut()
    {
        object.remove("clockwise");
    }
    if guide.temporary
        && let Some(draft) = &state.draft
        && draft.points.len() > 1
    {
        let mut prefix = route_params(draft, (state.width_nm, state.via_diameter_nm, state.via_drill_nm), state.corner_radius.requested());
        if let Some(object) = prefix.as_object_mut() {
            object.remove("expected_revision");
        }
        params["prefix"] = prefix;
    }
    let command = Command::new(*captured, circular_guide::ROUTE_GUIDE, params);
    let Some(landing) = guide.landing() else { return out };
    if let Err(error) = state.preparation.request_route(
        command,
        layer.to_owned(),
        (state.width_nm, state.via_diameter_nm, state.via_drill_nm),
        clicked,
        preparation::RoutePublication { landing, continuation: guide.next_start },
    ) {
        out.error = Some(error.into());
    }
    out
}

/// Emphasize the selected source and paint the same native arc and tangent leads the worker
/// validates. No tessellated graphic path is used as authored routing geometry.
/// With `hatch_unconfirmed_previews` on, the arc and its tangent leads (placed by the next
/// click) are hatched.
pub(super) fn paint(
    p: &egui::Painter,
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &State,
    appearance: &Appearance,
    hatch_unconfirmed_previews: bool,
) {
    let guide = &state.radius.guide;
    let circle = guide.selected.as_ref().map(|(_, _, c)| c).or(guide.hovered.as_ref());
    let Some(circle) = circle else { return };
    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    p.circle_stroke(
        camera.screen(circle.center, response.rect),
        circle.radius_nm as f32 * scale,
        egui::Stroke::new(2., pcbcraft_chrome::canvas_scheme::active().selection),
    );
    if let Some(from) = guide.from {
        pcbcraft_chrome::board::drawing_target(p, camera.screen(from, response.rect));
    }
    let (Some(plan), Some((_, layer, _))) = (&guide.preview, &guide.selected) else { return };
    let color =
        if state.preparation.refusal().is_some() { pcbcraft_chrome::canvas_scheme::active().collision } else { layer_color(view, appearance, layer) };
    let preview_state = pcbcraft_chrome::board::PreviewState::commit(hatch_unconfirmed_previews);
    paint_arc(p, camera, response.rect, &plan.arc, color, &mut pcbcraft_chrome::board::TrackLabels::new(p.clone()), preview_state);
    for t in &plan.leads {
        pcbcraft_chrome::board::track_with_state(
            p,
            [camera.screen(t.start, response.rect), camera.screen(t.end, response.rect)],
            (t.width_nm as f32 * scale).max(1.),
            color,
            false,
            true,
            preview_state,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_view::{EditorView, ViewId, Workspace};

    /// Hover shows a tight-radius refusal without committing. Narrowing the track restores
    /// a feasible preview, and resetting the tool clears the refusal after widening again.
    #[test]
    fn tight_radius_hover_shows_a_transient_refusal_without_clicking() {
        let mut s = pcbcraft_engine::Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let mut editor = EditorView::new(ViewId(780));
        editor.bind_opened_project(&s);
        editor.switch(Workspace::Board, &s);
        let source = editor.input(&s).unwrap();
        let view = s.project().unwrap().board_view(editor.board.target.unwrap()).unwrap();
        let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id.to_string();
        let hidden = BTreeSet::new();
        let input = Input {
            view,
            active: Some(&layer),
            hidden: &hidden,
            source: Some(source),
            enabled: true,
            popup_suspended: false,
            connectivity: None,
            per_net_remove_loops: false,
        };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 800.));
        let camera = Camera::default();
        let center = Point { x_nm: 0, y_nm: 0 };
        let start = Point { x_nm: 250_000, y_nm: 0 };
        for (guided, sweep) in [(false, true), (true, false), (true, true)] {
            let mut state = State::default();
            state.radius.active = true;
            state.radius.guided = guided;
            if guided {
                let guide = &mut state.radius.guide;
                guide.inside = true;
                guide.select(
                    source,
                    &layer,
                    Circle {
                        board: view.target,
                        address: circular_guide::Address::Drawing { drawing: Uuid::from_u128(1) },
                        center,
                        radius_nm: 850_000.,
                        physical_hole: false,
                        material_inside: None,
                        label: String::new(),
                        layer: None,
                    },
                );
                guide.from = sweep.then_some(start);
            } else {
                state.radius.start = Some((source, layer.clone(), center));
                state.radius.tangent = Some(start);
                state.radius.text = "0.15 mm".into();
            }
            let ctx = egui::Context::default();
            let hover = |state: &mut State| {
                let events = vec![egui::Event::PointerMoved(egui::pos2(600., 500.))];
                let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), events, ..Default::default() }, |ui| {
                    let response = ui.allocate_rect(rect, egui::Sense::click());
                    let result = super::super::interact(ui, &response, &camera, state, input, RoutingPreferences::default());
                    assert!(result.error.is_none());
                });
                output.textures_delta.clear();
                assert!(!state.preparation.committing());
                let radius = if state.radius.guide.offset.is_some() { "199999.75" } else { "150000" };
                let expected = ["blocked", radius, "400000", "200000"];
                output
                    .shapes
                    .iter()
                    .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if expected.iter().all(|s| text.galley.text().contains(*s))))
            };
            state.width_nm = 400_000;
            hover(&mut state); // Establish the canvas hit target.
            assert!(hover(&mut state), "guided={guided}, sweep={sweep}");
            assert!(state.radius.landing().is_none());
            state.width_nm = 200_000;
            assert!(!hover(&mut state));
            assert_eq!(state.radius.landing().is_some(), sweep);
            state.width_nm = 400_000;
            assert!(hover(&mut state));
            if guided && sweep {
                state.radius.guide.offset = Some((true, 199_999.75));
                assert!(hover(&mut state));
                assert!(state.radius.landing().is_none());
            }
            state.radius.reset();
            assert!(!hover(&mut state));
        }
    }

    /// The guided arc and its tangent lead, both placed by the next click, are hatched with
    /// the preference on and keep their solid copper strokes with the preference off.
    #[test]
    fn guided_preview_arc_and_lead_hatch_only_when_enabled() {
        let mut s = pcbcraft_engine::Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let mut editor = EditorView::new(ViewId(784));
        editor.bind_opened_project(&s);
        editor.switch(Workspace::Board, &s);
        let source = editor.input(&s).unwrap();
        let view = s.project().unwrap().board_view(editor.board.target.unwrap()).unwrap();
        let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
        let circle = Circle {
            board: view.target,
            address: circular_guide::Address::Drawing { drawing: Uuid::from_u128(1) },
            center: Point { x_nm: 0, y_nm: 3_000_000 },
            radius_nm: 2_000_000.,
            physical_hole: false,
            material_inside: None,
            label: String::new(),
            layer: Some(layer),
        };
        let arc = ArcTrack {
            id: Uuid::from_u128(9),
            layer,
            width_nm: 500_000,
            center: circle.center,
            start: Point { x_nm: 0, y_nm: 0 },
            end: Point { x_nm: 3_000_000, y_nm: 3_000_000 },
            direction: Direction::Clockwise,
        };
        let lead = pcbcraft_engine::board::track::Track {
            id: Uuid::from_u128(10),
            locked: false,
            layer,
            width_nm: 500_000,
            start: Point { x_nm: -3_000_000, y_nm: 0 },
            end: Point { x_nm: 0, y_nm: 0 },
        };
        let mut state = State::default();
        state.radius.active = true;
        state.radius.guided = true;
        state.radius.guide = Guide {
            selected: Some((source, layer.to_string(), circle)),
            preview: Some(Plan { arc, leads: vec![lead], radius_nm: 3_000_000., clearance_nm: 500_000. }),
            ..Default::default()
        };
        let (hatches, solid) = super::super::tests::preview_strokes(&state, view, &layer.to_string(), false);
        assert_eq!(hatches, 0, "off: the guided arc and lead are not hatched");
        assert!(solid >= 2, "off: the guided arc and lead keep their solid copper strokes, got {solid}");
        let (hatches, solid) = super::super::tests::preview_strokes(&state, view, &layer.to_string(), true);
        assert!(hatches >= 8, "on: the guided arc and lead are hatched, got {hatches} strokes");
        assert_eq!(solid, 0, "on: no solid copper stroke is left for the guided arc or lead");
    }

    /// Automatic pickup skips a nearer circle with no room at the head; manual selection
    /// continues to choose by pointer distance without imposing an existing route head.
    #[test]
    fn circular_automatic_pickup_filters_infeasible_heads_before_ranking() {
        let mut s = pcbcraft_engine::Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let mut editor = EditorView::new(ViewId(779));
        editor.bind_opened_project(&s);
        editor.switch(Workspace::Board, &s);
        let source = editor.input(&s).unwrap();
        let view = s.project().unwrap().board_view(editor.board.target.unwrap()).unwrap();
        let layer = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
        let circle = |id, x, r| Circle {
            board: view.target,
            address: circular_guide::Address::Drawing { drawing: Uuid::from_u128(id) },
            center: Point { x_nm: x, y_nm: 0 },
            radius_nm: r,
            physical_hole: false,
            material_inside: None,
            label: String::new(),
            layer: Some(layer),
        };
        let near = circle(1, 0, 1_000_000.);
        let feasible = circle(2, 2_000_000, 500_000.);
        let mut guide = Guide { catalog: Some((source, vec![near.clone(), feasible.clone()])), ..Default::default() };
        let layer = layer.to_string();
        let hidden = BTreeSet::new();
        let input = Input {
            view,
            active: Some(&layer),
            hidden: &hidden,
            source: Some(source),
            enabled: true,
            popup_suspended: false,
            connectivity: None,
            per_net_remove_loops: false,
        };
        let camera = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 1000.));
        let head = Point { x_nm: 1_000_000, y_nm: 0 };
        let pointer = camera.screen(head, rect);
        assert_eq!(guide.candidate(input, &camera, rect, pointer, Some((head, 250_000))).unwrap().address, feasible.address);
        assert_eq!(guide.candidate(input, &camera, rect, pointer, None).unwrap().address, near.address);
        let zero = circle(3, head.x_nm, 1_000_000.);
        guide.catalog = Some((source, vec![zero.clone(), feasible.clone()]));
        let pointer = camera.screen(Point { x_nm: 2_000_000, y_nm: 0 }, rect);
        assert_eq!(guide.candidate(input, &camera, rect, pointer, Some((head, 250_000))).unwrap().address, feasible.address);
        assert_eq!(guide.candidate(input, &camera, rect, pointer, None).unwrap().address, zero.address);
        // A route head closer to a guide center than half the track width is filtered out too.
        let tight = circle(4, head.x_nm - 100_000, 1_000_000.);
        guide.catalog = Some((source, vec![tight.clone(), feasible.clone()]));
        let pointer = camera.screen(head, rect);
        assert_eq!(guide.candidate(input, &camera, rect, pointer, Some((head, 250_000))).unwrap().address, feasible.address);
        let err = Guide::offset_for(&tight, head, 250_000).unwrap_err();
        assert!(err.contains("blocked") && err.contains("250000") && err.contains("100000"), "{err}");
    }
}
