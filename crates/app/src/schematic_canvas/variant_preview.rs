//! A read-only overlay in screen coordinates. No canvas hit targets or project edits.
use super::{Camera, Project};
use egui::{Align2, FontId, Rect, Ui};
use pcbcraft_engine::board::assembly::variants::Variant;

/// The previewed variant with this ID. None for Base (empty ID) and for a variant that no longer
/// exists, which both show Base.
pub(super) fn variant<'p>(project: &'p Project, id: &str) -> Option<&'p Variant> {
    project.assembly_variants().iter().find(|variant| variant.id.to_string() == id)
}

/// Base (empty ID) and unknown builds paint nothing. Otherwise label the preview even
/// without focus and mark each not-fitted or substituted unit without editing the project.
pub(crate) fn paint(ui: &Ui, rect: Rect, uncovered: Rect, project: &Project, camera: &Camera, id: &str) {
    let Some(variant) = variant(project, id) else { return };
    let painter = ui.painter_at(rect);
    let colors = ui.visuals().selection;
    let badge = |at, anchor: Align2, text: String, width: f32| {
        let galley = painter.layout(text, FontId::proportional(14.), colors.stroke.color, (width - 20.).max(1.));
        let bounds = anchor.anchor_size(at, galley.size());
        painter.rect_filled(bounds.expand(3.), 3., colors.bg_fill);
        painter.galley(bounds.min, galley, colors.stroke.color);
    };
    for unit in project.symbols() {
        if let Some(mark) = project.component(unit).and_then(|part| variant.preview_mark(part)) {
            badge(camera.screen(unit.position, rect), Align2::LEFT_TOP, mark.to_owned(), rect.width());
        }
    }
    // The sheet heading occupies the top edge. Only the name follows the panel layout.
    let at = uncovered.shrink(10.).left_bottom();
    badge(at, Align2::LEFT_BOTTOM, format!("Variant preview: {}", variant.name), uncovered.width());
}
