//! View-local input for outline dimension labels. A draft never owns accepted geometry.
use super::{layout, sketch};
use crate::{board_canvas::Interaction, board_drawing::Command, canvas_camera::Camera, editor_view::ViewInput, path_edit::Handle};
use egui::{Key, Rect, Response, Ui, vec2};
use pcbcraft_chrome::{
    automation, board, controls,
    units::{self, Unit},
};
use pcbcraft_engine::board::{
    drawing::{
        Drawing,
        dimensions::{Anchor, DimensionEdit, OutlineDimensionPlan},
    },
    view::BoardView,
};
use serde_json::{Value, json};

/// Keep the floating field within its own pane, including when panned near a border.
fn inside(rect: Rect, field: Rect) -> Rect {
    let size = field.size().min(rect.size());
    Rect::from_min_size(field.min.min(rect.max - size).max(rect.min), size)
}

#[derive(Debug, Default)]
pub(crate) struct Editor {
    picked: Option<(ViewInput, Handle)>,
    draft: Option<Box<Draft>>,
}

#[derive(Debug)]
enum Preview {
    Linear(OutlineDimensionPlan, Value),
    Shape(Drawing),
}

#[derive(Debug)]
struct Draft {
    source: ViewInput,
    drawing: uuid::Uuid,
    unit: Unit,
    field: Field,
    text: String,
    focus: bool,
    preview: Option<Result<Preview, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Field {
    Diameter,
    Length,
    Radius,
    Fillet(usize),
    Width,
    Height,
    Edge(usize),
    Coordinate(usize, bool),
}

impl Field {
    /// Use the existing logical field names so keyboard clients need no screen coordinates.
    fn names(self) -> (String, String) {
        match self {
            Self::Length => ("Outline length".into(), "length".into()),
            Self::Fillet(i) => ("Outline corner radius".into(), format!("fillet:{i}")),
            Self::Radius => ("Outline radius".into(), "radius".into()),
            Self::Diameter => ("Outline diameter".into(), "diameter".into()),
            Self::Width => ("Outline width".into(), "width".into()),
            Self::Height => ("Outline height".into(), "height".into()),
            Self::Edge(n) => (format!("Outline edge {n} length"), format!("edge:{n}")),
            Self::Coordinate(n, y) => {
                let axis = if y { "Y" } else { "X" };
                (format!("Outline corner {n} {axis}"), format!("corner:{n}:{}", axis.to_ascii_lowercase()))
            }
        }
    }
}

impl Editor {
    /// Indices are meaningful only for the drawing and revision that supplied the pick.
    pub(crate) fn pick(&mut self, source: ViewInput, handle: Handle) {
        self.picked = Some((source, handle));
    }

    /// Give Escape to the active value editor before clearing drawing selection.
    pub(crate) fn dismiss(&mut self) -> bool {
        self.draft.take().is_some()
    }

    /// Draw labels on the canvas layer so floating panels retain pointer priority.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        canvas: &Response,
        camera: &Camera,
        view: BoardView<'_>,
        drawing: &Drawing,
        unit: Unit,
        source: Option<ViewInput>,
        dragging: Option<Handle>,
        out: &mut Interaction,
    ) {
        let rect = canvas.rect;
        let p = ui.painter().with_clip_rect(rect);
        let screen = |point| camera.screen(point, rect);
        let measure = |text: &str| board::dimension_label_size(&p, text);
        self.picked = self.picked.filter(|(s, _)| Some(*s) == source);
        let handle = dragging.or_else(|| self.picked.map(|(_, h)| h));
        let edge = if let Some(Handle::Edge(i)) = handle { Some(i) } else { None };
        let rounded = pcbcraft_engine::board::drawing::dimensions::rounded_rect(drawing).is_some();
        let placed = if drawing.closed && (drawing.arcs.is_empty() || rounded) {
            layout(&drawing.points, if rounded { None } else { edge }, unit, screen, measure)
        } else {
            Default::default()
        };
        let mut targets = Vec::new();
        let mut add = |field, a, b, chip: Rect, text: String| {
            let frame = sketch::linear(a, b);
            let id = ui.scope_id().with(("dimension-position", drawing.id, field, drawing.points.len()));
            let bounds = sketch::show(ui, &p, id, frame, chip, &text, source.is_some() && self.draft.is_none());
            targets.push((field, bounds, text, Some((id, frame))));
        };
        if !drawing.closed
            && drawing.arcs.is_empty()
            && let Some(i) = if drawing.points.len() == 2 { Some(0) } else { edge }
            && let Some(&[a, b]) = drawing.points.get(i..).and_then(|rest| rest.get(..2))
        {
            let text = units::edit_label(pcbcraft_engine::board::drawing::dimensions::segment_length_nm(a, b), unit);
            let (a, b) = (screen(a), screen(b));
            let middle = a + (b - a) * 0.5;
            let normal = (b - a).normalized().rot90();
            add(
                if drawing.points.len() == 2 { Field::Length } else { Field::Edge(i) },
                a,
                b,
                Rect::from_center_size(middle + normal * 32., measure(&text)),
                text,
            );
        }
        for (field, d) in [(Field::Width, placed.width), (Field::Height, placed.height)] {
            if let Some(d) = d {
                add(field, d.a, d.b, d.chip, d.text);
            }
        }
        for label in placed.edges {
            add(Field::Edge(label.edge), label.a, label.b, label.chip, label.text);
        }
        if let Some((center, radius)) = pcbcraft_engine::board::circular_guide::drawing_geometry(drawing) {
            let text = units::edit_label((2. * radius).round() as i64, unit);
            let id = ui.scope_id().with(("outline-diameter", drawing.id));
            let c = screen(center);
            let (bounds, frame) = sketch::diameter(
                ui,
                &p,
                id,
                c,
                c.distance(screen(drawing.points[0])),
                &format!("Ø {text}"),
                source.is_some() && self.draft.is_none(),
            );
            targets.push((Field::Diameter, bounds, text, Some((id, frame))));
        }
        let bend = edge.filter(|&i| super::solver::tangent_corner(drawing, i)).and_then(|i| drawing.arcs.iter().find(|a| a.edge == i));
        if let Some(arc) = drawing.single_arc().or_else(|| bend.and_then(|a| drawing.arc_geometry(a).ok())) {
            let field = bend.map_or(Field::Radius, |a| Field::Fillet(a.edge));
            let center = screen(bend.unwrap_or(&drawing.arcs[0]).center);
            let text = units::edit_label(arc.radius().round() as i64, unit);
            let label = format!("R {text}");
            let id = ui.scope_id().with(("outline-radius", drawing.id, field));
            let start = screen(arc.start_point()) - center;
            let clockwise = (arc.direction() == pcbcraft_engine::board::arc::Direction::Clockwise) != camera.mirrored();
            let angle = if clockwise { start.angle() } else { (screen(arc.end_point()) - center).angle() };
            let radial = solidcraft_sketch::DimFrame::Radial {
                center: cad_values::Vec2::new(center.x.into(), center.y.into()),
                radius: start.length().into(),
                diameter: false,
                arc: Some((angle.into(), arc.sweep())),
            };
            let size = measure(&label);
            let initial =
                Rect::from_center_size(center + (screen(arc.midpoint()) - center).normalized() * (start.length() + size.x * 0.6 + 18.), size);
            let bounds = sketch::show(ui, &p, id, radial, initial, &label, source.is_some() && self.draft.is_none());
            targets.push((field, bounds, text, Some((id, radial))));
        }
        if drawing.closed
            && let Some(Handle::Vertex(n)) = handle
            && let Some(&point) = drawing.points.get(n)
            && rect.contains(screen(point))
        {
            let at = screen(point);
            if let Some(source) = source
                && canvas.double_clicked()
                && canvas.interact_pointer_pos().is_some_and(|pos| pos.distance(at) <= 8.)
            {
                out.outline_corners = Some(crate::board_outline_corners::OpenRequest {
                    style: pcbcraft_engine::board::drawing::CornerStyle::Chamfer,
                    source,
                    drawing: drawing.id,
                    corners: Some(vec![n]),
                });
                return;
            }
            if !drawing.arcs.is_empty() {
                self.draft = None;
                return;
            }
            let room = measure("Y  0").y + 4.;
            let mut top = if at.y + 12. + 2. * room > rect.bottom() { at.y - 12. - 2. * room } else { at.y + 12. };
            for (y, value, axis) in [(false, point.x_nm, "X"), (true, point.y_nm, "Y")] {
                let text = units::edit_label(value, unit);
                let label = format!("{axis}  {text}");
                let size = measure(&label);
                let x = if at.x + 12. + size.x > rect.right() { at.x - 12. - size.x } else { at.x + 12. };
                let chip = Rect::from_min_size(egui::pos2(x, top), size);
                let chip = inside(rect, chip);
                board::dimension_label(&p, chip.center(), &label);
                targets.push((Field::Coordinate(n, y), chip, text, None));
                top += size.y + 4.;
            }
        }
        let Some(source) = source else {
            self.draft = None;
            return;
        };
        self.draft = self.draft.take().filter(|d| d.source == source && d.drawing == drawing.id && d.unit == unit);
        let mut input = None;
        for (field, chip, text, placement) in targets {
            if !rect.intersects(chip) {
                continue;
            }
            if self.draft.as_ref().is_some_and(|d| d.field == field) {
                input = Some(chip);
                continue;
            }
            let (name, key) = field.names();
            let hit = ui
                .interact(
                    chip.intersect(rect),
                    ui.scope_id().with((source.view().0, drawing.id, field)),
                    if placement.is_some() { egui::Sense::click_and_drag() } else { egui::Sense::click() },
                )
                .on_hover_cursor(egui::CursorIcon::Grab)
                .accessible_name(format!("Edit {name}"));
            let prefix = match field {
                Field::Width | Field::Height => "outline_label",
                Field::Fillet(_) | Field::Length | Field::Radius | Field::Diameter | Field::Edge(_) | Field::Coordinate(..) => "outline_dimension",
            };
            automation::publish(ui, &hit, format!("{prefix}:{}:{}:{key}", source.view().0, drawing.id));
            if let Some((id, frame)) = placement {
                sketch::drag(ui, &hit, id, frame, chip.center());
            }
            if hit.clicked() {
                self.draft = Some(Box::new(Draft { source, drawing: drawing.id, unit, field, text, focus: true, preview: None }));
                input = Some(chip);
            }
        }
        if let (Some(chip), Some(draft)) = (input, &mut self.draft) {
            if draft.input(ui, rect, chip, view, drawing, camera, out) {
                self.draft = None;
            }
        } else {
            self.draft = None;
        }
    }
}

impl Draft {
    /// Run the same validation as the command once per changed string, never on idle redraws.
    fn validate(&self, view: BoardView<'_>, drawing: &Drawing) -> Result<Preview, String> {
        let value = units::parse_length(&self.text, self.unit).map_err(|e| e.to_string())?;
        let anchor = Anchor::Start;
        let (edit, mut params) = match self.field {
            Field::Fillet(i) => return super::solver::fillet(view, drawing, i, value).map(Preview::Shape),
            Field::Length | Field::Radius => return super::solver::resize(drawing, 0, value).map(Preview::Shape),
            Field::Edge(i) if !drawing.closed => return super::solver::resize(drawing, i, value).map(Preview::Shape),
            Field::Diameter => return super::solver::circle(view, drawing, value).map(Preview::Shape),
            Field::Width => (DimensionEdit::Width { size_nm: value, anchor }, json!({"value_nm":value})),
            Field::Height => (DimensionEdit::Height { size_nm: value, anchor }, json!({"value_nm":value})),
            Field::Edge(edge) => (DimensionEdit::EdgeLength { edge, length_nm: value, anchor }, json!({"edge":edge,"value_nm":value})),
            Field::Coordinate(vertex, y) => {
                let mut at = *drawing.points.get(vertex).ok_or("The selected corner is no longer available.")?;
                if y {
                    at.y_nm = value;
                } else {
                    at.x_nm = value;
                }
                (DimensionEdit::Corner { vertex, at }, json!({"vertex":vertex,"x_nm":at.x_nm,"y_nm":at.y_nm}))
            }
        };
        let plan = view.preview_outline_dimension(drawing.id, edit).map_err(|e| e.to_string())?;
        params["dimension"] = json!(edit.kind().as_str());
        params["drawing"] = json!(drawing.id);
        params["expected_revision"] = json!(self.source.revision);
        Ok(Preview::Linear(plan, params))
    }

    /// Replace the chip with the shared text control. Losing focus discards the draft.
    #[allow(clippy::too_many_arguments)]
    fn input(&mut self, ui: &mut Ui, rect: Rect, chip: Rect, view: BoardView<'_>, drawing: &Drawing, camera: &Camera, out: &mut Interaction) -> bool {
        let (name, key) = self.field.names();
        let bounds = inside(rect, Rect::from_center_size(chip.center(), vec2(rect.width().min(148.), 28.)));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("outline-value", self.source.view().0, self.drawing, self.field))
                .max_rect(bounds)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        let response = controls::text(&mut child, &mut self.text).accessible_name(match self.field {
            Field::Width => "Canvas width".into(),
            Field::Height => "Canvas height".into(),
            _ => name,
        });
        automation::publish(&child, &response, format!("outline_input:{}:{}:{key}", self.source.view().0, self.drawing));
        if self.focus {
            self.focus = false;
            response.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&self.text)));
            state.store(ui.ctx(), response.id);
        }
        if response.has_focus() {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: true, ..Default::default() },
                )
            });
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                response.surrender_focus();
                return true;
            }
        }
        if response.changed() {
            self.preview = Some(self.validate(view, drawing));
        }
        let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        match &self.preview {
            Some(Ok(Preview::Linear(plan, params))) if !plan.moved.is_empty() => {
                if enter {
                    out.drawing_edit = Some(Command::new(self.source, pcbcraft_engine::SET_OUTLINE_DIMENSION, params.clone()));
                }
                if !plan.arcs.is_empty() {
                    let mut preview = drawing.clone();
                    preview.points.clone_from(&plan.after);
                    preview.arcs.clone_from(&plan.arcs);
                    let stroke = egui::Stroke::new(1.5, pcbcraft_chrome::canvas_scheme::active().selection);
                    ui.painter().with_clip_rect(rect).add(egui::Shape::closed_line(
                        crate::board_outline_corners::render_points(&preview).into_iter().map(|pt| camera.screen(pt, rect)).collect(),
                        stroke,
                    ));
                } else {
                    board::drawing(
                        &ui.painter().with_clip_rect(rect),
                        plan.after.iter().map(|&point| camera.screen(point, rect)).collect(),
                        true,
                        None,
                        false,
                        true,
                        pcbcraft_chrome::canvas_scheme::active().selection,
                    );
                }
            }
            Some(Ok(Preview::Shape(next))) if next.points != drawing.points => {
                let painter = ui.painter().with_clip_rect(rect);
                let stroke = egui::Stroke::new(1.5, pcbcraft_chrome::canvas_scheme::active().selection);
                if let Some(arc) = next.single_arc() {
                    crate::board_drawing::paint_arc(&painter, &arc, camera, rect, stroke);
                } else if let Some((center, _)) = pcbcraft_engine::board::circular_guide::drawing_geometry(next) {
                    let c = camera.screen(center, rect);
                    let r = c.distance(camera.screen(next.points[0], rect));
                    painter.circle_stroke(c, r, stroke);
                } else if next.closed && !next.arcs.is_empty() {
                    painter.add(egui::Shape::closed_line(
                        crate::board_outline_corners::render_points(next).into_iter().map(|pt| camera.screen(pt, rect)).collect(),
                        stroke,
                    ));
                } else {
                    painter.add(egui::Shape::line(next.points.iter().map(|&pt| camera.screen(pt, rect)).collect(), stroke));
                }
                if enter {
                    out.drawing_edit = Some(crate::board_drawing::update_path(self.source, false, next));
                }
            }
            Some(Err(error)) => {
                if enter {
                    response.request_focus();
                }
                let at = if bounds.bottom() + 79. > rect.bottom() { bounds.left_top() - vec2(0., 79.) } else { bounds.left_bottom() + vec2(0., 3.) };
                let area = inside(rect, Rect::from_min_size(at, vec2(rect.width().min(310.), 76.)));
                let mut message = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
                egui::Frame::popup(ui.style()).show(&mut message, |ui| ui.colored_label(ui.visuals().error_fg_color, error));
            }
            _ => {}
        }
        !response.has_focus()
    }
}
