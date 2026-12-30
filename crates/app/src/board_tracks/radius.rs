//! View-local start/tangent/sweep gesture; only the shared copper worker can place its arc.
use super::*;
mod guided;
use pcbcraft_engine::board::radius_route::{self, Spec};

#[derive(Debug)]
pub(crate) struct Radius {
    pub active: bool,
    pub guided: bool,
    guide: guided::Guide,
    text: String,
    unit: units::Unit,
    radius_nm: i64,
    clockwise: bool,
    start: Option<(ViewInput, String, Point)>,
    tangent: Option<Point>,
    preview: Option<ArcTrack>,
    error: Option<String>,
}
impl Default for Radius {
    fn default() -> Self {
        Self {
            active: false,
            guided: false,
            guide: Default::default(),
            text: "3 mm".into(),
            unit: units::Unit::Mm,
            radius_nm: 3_000_000,
            clockwise: true,
            start: None,
            tangent: None,
            preview: None,
            error: None,
        }
    }
}
impl Radius {
    /// Drop all captured input authority but retain the user's radius and sweep preference.
    pub(crate) fn reset(&mut self) {
        self.guide.reset();
        self.start = None;
        self.tangent = None;
        self.preview = None;
        self.error = None;
    }
    /// Keep a circular guide selected after placement, continuing free-ended arcs.
    pub(crate) fn placed(&mut self, source: ViewInput, continuation: Option<Point>) {
        if self.guided {
            self.guide.placed(source, continuation);
        } else {
            self.reset();
        }
    }
    pub(super) fn temporary(&self) -> bool {
        self.guided && self.guide.temporary
    }
    /// Choose the nearest visible guide with room to preserve this route head and width.
    pub(super) fn auto_candidate(
        &mut self,
        input: Input<'_>,
        camera: &Camera,
        rect: Rect,
        pointer: Pos2,
        head: Point,
        width: i64,
    ) -> Option<pcbcraft_engine::board::circular_guide::Circle> {
        self.guide.candidate(input, camera, rect, pointer, Some((head, width)))
    }
    pub(super) fn select_automatic(&mut self, source: ViewInput, layer: &str, circle: pcbcraft_engine::board::circular_guide::Circle) {
        self.guide.select(source, layer, circle);
        self.guide.temporary = true;
    }
    pub(super) fn preserve_radius(&mut self, head: Point, width: i64) -> Result<(), String> {
        self.guide.preserve_radius(head, width)
    }
    /// Numeric mode returns the arc preview end; guided mode returns its candidate landing.
    /// Capture this endpoint with its requested edit; it does not prove publication.
    pub(super) fn landing(&self) -> Option<(String, Point)> {
        if self.guided { self.guide.landing() } else { Some((self.start.as_ref()?.1.clone(), self.preview.as_ref()?.end)) }
    }
    /// An ordinary draft is approaching a selected guide through the normal planner.
    pub(crate) fn approaching(&self) -> bool {
        self.guided && self.guide.approaching
    }
    pub(super) fn set_approaching(&mut self, value: bool) {
        self.guide.approaching = value;
    }
    pub(super) fn entry_prepared(&mut self, point: Point) {
        self.guide.next_start = Some(point);
    }
    /// A picked circle precedes the first endpoint; hovering or arming alone is idle.
    pub(crate) fn has_pending_input(&self) -> bool {
        self.start.is_some() || self.guide.from.is_some() || (self.active && self.guided && self.guide.pending_pickup)
    }
    /// Back out of the sweep, then the pickup, then the tool without changing the board.
    pub(crate) fn escape(&mut self) -> bool {
        if !self.active {
            return false;
        }
        if self.guided {
            if !self.guide.escape() {
                self.active = false;
            }
            return true;
        }
        if self.tangent.take().is_none() && self.start.take().is_none() {
            self.active = false;
        }
        self.preview = None;
        self.error = None;
        true
    }
    /// Reuse the Craft length field and action choices; geometry remains owned by this view.
    pub(crate) fn controls(&mut self, ui: &mut Ui, unit: units::Unit) {
        if self.guided {
            self.guide.controls(ui, unit);
            return;
        }
        if self.unit != unit {
            if let Ok(value) = units::parse_length(&self.text, self.unit)
                && (1..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(&value)
            {
                self.text = units::edit_label(value, unit);
            }
            self.unit = unit;
        }
        ui.label("Copper-centerline radius");
        let response = pcbcraft_chrome::rule_form::length_field(ui, &mut self.text, true, "Centerline radius");
        pcbcraft_chrome::automation::publish(ui, &response, "router:radius:value");
        if response.changed() {
            self.preview = None;
        }
        match units::parse_length(&self.text, unit) {
            Ok(value) if (1..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(&value) => {
                self.radius_nm = value;
                self.error = None;
            }
            _ => self.error = Some("Enter a positive radius within board coordinate bounds.".into()),
        }
        menu::named_choice(
            ui,
            "Sweep",
            &mut self.clockwise,
            &[(true, "clockwise", "Clockwise"), (false, "counterclockwise", "Counterclockwise")],
            "router:radius:sweep",
        );
        ui.label(if self.start.is_none() {
            "Pick the arc start."
        } else if self.tangent.is_none() {
            "Pick the outgoing tangent direction."
        } else {
            "Pick the endpoint on the radius."
        });
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    }
}

/// Immutable canvas ownership and layer policy for this input pass; none is retained beyond
/// the explicit start capture in the view-local gesture.
#[derive(Clone, Copy)]
pub(super) struct Input<'a> {
    pub view: BoardView<'a>,
    pub active: Option<&'a str>,
    pub hidden: &'a BTreeSet<String>,
    pub source: Option<ViewInput>,
    pub enabled: bool,
    /// An unrelated nonmodal popup owns pointer input while this view keeps authority.
    pub popup_suspended: bool,
    pub connectivity: Option<&'a Connectivity>,
    pub per_net_remove_loops: bool,
}

/// Paint only for the current hover frame: recovery, Escape and leaving the canvas need no
/// status cleanup. Clicks still report the refusal through the ordinary interaction channel.
fn geometry_refusal(response: &Response, error: pcbcraft_engine::CommandError, clicked: bool) -> Option<String> {
    if matches!(error, pcbcraft_engine::CommandError::RadiusTooSmall { .. }) {
        let layer = egui::LayerId::new(egui::Order::Foreground, response.id.with("radius_refusal"));
        let p = response.ctx.layer_painter(layer).with_clip_rect(response.rect.shrink(8.));
        let label = error.to_string();
        let size = pcbcraft_chrome::board::dimension_label_size(&p, &label);
        pcbcraft_chrome::board::dimension_label(&p, p.clip_rect().center_top() + egui::vec2(0., size.y / 2.), &label);
    }
    clicked.then(|| error.to_string())
}

/// Capture each click against one revision and layer. Pointer changes coalesce on the existing
/// preparation queue; blocked clicks retain the draft so the user can move to a clear sweep.
pub(super) fn interact(
    ui: &mut Ui,
    response: &Response,
    camera: &Camera,
    state: &mut State,
    input: Input<'_>,
    routing: RoutingPreferences,
) -> Interaction {
    let Input { view, active, hidden, source, enabled, popup_suspended, .. } = input;
    let mut out = Interaction { consumed: true, ..Default::default() };
    if !can_route(view, active, hidden) {
        state.cancel();
        out.consumed = false;
        return out;
    }
    if state.radius.guided {
        return guided::interact(ui, response, camera, state, input, routing);
    }
    if state.radius.start.as_ref().is_some_and(|(old, layer, _)| Some(*old) != source || Some(layer.as_str()) != active)
        || active.is_none_or(|layer| hidden.contains(layer))
    {
        state.radius.reset();
        state.preparation.cancel();
        return out;
    }
    // Opening a routing-settings choice suspends canvas input without discarding the start
    // and tangent. The host cancels pending work while modal operations own the view.
    if !enabled {
        if !state.preparation.is_last_route_commit(source) && (!popup_suspended || !state.preparation.committing()) {
            state.preparation.cancel();
        }
        return out;
    }
    if crate::board_canvas::secondary_pressed_here(response) {
        state.radius.escape();
        state.preparation.cancel();
        return out;
    }
    if state.preparation.committing() {
        return out;
    }
    let (Some(source), Some(layer), Some(pointer)) = (source, active, response.hover_pos()) else { return out };
    let point =
        route_target(pointer, camera, response.rect, view, layer, !ui.input(|i| i.modifiers.ctrl), state.radius.start.is_none(), None, None).point;
    let clicked = response.clicked_by(PointerButton::Primary);
    let Some((captured, start_layer, start)) = state.radius.start.clone() else {
        if clicked {
            state.radius.start = Some((source, layer.to_owned(), point));
        }
        return out;
    };
    let Some(tangent) = state.radius.tangent else {
        if clicked && point != start {
            state.radius.tangent = Some(point);
        }
        return out;
    };
    // The panel may be closed and Escape may have cleared its error. Parse persisted text
    // at the geometry boundary so an older valid number cannot authorize a new sweep.
    state.radius.error = match units::parse_length(&state.radius.text, state.radius.unit) {
        Ok(radius) if (1..=pcbcraft_engine::schematic::MAX_CENTER_NM).contains(&radius) => {
            state.radius.radius_nm = radius;
            None
        }
        _ => Some("Enter a positive radius.".into()),
    };
    if state.radius.error.is_some() {
        state.radius.preview = None;
        state.preparation.cancel();
        if clicked {
            out.error.clone_from(&state.radius.error);
        }
        return out;
    }
    let spec = Spec {
        start,
        tangent,
        toward: point,
        radius_nm: state.radius.radius_nm,
        clockwise: state.radius.clockwise,
        layer: Uuid::parse_str(layer).unwrap_or_default(),
        width_nm: state.width_nm,
    };
    match radius_route::geometry(spec, Uuid::from_u128(1)) {
        Ok(arc) => state.radius.preview = Some(arc),
        Err(error) => {
            state.radius.preview = None;
            state.preparation.cancel();
            out.error = geometry_refusal(response, error, clicked);
            return out;
        }
    }
    let params = json!({"board":view.target.board,"expected_revision":captured.revision,"layer":start_layer,
        "start":start,"tangent":tangent,"toward":point,"radius_nm":spec.radius_nm,"width_nm":spec.width_nm,"clockwise":spec.clockwise});
    let sizes = (state.width_nm, state.via_diameter_nm, state.via_drill_nm);
    let command = Command::new(captured, radius_route::ROUTE_RADIUS, params);
    let Some(landing) = state.radius.landing() else { return out };
    if let Err(error) =
        state.preparation.request_route(command, layer.to_owned(), sizes, clicked, preparation::RoutePublication { landing, continuation: None })
    {
        out.error = Some(error.into());
    }
    out
}

/// Draw the exact constrained arc, its tangent and projected endpoint using existing copper
/// and target painters. A refused preview stays under the cursor with collision ink. With
/// `hatch_unconfirmed_previews` on, the arc the next click places is hatched.
pub(crate) fn paint(
    p: &egui::Painter,
    response: &Response,
    camera: &Camera,
    view: BoardView<'_>,
    state: &State,
    appearance: &Appearance,
    hatch_unconfirmed_previews: bool,
) {
    if state.radius.guided {
        guided::paint(p, response, camera, view, state, appearance, hatch_unconfirmed_previews);
        return;
    }
    let rect = response.rect;
    let Some((_, layer, start)) = &state.radius.start else { return };
    let a = camera.screen(*start, rect);
    pcbcraft_chrome::board::drawing_target(p, a);
    if let Some(arc) = &state.radius.preview {
        let color = if state.preparation.refusal().is_some() {
            pcbcraft_chrome::canvas_scheme::active().collision
        } else {
            layer_color(view, appearance, layer)
        };
        paint_arc(
            p,
            camera,
            rect,
            arc,
            color,
            &mut pcbcraft_chrome::board::TrackLabels::new(p.clone()),
            pcbcraft_chrome::board::PreviewState::commit(hatch_unconfirmed_previews),
        );
        pcbcraft_chrome::board::drawing_target(p, camera.screen(arc.end, rect));
    } else if let Some(pointer) = response.hover_pos() {
        p.line_segment([a, pointer], egui::Stroke::new(1., pcbcraft_chrome::canvas_scheme::active().collision));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_view::{EditorView, ViewId, Workspace};

    /// Paint the circular tool's preview once at 32 px/mm and count the layer-coloured hatch
    /// strokes and the solid copper strokes wider than 8 px (open polylines and segments).
    pub(super) fn preview_strokes(state: &State, view: BoardView<'_>, layer: &str, hatch: bool) -> (usize, usize) {
        let appearance = Appearance::default();
        let color = layer_color(view, &appearance, layer);
        let mut camera = Camera::default();
        camera.set_zoom(4.);
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1000., 1000.))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            let response = ui.allocate_rect(ui.max_rect(), egui::Sense::hover());
            paint(ui.painter(), &response, &camera, view, state, &appearance, hatch);
        });
        output.textures_delta.clear();
        let hatch_width = pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH;
        let hatches = output
            .shapes
            .iter()
            .filter(
                |s| matches!(&s.shape, egui::Shape::LineSegment { stroke, .. } if stroke.color == color && (stroke.width - hatch_width).abs() < 0.01),
            )
            .count();
        let solid = output
            .shapes
            .iter()
            .filter(|s| match &s.shape {
                egui::Shape::Path(path) => !path.closed && path.stroke.width > 8.,
                egui::Shape::LineSegment { stroke, .. } => stroke.width > 8.,
                _ => false,
            })
            .count();
        (hatches, solid)
    }

    /// The numeric-radius arc the next click places is hatched with the preference on and
    /// keeps its solid copper stroke with the preference off.
    #[test]
    fn radius_preview_arc_hatches_only_when_enabled() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let mut editor = EditorView::new(ViewId(783));
        editor.bind_opened_project(&session);
        editor.switch(Workspace::Board, &session);
        let source = editor.input(&session).unwrap();
        let board = session.project().unwrap().board_view(editor.board.target.unwrap()).unwrap();
        let layer = board.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id;
        let mut state = State::default();
        state.radius.active = true;
        state.radius.start = Some((source, layer.to_string(), Point { x_nm: 0, y_nm: 0 }));
        state.radius.preview = Some(ArcTrack {
            id: Uuid::from_u128(9),
            layer,
            width_nm: 500_000,
            center: Point { x_nm: 0, y_nm: 3_000_000 },
            start: Point { x_nm: 0, y_nm: 0 },
            end: Point { x_nm: 3_000_000, y_nm: 3_000_000 },
            direction: Direction::Clockwise,
        });
        let (hatches, solid) = preview_strokes(&state, board, &layer.to_string(), false);
        assert_eq!(hatches, 0, "off: the preview arc is not hatched");
        assert!(solid >= 1, "off: the preview arc keeps its solid copper stroke");
        let (hatches, solid) = preview_strokes(&state, board, &layer.to_string(), true);
        assert!(hatches >= 4, "on: the preview arc is hatched, got {hatches} strokes");
        assert_eq!(solid, 0, "on: no solid copper stroke is left for the preview arc");
    }

    /// Numeric and guided requests survive nonmodal pointer suspension, while ownership or
    /// source loss still revokes them before publication. No worker is polled in this test.
    #[test]
    fn circular_pending_placements_distinguish_popups_from_authority_loss() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        let mut editor = EditorView::new(ViewId(781));
        editor.bind_opened_project(&session);
        editor.switch(Workspace::Board, &session);
        let source = editor.input(&session).unwrap();
        let board = session.project().unwrap().board_view(editor.board.target.unwrap()).unwrap();
        let layer = board.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper).unwrap().id.to_string();
        let hidden = BTreeSet::new();
        for guided in [false, true] {
            for (popup, stale) in [(true, false), (false, false), (true, true)] {
                let mut state = State::default();
                state.radius.active = true;
                state.radius.guided = guided;
                if guided {
                    state.radius.select_automatic(
                        source,
                        &layer,
                        pcbcraft_engine::board::circular_guide::Circle {
                            board: board.target,
                            address: pcbcraft_engine::board::circular_guide::Address::Drawing { drawing: Uuid::from_u128(1) },
                            center: Point { x_nm: 0, y_nm: 0 },
                            radius_nm: 3_000_000.,
                            physical_hole: false,
                            material_inside: None,
                            label: String::new(),
                            layer: None,
                        },
                    );
                } else {
                    state.radius.start = Some((source, layer.clone(), Point { x_nm: 0, y_nm: 0 }));
                }
                state
                    .preparation
                    .request(
                        Command::new(
                            source,
                            pcbcraft_engine::ADD_TRACKS,
                            json!({"layer":layer,"points":[{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0}],"expected_revision":source.revision}),
                        ),
                        Some(layer.clone()),
                        (state.width_nm, state.via_diameter_nm, state.via_drill_nm),
                        true,
                    )
                    .unwrap();
                let mut captured = source;
                if stale {
                    captured.revision += 1;
                }
                let ctx = egui::Context::default();
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let response = ui.allocate_rect(ui.max_rect(), egui::Sense::hover());
                    interact(
                        ui,
                        &response,
                        &Camera::default(),
                        &mut state,
                        Input {
                            view: board,
                            active: Some(&layer),
                            hidden: &hidden,
                            source: Some(captured),
                            enabled: false,
                            popup_suspended: popup,
                            connectivity: None,
                            per_net_remove_loops: false,
                        },
                        RoutingPreferences::default(),
                    );
                });
                output.textures_delta.clear();
                assert_eq!(state.preparation.committing(), popup && !stale, "guided={guided}, popup={popup}, stale={stale}");
            }
        }
    }
}
