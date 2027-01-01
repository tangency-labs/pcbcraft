//! Board outline corner treatment UI: corner/whole-outline selection, board-unit distance entry
//! remembered across uses, live preview (canvas + dialog) via the shared engine command, and
//! atomic single-undo commit.

use crate::{Dialog, PcbApp, ViewInput};
use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, Ui, vec2};
use pcbcraft_chrome::{
    automation, controls, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    EDIT_OUTLINE_CORNERS,
    board::{
        drawing::{CornerStyle, Drawing, eligible_corners},
        setup::LayerPurpose,
    },
    schematic::{MAX_CENTER_NM, Point},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Storage key for persisted corner-treatment distances (canonical integer nanometres).
pub(super) const STORAGE_KEY: &str = "pcbcraft.outline-corner-memory.v1";
/// Default chamfer distance (1 mm) before the user commits a custom distance.
const DEFAULT_CHAMFER_NM: i64 = 1_000_000;
/// Height of the inline before/after outline preview inside the dialog.
const PREVIEW_HEIGHT: f32 = 180.0;
/// Maximum height of the individual-corner checklist before scrolling.
const CORNER_LIST_HEIGHT: f32 = 132.0;
/// Shown when the view or project revision changed after the dialog opened.
const STALE: &str = "View or project changed. Cancel and open the corner tool again.";

/// Remembered corner-treatment sizes persisted in local application settings as exact nanometres.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Memory {
    chamfer_distance_nm: i64,
    #[serde(default)]
    radius_nm: Option<i64>,
    #[serde(skip)]
    pub(super) dirty: bool,
}

impl Default for Memory {
    fn default() -> Self {
        Self { chamfer_distance_nm: DEFAULT_CHAMFER_NM, radius_nm: None, dirty: false }
    }
}

impl Memory {
    /// Restore persisted corner sizes; invalid or oversized blobs fall back to the default.
    pub(super) fn from_storage(text: Option<String>) -> Self {
        text.filter(|text| text.len() <= 4096)
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .filter(|saved| (1..=MAX_CENTER_NM).contains(&saved.chamfer_distance_nm))
            .unwrap_or_default()
    }

    /// Serialize canonical nanometre sizes for local storage.
    pub(super) fn storage_text(&self) -> Option<String> {
        serde_json::to_string(self).ok()
    }

    /// Current remembered chamfer distance in nanometres.
    pub(super) fn chamfer_distance_nm(&self) -> i64 {
        self.chamfer_distance_nm
    }

    /// Remember a committed chamfer distance for the next use.
    pub(super) fn remember_chamfer(&mut self, size_nm: i64) {
        if (1..=MAX_CENTER_NM).contains(&size_nm) && self.chamfer_distance_nm != size_nm {
            self.chamfer_distance_nm = size_nm;
            self.dirty = true;
        }
    }
}

/// Request from a canvas context menu or panel to open the outline corner dialog.
#[derive(Clone, Debug)]
pub(super) struct OpenRequest {
    pub(super) style: CornerStyle,
    pub(super) source: ViewInput,
    pub(super) drawing: Uuid,
    /// `None` selects the whole outline; `Some(indices)` pre-selects specific corners.
    pub(super) corners: Option<Vec<usize>>,
}

/// Borrowed live preview geometry rendered on the active PCB canvas while the dialog is open.
pub(super) struct CanvasPreview<'a> {
    pub(super) after: &'a [Point],
    pub(super) selected_points: Vec<Point>,
}

/// Successful engine `dry_run` preview snapshot.
#[derive(Clone, Debug)]
struct Preview {
    size_nm: i64,
    corners: Vec<usize>,
    before: Vec<Point>,
    after: Vec<Point>,
    rendered: Vec<Point>,
}

/// Cache key determining when the engine dry-run preview needs refreshing.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewKey {
    revision: u64,
    style: CornerStyle,
    distance_text: String,
    all_corners: bool,
    selected_corners: Vec<usize>,
}

/// Active outline-corner dialog state bound to one originating view and revision.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    drawing: Uuid,
    pub(super) style: CornerStyle,
    supports_round: bool,
    original: Drawing,
    unit: Unit,
    distance_text: String,
    all_corners: bool,
    selected_corners: BTreeSet<usize>,
    vertex_points: Vec<Point>,
    eligible: BTreeSet<usize>,
    focused: bool,
    preview_key: Option<PreviewKey>,
    preview: Result<Preview, String>,
    error: Option<String>,
}

impl Edit {
    /// The title follows the selected treatment in detached windows and inspection.
    pub(super) fn title(&self) -> &'static str {
        match self.style {
            CornerStyle::Round => "Round Outline Corners",
            CornerStyle::Chamfer => "Chamfer Outline Corners",
        }
    }

    /// Stable automation target prefix `outline_corners:<view>`.
    fn scope(&self) -> String {
        format!("outline_corners:{}", self.source.view().0)
    }

    /// The dialog's Cancel target reported by `editor.inspect`.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Whether Apply may commit the current previewed corner edit.
    fn can_apply(&self) -> bool {
        self.preview.as_ref().is_ok_and(|preview| preview.before != preview.after)
    }

    /// Build the engine command parameters shared by preview (`dry_run: true`) and commit.
    fn command_params(&self, size_nm: i64, dry_run: bool) -> Value {
        let mut params = json!({
            "expected_revision": self.source.revision,
            "drawing": self.drawing,
            "style": self.style.as_str(),
            "size_nm": size_nm,
            "dry_run": dry_run
        });
        if !self.all_corners {
            let corners: Vec<usize> = self.selected_corners.iter().copied().collect();
            params["corners"] = json!(corners);
        }
        params
    }

    /// Expose preview geometry for live rendering on the PCB canvas when the preview succeeded.
    pub(super) fn canvas_preview(&self) -> Option<CanvasPreview<'_>> {
        let preview = self.preview.as_ref().ok()?;
        let selected_points = preview.corners.iter().filter_map(|&index| self.vertex_points.get(index).copied()).collect();
        Some(CanvasPreview { after: &preview.rendered, selected_points })
    }
}

/// Parse the user's distance field in the captured board display unit.
fn parse_distance(text: &str, unit: Unit) -> Result<i64, String> {
    let parsed = units::parse_length(text.trim(), unit).map_err(|error| error.to_string())?;
    if !(1..=MAX_CENTER_NM).contains(&parsed) {
        return Err(format!("Distance must be greater than 0 and at most {}.", units::label(MAX_CENTER_NM, unit)));
    }
    Ok(parsed)
}

/// Only unfilled, closed Board Outline drawings have roundable joins.
pub(super) fn can_round(view: pcbcraft_engine::board::view::BoardView<'_>, d: &Drawing) -> bool {
    !d.filled && !eligible_corners(d).is_empty() && view.layers().iter().any(|l| l.id == d.layer && l.purpose == LayerPurpose::Outline)
}

/// Sample arcs for the two previews only. The engine command retains native arc edges.
pub(super) fn render_points(d: &Drawing) -> Vec<Point> {
    let mut points = Vec::new();
    for (i, &point) in d.points.iter().enumerate() {
        points.push(point);
        if let Ok(j) = d.arcs.binary_search_by_key(&i, |a| a.edge)
            && let Ok(arc) = d.arc_geometry(&d.arcs[j])
        {
            let samples = arc.sample_segments(arc.display_segments(500.).min(128));
            points.extend_from_slice(&samples[1..samples.len() - 1]);
        }
    }
    points
}

/// Choose the default drawing when the user clicks a corner command in the Draw ribbon.
/// Prefers the single selected non-text drawing, otherwise the first eligible Board Outline
/// drawing, otherwise the first open non-text Board Outline drawing (so the engine explains why
/// it refuses).
pub(super) fn default_target_drawing(view: pcbcraft_engine::board::view::BoardView<'_>, selected: Option<&str>) -> Option<Drawing> {
    let drawings = view.drawings();
    if let Some(id) = selected.and_then(|id| id.parse::<Uuid>().ok())
        && let Some(found) = drawings.iter().find(|drawing| drawing.id == id && drawing.text.is_none())
    {
        return Some(found.clone());
    }
    let outline_layers: BTreeSet<Uuid> =
        view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
    drawings
        .iter()
        .find(|drawing| drawing.closed && drawing.text.is_none() && outline_layers.contains(&drawing.layer) && !eligible_corners(drawing).is_empty())
        .or_else(|| drawings.iter().find(|drawing| drawing.text.is_none() && outline_layers.contains(&drawing.layer)))
        .cloned()
}

/// Fit both sampled paths, including any extrema between the authored vertices.
pub(super) fn preview_projection(rect: Rect, original: &[Point], proposed: &[Point]) -> Option<impl Fn(Point) -> Pos2> {
    let all_points = original.iter().chain(proposed);
    let (mut min_x, mut max_x) = (i64::MAX, i64::MIN);
    let (mut min_y, mut max_y) = (i64::MAX, i64::MIN);
    for point in all_points {
        min_x = min_x.min(point.x_nm);
        max_x = max_x.max(point.x_nm);
        min_y = min_y.min(point.y_nm);
        max_y = max_y.max(point.y_nm);
    }
    if min_x > max_x || min_y > max_y {
        return None;
    }

    let pad = 22.0;
    let inner = rect.shrink(pad);
    let span_x = ((max_x - min_x) as f64).max(1.0);
    let span_y = ((max_y - min_y) as f64).max(1.0);
    let scale = (f64::from(inner.width()) / span_x).min(f64::from(inner.height()) / span_y);
    let used_w = (span_x * scale) as f32;
    let used_h = (span_y * scale) as f32;
    let origin = Pos2::new(inner.left() + (inner.width() - used_w) * 0.5, inner.top() + (inner.height() - used_h) * 0.5);
    Some(move |point: Point| -> Pos2 {
        Pos2::new(origin.x + ((point.x_nm - min_x) as f64 * scale) as f32, origin.y + ((point.y_nm - min_y) as f64 * scale) as f32)
    })
}

/// Paint an inline vector preview showing the original outline muted, the edited preview
/// highlighted, and each corner numbered for clear identification.
fn paint_inline_preview(ui: &mut Ui, drawing: &Drawing, preview: Option<&Preview>, chosen: &BTreeSet<usize>) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), PREVIEW_HEIGHT), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Corner preview"));
    let tokens = pcbcraft_chrome::Tokens::get();
    let painter = ui.painter_at(rect);
    painter.rect(rect, 4.0, tokens.canvas, Stroke::new(1.0, tokens.border), egui::StrokeKind::Inside);

    let original = &drawing.points;
    let closed = drawing.closed;
    let rendered = render_points(drawing);
    let proposed = preview.map_or(&[][..], |plan| plan.rendered.as_slice());
    let Some(to_screen) = preview_projection(rect, &rendered, proposed) else { return };

    // Draw original outline muted.
    if original.len() >= 2 {
        let mut pts: Vec<Pos2> = rendered.iter().copied().map(&to_screen).collect();
        if closed && let Some(&first) = pts.first() {
            pts.push(first);
        }
        let muted = tokens.text_dim.gamma_multiply(0.75);
        painter.add(Shape::line(pts, Stroke::new(1.5, muted)));
    }

    // Draw corner preview highlighted.
    if proposed.len() >= 2 {
        let mut pts: Vec<Pos2> = proposed.iter().copied().map(&to_screen).collect();
        if let Some(&first) = pts.first() {
            pts.push(first);
        }
        painter.add(Shape::line(pts, Stroke::new(2.25, tokens.accent)));
    }

    // Mark original corners and label up to 24 vertices cleanly.
    let active_corners: BTreeSet<usize> = match preview {
        Some(plan) => plan.corners.iter().copied().collect(),
        None => chosen.clone(),
    };
    let show_labels = original.len() <= 24;
    for (index, &point) in original.iter().enumerate() {
        let pos = to_screen(point);
        let selected = active_corners.contains(&index);
        let fill = if selected { tokens.accent } else { tokens.text_dim };
        painter.circle_filled(pos, if selected { 3.5 } else { 2.2 }, fill);
        if show_labels {
            painter.text(
                pos + vec2(5.0, -5.0),
                egui::Align2::LEFT_BOTTOM,
                index.to_string(),
                egui::FontId::proportional(10.0),
                if selected { tokens.accent } else { tokens.text_dim },
            );
        }
    }
}

/// Paint the live corner preview directly onto the PCB canvas.
pub(super) fn paint_canvas_preview(painter: &egui::Painter, rect: Rect, camera: &crate::canvas_camera::Camera, preview: &CanvasPreview<'_>) {
    if preview.after.len() < 2 {
        return;
    }
    let tokens = pcbcraft_chrome::Tokens::get();
    let mut screen: Vec<Pos2> = preview.after.iter().map(|&point| camera.screen(point, rect)).collect();
    if let Some(&first) = screen.first() {
        screen.push(first);
    }
    painter.add(Shape::line(screen, Stroke::new(2.5, tokens.accent)));
    for &point in &preview.selected_points {
        let center = camera.screen(point, rect);
        painter.circle(center, 5.5, Color32::TRANSPARENT, Stroke::new(2.0, tokens.accent));
    }
}

impl PcbApp {
    /// Open the corner dialog for `request`, pre-filled with the remembered distance in the
    /// current board display units.
    pub(super) fn begin_outline_corners(&mut self, request: OpenRequest) {
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        let Some(project) = self.session.project() else {
            return;
        };
        let Some(board_target) = self.views.view(request.source.view()).and_then(|view| view.board.target) else {
            return;
        };
        let Some(view) = project.board_view(board_target) else {
            return;
        };
        let Some(drawing) = view.drawings().into_iter().find(|item| item.id == request.drawing && !item.is_anchored()) else {
            return;
        };
        let eligible: BTreeSet<usize> = eligible_corners(&drawing).into_iter().collect();
        let (all_corners, selected_corners) = match request.corners {
            Some(list) if !list.is_empty() => (false, list.into_iter().collect()),
            _ => (true, eligible.clone()),
        };
        let unit = self.preferences.units;
        let remembered = match request.style {
            CornerStyle::Chamfer => self.outline_corner_memory.chamfer_distance_nm(),
            CornerStyle::Round => self.outline_corner_memory.radius_nm.filter(|v| (1..=MAX_CENTER_NM).contains(v)).unwrap_or(DEFAULT_CHAMFER_NM),
        };
        self.dialog = Dialog::OutlineCorners(Box::new(Edit {
            source: request.source,
            drawing: drawing.id,
            style: request.style,
            supports_round: can_round(view, &drawing),
            original: drawing.clone(),
            unit,
            distance_text: units::edit_label(remembered, unit),
            all_corners,
            selected_corners,
            vertex_points: drawing.points,
            eligible,

            focused: false,
            preview_key: None,
            preview: Err(String::new()),
            error: None,
        }));
    }

    /// Refresh the live engine preview (`dry_run: true`) whenever the distance or corner
    /// selection changes. Never mutates the project or history. Returns `true` when refreshed.
    fn refresh_outline_corners_preview(&mut self, edit: &mut Edit) -> bool {
        let key = PreviewKey {
            style: edit.style,
            revision: self.session.revision(),
            distance_text: edit.distance_text.clone(),
            all_corners: edit.all_corners,
            selected_corners: edit.selected_corners.iter().copied().collect(),
        };
        if edit.preview_key.as_ref() == Some(&key) {
            return false;
        }
        edit.preview_key = Some(key);
        edit.error = None;
        let size_nm = match parse_distance(&edit.distance_text, edit.unit) {
            Ok(size_nm) => size_nm,
            Err(error) => {
                edit.preview = Err(error);
                return true;
            }
        };
        if !edit.all_corners && edit.selected_corners.is_empty() {
            edit.preview = Err("Select at least one corner or choose Whole outline.".into());
            return true;
        }
        let params = edit.command_params(size_nm, true);
        edit.preview = match self.session.execute(EDIT_OUTLINE_CORNERS, &params) {
            Ok(reply) => {
                let block = &reply["outline_corners"];
                let corners = serde_json::from_value::<Vec<usize>>(block["corners"].clone()).unwrap_or_default();
                let before = serde_json::from_value::<Vec<Point>>(block["before"].clone()).unwrap_or_default();
                let after = serde_json::from_value::<Vec<Point>>(block["after"].clone()).unwrap_or_default();
                let mut candidate = edit.original.clone();
                candidate.points.clone_from(&after);
                serde_json::from_value(block["arcs"].clone()).map_err(|e| e.to_string()).map(|arcs| {
                    candidate.arcs = arcs;
                    Preview { size_nm, corners, before, after, rendered: render_points(&candidate) }
                })
            }
            Err(error) => Err(error.to_string()),
        };
        true
    }

    /// Render the corner dialog, run live preview, and commit through the shared engine command.
    pub(super) fn outline_corners_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source));
        let scope = edit.scope();
        let title = edit.title();
        let (mut entered, mut submit, mut cancel) = (false, false, false);
        let body = |ui: &mut Ui, edit: &mut Box<Edit>| {
            if edit.supports_round {
                pcbcraft_chrome::settings::segmented(ui, &mut edit.style, &[(CornerStyle::Chamfer, "Chamfer"), (CornerStyle::Round, "Fillet")]);
            }
            let round = edit.style == CornerStyle::Round;
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.label(format!("{} ({})", if round { "Radius" } else { "Distance" }, edit.unit.symbol()));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut edit.distance_text)
                        .desired_width(140.0)
                        .hint_text(units::edit_label(DEFAULT_CHAMFER_NM, edit.unit)),
                );
                response
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, if round { "Corner radius" } else { "Chamfer distance" }));
                automation::publish(ui, &response, format!("{scope}:distance"));
                if !edit.focused {
                    response.request_focus();
                    edit.focused = true;
                }
                if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    entered = true;
                }
            });

            ui.add_space(6.0);
            let all_label = if edit.eligible.is_empty() {
                "Whole outline (all straight corners)".to_owned()
            } else {
                format!("Whole outline (all {} straight corners)", edit.eligible.len())
            };
            let all_toggle = ui.checkbox(&mut edit.all_corners, all_label);
            automation::publish(ui, &all_toggle, format!("{scope}:all_corners"));
            if all_toggle.changed() && !edit.all_corners && edit.selected_corners.is_empty() {
                edit.selected_corners = edit.eligible.clone();
            }

            if !edit.all_corners {
                ui.add_space(4.0);
                egui::ScrollArea::vertical().id_salt(("outline_corners_list", edit.drawing)).max_height(CORNER_LIST_HEIGHT).show(ui, |ui| {
                    for (index, &point) in edit.vertex_points.iter().enumerate() {
                        let mut checked = edit.selected_corners.contains(&index);
                        let suffix = if edit.eligible.contains(&index) { "" } else { " (not a straight corner)" };
                        let text =
                            format!("Corner {index} ({}, {}){suffix}", units::label(point.x_nm, edit.unit), units::label(point.y_nm, edit.unit));
                        let box_response = ui.add_enabled(edit.eligible.contains(&index), egui::Checkbox::new(&mut checked, text));
                        automation::publish(ui, &box_response, format!("{scope}:corner:{index}"));
                        if box_response.changed() {
                            if checked {
                                edit.selected_corners.insert(index);
                            } else {
                                edit.selected_corners.remove(&index);
                            }
                        }
                    }
                });
            }

            if current && self.refresh_outline_corners_preview(edit) {
                ui.ctx().request_repaint();
            }

            ui.add_space(8.0);
            let preview_ref = edit.preview.as_ref().ok();
            let chosen: BTreeSet<usize> = if edit.all_corners { edit.eligible.clone() } else { edit.selected_corners.clone() };
            paint_inline_preview(ui, &edit.original, preview_ref, &chosen);

            if let Ok(plan) = &edit.preview {
                let count = plan.corners.len();
                let word = if count == 1 { "corner" } else { "corners" };
                if round {
                    ui.label(shell::dim(format!("{count} {word} · R {}", units::label(plan.size_nm, edit.unit))));
                    ui.label(shell::dim("Curved edges export as Gerber arcs but still prevent whole-board zone generation."));
                } else {
                    ui.label(shell::dim(format!(
                        "Preview: chamfering {count} {word} by {} ({} → {} vertices).",
                        units::label(plan.size_nm, edit.unit),
                        plan.before.len(),
                        plan.after.len()
                    )));
                }
            } else if let Err(reason) = &edit.preview
                && !reason.is_empty()
            {
                ui.label(shell::error(reason.as_str()));
            }
            if !current {
                ui.label(shell::error(STALE));
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
        };
        let closing = shell::form_dialog_width(ctx, "outline_corners_dialog", title, 460.0, &mut edit, body, |ui, edit| {
            controls::footer_row(ui, |ui| {
                submit = controls::footer_action(ui, current && edit.can_apply(), "Apply", true, format!("{scope}:ok")).clicked();
                cancel = controls::footer_action(ui, true, "Cancel", false, edit.dismiss_target()).clicked();
            });
        });
        submit |= entered;

        if !cancel && !closing && submit && current && edit.can_apply() {
            if let Ok(plan) = &edit.preview {
                let size_nm = plan.size_nm;
                let drawing = edit.drawing;
                let params = edit.command_params(size_nm, false);
                match self.session.execute(EDIT_OUTLINE_CORNERS, &params) {
                    Ok(_) => {
                        if edit.style == CornerStyle::Round {
                            self.outline_corner_memory.radius_nm = Some(size_nm);
                            self.outline_corner_memory.dirty = true;
                        } else {
                            self.outline_corner_memory.remember_chamfer(size_nm);
                        }
                        self.views.sync(&self.session);
                        if let Some(view) = self.views.view_mut(edit.source.view()) {
                            view.board.drawing.select(Some(drawing.to_string()));
                        }
                        self.message = None;
                        self.file_notice = None;
                        self.repaint_editors(ctx);
                    }
                    Err(error) => {
                        edit.error = Some(error.to_string());
                        self.dialog = Dialog::OutlineCorners(edit);
                    }
                }
            } else {
                self.dialog = Dialog::OutlineCorners(edit);
            }
        } else if !(closing || cancel) {
            self.dialog = Dialog::OutlineCorners(edit);
        }
    }
}
