//! Shared counted headings and source-list scrolling, also used by the placement picker.
use crate::{Tokens, fonts};
use egui::{Align, Layout, RichText, Ui};
/// A pane title with a quiet, aligned count rather than an additional caption row.
pub fn heading(ui: &mut Ui, title: &str, count: usize) {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(fonts::interface_heading(ui, t.font_intro)).color(t.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(count.to_string()).size(t.font_label).color(t.text_dim));
        });
    });
}

/// One selectable navigation row on a single line: the name is truncated with an ellipsis when
/// the pane is narrow and the count stays right-aligned beside it. Callers own accessibility.
pub fn row(ui: &mut Ui, selected: bool, name: &str, count: usize) -> egui::Response {
    let button = egui::Button::selectable(selected, name).right_text(count.to_string()).truncate();
    ui.add(button.min_size(egui::vec2(ui.available_width(), 0.)))
}

/// A selectable row like [`row`] with any text right-aligned beside its name. A disabled row
/// keeps its selection visible and ignores clicks.
pub fn labeled_row(ui: &mut Ui, selected: bool, enabled: bool, name: &str, about: &str) -> egui::Response {
    let button = egui::Button::selectable(selected, name).right_text(about).truncate();
    ui.add_enabled(enabled, button.min_size(egui::vec2(ui.available_width(), 0.)))
}

/// Full-height scroll areas use independent IDs so one pane never displaces the other.
pub fn list(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    let height = ui.available_height();
    bounded_list(ui, id, height, add);
}

/// A list that scrolls within `max_height` and shrinks to its rows, so another list can follow it.
pub fn bounded_list(ui: &mut Ui, id: &str, max_height: f32, add: impl FnOnce(&mut Ui)) {
    scrollbar(ui);
    egui::ScrollArea::vertical().id_salt(id).max_height(max_height).auto_shrink([false, max_height < ui.available_height()]).show(ui, add);
}

/// Reserve a narrow, visible scrollbar so clipped rows have a discoverable scroll affordance.
fn scrollbar(ui: &mut Ui) {
    let t = Tokens::get();
    ui.spacing_mut().scroll.floating = false;
    ui.spacing_mut().scroll.bar_width = t.space_6;
    ui.visuals_mut().widgets.inactive.fg_stroke.color = t.text_dim;
}
