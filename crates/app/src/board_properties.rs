//! Board-owned Properties windows keep draft geometry separate from the live project.

use crate::{Dialog, PcbApp, board_canvas::PropertiesTarget, editor_view::ViewInput, pad_properties};
use egui::{Context, Pos2, Stroke, Ui, Vec2};
use pcbcraft_chrome::{Tokens, board, controls, properties, shell, units::Unit};
use pcbcraft_engine::{
    board::{
        definition::RectPad,
        view::{BoardTarget, CopperLayers, FootprintView, PadLand},
    },
    schematic::Point,
};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pose {
    position: Point,
    rotation: u16,
    bottom: bool,
}

/// An origin-bound modal edits one footprint or pad, and publishes a single command on Apply.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    board: BoardTarget,
    footprint: String,
    fields: Fields,
    error: Option<String>,
}

#[derive(Debug)]
enum Fields {
    Footprint { original: Pose, pose: Pose },
    Pad { original: Box<RectPad>, default: Box<RectPad>, pad: Box<RectPad>, overridden: bool },
}

impl Edit {
    /// The live target prefix of this form's controls: `footprint_properties:<view>:<footprint>`,
    /// or `pad_properties:<view>:<footprint>:<pad>` for a pad.
    fn handle(&self) -> String {
        let view = self.source.view().0;
        match &self.fields {
            Fields::Footprint { .. } => format!("footprint_properties:{view}:{}", self.footprint),
            Fields::Pad { pad, .. } => format!("pad_properties:{view}:{}:{}", self.footprint, pad.number),
        }
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.handle())
    }

    /// Name the modal after the originally addressed object kind.
    fn title(&self) -> &'static str {
        match self.fields {
            Fields::Footprint { .. } => "Footprint Properties",
            Fields::Pad { .. } => "Pad Properties",
        }
    }

    /// Prepare only a changed draft, retaining the captured board and revision.
    fn edit(&self) -> Option<(&'static str, Value)> {
        let board = self.board.board;
        let expected_revision = self.source.revision;
        let footprint = &self.footprint;
        match &self.fields {
            Fields::Footprint { original, pose } if original != pose => Some((
                pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
                json!({"board":board,"expected_revision":expected_revision,"footprint":footprint,
                    "x_nm":pose.position.x_nm,"y_nm":pose.position.y_nm,"rotation":pose.rotation,"side":if pose.bottom {"back"} else {"front"}}),
            )),
            Fields::Pad { original, default, pad, .. } if !default.castellated && !pad.castellated && original != pad => Some((
                pcbcraft_engine::board::padstack::SET_PAD_PROPERTIES,
                json!({"board":board,"expected_revision":expected_revision,"footprint":footprint,"pad":pad.number,"properties":pad}),
            )),
            _ => None,
        }
    }
}

impl PcbApp {
    /// Capture the selected physical object while keeping the contextual panel's arrangement.
    pub(super) fn open_board_properties(&mut self, target: PropertiesTarget) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(board) = self.views.active.board.target.and_then(|target| self.session.project()?.board_view(target)) else { return };
        let (footprint, fields) = match target {
            PropertiesTarget::Footprint(id) => {
                let Some(item) = board.footprint(&id) else { return };
                let pose = Pose { position: item.position, rotation: item.rotation, bottom: item.bottom };
                (id, Fields::Footprint { original: pose, pose })
            }
            PropertiesTarget::Pad(address) => {
                let data = address.inspect();
                let Some((footprint, number)) = data["footprint"].as_str().zip(data["pad"].as_str()) else { return };
                let Some(pad) = board.pad_properties(footprint, number) else { return };
                (
                    footprint.to_owned(),
                    Fields::Pad {
                        original: Box::new(pad.effective.clone()),
                        default: Box::new(pad.default.clone()),
                        pad: Box::new(pad.effective.clone()),
                        overridden: pad.overridden,
                    },
                )
            }
        };
        self.dialog = Dialog::BoardProperties(Box::new(Edit { source, board: board.target, footprint, fields, error: None }));
    }

    /// Paint the draft in its originating window. Invalid or stale edits stay in the modal.
    pub(super) fn board_properties_dialog(&mut self, ctx: &Context, mut edit: Box<Edit>) {
        let Some(view) = self.views.view(edit.source.view()) else { return };
        let Some(project) = self.session.snapshot() else { return };
        let Some(board) = project.board_view(edit.board) else { return };
        let Some(footprint) = board.footprint(&edit.footprint) else { return };
        let current = view.accepts(edit.source, &self.session);
        let castellated = matches!(&edit.fields, Fields::Pad { default, pad, .. } if default.castellated || pad.castellated);
        let can_edit =
            current && !footprint.locked && !castellated && !self.files.busy() && self.session.scope() == pcbcraft_engine::SessionScope::Edit;
        let unit = self.preferences.units;
        let handle = edit.handle();
        let mut apply = false;
        let mut cancel = false;
        let mut edit_library = false;
        let mut edit_model = false;
        let placed = crate::library_editors::placed::Placed::Footprint(edit.footprint.clone());
        let library_refusal = if !current {
            Some("The board changed. Reopen Properties first.".to_owned())
        } else if edit.edit().is_some() {
            Some("Apply or cancel the pending change first.".to_owned())
        } else if matches!(edit.fields, Fields::Footprint { .. }) {
            self.library_access().footprint(board, &edit.footprint).err()
        } else {
            None
        };
        let closing = shell::form_dialog_width(
            ctx,
            "board_object_properties",
            edit.title(),
            740.,
            &mut edit,
            |ui, edit| {
                properties::identity(ui, &footprint.reference, &footprint.definition);
                let roomy = ui.available_width() >= 550.;
                match &mut edit.fields {
                    Fields::Footprint { pose, .. } => {
                        if roomy {
                            ui.columns(2, |columns| {
                                columns[0].add_enabled_ui(can_edit, |ui| pose_fields(ui, pose, unit, &handle));
                                footprint_preview(&mut columns[1], footprint.clone(), edit.source, board.setup(), *pose);
                            });
                        } else {
                            ui.add_enabled_ui(can_edit, |ui| pose_fields(ui, pose, unit, &handle));
                            footprint_preview(ui, footprint.clone(), edit.source, board.setup(), *pose);
                        }
                        if !crate::IN_BROWSER {
                            edit_model = pcbcraft_chrome::controls::named_button(
                                ui,
                                current && edit.edit().is_none(),
                                "Edit package 3D model…",
                                format!("{handle}:package_model"),
                            )
                            .on_hover_text("Open the generic part in Parts Library. Read-only parts open as copies.")
                            .on_disabled_hover_text("Apply or cancel pending changes first.")
                            .clicked();
                        }
                        let kind = pcbcraft_engine::authoring::Kind::Footprint;
                        edit_library = crate::library_editors::placed::properties_button(ui, kind, &handle, library_refusal.as_deref());
                    }
                    Fields::Pad { original, default, pad, overridden } => {
                        ui.label(format!("Pad {} · {}", pad.number, if *overridden { "Board override" } else { "Footprint default" }));
                        let layers = pad_properties::layer_choices(board, footprint.bottom);
                        let fields = |ui: &mut Ui, pad: &mut RectPad| {
                            ui.add_enabled_ui(can_edit, |ui| {
                                let id = ui.make_persistent_id("pad_form");
                                let reset = ui.add_enabled_ui(*pad != **default, |ui| controls::button(ui, "Reset to footprint")).inner;
                                pcbcraft_chrome::automation::publish(ui, &reset, format!("{handle}:reset"));
                                if reset.clicked() {
                                    *pad = (**default).clone();
                                }
                                pad_properties::default_fields(ui, id, pad, unit, &handle);
                                pad_properties::stack_fields(ui, id.with("stack"), pad, unit, Some(&layers), Some(&handle))
                            })
                            .inner
                        };
                        if roomy {
                            ui.columns(2, |columns| {
                                let preview = fields(&mut columns[0], pad);
                                pad_preview(&mut columns[1], pad, original, preview);
                            });
                        } else {
                            let preview = fields(ui, pad);
                            pad_preview(ui, pad, original, preview);
                        }
                    }
                }
            },
            |ui, edit| {
                if !current {
                    ui.label(shell::error("The board changed. Reopen Properties to edit the current board."));
                } else if let Some(error) = &edit.error {
                    ui.label(shell::error(error));
                } else if footprint.locked {
                    ui.label(shell::dim("Footprint is locked."));
                } else if castellated {
                    ui.label(shell::dim(pad_properties::CASTELLATED_OVERRIDE_NOTICE));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let apply_button = ui.add_enabled(can_edit && edit.edit().is_some(), controls::action("Apply", true));
                    let cancel_button = ui.add(controls::action("Cancel", false));
                    pcbcraft_chrome::automation::publish(ui, &apply_button, format!("{handle}:apply"));
                    pcbcraft_chrome::automation::publish(ui, &cancel_button, format!("{handle}:cancel"));
                    apply = apply_button.clicked();
                    cancel = cancel_button.clicked();
                });
            },
        );
        if closing || cancel {
            return;
        }
        if edit_library || edit_model {
            // A field left by this very click commits after the button was drawn as enabled.
            edit.error = match edit.edit() {
                Some(_) => Some("Apply or cancel the pending change first.".into()),
                None if edit_model => self.edit_placed_package(ctx, &footprint.component).err(),
                None => self.request_placed_library_item(ctx, edit.source.view(), placed).err(),
            };
            if edit.error.is_none() {
                return;
            }
        }
        if apply && let Some((command, params)) = edit.edit() {
            self.run(command, &params);
            edit.error = self.message.take();
            if edit.error.is_none() {
                return;
            }
        }
        self.dialog = Dialog::BoardProperties(edit);
    }
}

/// Update only the staged footprint pose until the modal publishes it.
fn pose_fields(ui: &mut Ui, pose: &mut Pose, unit: Unit, handle: &str) {
    let limit = pcbcraft_engine::schematic::MAX_CENTER_NM;
    let x = pad_properties::length_in_range(ui, "X", &mut pose.position.x_nm, unit, -limit..=limit);
    let y = pad_properties::length_in_range(ui, "Y", &mut pose.position.y_nm, unit, -limit..=limit);
    pcbcraft_chrome::automation::publish(ui, &x, format!("{handle}:x"));
    pcbcraft_chrome::automation::publish(ui, &y, format!("{handle}:y"));
    let rotation = properties::field(ui, "Rotation", |ui| ui.add(egui::DragValue::new(&mut pose.rotation).range(0..=359).suffix("°")));
    rotation.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, "Footprint rotation"));
    let mut side = if pose.bottom { "bottom" } else { "top" }.to_owned();
    pcbcraft_chrome::automation::publish(ui, &rotation, format!("{handle}:rotation"));
    properties::named_choice(ui, "Side", "side", &mut side, &[("top", "Top".into()), ("bottom", "Bottom".into())], &format!("{handle}:side"));
    pose.bottom = side == "bottom";
}

/// Fit a plan view inside its preview area using the same scale on both axes.
struct Preview {
    painter: egui::Painter,
    origin: Point,
    center: Pos2,
    scale: f32,
}

impl Preview {
    /// Reserve a themed 2D canvas with axes through the physical reference point.
    fn new(ui: &mut Ui, origin: Point, points: impl Iterator<Item = Point>, min_radius: i64) -> Self {
        let (response, painter) = ui.allocate_painter(Vec2::new(ui.available_width(), 300.), egui::Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Pane, true, "2D preview"));
        let rect = response.rect;
        let center = rect.center();
        let radius =
            points.fold(min_radius.max(1), |radius, point| radius.max((point.x_nm - origin.x_nm).abs()).max((point.y_nm - origin.y_nm).abs()));
        let scale = rect.width().min(rect.height()) * 0.40 / radius as f32;
        board::canvas(&painter, rect, center, 0.5, 0, pcbcraft_chrome::grid::Style::Lines);
        let axis = Stroke::new(1., pcbcraft_chrome::canvas_scheme::active().text.gamma_multiply(0.35));
        painter.hline(rect.x_range(), center.y, axis);
        painter.vline(center.x, rect.y_range(), axis);
        Self { painter: painter.with_clip_rect(rect), origin, center, scale }
    }

    /// Map board nanometers into the preview without changing the saved orientation.
    fn point(&self, point: Point) -> Pos2 {
        self.center + egui::vec2((point.x_nm - self.origin.x_nm) as f32, (point.y_nm - self.origin.y_nm) as f32) * self.scale
    }

    /// Tessellate draft copper and apertures through the existing PCB pad renderer.
    fn pad_drawing(&self, land: PadLand) -> board::PadDrawing {
        let contour =
            crate::board_canvas::pad_ink(&land.shape, land.analytic_material(), land.corner_radius_nm, self.scale, |point| self.point(point));
        board::PadDrawing {
            number: String::new(),
            center: self.point(land.center),
            copper: Some(land.corners.map(|point| self.point(point))),
            color: None,
            contour,
            drill_radius: None,
            plated_slot: None,
            through_hole: false,
            net: None,
        }
    }

    /// Draw the physical opening with the same scale as its surrounding copper, in the scheme's
    /// plated or non-plated hole colour as `plated` says.
    fn opening(&self, center: Point, diameter: i64, plated: bool) {
        if diameter > 0 {
            self.painter.circle(
                self.point(center),
                diameter as f32 * self.scale / 2.,
                hole_color(plated),
                Stroke::new(1., pcbcraft_chrome::canvas_scheme::active().text),
            );
        }
    }

    /// Draw a slot using its physical cap centers and finished width, in the scheme's plated or
    /// non-plated hole colour as `plated` says.
    fn slot(&self, slot: pcbcraft_engine::board::slot::ResolvedPlatedSlot, plated: bool) {
        let [a, b] = slot.cap_centres();
        let a = self.point(a);
        let b = self.point(b);
        let width = slot.width_nm() as f32 * self.scale;
        let color = hole_color(plated);
        self.painter.line_segment([a, b], Stroke::new(width, color));
        for center in [a, b] {
            self.painter.circle_filled(center, width / 2., color);
        }
    }
}

/// The active canvas scheme's fill for a plated opening (pad drill or plated slot) or a
/// non-plated one (mounting hole or mechanical slot).
fn hole_color(plated: bool) -> egui::Color32 {
    let scheme = pcbcraft_chrome::canvas_scheme::active();
    if plated { scheme.plated_hole } else { scheme.non_plated_hole }
}

/// Paint the chosen copper layer and opening as the pad draft changes.
fn pad_preview(ui: &mut Ui, pad: &RectPad, original: &RectPad, draft: pad_properties::StackPreview) {
    let local = |point| point;
    let land = draft.land.and_then(|land| land.place(pad.center, &local));
    let aperture = draft.opening.and_then(|opening| opening.place(pad.center, &local));
    let slot = pad.plated_slot.and_then(|slot| slot.resolve(pad.center, 0, false));
    let radius = original.width_nm.max(original.height_nm).max(slot.map_or(0, |slot| slot.width_nm())).max(pad.drill_nm.unwrap_or(0)) / 2;
    let points = land.iter().chain(aperture.iter()).flat_map(PadLand::bounds_points).chain(slot.into_iter().flat_map(|slot| slot.cap_centres()));
    let preview = Preview::new(ui, pad.center, points, radius);
    let tokens = Tokens::get();
    if let Some(land) = land {
        board::paint_pad_copper(&preview.painter, &preview.pad_drawing(land), tokens.accent);
    }
    if let Some(diameter) = pad.drill_nm {
        preview.opening(pad.center, diameter, true);
    }
    if let Some(slot) = slot {
        preview.slot(slot, true);
    }
    if let Some(aperture) = aperture {
        preview.painter.add(board::pad_outline(&preview.pad_drawing(aperture), Stroke::new(1.5, pcbcraft_chrome::canvas_scheme::active().text)));
    }
}

/// Bound a finished hole, including the full radius around an off-center drill or slot cap.
fn hole_bounds(center: Point, diameter: i64) -> [Point; 2] {
    let radius = (diameter + 1) / 2;
    [-radius, radius].map(|offset| Point { x_nm: center.x_nm + offset, y_nm: center.y_nm + offset })
}

/// Paint the footprint's draft transform using projected lands and technical graphics.
fn footprint_preview(
    ui: &mut Ui,
    mut footprint: FootprintView<'_>,
    source: ViewInput,
    setup: Option<&pcbcraft_engine::board::setup::BoardSetup>,
    pose: Pose,
) {
    crate::board_canvas::preview_footprint(&mut footprint, source, setup, pose.position, pose.rotation, pose.bottom);
    let points = footprint
        .pads
        .iter()
        .flat_map(|pad| {
            let drill = hole_bounds(pad.center, pad.drill_nm.unwrap_or(0));
            let slot =
                pad.plated_slot.into_iter().flat_map(|slot| slot.cap_centres().into_iter().flat_map(move |cap| hole_bounds(cap, slot.width_nm())));
            pad.copper_lands().flat_map(|land| land.bounds_points()).chain(drill).chain(slot)
        })
        .chain(footprint.non_plated_holes.iter().flat_map(|hole| hole_bounds(hole.center, hole.diameter_nm)))
        .chain(footprint.mechanical_slots.iter().flat_map(|slot| slot.extents()))
        .chain(footprint.graphics.iter().flat_map(|graphic| graphic.points.iter().copied()));
    let preview = Preview::new(ui, pose.position, points, 1);
    let tokens = Tokens::get();
    for graphic in &footprint.graphics {
        let points = graphic.points.iter().map(|&point| preview.point(point)).collect();
        let stroke = Stroke::new(1., pcbcraft_chrome::canvas_scheme::active().text);
        preview.painter.add(if graphic.closed { egui::Shape::closed_line(points, stroke) } else { egui::Shape::line(points, stroke) });
    }
    for pad in &footprint.pads {
        let land = match &pad.copper_layers {
            Some(CopperLayers::Resolved { layers, .. }) => {
                let layer = if pose.bottom && pad.through_hole { layers.last() } else { layers.first() };
                layer.and_then(|&layer| pad.copper_land_on(layer))
            }
            _ => pad.default_copper_land(),
        };
        if let Some(land) = land {
            board::paint_pad_copper(&preview.painter, &preview.pad_drawing(land), tokens.accent);
        }
        if let Some(diameter) = pad.drill_nm {
            preview.opening(pad.center, diameter, true);
        }
        if let Some(slot) = pad.plated_slot {
            preview.slot(slot, true);
        }
    }
    for hole in &footprint.non_plated_holes {
        preview.opening(hole.center, hole.diameter_nm, false);
    }
    for &slot in &footprint.mechanical_slots {
        preview.slot(slot, false);
    }
}

#[cfg(test)]
mod tests {
    use super::hole_color;
    use pcbcraft_chrome::canvas_scheme;

    /// Pad drills and plated slots take the scheme's plated hole colour; mounting holes and
    /// mechanical slots take its non-plated one, even when a scheme sets them apart.
    #[test]
    fn previews_colour_plated_and_non_plated_openings_apart() {
        let mut scheme = canvas_scheme::classic().clone();
        scheme.plated_hole = egui::Color32::from_rgb(0x10, 0x20, 0x30);
        scheme.non_plated_hole = egui::Color32::from_rgb(0x40, 0x50, 0x60);
        canvas_scheme::apply(Some(&scheme));
        assert_eq!((hole_color(true), hole_color(false)), (scheme.plated_hole, scheme.non_plated_hole));
        canvas_scheme::apply(None);
    }
}
