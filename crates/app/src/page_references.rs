//! Page references on the schematic canvas, beside global labels, hierarchical labels and sheet pins.
use egui::{Align2, Color32, FontId, Painter, Pos2, epaint::TextShape};
use pcbcraft_chrome::{canvas_text, theme};
use pcbcraft_engine::{
    Project,
    page_references::{References, beside_pin},
    schematic::{GRID_NM, TextAlign, WireEndpoint},
};
use std::sync::Arc;

/// Text height compared with the label it follows.
const SIZE: f32 = 0.75;

/// The references a project shows; none while they are off.
pub(super) struct Shown {
    references: Arc<References>,
    limit: u8,
    /// The canvas size of one grid step.
    step: f32,
}

impl Shown {
    /// The references of `project`, or none when it does not show them or `step`, the canvas size
    /// of one grid step, is too small for text.
    pub(super) fn of(project: &Project, step: f32) -> Option<Self> {
        let settings = project.page_reference_settings().filter(|_| step >= theme::SCHEMATIC_MIN_GRID_SPACING)?;
        Some(Self { references: project.page_references(), limit: settings.limit, step })
    }

    /// Paint the references of `end` from `at`, if it has any. `turned` text reads upward.
    pub(super) fn paint(&self, painter: &Painter, end: WireEndpoint, at: Pos2, align: TextAlign, turned: bool, color: Color32) {
        let Some(shown) = self.references.at(end, self.limit) else { return };
        let align = match align {
            TextAlign::Start => Align2::LEFT_CENTER,
            TextAlign::Middle => Align2::CENTER_CENTER,
            TextAlign::End => Align2::RIGHT_CENTER,
        };
        let galley = canvas_text::layout_no_wrap(painter, shown.text(), FontId::proportional(self.step * SIZE), color);
        let angle = if turned { -std::f32::consts::FRAC_PI_2 } else { 0. };
        painter.add(TextShape::new(align.anchor_size(at, galley.size()).min, galley, color).with_angle_and_anchor(angle, align));
    }

    /// Paint the references of the sheet pin `id` outside its sheet symbol, clear of the pin's wire.
    pub(super) fn paint_pin(&self, painter: &Painter, id: u64, edge: pcbcraft_engine::hierarchy::PinEdge, at: Pos2, color: Color32) {
        let (offset, degrees, align) = beside_pin(edge);
        let offset = egui::vec2(offset.x_nm as f32, offset.y_nm as f32) * (self.step / GRID_NM as f32);
        self.paint(painter, WireEndpoint::SheetPin(id), at + offset, align, degrees == 90, color);
    }
}
