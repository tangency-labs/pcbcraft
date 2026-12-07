//! Board outline corner chamfer & fillet UI: style selection, corner/whole-outline targeting,
//! board-unit distance/radius entry remembered across uses, live preview (canvas + dialog) via
//! the shared engine command, and atomic single-undo commit.

use crate::{Dialog, PcbApp, ViewInput};
use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, Ui, vec2};
use pcbcraft_chrome::{
    automation, controls, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    EDIT_OUTLINE_CORNERS,
    board::{
        arc::Direction,
        drawing::{CornerStyle, Drawing, DrawingArc, eligible_corners},
        setup::LayerPurpose,
    },
    schematic::{MAX_CENTER_NM, Point},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::f64::consts::{PI, TAU};
use uuid::Uuid;

/// Storage key for persisted corner-treatment distances/radii (canonical integer nanometres).
pub(super) const STORAGE_KEY: &str = "pcbcraft.outline-corner-memory.v1";
/// Default chamfer distance (1 mm) before the user commits a custom distance.
const DEFAULT_CHAMFER_NM: i64 = 1_000_000;
/// Default fillet radius (1 mm) before the user commits a custom radius.
const DEFAULT_FILLET_NM: i64 = 1_000_000;
/// Height of the inline before/after outline preview inside the dialog.
const PREVIEW_HEIGHT: f32 = 180.0;
/// Maximum height of the individual-corner checklist before scrolling.
const CORNER_LIST_HEIGHT: f32 = 132.0;
/// Shown when the view or project revision changed after the dialog opened.
const STALE: &str = "View or project changed. Cancel and reopen outline corners.";

fn default_fillet_radius_nm() -> i64 {
    DEFAULT_FILLET_NM
}

/// Remembered corner-treatment sizes persisted in local application settings as exact nanometres.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Memory {
    chamfer_distance_nm: i64,
    #[serde(default = "default_fillet_radius_nm")]
    fillet_radius_nm: i64,
    #[serde(skip)]
    pub(super) dirty: bool,
}

impl Default for Memory {
    fn default() -> Self {
        Self { chamfer_distance_nm: DEFAULT_CHAMFER_NM, fillet_radius_nm: DEFAULT_FILLET_NM, dirty: false }
    }
}

impl Memory {
    /// Restore persisted corner sizes; invalid or oversized blobs fall back to the default.
    pub(super) fn from_storage(text: Option<String>) -> Self {
        text.filter(|text| text.len() <= 4096)
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .filter(|saved| (1..=MAX_CENTER_NM).contains(&saved.chamfer_distance_nm) && (1..=MAX_CENTER_NM).contains(&saved.fillet_radius_nm))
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

    /// Current remembered fillet radius in nanometres.
    pub(super) fn fillet_radius_nm(&self) -> i64 {
        self.fillet_radius_nm
    }

    /// Remember a committed size for `style` for the next use.
    pub(super) fn remember(&mut self, style: CornerStyle, size_nm: i64) {
        if !(1..=MAX_CENTER_NM).contains(&size_nm) {
            return;
        }
        let slot = match style {
            CornerStyle::Chamfer => &mut self.chamfer_distance_nm,
            CornerStyle::Fillet => &mut self.fillet_radius_nm,
        };
        if *slot != size_nm {
            *slot = size_nm;
            self.dirty = true;
        }
    }
}

/// Request from a ribbon button, canvas context menu, or panel to open the outline corner dialog.
#[derive(Clone, Debug)]
pub(super) struct OpenRequest {
    pub(super) source: ViewInput,
    pub(super) drawing: Uuid,
    pub(super) style: CornerStyle,
    /// `None` selects the whole outline; `Some(indices)` pre-selects specific corners.
    pub(super) corners: Option<Vec<usize>>,
}

/// Borrowed live preview geometry rendered on the active PCB canvas while the dialog is open.
pub(super) struct CanvasPreview<'a> {
    pub(super) after: &'a [Point],
    pub(super) after_arcs: &'a [DrawingArc],
    pub(super) selected_points: Vec<Point>,
}

/// Successful engine `dry_run` preview snapshot.
#[derive(Clone, Debug)]
struct Preview {
    style: CornerStyle,
    size_nm: i64,
    corners: Vec<usize>,
    before: Vec<Point>,
    after: Vec<Point>,
    before_arcs: Vec<DrawingArc>,
    after_arcs: Vec<DrawingArc>,
}

/// Cache key determining when the engine dry-run preview needs refreshing.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewKey {
    revision: u64,
    style: CornerStyle,
    size_text: String,
    all_corners: bool,
    selected_corners: Vec<usize>,
}

/// Active outline-corner dialog state bound to one originating view and revision.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    drawing: Uuid,
    style: CornerStyle,
    unit: Unit,
    chamfer_text: String,
    fillet_text: String,
    all_corners: bool,
    selected_corners: BTreeSet<usize>,
    vertex_points: Vec<Point>,
    original_arcs: Vec<DrawingArc>,
    eligible: BTreeSet<usize>,
    closed: bool,
    focused: bool,
    preview_key: Option<PreviewKey>,
    preview: Result<Preview, String>,
    error: Option<String>,
}

impl Edit {
    /// Active corner treatment style in the open dialog.
    pub(super) fn style(&self) -> CornerStyle {
        self.style
    }

    /// Stable automation target prefix `outline_corners:<view>`.
    fn scope(&self) -> String {
        format!("outline_corners:{}", self.source.view().0)
    }

    /// Window title of the dialog for its active style, also reported by `editor.inspect`.
    pub(crate) fn title(&self) -> &'static str {
        match self.style {
            CornerStyle::Chamfer => "Chamfer Outline Corners",
            CornerStyle::Fillet => "Fillet Outline Corners",
        }
    }

    /// The dialog's Cancel target reported by `editor.inspect`.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Borrow the active size text field (chamfer distance or fillet radius).
    fn size_text(&self) -> &str {
        match self.style {
            CornerStyle::Chamfer => &self.chamfer_text,
            CornerStyle::Fillet => &self.fillet_text,
        }
    }

    /// Mutably borrow the active size text field.
    fn size_text_mut(&mut self) -> &mut String {
        match self.style {
            CornerStyle::Chamfer => &mut self.chamfer_text,
            CornerStyle::Fillet => &mut self.fillet_text,
        }
    }

    /// Whether Apply may commit the current previewed corner edit.
    fn can_apply(&self) -> bool {
        self.preview.as_ref().is_ok_and(|preview| preview.before != preview.after || preview.before_arcs != preview.after_arcs)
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
        Some(CanvasPreview { after: &preview.after, after_arcs: &preview.after_arcs, selected_points })
    }
}

/// Expand a drawing's straight and circular-arc edges into ordered model-space sample points
/// (without duplicating the closing start point when `closed` is true).
pub(super) fn sample_outline_model(points: &[Point], arcs: &[DrawingArc], closed: bool) -> Vec<Point> {
    let n = points.len();
    if n < 2 || arcs.is_empty() {
        return points.to_vec();
    }
    let edge_count = if closed { n } else { n.saturating_sub(1) };
    let mut out = Vec::with_capacity(n + arcs.len() * 16);
    for edge in 0..edge_count {
        let start = points[edge];
        let end = points[(edge + 1) % n];
        out.push(start);
        if let Ok(index) = arcs.binary_search_by_key(&edge, |arc| arc.edge) {
            let arc = &arcs[index];
            let cx = arc.center.x_nm as f64;
            let cy = arc.center.y_nm as f64;
            let radius = (start.x_nm as f64 - cx).hypot(start.y_nm as f64 - cy);
            if radius > 0.0 && radius.is_finite() {
                let start_angle = (start.y_nm as f64 - cy).atan2(start.x_nm as f64 - cx);
                let end_angle = (end.y_nm as f64 - cy).atan2(end.x_nm as f64 - cx);
                let (sweep, sign) = match arc.direction {
                    Direction::Clockwise => {
                        let s = (end_angle - start_angle).rem_euclid(TAU);
                        (if s > 0.0 { s } else { TAU }, 1.0)
                    }
                    Direction::Counterclockwise => {
                        let s = (start_angle - end_angle).rem_euclid(TAU);
                        (if s > 0.0 { s } else { TAU }, -1.0)
                    }
                };
                let steps = ((sweep / (PI / 24.0)).ceil() as usize).clamp(4, 64);
                for step in 1..steps {
                    let angle = start_angle + sign * sweep * (step as f64 / steps as f64);
                    out.push(Point { x_nm: (cx + radius * angle.cos()).round() as i64, y_nm: (cy + radius * angle.sin()).round() as i64 });
                }
            }
        }
    }
    if !closed && let Some(&last) = points.last() {
        out.push(last);
    }
    out
}

/// Sample a drawing's straight and circular-arc edges into screen-space points for 2D rendering.
pub(super) fn sample_outline_screen<F>(points: &[Point], arcs: &[DrawingArc], closed: bool, mut to_screen: F) -> Vec<Pos2>
where
    F: FnMut(Point) -> Pos2,
{
    sample_outline_model(points, arcs, closed).into_iter().map(&mut to_screen).collect()
}

/// Parse the user's distance/radius field in the captured board display unit.
fn parse_size(text: &str, unit: Unit, style: CornerStyle) -> Result<i64, String> {
    let parsed = units::parse_length(text.trim(), unit).map_err(|error| error.to_string())?;
    if !(1..=MAX_CENTER_NM).contains(&parsed) {
        let noun = match style {
            CornerStyle::Chamfer => "Distance",
            CornerStyle::Fillet => "Radius",
        };
        return Err(format!("{noun} must be greater than 0 and at most {}.", units::label(MAX_CENTER_NM, unit)));
    }
    Ok(parsed)
}

/// Choose the default drawing when the user clicks a Draw -> Corners ribbon button.
/// Prefers the single selected non-text drawing, otherwise the first closed Board Outline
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
        .find(|drawing| drawing.closed && drawing.text.is_none() && outline_layers.contains(&drawing.layer))
        .or_else(|| drawings.iter().find(|drawing| drawing.text.is_none() && outline_layers.contains(&drawing.layer)))
        .cloned()
}

/// Paint an inline vector preview showing the original outline muted, the chamfered/filleted
/// preview highlighted (with smooth circular arcs), and each corner numbered for identification.
fn paint_inline_preview(
    ui: &mut Ui,
    style: CornerStyle,
    original: &[Point],
    original_arcs: &[DrawingArc],
    closed: bool,
    preview: Option<&Preview>,
    chosen: &BTreeSet<usize>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), PREVIEW_HEIGHT), Sense::hover());
    let image_label = match style {
        CornerStyle::Chamfer => "Chamfer preview",
        CornerStyle::Fillet => "Fillet preview",
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, image_label));
    let tokens = pcbcraft_chrome::Tokens::get();
    let painter = ui.painter_at(rect);
    painter.rect(rect, 4.0, tokens.canvas, Stroke::new(1.0, tokens.border), egui::StrokeKind::Inside);

    let orig_samples = sample_outline_model(original, original_arcs, closed);
    let after_samples = preview.map(|plan| sample_outline_model(&plan.after, &plan.after_arcs, true));
    let all_points = orig_samples.iter().chain(after_samples.iter().flat_map(|pts| pts.iter()));
    let (mut min_x, mut max_x) = (i64::MAX, i64::MIN);
    let (mut min_y, mut max_y) = (i64::MAX, i64::MIN);
    for point in all_points {
        min_x = min_x.min(point.x_nm);
        max_x = max_x.max(point.x_nm);
        min_y = min_y.min(point.y_nm);
        max_y = max_y.max(point.y_nm);
    }
    if min_x > max_x || min_y > max_y {
        return;
    }

    let pad = 22.0;
    let inner = rect.shrink(pad);
    let span_x = ((max_x - min_x) as f64).max(1.0);
    let span_y = ((max_y - min_y) as f64).max(1.0);
    let scale = (f64::from(inner.width()) / span_x).min(f64::from(inner.height()) / span_y);
    let used_w = (span_x * scale) as f32;
    let used_h = (span_y * scale) as f32;
    let origin = Pos2::new(inner.left() + (inner.width() - used_w) * 0.5, inner.top() + (inner.height() - used_h) * 0.5);
    let to_screen = |point: Point| -> Pos2 {
        Pos2::new(origin.x + ((point.x_nm - min_x) as f64 * scale) as f32, origin.y + ((point.y_nm - min_y) as f64 * scale) as f32)
    };

    // Draw original outline muted.
    if orig_samples.len() >= 2 {
        let mut pts: Vec<Pos2> = orig_samples.iter().copied().map(to_screen).collect();
        if closed && let Some(&first) = pts.first() {
            pts.push(first);
        }
        let muted = tokens.text_dim.gamma_multiply(0.75);
        painter.add(Shape::line(pts, Stroke::new(1.5, muted)));
    }

    // Draw updated preview highlighted (including any circular fillet arcs).
    if let Some(samples) = &after_samples
        && samples.len() >= 2
    {
        let mut pts: Vec<Pos2> = samples.iter().copied().map(to_screen).collect();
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

/// Paint the live chamfer/fillet preview directly onto the PCB canvas.
pub(super) fn paint_canvas_preview(painter: &egui::Painter, rect: Rect, camera: &crate::canvas_camera::Camera, preview: &CanvasPreview<'_>) {
    if preview.after.len() < 2 {
        return;
    }
    let tokens = pcbcraft_chrome::Tokens::get();
    let mut screen = sample_outline_screen(preview.after, preview.after_arcs, true, |point| camera.screen(point, rect));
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
    /// Open the outline-corner dialog for `request`, pre-filled with the remembered distance and
    /// radius in the current board display units.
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
        let Some(drawing) = view.drawings().into_iter().find(|item| item.id == request.drawing && item.text.is_none()) else {
            return;
        };
        let eligible: BTreeSet<usize> = eligible_corners(&drawing).into_iter().collect();
        let (all_corners, selected_corners) = match request.corners {
            Some(list) if !list.is_empty() => (false, list.into_iter().collect()),
            _ => (true, eligible.clone()),
        };
        let unit = self.preferences.units;
        let chamfer_text = units::edit_label(self.outline_corner_memory.chamfer_distance_nm(), unit);
        let fillet_text = units::edit_label(self.outline_corner_memory.fillet_radius_nm(), unit);
        self.dialog = Dialog::OutlineCorners(Box::new(Edit {
            source: request.source,
            drawing: drawing.id,
            style: request.style,
            unit,
            chamfer_text,
            fillet_text,
            all_corners,
            selected_corners,
            vertex_points: drawing.points,
            original_arcs: drawing.arcs,
            eligible,
            closed: drawing.closed,
            focused: false,
            preview_key: None,
            preview: Err(String::new()),
            error: None,
        }));
    }

    /// Refresh the live engine preview (`dry_run: true`) whenever the style, size, or corner
    /// selection changes. Never mutates the project or history. Returns `true` when refreshed.
    fn refresh_outline_corners_preview(&mut self, edit: &mut Edit) -> bool {
        let key = PreviewKey {
            revision: self.session.revision(),
            style: edit.style,
            size_text: edit.size_text().to_owned(),
            all_corners: edit.all_corners,
            selected_corners: edit.selected_corners.iter().copied().collect(),
        };
        if edit.preview_key.as_ref() == Some(&key) {
            return false;
        }
        edit.preview_key = Some(key);
        edit.error = None;
        let size_nm = match parse_size(edit.size_text(), edit.unit, edit.style) {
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
                let before_arcs = serde_json::from_value::<Vec<DrawingArc>>(block["before_arcs"].clone()).unwrap_or_default();
                let after_arcs = serde_json::from_value::<Vec<DrawingArc>>(block["after_arcs"].clone()).unwrap_or_default();
                Ok(Preview { style: edit.style, size_nm, corners, before, after, before_arcs, after_arcs })
            }
            Err(error) => Err(error.to_string()),
        };
        true
    }

    /// Render the outline-corner dialog (Chamfer / Fillet), run live preview, and commit through
    /// the shared engine command.
    pub(super) fn outline_corners_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source));
        let scope = edit.scope();
        let title = edit.title();
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog_width(ctx, "outline_corners_dialog", title, 460.0, |ui| {
            ui.horizontal(|ui| {
                ui.label("Style");
                let chamfer = ui.selectable_value(&mut edit.style, CornerStyle::Chamfer, "Chamfer");
                automation::publish(ui, &chamfer, format!("{scope}:style:chamfer"));
                let fillet = ui.selectable_value(&mut edit.style, CornerStyle::Fillet, "Fillet");
                automation::publish(ui, &fillet, format!("{scope}:style:fillet"));
            });
            ui.add_space(4.0);

            let subtitle = match edit.style {
                CornerStyle::Chamfer => "Replace selected corners with a straight cut along both adjoining edges.",
                CornerStyle::Fillet => "Replace selected corners with a circular arc tangent to both adjoining edges.",
            };
            ui.label(shell::dim(subtitle));
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                let (field_label, a11y_label, default_nm) = match edit.style {
                    CornerStyle::Chamfer => (format!("Distance ({})", edit.unit.symbol()), "Chamfer distance", DEFAULT_CHAMFER_NM),
                    CornerStyle::Fillet => (format!("Radius ({})", edit.unit.symbol()), "Fillet radius", DEFAULT_FILLET_NM),
                };
                let unit = edit.unit;
                ui.label(field_label);
                let response =
                    ui.add(egui::TextEdit::singleline(edit.size_text_mut()).desired_width(140.0).hint_text(units::edit_label(default_nm, unit)));
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, a11y_label));
                automation::publish(ui, &response, format!("{scope}:distance"));
                if !edit.focused {
                    response.request_focus();
                    edit.focused = true;
                }
                if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    submit = true;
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
                        let box_response = ui.checkbox(&mut checked, text);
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

            if current && self.refresh_outline_corners_preview(&mut edit) {
                ui.ctx().request_repaint();
            }

            ui.add_space(8.0);
            let preview_ref = edit.preview.as_ref().ok();
            let chosen: BTreeSet<usize> = if edit.all_corners { edit.eligible.clone() } else { edit.selected_corners.clone() };
            paint_inline_preview(ui, edit.style, &edit.vertex_points, &edit.original_arcs, edit.closed, preview_ref, &chosen);

            if let Ok(plan) = &edit.preview {
                let count = plan.corners.len();
                let word = if count == 1 { "corner" } else { "corners" };
                let summary = match plan.style {
                    CornerStyle::Chamfer => format!(
                        "Preview: chamfering {count} {word} by {} ({} → {} vertices).",
                        units::label(plan.size_nm, edit.unit),
                        plan.before.len(),
                        plan.after.len()
                    ),
                    CornerStyle::Fillet => {
                        let arc_count = plan.after_arcs.len();
                        let arc_word = if arc_count == 1 { "arc" } else { "arcs" };
                        format!(
                            "Preview: filleting {count} {word} with radius {} ({} → {} vertices, {arc_count} {arc_word}).",
                            units::label(plan.size_nm, edit.unit),
                            plan.before.len(),
                            plan.after.len()
                        )
                    }
                };
                ui.label(shell::dim(summary));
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

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                submit |= controls::named_button(ui, current && edit.can_apply(), "Apply", format!("{scope}:ok")).clicked();
                cancel = controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });

        if !cancel && !closing && submit && current && edit.can_apply() {
            if let Ok(plan) = &edit.preview {
                let style = edit.style;
                let size_nm = plan.size_nm;
                let drawing = edit.drawing;
                let params = edit.command_params(size_nm, false);
                match self.session.execute(EDIT_OUTLINE_CORNERS, &params) {
                    Ok(_) => {
                        self.outline_corner_memory.remember(style, size_nm);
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
