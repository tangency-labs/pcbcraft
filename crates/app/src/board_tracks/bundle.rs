//! Route several nets side by side: pick one start per net, then draw the middle of the bundle.
//! The preview plans the same geometry as `pcb.route_bundle`, and only that command, prepared on
//! the shared copper worker, can place the tracks.
use super::*;
use pcbcraft_engine::board::track::bundle_route::{self, Member, ROUTE_BUNDLE, Refusal};

/// One picked start: its `pcb.route_bundle` address, position and the width its net will get.
#[derive(Clone, Debug)]
struct Start {
    address: serde_json::Value,
    member: Member,
}

/// View-local state of the tool. The gap text is kept between uses; everything else belongs to
/// the revision and layer the first start was picked on.
#[derive(Debug, Default)]
pub(crate) struct Bundle {
    pub active: bool,
    gap: Option<String>,
    unit: units::Unit,
    captured: Option<(ViewInput, String)>,
    starts: Vec<Start>,
    /// The width settings the starts' widths were resolved with.
    widths_from: Option<(Option<i64>, i64)>,
    /// Fixed vertices of the bundle's middle line.
    path: Vec<Point>,
    /// The line's length before each click that fixed vertices, so Backspace takes back a
    /// generated bend together with the clicked point.
    clicks: Vec<usize>,
    preview: Vec<(Vec<Point>, i64)>,
    error: Option<String>,
}

impl Bundle {
    /// Drop the starts and the line but keep the gap.
    pub(crate) fn reset(&mut self) {
        self.captured = None;
        self.starts.clear();
        self.path.clear();
        self.clicks.clear();
        self.preview.clear();
        self.error = None;
    }

    /// Back out of the line, then the starts, then the tool. Returns false when it was idle.
    pub(crate) fn escape(&mut self) -> bool {
        if !self.active {
            return false;
        }
        if !self.path.is_empty() {
            self.path.clear();
            self.clicks.clear();
        } else if self.starts.is_empty() {
            self.active = false;
        } else {
            self.reset();
        }
        self.preview.clear();
        self.error = None;
        true
    }

    /// Picked nets and fixed vertices of the line.
    #[cfg(test)]
    pub(crate) fn steps(&self) -> (usize, usize) {
        (self.starts.len(), self.path.len())
    }

    /// Widths of the previewed tracks, in the order their starts were picked.
    #[cfg(test)]
    pub(crate) fn preview_widths(&self) -> Vec<i64> {
        self.preview.iter().map(|(_, width_nm)| *width_nm).collect()
    }

    /// Take back the last click: the vertices it fixed, a generated bend included, or the last
    /// start when no line has begun.
    fn step_back(&mut self) {
        if self.path.is_empty() {
            self.starts.pop();
        } else {
            let before = self.clicks.pop().unwrap_or(self.path.len() - 1);
            self.path.truncate(before);
        }
        self.preview.clear();
        self.error = None;
    }

    /// The gap field's length. `None` while the text is no length, not above zero or above the
    /// widest track the command accepts.
    fn gap_nm(&self) -> Option<i64> {
        let text = self.gap.as_deref()?;
        units::parse_length(text, self.unit).ok().filter(|gap| (1..=pcbcraft_engine::board::track::MAX_WIDTH_NM).contains(gap))
    }

    /// The panel's gap field, current step and any reason the line cannot be placed.
    pub(crate) fn controls(&mut self, ui: &mut Ui, unit: units::Unit) {
        if self.unit != unit {
            let gap = self.gap_nm();
            self.unit = unit;
            if let Some(gap) = gap {
                self.gap = Some(units::edit_label(gap, unit));
            }
        }
        ui.label("Gap between tracks");
        let mut text = self.gap.clone().unwrap_or_default();
        let response = pcbcraft_chrome::rule_form::length_field(ui, &mut text, true, "Gap between tracks");
        pcbcraft_chrome::automation::publish(ui, &response, "router:bundle:gap");
        if response.changed() {
            self.gap = Some(text);
        }
        ui.label(match (self.starts.len(), self.path.is_empty()) {
            (0, _) => "Click a pad, via or track end on each net.".to_owned(),
            (1, _) => "1 net picked. Pick at least one more.".to_owned(),
            (count, true) => format!("{count} nets picked. Click empty board in front of them to start the route."),
            (count, false) => format!("{count} nets. Click to add corners; double-click or press Enter to place the tracks."),
        });
        if self.gap_nm().is_none() {
            ui.label(pcbcraft_chrome::shell::error("Enter a gap above zero."));
        } else if let Some(error) = &self.error {
            ui.label(pcbcraft_chrome::shell::error(error.as_str()));
        }
    }
}

/// The pad, via or track end under the pointer on `layer`, nearest first.
fn joint_at(pointer: Pos2, camera: &Camera, rect: Rect, view: BoardView<'_>, layer: Uuid) -> Option<(serde_json::Value, Point)> {
    let free = camera.unsnapped(pointer, rect);
    let near = |at: Point| Some(camera.screen(at, rect).distance(pointer)).filter(|distance| *distance <= SNAP_PX);
    let pads = view.footprints().flat_map(|footprint| {
        let id = footprint.id.clone();
        footprint.pads.into_iter().filter_map(move |pad| {
            let land = pad.copper_land_on(layer)?;
            let distance = if land.contains_point(free) { 0. } else { near(pad.center)? };
            Some((distance, json!({"footprint":id,"pad":pad.number}), pad.center))
        })
    });
    let vias = view.vias().iter().filter_map(|via| Some((near(via.at)?, json!({"via":via.id}), via.at)));
    let ends = view.tracks().iter().filter(|track| track.layer == layer).flat_map(|track| {
        [(track.start, "start"), (track.end, "end")].into_iter().filter_map(|(at, end)| Some((near(at)?, json!({"track":track.id,"at":end}), at)))
    });
    pads.chain(vias).chain(ends).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, address, at)| (address, at))
}

/// Phrase why the preview cannot be drawn. The command names the nets when it refuses; these
/// cases have no tracks to show, so the panel says what to change.
fn explain(refusal: &Refusal) -> &'static str {
    match refusal {
        Refusal::Count(_) => "Choose from 2 to 32 nets.",
        Refusal::Centerline(_) => "Keep turns at 90° or less, and do not cross the route over itself.",
        Refusal::Cross(_) => "Two of these nets would have to cross.",
        Refusal::Tight { .. } => "This corner is too tight for all the tracks. Make the segment longer.",
        Refusal::Behind { .. } => "Start the route farther from the pads, heading away from them.",
        Refusal::Close { .. } => "The tracks come too close together near their starts. Start the route farther away.",
        Refusal::RunGap { .. } => "Two sections of the route run too close together. Move them apart or lower the gap.",
    }
}

/// The width the command gives the track that starts at `at`: the ribbon's width, else the one
/// its net prefers. A width the net's rules refuse is drawn as asked; the command then says why.
fn start_width(view: BoardView<'_>, state: &State, at: Point, layer: Uuid) -> i64 {
    match view.route_rules_at(at, Some(layer)) {
        Ok(Some(policy)) => policy.track_width(state.width_override).unwrap_or(state.width_nm),
        _ => state.width_override.unwrap_or(view.effective_rules().values.preferred_track_width_nm),
    }
}

/// Run one input pass of the armed tool. Starts and the line are tied to one revision and
/// layer; losing either, or a disabled view, drops them. A placed bundle changes the revision,
/// which leaves the tool ready for the next one.
pub(super) fn interact(
    ui: &mut Ui,
    response: &Response,
    camera: &Camera,
    state: &mut State,
    input: radius::Input<'_>,
    keys: &KeyRequests,
) -> Interaction {
    let radius::Input { view, active, hidden, source, enabled, popup_suspended } = input;
    let mut out = Interaction { consumed: true, ..Default::default() };
    if !can_route(view, active, hidden) {
        state.cancel();
        out.consumed = false;
        return out;
    }
    if state.bundle.gap.is_none() {
        state.bundle.gap = Some(units::edit_label(view.effective_rules().values.clearance_nm, state.bundle.unit));
    }
    if state.bundle.captured.as_ref().is_some_and(|(captured, layer)| Some(*captured) != source || Some(layer.as_str()) != active) {
        state.bundle.reset();
        state.preparation.cancel();
        return out;
    }
    if !enabled {
        if !popup_suspended || !state.preparation.committing() {
            state.preparation.cancel();
        }
        return out;
    }
    // Like Escape, also while the tracks are being placed.
    if crate::board_canvas::secondary_pressed_here(response) {
        state.preparation.cancel();
        state.bundle.escape();
        return out;
    }
    if state.preparation.committing() {
        return out;
    }
    if keys.posture {
        state.diagonal_first = !state.diagonal_first;
    }
    if keys.backspace {
        state.preparation.cancel();
        state.bundle.step_back();
    }
    let (Some(source), Some(layer), Some(pointer)) = (source, active, response.hover_pos()) else { return out };
    let Ok(layer_id) = Uuid::parse_str(layer) else { return out };
    let clicked = response.clicked_by(PointerButton::Primary);
    let at = grid_target(pointer, camera, response.rect, !ui.input(|input| input.modifiers.ctrl));
    if state.bundle.path.is_empty() {
        if !clicked {
            return out;
        }
        if let Some((address, at)) = joint_at(pointer, camera, response.rect, view, layer_id) {
            if let Some(index) = state.bundle.starts.iter().position(|start| start.address == address) {
                state.bundle.starts.remove(index);
            } else if state.bundle.starts.len() >= bundle_route::MAX_NETS {
                out.error = Some(format!("Up to {} nets can be routed together.", bundle_route::MAX_NETS));
            } else {
                let width_nm = start_width(view, state, at, layer_id);
                let from = Some((state.width_override, state.width_nm));
                // Starts picked with different widths set are all resolved again for the preview.
                if state.bundle.starts.is_empty() || state.bundle.widths_from != from {
                    state.bundle.widths_from = from.filter(|_| state.bundle.starts.is_empty());
                }
                state.bundle.captured = Some((source, layer.to_owned()));
                state.bundle.starts.push(Start { address, member: Member { start: at, end: None, width_nm } });
            }
        } else if state.bundle.starts.len() < 2 {
            out.error = Some("Pick a pad, via or track end on at least two nets first.".into());
        } else {
            state.bundle.clicks.push(0);
            state.bundle.path.push(at);
        }
        return out;
    }
    let Some(gap_nm) = state.bundle.gap_nm() else {
        state.preparation.cancel();
        state.bundle.preview.clear();
        return out;
    };
    // Resolving a width reads the whole board, so do it only after the width has changed.
    let widths_from = Some((state.width_override, state.width_nm));
    if state.bundle.widths_from != widths_from {
        let widths: Vec<_> = state.bundle.starts.iter().map(|start| start_width(view, state, start.member.start, layer_id)).collect();
        for (start, width_nm) in state.bundle.starts.iter_mut().zip(widths) {
            start.member.width_nm = width_nm;
        }
        state.bundle.widths_from = widths_from;
    }
    let path = extended(&state.bundle.path, at, state.diagonal_first);
    if path.len() < 2 {
        state.bundle.preview.clear();
        return out;
    }
    let members: Vec<Member> = state.bundle.starts.iter().map(|start| start.member).collect();
    let clearance_nm = view.effective_rules().values.clearance_nm.min(gap_nm);
    match bundle_route::plan(&members, &path, gap_nm, |_, _| clearance_nm) {
        Ok(tracks) => {
            state.bundle.preview = tracks.iter().zip(&members).map(|(track, member)| (track.points(), member.width_nm)).collect();
            state.bundle.error = None;
        }
        Err(refusal) => {
            state.preparation.cancel();
            state.bundle.preview.clear();
            state.bundle.error = Some(explain(&refusal).into());
            if clicked || keys.finish {
                out.error.clone_from(&state.bundle.error);
            }
            return out;
        }
    }
    // Clicking the line's end again adds nothing to it, so it finishes the line. This also covers a
    // quick corner click right before a double-click elsewhere, which egui counts as a triple-click.
    let place = keys.finish || response.double_clicked() || (clicked && path == state.bundle.path);
    let mut params = json!({"board":view.target.board,"expected_revision":source.revision,"layer":layer,"gap_nm":gap_nm,"centerline":path,
        "starts":state.bundle.starts.iter().map(|start| &start.address).collect::<Vec<_>>()});
    if let Some(width_nm) = state.width_override {
        params["width_nm"] = json!(width_nm);
    }
    let sizes = (state.width_nm, state.via_diameter_nm, state.via_drill_nm);
    if let Err(error) = state.preparation.request(Command::new(source, ROUTE_BUNDLE, params), Some(layer.to_owned()), sizes, place) {
        out.error = Some(error.into());
    }
    if clicked && !place {
        state.bundle.clicks.push(state.bundle.path.len());
        state.bundle.path = path;
    }
    out
}

/// Draw the planned tracks in the layer's color, or in the collision color once the command has
/// refused them, with a mark on every picked start and on the line's next vertex.
pub(super) fn paint(p: &egui::Painter, response: &Response, camera: &Camera, view: BoardView<'_>, state: &State, appearance: &Appearance) {
    let rect = response.rect;
    let Some((_, layer)) = &state.bundle.captured else { return };
    let color =
        if state.preparation.refusal().is_some() { pcbcraft_chrome::canvas_scheme::active().collision } else { layer_color(view, appearance, layer) };
    for (points, width_nm) in &state.bundle.preview {
        for pair in points.windows(2) {
            let ends = [camera.screen(pair[0], rect), camera.screen(pair[1], rect)];
            pcbcraft_chrome::board::track(p, ends, width_px(camera, rect, *width_nm), color, false, true);
        }
    }
    for start in &state.bundle.starts {
        pcbcraft_chrome::board::drawing_target(p, camera.screen(start.member.start, rect));
    }
    if let Some(last) = state.bundle.path.last() {
        pcbcraft_chrome::board::drawing_target(p, camera.screen(*last, rect));
    }
}
