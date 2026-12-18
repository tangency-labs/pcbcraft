//! A read-only overlay in screen coordinates. No canvas hit targets or project edits.
use super::{Camera, Project};
use egui::{FontId, Rect, Ui};

pub(crate) fn paint(ui: &Ui, rect: Rect, project: &Project, camera: &Camera, id: &str) {
    if id.is_empty() {
        return;
    }
    let Some(variant) = project.assembly_variants().iter().find(|variant| variant.id.to_string() == id) else { return };
    let painter = ui.painter_at(rect);
    let colors = ui.visuals().selection;
    let badge = |at, text: String| {
        let galley = painter.layout(text, FontId::proportional(14.), colors.stroke.color, (rect.width() - 24.).max(1.));
        painter.rect_filled(Rect::from_min_size(at, galley.size()).expand(3.), 3., colors.bg_fill);
        painter.galley(at, galley, colors.stroke.color);
    };
    for unit in project.symbols() {
        if let Some(mark) = project.component(unit).and_then(|part| variant.preview_mark(part)) {
            badge(camera.screen(unit.position, rect), mark.to_owned());
        }
    }
    badge(rect.min + egui::vec2(10., 10.), format!("Variant preview: {}", variant.name));
}
