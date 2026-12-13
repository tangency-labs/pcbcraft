//! A window has one project. The kit's document strip owns project creation and closing,
//! so compose its glyphs and targets around PCBcraft's existing pane identities instead.
use super::*;
use crate::{
    MenuItem,
    workspace::{Workspace, WorkspaceIcon},
};

/// A visible pane in the current window.
pub struct ViewChip {
    pub id: u64,
    pub title: String,
    pub icon: WorkspaceIcon,
    pub active: bool,
    pub closable: bool,
}

/// Explicit arrangements are independent of the automatic split direction.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Arrangement {
    Columns,
    Rows,
    Grid,
}

/// User intent for the owning window to dispatch.
#[derive(Clone, Copy)]
pub enum StripAction {
    Focus(u64),
    Drag(u64),
    Close(u64),
    Add(usize),
    Arrange(Arrangement),
    Toggle,
    OpenBeside,
    Detach,
    OpenWindow,
}

/// Keep an active chip visible under pressure. The layout menu lists every view.
pub fn view_strip(ui: &mut Ui, views: &[ViewChip], entries: &[Workspace<'_>], split: bool, restore: bool, native: bool) -> Option<StripAction> {
    let t = Tokens::for_ui(ui);
    let gap = t.space_4;
    let size = t.space_24;
    let room = ui.available_width();
    if views.is_empty() || room < size {
        return None;
    }
    let mut result = None;
    let add = room >= 2.0 * size + gap;
    let show_restore = restore && !split && room > 5. * (size + gap);
    let available = (room - if show_restore { size + gap } else { 0. } - if add { 2.0 * (size + gap) } else { size + gap }).max(0.);
    let count = views.len().min((available / (size + gap)) as usize);
    let active = views.iter().position(|v| v.active).unwrap_or(0);
    let start = (active + 1).saturating_sub(count);
    ui.spacing_mut().item_spacing.x = gap;
    for v in views.iter().skip(start).take(count) {
        let max = (available / count as f32 - gap).min(155.);
        let font = FontId::proportional(t.font_button);
        let galley = ui.painter().layout_no_wrap(v.title.clone(), font, t.text);
        // Leave an icon-sized focus and drag target even in a compressed strip.
        let close_width = if v.closable && max >= 2. * size { size } else { 0. };
        let width = (galley.size().x + size + gap * 3. + close_width).min(max);
        let (_, rect) = ui.allocate_space(vec2(width, size));
        let handle = format!("views:focus:{}", v.id);
        let (body, close) = rect.split_left_right_at_x(rect.right() - close_width);
        let r = ui.interact(body, ui.make_persistent_id(&handle), if native { Sense::click_and_drag() } else { Sense::click() });
        r.widget_info(|| WidgetInfo::selected(Role::Tab, ui.is_enabled(), v.active, format!("Focus {}", v.title)));
        crate::automation::publish(ui, &r, handle);
        let p = ui.painter_at(rect);
        let fill = if v.active {
            t.app_bar_tab
        } else if r.hovered() {
            t.hover
        } else {
            t.app_bar
        };
        p.rect_filled(rect, t.control_radius, fill);
        p.rect_stroke(rect, t.control_radius, Stroke::new(1., if r.has_focus() { t.accent } else { t.border }), egui::StrokeKind::Inside);
        if v.active {
            p.line_segment([rect.left_bottom() + vec2(gap, -1.), rect.right_bottom() - vec2(gap, 1.)], Stroke::new(2., t.tab_indicator()));
        }
        crate::workspace::paint_workspace_glyph(&p, v.icon, rect.left_center() + vec2(size / 2., 0.), t.space_16, t, true);
        if body.width() > size + gap * 5. {
            let text = Rect::from_min_max(rect.left_top() + vec2(size, 0.), body.right_bottom() - vec2(gap * 2., 0.));
            ui.painter_at(text).galley(text.left_center() - vec2(0., galley.size().y / 2.), galley, t.text);
        }
        if r.clicked() {
            result = Some(StripAction::Focus(v.id));
        }
        if native && r.drag_started_by(egui::PointerButton::Primary) {
            result = Some(StripAction::Drag(v.id));
        }
        if v.closable && r.middle_clicked() {
            result = Some(StripAction::Close(v.id));
        }
        r.on_hover_text(&v.title);
        if close_width > 0. {
            let button = solidcraft_ui_kit::icon_button_at(ui, close, "close", &format!("Close tab {}", v.title));
            crate::automation::publish(ui, &button, format!("views:close:{}", v.id));
            if button.clicked() || button.middle_clicked() {
                result = Some(StripAction::Close(v.id));
            }
            button.on_hover_text("Close view");
        }
    }
    if show_restore {
        let (_, rect) = ui.allocate_space(vec2(size, size));
        let r = crate::controls::glyph_target(ui, ui.make_persistent_id("views:restore"), rect, "Restore split panes", true, false);
        crate::automation::publish(ui, &r, "views:restore");
        solidcraft_ui_kit::app_bar::paint_view_glyph(ui.painter(), rect.shrink(2.), "reopen", t.text);
        if r.clicked() {
            result = Some(StripAction::Toggle);
        }
    }
    for new in [true, false] {
        if new && !add {
            continue;
        }
        let (label, key) = if new { ("Add view", "views:add") } else { ("View layout", "views:layout") };
        let (_, rect) = ui.allocate_space(vec2(size, size));
        let response = crate::controls::glyph_target(ui, ui.make_persistent_id(key), rect, label, true, false);
        crate::automation::publish(ui, &response, key);
        if new {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "+", FontId::proportional(t.space_16), t.text);
        } else {
            solidcraft_ui_kit::app_bar::paint_view_glyph(ui.painter(), rect.shrink(2.), "tiles", t.text);
        }
        egui::Popup::menu(&response).frame(crate::menu::frame()).show(|ui| {
            ui.set_width(224.);
            ui.spacing_mut().item_spacing.y = 0.;
            if new {
                for (index, entry) in entries.iter().enumerate().filter(|(_, e)| e.multiple_views && e.tabs.is_some()) {
                    if MenuItem::new(entry.title).named(&format!("views:add:{}", entry.id)).show(ui) {
                        result = Some(StripAction::Add(index));
                    }
                }
                crate::menu::separator(ui);
                if MenuItem::new("Duplicate beside").named("views:duplicate").show(ui) {
                    result = Some(StripAction::OpenBeside);
                }
            } else {
                for (axis, label, handle) in
                    [(Arrangement::Columns, "Side by side", "columns"), (Arrangement::Rows, "Stacked", "rows"), (Arrangement::Grid, "Grid", "grid")]
                {
                    let row = MenuItem::new(label).named(&format!("views:{handle}")).show_response(ui);
                    let preview = Rect::from_center_size(row.rect.right_center() - vec2(20., 0.), vec2(22., 15.));
                    let p = ui.painter();
                    let ink = Tokens::get().text_dim;
                    p.rect_stroke(preview, 2, Stroke::new(1., ink), egui::StrokeKind::Inside);
                    if axis != Arrangement::Rows {
                        p.line_segment([preview.center_top(), preview.center_bottom()], Stroke::new(1., ink));
                    }
                    if axis != Arrangement::Columns {
                        p.line_segment([preview.left_center(), preview.right_center()], Stroke::new(1., ink));
                    }
                    if row.clicked() {
                        result = Some(StripAction::Arrange(axis));
                    }
                }
                if (split || restore) && MenuItem::new(if split { "Maximize view" } else { "Restore layout" }).named("views:toggle").show(ui) {
                    result = Some(StripAction::Toggle);
                }
                if native {
                    crate::menu::separator(ui);
                    if MenuItem::new("Detach active view").named("views:detach").show(ui) {
                        result = Some(StripAction::Detach);
                    }
                    if MenuItem::new("Duplicate window").named("views:window").show(ui) {
                        result = Some(StripAction::OpenWindow);
                    }
                }
                crate::menu::separator(ui);
                for v in views {
                    if MenuItem::new(&v.title).named(&format!("views:select:{}", v.id)).choice(v.active).show(ui) {
                        result = Some(StripAction::Focus(v.id));
                    }
                }
            }
        });
    }
    result
}
