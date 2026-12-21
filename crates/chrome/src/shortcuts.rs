//! Shared Craft UI adapters for the interactive Preferences → Shortcuts editor.
//!
//! Re-exports the pinned `solidcraft-ui-kit` primitives used by `keymap::page` and provides
//! `bare_icon_button_at` (matching SolidCraft's bare row-action glyph presentation) without
//! bumping the pinned toolkit revision.

use egui::{CursorIcon, Rect, Response, Sense, Ui, Vec2};
use solidcraft_theme::Tokens;

pub use solidcraft_ui_kit::{
    BackingTooltipExt, Button, Column, ContentWidth, TableRow, Text, button, scope, search_field, shortcut_binding, shortcut_binding_width,
    table_custom, text,
};

pub use crate::{chord_label, chord_label_for_platform};

/// A 22-point icon glyph inside `rect` that brightens on hover or focus without painting a hover
/// background, matching SolidCraft's shortcut-table row actions (`+`, Remove, Reset).
pub fn bare_icon_button_at(ui: &mut Ui, rect: Rect, icon: &str, label: &str) -> Response {
    let t = Tokens::get();
    let response = ui.interact(rect, ui.make_persistent_id(("icon_button", icon, label)), Sense::click());
    if response.clicked() {
        response.request_focus();
    }
    let glyph = Rect::from_center_size(rect.center(), Vec2::splat(22.0_f32.min(rect.width()).min(rect.height())));
    let ink = if response.hovered() || response.has_focus() { t.form_ink } else { t.form_dim };
    solidcraft_ui_kit::icons::paint_ink(ui.painter(), glyph, icon, ink);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response.on_hover_cursor(CursorIcon::PointingHand).backing_on_hover_text(label)
}
