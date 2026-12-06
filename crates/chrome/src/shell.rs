//! The parts of the window around the canvas: app bar, status bar, dialogs.

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Label, Layout, Margin, RichText, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use solidcraft_ui_kit as kit;

use crate::{fonts, theme::Tokens, titlebar};

pub use crate::titlebar::resize_window_edges;

/// One open project tab shown in the application top bar.
pub struct ProjectTabItem<'a> {
    pub name: &'a str,
    pub dirty: bool,
    pub place: &'a str,
    /// Saving this project from its tab is currently available.
    pub can_save: bool,
    /// A live project can be shown in another native editor window.
    pub can_open_in_window: bool,
}

/// User actions emitted by the top-bar project tab strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectTabAction {
    Select(usize),
    Close(usize),
    Reorder { from: usize, to: usize },
    Save(usize),
    OpenInWindow(usize),
    New,
    Maximize,
}

#[derive(Clone, Copy, Debug)]
struct ProjectTabDrag(usize);

/// Lay out the brand, Home button, file and history actions, project title, and right-side utilities.
/// Pass the project name and whether it has unsaved edits, or `None` for the empty workspace.
/// `home` draws beside the brand, before the separator, and stays at compact widths.
/// An integrated title bar adds desktop controls; the brand, project title and free space move the window.
/// `actions_enabled` gates Home, file/history actions and utilities, leaving native controls usable.
/// Call [`resize_window_edges`] after dialogs to keep native interactions above their backdrop.
/// The utility callback gets the full bar width to decide which controls fit.
/// The title uses the available space, shrinking before the controls and retaining its unsaved marker.
/// `tabs` supplies optional inline controls before the free native drag area.
#[allow(clippy::too_many_arguments)]
pub fn app_bar(
    ui: &mut Ui,
    project: Option<(&str, bool)>,
    integrated: bool,
    actions_enabled: bool,
    home: impl FnOnce(&mut Ui),
    actions: impl FnOnce(&mut Ui),
    tabs: impl FnOnce(&mut Ui),
    utilities: impl FnOnce(&mut Ui, f32),
) {
    app_bar_inner(ui, project, true, integrated, actions_enabled, home, actions, tabs, utilities);
}

/// Lay out the top bar with the multi-tab project strip instead of a static project title.
/// Compact widths still preserve the unsaved marker when tabs cannot fit.
#[allow(clippy::too_many_arguments)]
pub fn app_bar_with_tabs(
    ui: &mut Ui,
    project: Option<(&str, bool)>,
    integrated: bool,
    actions_enabled: bool,
    home: impl FnOnce(&mut Ui),
    actions: impl FnOnce(&mut Ui),
    tabs: impl FnOnce(&mut Ui),
    utilities: impl FnOnce(&mut Ui, f32),
) {
    app_bar_inner(ui, project, false, integrated, actions_enabled, home, actions, tabs, utilities);
}

#[allow(clippy::too_many_arguments)]
fn app_bar_inner(
    ui: &mut Ui,
    project: Option<(&str, bool)>,
    show_title: bool,
    integrated: bool,
    actions_enabled: bool,
    home: impl FnOnce(&mut Ui),
    actions: impl FnOnce(&mut Ui),
    tabs: impl FnOnce(&mut Ui),
    utilities: impl FnOnce(&mut Ui, f32),
) {
    let t = Tokens::get();
    let head_radius = if titlebar::is_maximized(ui) { CornerRadius::ZERO } else { CornerRadius { nw: t.radius_md, ne: t.radius_md, sw: 0, se: 0 } };
    egui::Panel::top("chrome_app_bar")
        .exact_size(t.control_height + t.space_6)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(t.app_bar).corner_radius(head_radius).inner_margin(Margin::symmetric(t.space_8 as i8, t.space_2 as i8)))
        .show(ui, |ui| {
            egui::MenuBar::new()
                .style(move |style: &mut egui::Style| {
                    egui::menu::menu_style(style);
                    // Set the row height before egui places its first widget so the smaller
                    // brand mark and label share the same center as the full-height controls.
                    style.spacing.interact_size.y = t.control_height;
                    style.spacing.item_spacing.x = t.space_2;
                })
                .ui(ui, |ui| {
                    let bar_width = ui.available_width();
                    let compact = bar_width < 380.0;
                    if compact {
                        ui.spacing_mut().item_spacing.x = 0.0;
                    }
                    let brand = brand(ui, t, !compact);
                    if integrated {
                        titlebar::drag_area(ui, brand, "brand");
                    }
                    ui.add_enabled_ui(actions_enabled, home);
                    if !compact {
                        ui.separator();
                    }
                    ui.add_enabled_ui(actions_enabled, actions);
                    if !compact {
                        ui.separator();
                    }

                    let area = ui.available_rect_before_wrap();
                    let mut right =
                        ui.new_child(UiBuilder::new().id_salt("app_bar_utilities").max_rect(area).layout(Layout::right_to_left(Align::Center)));
                    if integrated {
                        right.scope_builder(UiBuilder::new().layer_id(titlebar::interaction_layer()), |ui| {
                            titlebar::window_controls(ui, t, compact);
                        });
                        if compact {
                            right.add_space(t.space_2);
                        }
                    }
                    right.add_enabled_ui(actions_enabled, |ui| utilities(ui, bar_width));
                    let controls_left = right.min_rect().left() - t.space_2;
                    let (name, dirty) = project.unwrap_or(("No project", false));
                    let room = (controls_left - area.left()).max(0.0);
                    let marker_room = if dirty { t.space_6 } else { 0.0 };
                    let drag_room = if integrated { (room - marker_room).clamp(0.0, t.space_12) } else { 0.0 };
                    let title_room = (room - drag_room - if compact { 0.0 } else { t.space_8 }).max(0.0);
                    if show_title && !compact && title_room > t.space_24 {
                        let title = project_title(ui, name, dirty, project.is_some(), title_room, t);
                        if integrated {
                            titlebar::drag_area(ui, title, "project");
                        }
                        ui.separator();
                    } else if dirty
                        && ((!show_title && compact) || (show_title && (compact || title_room <= t.space_24)))
                        && title_room >= marker_room
                    {
                        let (rect, _) = ui.allocate_exact_size(vec2(title_room.min(t.space_12), t.control_height), Sense::hover());
                        unsaved_marker(ui, rect, t);
                    }
                    let mut tabs_area = area;
                    tabs_area.max.x = (controls_left - drag_room).max(tabs_area.left());
                    let mut tabs_used_right = tabs_area.left();
                    if !compact && tabs_area.width() > t.space_24 {
                        let inner = ui.scope_builder(UiBuilder::new().id_salt("arrangements").max_rect(tabs_area), |ui| {
                            ui.set_clip_rect(tabs_area.intersect(ui.clip_rect()));
                            ui.add_enabled_ui(actions_enabled, tabs);
                        });
                        tabs_used_right = inner.response.rect.right().max(tabs_area.left());
                    }
                    if integrated {
                        let mut gap = area;
                        gap.min.x = gap.min.x.max(tabs_used_right);
                        gap.max.x = controls_left;
                        titlebar::drag_area(ui, gap, "gap");
                    }
                });
        });
}

/// Draw the Chrome-style rounded-head project tab strip with `+` (new tab) and `×` (close tab).
/// Tab widths scale dynamically with the available window width, and the rounded top-corner
/// outline stays clearly visible in both light and dark themes.
/// Publishes stable live MCP targets for each tab, close button, overflow list and new-tab button.
pub fn project_tabs(ui: &mut Ui, tabs: &[ProjectTabItem<'_>], selected: Option<usize>, _title_bar: bool) -> Vec<ProjectTabAction> {
    const MIN_TAB_W: f32 = 84.0;
    const MAX_TAB_W: f32 = 240.0;
    const PLUS_W: f32 = 28.0;
    const MORE_W: f32 = 34.0;

    let t = Tokens::get();
    let rect = ui.available_rect_before_wrap();
    if !rect.is_positive() {
        return Vec::new();
    }

    let dark = t.app_bar.r() < 128;
    let active_fill = if dark { t.app_bar_tab } else { t.panel };
    let active_border = if dark { Color32::from_rgb(104, 114, 134) } else { Color32::from_rgb(172, 180, 196) };
    let hover_border = t.border;
    let head_radius = CornerRadius { nw: t.radius_md + 2, ne: t.radius_md + 2, sw: 0, se: 0 };

    let n = tabs.len();
    let avail = (rect.width() - PLUS_W).max(0.0);
    let (first, shown, tab_w) = if n == 0 {
        (0, 0, 0.0)
    } else if (n as f32) * MIN_TAB_W <= avail {
        (0, n, (avail / n as f32).clamp(MIN_TAB_W, MAX_TAB_W))
    } else {
        let tabs_avail = (avail - MORE_W).max(0.0);
        let fit = (tabs_avail / MIN_TAB_W).floor() as usize;
        let fit = fit.min(n);
        if fit == 0 {
            (0, 0, 0.0)
        } else {
            let sel = selected.unwrap_or(0).min(n - 1);
            let first = sel.saturating_sub(fit - 1).min(n - fit);
            let w = (tabs_avail / fit as f32).clamp(MIN_TAB_W, MAX_TAB_W);
            (first, fit, w)
        }
    };

    let strip_id = ui.make_persistent_id("project_tabs");
    let drag_id = strip_id.with("drag");
    let menu_id = strip_id.with("menu");
    let more_id = strip_id.with("more");

    let (held_down, released, escape) = ui.input(|i| (i.pointer.primary_down(), i.pointer.primary_released(), i.key_pressed(egui::Key::Escape)));
    let mut drag = ui.ctx().data(|d| d.get_temp::<(usize, f32)>(drag_id)).filter(|_| (held_down || released) && !escape);
    let mut menu: Option<(usize, egui::Pos2)> = ui.ctx().data(|d| d.get_temp(menu_id));

    let mut actions = Vec::new();
    let tab_top = rect.top() + 3.0;
    let tab_bottom = rect.bottom();
    let x0 = rect.left() + 2.0;

    for offset in 0..shown {
        let i = first + offset;
        let tab = &tabs[i];
        let is_selected = selected == Some(i);
        let left = x0 + (offset as f32) * tab_w;
        let tr = egui::Rect::from_min_max(pos2(left, tab_top), pos2(left + tab_w - 2.0, tab_bottom));
        let xr = egui::Rect::from_center_size(pos2(tr.right() - 13.0, tr.center().y), vec2(16.0, 16.0));
        let over_close = ui.rect_contains_pointer(xr);

        let resp = ui.interact(tr, ui.scope_id().with(("doc_tab", i)), Sense::click_and_drag());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, ui.is_enabled(), is_selected, tab.name));
        crate::automation::publish(ui, &resp, format!("project-tab:{i}"));

        let draggable = n > 1 || tab.can_open_in_window;
        if resp.drag_started_by(egui::PointerButton::Primary) && !over_close && draggable {
            let grab = ui.ctx().pointer_latest_pos().map_or(0.0, |p| p.x - left);
            drag = Some((i, grab));
            egui::DragAndDrop::set_payload(ui.ctx(), ProjectTabDrag(i));
        }
        if let Some(payload) = resp.dnd_release_payload::<ProjectTabDrag>()
            && payload.0 != i
        {
            actions.push(ProjectTabAction::Reorder { from: payload.0, to: i });
        }
        if released
            && let Some((from, _)) = drag
            && from == i
        {
            if let Some(p) = ui.ctx().pointer_latest_pos().filter(|p| rect.contains(*p)) {
                let target = (((p.x - x0) / tab_w).floor() as isize).clamp(0, (shown as isize) - 1) as usize + first;
                let dropped_on_tab = (first..first + shown).any(|target_index| {
                    let target_left = x0 + ((target_index - first) as f32) * tab_w;
                    egui::Rect::from_min_max(pos2(target_left, tab_top), pos2(target_left + tab_w - 2.0, tab_bottom)).contains(p)
                });
                if target != from && !dropped_on_tab {
                    actions.push(ProjectTabAction::Reorder { from, to: target });
                }
            } else if tabs.get(from).is_some_and(|tab| tab.can_open_in_window)
                && ui.ctx().pointer_latest_pos().is_some_and(|p| p.y > rect.bottom() + 8.0)
            {
                actions.push(ProjectTabAction::OpenInWindow(from));
            }
            drag = None;
        }

        let lit = resp.hovered() || drag.is_some_and(|(from, _)| from == i);
        let painter = ui.painter();
        if is_selected {
            painter.rect(tr, head_radius, active_fill, Stroke::new(1.25, active_border), StrokeKind::Inside);
        } else if lit || resp.has_focus() {
            painter.rect(tr, head_radius, t.hover, Stroke::new(1.0, hover_border), StrokeKind::Inside);
        } else if offset + 1 < shown && selected != Some(i + 1) {
            let div_x = tr.right() + 1.0;
            painter.line_segment([pos2(div_x, tr.top() + 6.0), pos2(div_x, tr.bottom() - 6.0)], Stroke::new(1.0, t.border.gamma_multiply(0.7)));
        }

        let ink = if is_selected || lit { t.text } else { t.text_dim };
        let font = if is_selected { fonts::semibold(t.font_button) } else { FontId::proportional(t.font_button) };
        let mut text_left = tr.left() + 10.0;
        if tab.dirty {
            let dot_pos = pos2(text_left + 3.0, tr.center().y);
            painter.circle_filled(dot_pos, 3.0, t.accent);
            if is_selected {
                let marker_rect = egui::Rect::from_center_size(dot_pos, vec2(t.space_8, t.space_8));
                let marker = ui.interact(marker_rect, ui.scope_id().with("unsaved_project_tab"), Sense::hover());
                marker.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Unsaved changes"));
                marker.on_hover_text("Unsaved changes");
            }
            text_left += 10.0;
        }
        let text_max_w = (xr.left() - 4.0 - text_left).max(8.0);
        let galley = painter.layout_no_wrap(tab.name.to_owned(), font, ink);
        let clip = egui::Rect::from_min_max(pos2(text_left, tr.top()), pos2(text_left + text_max_w, tr.bottom()));
        painter.with_clip_rect(clip).galley(pos2(text_left, tr.center().y - galley.size().y / 2.0), galley, ink);

        let show_close = is_selected || resp.hovered() || ui.rect_contains_pointer(tr);
        let xresp = ui.interact(xr, ui.scope_id().with(("doc_close", i)), if show_close { Sense::click() } else { Sense::hover() });
        xresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, show_close, "Close tab"));
        crate::automation::publish(ui, &xresp, format!("project-close:{i}"));
        if show_close {
            if xresp.hovered() || xresp.has_focus() {
                ui.painter().rect_filled(xr, t.radius_sm, t.hover);
            }
            let x_ink = if xresp.hovered() || xresp.has_focus() { t.text } else { t.text_dim };
            let c = xr.center();
            let s = Stroke::new(1.3, x_ink);
            ui.painter().line_segment([c + vec2(-3.5, -3.5), c + vec2(3.5, 3.5)], s);
            ui.painter().line_segment([c + vec2(-3.5, 3.5), c + vec2(3.5, -3.5)], s);
        }

        if resp.secondary_clicked() {
            menu = Some((i, ui.ctx().pointer_interact_pos().unwrap_or(tr.left_bottom())));
        }

        let close_clicked = xresp.middle_clicked() || xresp.on_hover_text("Close tab").clicked() || resp.middle_clicked();
        if close_clicked {
            actions.push(ProjectTabAction::Close(i));
        } else if resp.on_hover_text(tab.name).clicked() {
            actions.push(ProjectTabAction::Select(i));
        }
    }

    let mut x = x0 + (shown as f32) * tab_w;
    if shown < n {
        let mr = egui::Rect::from_center_size(pos2(x + 14.0, rect.center().y), vec2(24.0, 22.0));
        let mresp = ui.interact(mr, ui.scope_id().with("doc_more"), Sense::click());
        crate::automation::publish(ui, &mresp, "project-tabs-more");
        if mresp.hovered() {
            ui.painter().rect_filled(mr, t.radius_sm, t.hover);
        }
        ui.painter().text(mr.center(), Align2::CENTER_CENTER, format!("»{}", n - shown), FontId::proportional(t.font_small), t.text);
        if mresp.clone().on_hover_text("Open tabs").clicked() {
            let open = ui.ctx().data(|d| d.get_temp::<bool>(more_id).unwrap_or(false));
            ui.ctx().data_mut(|d| d.insert_temp(more_id, !open));
        }
        if ui.ctx().data(|d| d.get_temp::<bool>(more_id).unwrap_or(false)) {
            let mut picked = None;
            let resp = kit::Container::new(ui.ctx(), kit::Surface::Popup)
                .area(more_id.with("area"))
                .fixed_pos(pos2(mr.left(), rect.bottom()))
                .order(egui::Order::Foreground)
                .show(ui.ctx(), |ui| {
                    kit::menu::menu_frame(ui, |ui| {
                        for (i, tab) in tabs.iter().enumerate() {
                            let label = if tab.dirty { format!("{} •", tab.name) } else { tab.name.to_owned() };
                            if kit::list_picker(ui, &format!("project-tab-more:{i}"), &label, selected == Some(i)).clicked() {
                                picked = Some(i);
                            }
                        }
                    });
                });
            let outside = ui.ctx().input(|i| i.pointer.any_pressed()) && !resp.response.contains_pointer() && !mresp.contains_pointer();
            if picked.is_some() || outside {
                ui.ctx().data_mut(|d| d.insert_temp(more_id, false));
            }
            if let Some(i) = picked {
                actions.push(ProjectTabAction::Select(i));
            }
        }
        x += MORE_W;
    }

    if let Some((i, at)) = menu.filter(|(i, _)| *i < n) {
        let mut close_chosen = false;
        let mut save_chosen = false;
        let mut open_chosen = false;
        let resp = kit::Container::new(ui.ctx(), kit::Surface::Popup).area(menu_id.with("area")).fixed_pos(at).order(egui::Order::Foreground).show(
            ui.ctx(),
            |ui| {
                kit::menu::menu_frame(ui, |ui| {
                    if crate::MenuItem::new("Save")
                        .named("project-tab-menu:save")
                        .icon(crate::menu::MenuIcon::Save)
                        .enabled(tabs[i].can_save)
                        .show(ui)
                    {
                        save_chosen = true;
                    }
                    if crate::MenuItem::new("Open in separate window")
                        .named("project-tab-menu:open_window")
                        .icon(crate::menu::MenuIcon::ExternalLink)
                        .enabled(tabs[i].can_open_in_window)
                        .show(ui)
                    {
                        open_chosen = true;
                    }
                    if crate::MenuItem::new("Close").named("project-tab-menu:close").icon(crate::menu::MenuIcon::Close).show(ui) {
                        close_chosen = true;
                    }
                });
            },
        );
        if save_chosen {
            actions.push(ProjectTabAction::Save(i));
        }
        if open_chosen {
            actions.push(ProjectTabAction::OpenInWindow(i));
        }
        if close_chosen {
            actions.push(ProjectTabAction::Close(i));
        }
        let outside = ui.ctx().input(|x| x.pointer.any_pressed()) && !resp.response.contains_pointer();
        if save_chosen || open_chosen || close_chosen || outside || ui.ctx().input(|x| x.key_pressed(egui::Key::Escape)) {
            menu = None;
        }
    }

    ui.ctx().data_mut(|d| {
        match drag {
            Some(v) => {
                d.insert_temp(drag_id, v);
            }
            None => {
                d.remove::<(usize, f32)>(drag_id);
            }
        }
        match menu {
            Some(m) => {
                d.insert_temp(menu_id, m);
            }
            None => {
                d.remove::<(usize, egui::Pos2)>(menu_id);
            }
        }
    });

    let pr = egui::Rect::from_center_size(pos2(x + 14.0, rect.center().y), vec2(24.0, 24.0));
    let presp = ui.interact(pr, ui.scope_id().with("doc_new"), Sense::click());
    presp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "New tab"));
    crate::automation::publish(ui, &presp, "project-tab-new");
    if presp.hovered() || presp.has_focus() {
        ui.painter().rect_filled(pr, t.radius_sm, t.hover);
    }
    let p_ink = if presp.hovered() || presp.has_focus() { t.text } else { t.text_dim };
    let pc = pr.center();
    let ps = Stroke::new(1.5, p_ink);
    ui.painter().line_segment([pc + vec2(-5.0, 0.0), pc + vec2(5.0, 0.0)], ps);
    ui.painter().line_segment([pc + vec2(0.0, -5.0), pc + vec2(0.0, 5.0)], ps);
    if presp.on_hover_text("New tab").clicked() {
        actions.push(ProjectTabAction::New);
    }

    let used_right = (pr.right() + t.space_4).min(rect.right());
    let used = egui::Rect::from_min_max(rect.min, pos2(used_right.max(rect.left()), rect.max.y));
    ui.allocate_rect(used, Sense::hover());
    actions
}

/// Draw the prototype's routed P mark and product name using the current theme.
/// Return its drag rectangle, including the name when visible. Fall back to the default UI
/// font on the first frame, before egui loads the bundled face.
fn brand(ui: &mut Ui, t: Tokens, show_name: bool) -> egui::Rect {
    let size = t.space_16 + t.space_4;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let at = |x, y| rect.min + vec2(x, y) * (size / 64.0);
    let painter = ui.painter();
    painter.add(Shape::convex_polygon(vec![at(8.0, 15.0), at(32.0, 4.0), at(56.0, 15.0), at(32.0, 26.0)], t.accent, Stroke::NONE));
    painter.add(Shape::convex_polygon(vec![at(8.0, 15.0), at(32.0, 26.0), at(32.0, 60.0), at(8.0, 49.0)], t.accent, Stroke::NONE));
    painter.add(Shape::convex_polygon(vec![at(32.0, 26.0), at(56.0, 15.0), at(56.0, 49.0), at(32.0, 60.0)], t.accent_soft, Stroke::NONE));
    let trace = Stroke::new(1.35, t.text);
    painter.add(Shape::line(
        vec![at(20.0, 44.0), at(20.0, 21.0), at(33.0, 15.0), at(46.0, 21.0), at(46.0, 33.0), at(33.0, 39.0), at(25.0, 35.0)],
        trace,
    ));
    painter.circle_filled(at(20.0, 44.0), 1.3, t.text);
    if !show_name {
        return rect;
    }
    ui.add_space(t.space_3);
    let font = fonts::interface_heading(ui, t.font_button);
    let name = ui.label(RichText::new("PCBCraft").font(font).color(t.text)).rect;
    ui.add_space(t.space_4);
    rect.union(name)
}

/// Fit the plain project label, reserving space for its unsaved marker when text truncates.
/// Return the full title rectangle for native dragging, including its label and marker.
fn project_title(ui: &mut Ui, title: &str, dirty: bool, has_project: bool, room: f32, t: Tokens) -> egui::Rect {
    let font = if has_project { fonts::interface_heading(ui, t.font_button) } else { egui::FontId::proportional(t.font_button) };
    let color = if has_project { t.text } else { t.text_dim };
    let text_width = ui.painter().layout_no_wrap(title.to_owned(), font.clone(), color).size().x;
    let width = (text_width + 2.0 * t.space_8 + if dirty { t.space_12 } else { 0.0 }).min(room);
    let (rect, _) = ui.allocate_exact_size(vec2(width, t.control_height - t.space_2), Sense::hover());
    let mut label_rect = rect.shrink2(vec2(t.space_8, 0.0));
    if dirty {
        let marker = egui::Rect::from_center_size(label_rect.right_center() - vec2(t.space_2, 0.0), vec2(t.space_8, rect.height()));
        unsaved_marker(ui, marker, t);
        label_rect.max.x -= t.space_8;
    }
    ui.place(label_rect, Label::new(RichText::new(title).font(font).color(color)).truncate()).on_hover_text(title);
    rect
}

/// Draw the unsaved indicator and expose its meaning to pointer and assistive technology users.
fn unsaved_marker(ui: &mut Ui, rect: egui::Rect, t: Tokens) {
    const LABEL: &str = "Unsaved changes";
    ui.painter().circle_filled(rect.center(), t.space_2, t.accent);
    let response = ui.interact(rect, ui.scope_id().with("unsaved_project"), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, LABEL));
    response.on_hover_text(LABEL);
}

/// The status bar along the bottom: left and right ends. The right end (controls such as the
/// grid, and fixed indicators) is laid out first and always keeps its room; the left end's
/// messages get what remains and truncate with an ellipsis rather than run under it.
pub fn status_bar(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    let t = Tokens::get();
    egui::Panel::bottom("chrome_status_bar")
        .exact_size(t.control_height.max(solidcraft_theme::Tokens::get().control_height))
        .resizable(false)
        .frame(Frame::new().fill(t.panel).inner_margin(Margin::symmetric(t.space_8 as i8, 0)))
        .show(ui, |ui| {
            let bar = ui.max_rect();
            let layout = |layout: egui::Layout, rect: egui::Rect| egui::UiBuilder::new().max_rect(rect).layout(layout);
            let used = ui.scope_builder(layout(egui::Layout::right_to_left(egui::Align::Center), bar), right).response.rect;
            let mut room = bar;
            if used.width() > 0.0 {
                room.max.x = (used.min.x - t.space_12).max(bar.min.x);
            }
            ui.scope_builder(layout(egui::Layout::left_to_right(egui::Align::Center), room), |ui| {
                ui.set_clip_rect(room.intersect(ui.clip_rect()));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                left(ui);
            });
        });
}

/// The space left for the document, with the canvas colour.
pub fn canvas<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = Tokens::get();
    egui::CentralPanel::default().frame(Frame::new().fill(t.canvas)).show(ui, add).inner
}

/// A modal dialog with a title. True when it should close: Escape, or a click outside.
pub fn dialog(ctx: &egui::Context, id: &str, title: &str, add: impl FnOnce(&mut Ui)) -> bool {
    dialog_width(ctx, id, title, 340.0, add)
}

/// Keep a variable-length form within the shared modal's bounded scrolling body.
/// Escape, header close and outside clicks retain the ordinary modal close behavior.
pub fn scrolling_dialog(ctx: &egui::Context, id: &str, title: &str, add: impl FnOnce(&mut Ui)) -> bool {
    scrolling_dialog_width(ctx, id, title, 340.0, add)
}

/// Show a responsive wide form with the shared modal header and bounded body.
pub fn scrolling_dialog_width(ctx: &egui::Context, id: &str, title: &str, width: f32, add: impl FnOnce(&mut Ui)) -> bool {
    dialog_width(ctx, id, title, width, add)
}

/// Keep a dropdown's open list above the dialog or popup that hosts it. A click in a modal
/// raises the modal in the same frame a reopened list asks to be raised, and egui then keeps
/// their earlier order, so the list would open behind the dialog; a sublayer stays above its parent.
pub fn keep_dropdown_above(ui: &Ui, button: &egui::Response) {
    let list = egui::LayerId::new(egui::Order::Foreground, button.id.with("popup"));
    if ui.layer_id().order == list.order && egui::ComboBox::is_open(ui.ctx(), button.id) {
        ui.ctx().set_sublayer(ui.layer_id(), list);
    }
}

/// Draw a shared modal with a preferred content width bounded by the viewport. Callers retain
/// their field focus, validation and actions; the title stays fixed while long bodies scroll.
pub fn dialog_width(ctx: &egui::Context, id: &str, title: &str, width: f32, add: impl FnOnce(&mut Ui)) -> bool {
    modal_width(ctx, id, title, width, &mut (), |ui, _| add(ui), None::<fn(&mut Ui, &mut ())>)
}

/// Show a responsive form with a fixed action footer and a scrolling body. A backdrop click
/// leaves the draft open, so it can only be dismissed with an explicit action or Escape.
pub fn form_dialog_width<T>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    state: &mut T,
    add: impl FnOnce(&mut Ui, &mut T),
    footer: impl FnOnce(&mut Ui, &mut T),
) -> bool {
    modal_width(ctx, id, title, width, state, add, Some(footer))
}

/// Draw the shared header and scrolling body. When present, the footer stays outside the scroll
/// area and its measured height accounts for wrapped action rows on narrow viewports.
/// Only dialogs without a form footer close when the backdrop is clicked.
fn modal_width<T>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    state: &mut T,
    add: impl FnOnce(&mut Ui, &mut T),
    footer: Option<impl FnOnce(&mut Ui, &mut T)>,
) -> bool {
    use solidcraft_ui_kit::{self as kit, Container, Surface};
    let t = Tokens::get();
    let backdrop_closes = footer.is_none();
    let mut closed = false;
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let modal = Container::new(ctx, Surface::Window).modal(egui::Id::unique(id)).frame(frame).show(ctx, |ui| {
        let width = (width + 2.0 * t.space_16).min((ctx.content_rect().width() - 2.0 * t.space_16).max(0.0));
        ui.set_width(width);
        let field_style = ui.style().clone();
        kit::scope(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (header, close) = crate::catalog::form_header(ui, title);
            closed = close;
            Frame::NONE.inner_margin(t.space_16 as i8).show(ui, |ui| {
                ui.set_style(field_style);
                ui.set_width((width - 2.0 * t.space_16).max(0.0));
                ui.spacing_mut().item_spacing.y = t.space_8;
                let footer_id = ui.make_persistent_id("dialog_footer_height");
                let reserved =
                    footer.as_ref().map_or(0.0, |_| ui.data(|data| data.get_temp::<f32>(footer_id)).unwrap_or(t.form_footer_height) + t.space_8);
                let height = (ctx.content_rect().height() - header.height() - 4.0 * t.space_16 - reserved).max(0.0);
                egui::ScrollArea::vertical().id_salt("dialog_body").max_height(height).min_scrolled_height(height).auto_shrink([false, true]).show(
                    ui,
                    |ui| {
                        crate::workspace::describe_scroll_viewport(ui);
                        add(ui, state);
                    },
                );
                if let Some(footer) = footer {
                    let height = ui.scope(|ui| footer(ui, state)).response.rect.height();
                    if (height + t.space_8 - reserved).abs() >= 1.0 {
                        ui.data_mut(|data| data.insert_temp(footer_id, height));
                        ui.ctx().request_repaint();
                    }
                }
            });
        });
    });
    closed || (modal.should_close() && (backdrop_closes || !modal.backdrop_response.clicked()))
}

/// Actions for a form whose secondary save and primary action have independent availability.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FormAction {
    None,
    Cancel,
    Save,
    Primary,
}

/// Use the shared dialog footer. Escape stays with the modal so it can dismiss a dropdown first.
pub fn form_actions(ui: &mut Ui, primary: &str, can_run: bool, save: &str, can_save: bool, scope: &str) -> FormAction {
    use solidcraft_ui_kit::{self as kit, Action, Footer};
    if ui.ctx().memory(|memory| memory.focused().is_none()) {
        ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    }
    let action = kit::footer(
        ui,
        primary,
        "Cancel",
        can_run,
        Footer { apply: Some(save), nothing_to_apply: !can_save, confirm: true, secondary_left: true, ..Default::default() },
    );
    for (slot, key, enabled) in [("dialog:ok", "generate", can_run), ("dialog:apply", "save", can_save), ("dialog:cancel", "cancel", true)] {
        if let Some(rect) = solidcraft_ui_registry::rect_of(slot) {
            crate::automation::region(ui, format!("{scope}:{key}"), rect, enabled);
        }
    }
    match action {
        Action::Ok => FormAction::Primary,
        Action::Apply => FormAction::Save,
        Action::Cancel if !ui.input(|input| input.key_pressed(egui::Key::Escape)) => FormAction::Cancel,
        _ => FormAction::None,
    }
}

/// A save prompt returns a choice without owning the application's save or close lifecycle.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SaveDecision {
    Save,
    Discard,
    Cancel,
}

/// Present the unsaved-work decision with the shared Craft modal, header and action footer.
/// Browser callers omit Save because downloading cannot confirm that a project was kept.
/// Header close, Escape and outside clicks cancel; disabled Save leaves Discard and Cancel
/// available. An unowned Enter never approves a choice.
pub fn save_changes(ctx: &egui::Context, title: &str, message: &str, offer_save: bool, save_enabled: bool) -> Option<SaveDecision> {
    let t = Tokens::get();
    use solidcraft_ui_kit::{self as kit, Container, Surface};
    let mut closed = false;
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let modal = Container::new(ctx, Surface::Window).modal(egui::Id::unique("save_changes")).frame(frame).show(ctx, |ui| {
        let width = (t.form_card_width * 1.75).min((ctx.content_rect().width() - 2. * t.space_16).max(0.));
        ui.set_width(width);
        kit::scope(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            closed = crate::catalog::form_header(ui, title).1;
            Frame::NONE.inner_margin(t.space_16 as i8).show(ui, |ui| {
                ui.set_width((width - 2. * t.space_16).max(0.));
                ui.add(Label::new(message).wrap());
            });
            // Opening a save prompt must not implicitly approve a choice on an unowned Enter.
            if ui.ctx().memory(|memory| memory.focused().is_none()) {
                ui.ctx().input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            }
            let action = kit::footer(
                ui,
                if offer_save { "Save" } else { "" },
                "Cancel",
                save_enabled,
                kit::Footer { apply: Some("Don't Save"), confirm: true, secondary_left: true, ..Default::default() },
            );
            for (slot, name, visible, enabled) in [
                ("dialog:ok", "file:unsaved:save", offer_save, save_enabled),
                ("dialog:apply", "file:unsaved:discard", true, true),
                ("dialog:cancel", "file:unsaved:cancel", true, true),
            ] {
                if visible && let Some(rect) = solidcraft_ui_registry::rect_of(slot) {
                    crate::automation::region(ui, name, rect, enabled);
                }
            }
            action
        })
    });
    if closed || modal.should_close() {
        Some(SaveDecision::Cancel)
    } else {
        match modal.inner {
            kit::Action::Ok => Some(SaveDecision::Save),
            kit::Action::Apply => Some(SaveDecision::Discard),
            kit::Action::Cancel => Some(SaveDecision::Cancel),
            kit::Action::None => None,
        }
    }
}

/// Small dim text, as in a status bar.
pub fn dim(text: impl Into<String>) -> RichText {
    let t = Tokens::get();
    RichText::new(text.into()).size(t.font_small).color(t.text_dim)
}

/// Small error text.
pub fn error(text: impl Into<String>) -> RichText {
    let t = Tokens::get();
    RichText::new(text.into()).size(t.font_small).color(t.error)
}

/// Show one status-bar message: `error` in the error colour if present, otherwise `notice`
/// dimmed, otherwise nothing. The text is cut to the remaining width; hovering shows all of it.
pub fn status_message(ui: &mut Ui, error: Option<&str>, notice: Option<&str>) {
    let (text, rich) = match (error, notice) {
        (Some(text), _) => (text, self::error(text)),
        (None, Some(text)) => (text, dim(text)),
        (None, None) => return,
    };
    ui.add(egui::Label::new(rich).truncate()).on_hover_text(text);
}
