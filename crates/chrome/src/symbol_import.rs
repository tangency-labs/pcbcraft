//! The symbol table and its preview in the **Import from KiCad…** window, composed from the
//! shared toolkit's table, checkbox and form choices. The host owns what the rows mean.
use crate::Tokens;
use egui::{Align, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};
use solidcraft_ui_kit as kit;

/// Below this width the table and the preview take turns instead of sharing the body.
const SHARED_WIDTH: f32 = 760.;
/// The narrowest preview beside the table.
const PREVIEW_WIDTH: f32 = 300.;

/// Lay out the symbol table (`draw` with `false`) beside its preview (`true`) in `height`, or in
/// a narrow window one of them, picked with a **Symbols | Preview** choice whose targets are
/// `{scope}:show_symbols` and `{scope}:show_preview`. The table scrolls its own rows; the
/// preview scrolls as a whole.
pub fn body(ui: &mut Ui, scope: &str, height: f32, compact: &mut usize, mut draw: impl FnMut(&mut Ui, bool)) {
    let t = Tokens::get();
    let width = ui.available_width();
    let mut region = |ui: &mut Ui, rect: Rect, preview: bool| {
        let builder = UiBuilder::new().id_salt(("symbol_import", preview)).max_rect(rect).layout(Layout::top_down(Align::Min));
        // The caller's rect is already allocated, so what a pane draws must not move its cursor.
        let mut pane = ui.new_child(builder);
        pane.set_clip_rect(pane.clip_rect().intersect(rect));
        if preview {
            egui::ScrollArea::vertical().id_salt("symbol_import_preview").auto_shrink([false, false]).show(&mut pane, |ui| draw(ui, true));
        } else {
            draw(&mut pane, false);
        }
    };
    if width < SHARED_WIDTH {
        let top = ui.cursor().top();
        crate::properties::named_tabs(ui, compact, &[(0, "show_symbols", "Symbols"), (1, "show_preview", "Preview")], scope);
        let used = ui.cursor().top() - top;
        let (rect, _) = ui.allocate_exact_size(vec2(width, (height - used).max(0.)), Sense::hover());
        region(ui, rect, *compact == 1);
    } else {
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let split = rect.right() - (rect.width() * 0.36).max(PREVIEW_WIDTH);
        region(ui, Rect::from_min_max(rect.min, pos2(split - t.space_8, rect.bottom())), false);
        region(ui, Rect::from_min_max(pos2(split + t.space_8, rect.top()), rect.max), true);
    }
}

/// One symbol as the table draws it.
#[derive(Clone, Debug)]
pub struct Row<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub status: &'static str,
    /// Longer text behind the status, shown on hover.
    pub detail: String,
    /// Its checkbox, or `None` for a symbol that can't be chosen.
    pub chosen: Option<bool>,
    /// Whether the preview shows this symbol.
    pub current: bool,
}

/// What a click in the table asks for, by row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    /// Preview the symbol.
    Show(usize),
    /// Choose the symbol for import, or no longer.
    Choose(usize, bool),
}

/// The symbol table: `count` rows, of which only the visible ones are asked for and built.
/// `reveal` scrolls just far enough to show that row. A row is the target
/// `{scope}:symbol:{name}` and its checkbox `{scope}:choose:{name}`. `empty` stands in for a
/// table without rows.
pub fn table<'a>(ui: &mut Ui, scope: &str, count: usize, reveal: Option<usize>, empty: &str, row: impl Fn(usize) -> Row<'a>) -> Option<RowAction> {
    let t = Tokens::get();
    let columns = [
        kit::Column::new("Import", 0.).icon_only().min_content_width(t.control_height),
        kit::Column::new("Name", 2.).flex().min_content_width(130.),
        kit::Column::new("Description", 3.).flex().min_content_width(120.),
        kit::Column::new("Status", 1.).flex().min_content_width(96.),
    ];
    let mut action = None;
    // The toolkit's table card brings its own margin; take it back so the card lines up with the
    // controls around it. The rows' scroll bar floats: one that took width would push the rows
    // past the card and itself out of sight.
    let mut card = ui.available_rect_before_wrap().expand2(vec2(t.space_12, 0.));
    card.min.y -= t.space_12;
    let mut ui = ui.new_child(UiBuilder::new().id_salt("symbol_import_card").max_rect(card).layout(Layout::top_down(Align::Min)));
    kit::table_custom(&mut ui, "symbol_import", &columns, empty, |ui, table| {
        if count == 0 {
            return;
        }
        table.headers(ui, |_, _| false);
        let height = kit::table_row_height();
        let seen = ui.scope_id().with("symbol_import_view");
        let mut scroll = egui::ScrollArea::vertical().id_salt("symbol_import_rows").auto_shrink([false, false]);
        if let Some(index) = reveal.filter(|index| *index < count) {
            // The first frame has no measured view yet; the space left for the rows stands in.
            let (offset, view) = ui.data(|data| data.get_temp::<(f32, f32)>(seen)).unwrap_or((0., ui.available_height()));
            let (top, bottom) = (index as f32 * height, (index + 1) as f32 * height);
            if top < offset || bottom > offset + view {
                scroll = scroll.vertical_scroll_offset(if top < offset { top } else { (bottom - view).max(0.) });
            }
        }
        let output = scroll.show_rows(ui, height, count, |ui, rows| {
            for index in rows {
                let entry = row(index);
                let mut chosen = entry.chosen;
                let response = table.row(ui, entry.name, entry.current, |cells| {
                    cells.cell(|ui| {
                        if let Some(chosen) = &mut chosen {
                            let square = Rect::from_center_size(ui.max_rect().center(), vec2(t.space_16, t.space_16));
                            let response = kit::checkbox_at(ui, square, &format!("Import {}", entry.name), chosen);
                            crate::automation::publish(ui, &response, format!("{scope}:choose:{}", entry.name));
                            if response.changed() {
                                action = Some(RowAction::Choose(index, *chosen));
                            }
                        }
                    });
                    for (text, hover) in [(entry.name, entry.name), (entry.description, entry.description), (entry.status, entry.detail.as_str())] {
                        cells.cell(|ui| {
                            crate::theme::selected_row_text(ui, entry.current);
                            let label = ui.add(egui::Label::new(text).selectable(false).truncate().show_tooltip_when_elided(false));
                            if !hover.is_empty() {
                                label.on_hover_text(hover);
                            }
                        });
                    }
                });
                response.widget_info(|| {
                    let name = format!("Preview {} {}", entry.name, entry.status);
                    egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), entry.current, name.trim_end())
                });
                crate::automation::publish(ui, &response, format!("{scope}:symbol:{}", entry.name));
                if response.clicked() && action.is_none() {
                    action = Some(RowAction::Show(index));
                }
            }
        });
        ui.data_mut(|data| data.insert_temp(seen, (output.state.clamped_offset().y, output.inner_rect.height())));
    });
    action
}
