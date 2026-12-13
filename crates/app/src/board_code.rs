//! The QR code form, shared by the placement dialog and Properties. Both submit the ordinary
//! drawing commands; the squares shown here are the ones the engine prints.

use crate::{Dialog, PcbApp, ViewInput, dialog_target};
use egui::{Color32, Mesh, Pos2, Rect, Shape, Ui};
use pcbcraft_chrome::{
    controls, properties, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    board::{
        drawing::Drawing,
        drawing::code::{Code, ErrorCorrection, MAX_CONTENT_BYTES, QUIET_MODULES, Rect as Square, Symbology},
        setup::{LayerPurpose, Side},
        view::BoardView,
    },
    schematic::Point,
};
use serde_json::json;

/// Squares a typical silkscreen process prints cleanly and a phone reads without effort.
const DEFAULT_MODULE_NM: i64 = 400_000;
const ORIGIN: Point = Point { x_nm: 0, y_nm: 0 };

/// Editable settings of one code, kept as typed until they are applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Draft {
    content: String,
    module: String,
    correction: String,
    rotation_deg: u16,
    mirrored: bool,
    inverted: bool,
}

impl Draft {
    /// The settings of an existing code, with its square size in the display unit.
    pub(super) fn from_code(code: &Code, unit: Unit) -> Self {
        let correction = match code.error_correction {
            ErrorCorrection::Low => "low",
            ErrorCorrection::Medium => "medium",
            ErrorCorrection::Quartile => "quartile",
            ErrorCorrection::High => "high",
        };
        Self {
            content: code.content.clone(),
            module: units::edit_label(code.module_nm, unit),
            correction: correction.into(),
            rotation_deg: code.rotation_deg,
            mirrored: code.mirrored,
            inverted: code.inverted,
        }
    }

    /// The validated settings, or the reason they cannot be applied.
    pub(super) fn code(&self, unit: Unit) -> Result<Code, String> {
        let code = Code {
            symbology: Symbology::Qr,
            content: self.content.clone(),
            error_correction: match self.correction.as_str() {
                "low" => ErrorCorrection::Low,
                "quartile" => ErrorCorrection::Quartile,
                "high" => ErrorCorrection::High,
                _ => ErrorCorrection::Medium,
            },
            module_nm: units::parse_length(self.module.trim(), unit).map_err(|error| error.to_string())?,
            rotation_deg: self.rotation_deg,
            mirrored: self.mirrored,
            inverted: self.inverted,
        };
        code.validate().map(|()| code)
    }
}

/// Show the settings and, below them, the printed size or the reason they cannot be applied.
/// `centre` is where a placed code stands, so the size and text shown are the ones printed there,
/// and `scope` names the live targets of this copy of the form. Returns the code when it is valid.
pub(super) fn form(ui: &mut Ui, draft: &mut Draft, view: BoardView<'_>, centre: Option<Point>, unit: Unit, scope: &str) -> Option<Code> {
    properties::named_text_area(ui, "Text", &mut draft.content, format!("{scope}:text"), 2, MAX_CONTENT_BYTES);
    properties::named_text(ui, "Square", &mut draft.module, format!("{scope}:square"));
    let levels = [("low", "7%"), ("medium", "15%"), ("quartile", "25%"), ("high", "30%")].map(|(key, label)| (key, label.to_owned()));
    let id = ui.scope_id().with((scope, "correction"));
    properties::named_choice(ui, "Recovery", id, &mut draft.correction, &levels, &format!("{scope}:recovery"))
        .on_hover_text("How much of the code may be damaged and still be read. More recovery needs more squares.");
    controls::named_checkbox(ui, &mut draft.inverted, "Light ink on a dark board", format!("{scope}:inverted"))
        .on_hover_text("Prints the background, so the squares that must be dark stay bare board.");
    match draft.code(unit) {
        Ok(code) => {
            let shown = view.resolved_code(&code, centre);
            if let Some(area) = shown.bounds(ORIGIN) {
                let side = area.max.x_nm - area.min.x_nm;
                let size = |length| units::label(length, unit);
                ui.label(shell::dim(format!("{} wide, {} with its clear margin", size(side - 2 * QUIET_MODULES * shown.module_nm), size(side))));
            }
            if shown.content != code.content {
                ui.label(shell::dim(format!("Reads: {}", shown.content)));
            }
            Some(code)
        }
        Err(error) => {
            ui.label(shell::error(error));
            None
        }
    }
}

/// Edit a placed code in Properties. The typed settings stay in this form until Apply submits
/// them, and a board change made elsewhere starts it afresh. Returns the edit to run.
pub(super) fn properties_form(
    ui: &mut Ui,
    view: BoardView<'_>,
    drawing: &Drawing,
    saved: &Code,
    unit: Unit,
    revision: u64,
) -> Option<(&'static str, serde_json::Value)> {
    let key = ui.scope_id().with(("board_code", drawing.id, revision, unit.symbol()));
    let mut draft = ui.data_mut(|data| data.get_temp::<Draft>(key)).unwrap_or_else(|| Draft::from_code(saved, unit));
    let code = form(ui, &mut draft, view, drawing.points.first().copied(), unit, "board_code_properties");
    properties::named_rotation(ui, &mut draft.rotation_deg, "board_code_properties:rotation");
    let rotation_deg = draft.rotation_deg;
    ui.data_mut(|data| data.insert_temp(key, draft));
    let code = code.map(|code| Code { rotation_deg, ..code }).filter(|code| code != saved);
    let apply = controls::named_button(ui, code.is_some(), "Apply", "board_code_properties:apply").clicked();
    code.filter(|_| apply)
        .map(|code| (pcbcraft_engine::SET_DRAWING, json!({"drawing":drawing.id,"points":drawing.points,"closed":false,"code":code})))
}

/// Paint the printed squares. `ink` is relative to the code's centre and `screen` projects it.
pub(super) fn paint(painter: &egui::Painter, ink: &[Square], color: Color32, screen: impl Fn(Point) -> Pos2) {
    let mut mesh = Mesh::default();
    mesh.reserve_triangles(2 * ink.len());
    mesh.reserve_vertices(4 * ink.len());
    for square in ink {
        mesh.add_colored_rect(Rect::from_two_pos(screen(square.min), screen(square.max)), color);
    }
    painter.add(Shape::mesh(mesh));
}

/// A code waiting for the click that places it, bound to the view state it was prepared for.
#[derive(Clone, Debug)]
pub(super) struct Placement {
    pub(super) source: ViewInput,
    pub(super) layer: uuid::Uuid,
    pub(super) code: Code,
}

/// The open New QR Code dialog.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    layer: String,
    draft: Draft,
    unit: Unit,
}

/// The front and back silkscreen layers a code can be placed on, as (ID, name, on the back).
fn layers(view: BoardView<'_>) -> Vec<(String, String, bool)> {
    view.layers()
        .into_iter()
        .filter(|layer| layer.purpose == LayerPurpose::Silkscreen)
        .filter_map(|layer| layer.side.map(|side| (layer.id.to_string(), layer.name, side == Side::Back)))
        .collect()
}

/// Whether the board has a silkscreen layer to place a code on.
pub(super) fn available(view: BoardView<'_>) -> bool {
    !layers(view).is_empty()
}

impl PcbApp {
    /// Open the form for a new code. The active layer is preselected when it is silkscreen.
    pub(super) fn begin_code(&mut self) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        let board = &self.views.active.board;
        let Some(view) = self.session.project().and_then(|project| project.board_view(board.target?)) else { return };
        let layers = layers(view);
        let active = layers.iter().find(|(id, ..)| board.active_layer.as_ref() == Some(id));
        let Some((layer, ..)) = active.or_else(|| layers.iter().find(|(.., back)| !back)).or(layers.first()) else { return };
        let unit = self.preferences.units;
        self.dialog = Dialog::Code(Box::new(Edit {
            source,
            layer: layer.clone(),
            draft: Draft {
                content: String::new(),
                module: units::edit_label(DEFAULT_MODULE_NM, unit),
                correction: "medium".into(),
                rotation_deg: 0,
                mirrored: false,
                inverted: true,
            },
            unit,
        }));
        self.views.active.cancel_gesture();
        self.message = None;
    }

    /// Show the New QR Code form. Place hands the code to the canvas, where a click adds it.
    pub(super) fn code_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source));
        let Some(project) = self.session.snapshot() else { return };
        let target = self.views.view(edit.source.view()).and_then(|view| view.board.target);
        let Some(view) = target.and_then(|target| project.board_view(target)) else { return };
        let layers = layers(view);
        let (mut place, mut cancel, mut ready) = (false, false, None);
        let closing = shell::dialog_width(ctx, "board_code", "New QR Code", 420.0, |ui| {
            let options: Vec<_> = layers.iter().map(|(id, name, _)| (id.as_str(), name.clone())).collect();
            let id = ui.scope_id().with("layer");
            properties::named_choice(ui, "Layer", id, &mut edit.layer, &options, "board_code:layer");
            ready = form(ui, &mut edit.draft, view, None, edit.unit, "board_code");
            if let Some(code) = &ready {
                let shown = view.resolved_code(code, None);
                let ink = shown.ink(ORIGIN);
                properties::preview(ui, |painter, rect| {
                    let side = shown.bounds(ORIGIN).map_or(1, |area| area.max.x_nm - area.min.x_nm);
                    let scale = rect.width().min(rect.height()) / side as f32;
                    let color = pcbcraft_chrome::canvas_scheme::active().text;
                    paint(painter, &ink, color, |at| rect.center() + egui::vec2(at.x_nm as f32, at.y_nm as f32) * scale);
                });
            }
            if !current {
                ui.label(shell::error("The board changed. Cancel and open this form again."));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                place = controls::named_button(ui, current && ready.is_some(), "Place", "board_code:place").clicked();
                cancel = controls::named_button(ui, true, "Cancel", dialog_target!("board_code", "cancel")).clicked();
            });
        });
        let chosen = layers.iter().find(|(id, ..)| *id == edit.layer).and_then(|(id, _, back)| Some((id.parse().ok()?, *back)));
        if place
            && current
            && let Some(code) = ready
            && let Some((layer, mirrored)) = chosen
            && let Some(view) = self.views.view_mut(edit.source.view())
        {
            // A code placed on a hidden layer would vanish on the click that adds it.
            view.board.hidden_layers.remove(&edit.layer);
            let active = view.board.active_layer.clone();
            let source = edit.source;
            view.board.tracks.cancel();
            view.board.measure.cancel();
            view.board.dimension.cancel();
            view.board.drawing.start_code(Placement { source, layer, code: Code { mirrored, ..code } }, active);
            self.repaint_editors(ctx);
        } else if !(closing || cancel) {
            self.dialog = Dialog::Code(edit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The draft keeps every setting of an existing code, including ones the form does not show.
    #[test]
    fn a_draft_round_trips_an_existing_code() {
        let code = Code {
            symbology: Symbology::Qr,
            content: "BEGIN:VCARD\nEND:VCARD".into(),
            error_correction: ErrorCorrection::High,
            module_nm: 254_000,
            rotation_deg: 270,
            mirrored: true,
            inverted: true,
        };
        for unit in [Unit::Mm, Unit::Mil] {
            assert_eq!(Draft::from_code(&code, unit).code(unit).unwrap(), code);
        }
        let empty = Draft { content: String::new(), ..Draft::from_code(&code, Unit::Mm) };
        empty.code(Unit::Mm).unwrap_err();
    }
}
