//! Editor pane layout and focus presentation. The host owns views, focus and document state.
mod strip;
pub use strip::*;

use egui::{FontId, Rect, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};

use crate::Tokens;

/// A split retains an explicit orientation; older arrangements keep adaptive layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    #[default]
    Auto,
    Columns,
    Rows,
}

impl SplitAxis {
    /// Legacy automatic splits omit the optional saved orientation field.
    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

/// The incoming pane's position relative to its destination pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DockSide {
    Left,
    Right,
    Top,
    Bottom,
}

impl DockSide {
    /// Explicit edge drops keep their chosen axis when the window is resized.
    pub fn axis(self) -> SplitAxis {
        match self {
            Self::Left | Self::Right => SplitAxis::Columns,
            Self::Top | Self::Bottom => SplitAxis::Rows,
        }
    }

    /// Whether the incoming pane precedes the destination in the split tree.
    pub fn first(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// Lay out two panes with a draggable divider. Narrow windows stack them vertically so each
/// retains usable width. The ratio is presentation state; dragging clamps it to 25–75 percent.
pub fn split(ui: &mut Ui, ratio: &mut f32, axis: SplitAxis) -> [Rect; 2] {
    let t = Tokens::get();
    let rect = ui.available_rect_before_wrap();
    let horizontal = axis == SplitAxis::Columns || (axis == SplitAxis::Auto && rect.width() >= 900.0);
    let extent = if horizontal { rect.width() } else { rect.height() };
    let gap = t.space_12.min(extent);
    let position = |ratio: f32| (extent - gap) * ratio;
    let at = position(*ratio);
    let divider = if horizontal {
        Rect::from_min_max(pos2(rect.left() + at, rect.top()), pos2(rect.left() + at + gap, rect.bottom()))
    } else {
        Rect::from_min_max(pos2(rect.left(), rect.top() + at), pos2(rect.right(), rect.top() + at + gap))
    };
    let response = ui.interact(divider, ui.scope_id().with("editor_divider"), Sense::drag());
    response.widget_info(|| WidgetInfo::labeled(Role::GenericContainer, true, "Resize editor panes"));
    if response.dragged() && extent > gap {
        let delta = if horizontal { response.drag_delta().x } else { response.drag_delta().y };
        *ratio = (*ratio + delta / (extent - gap)).clamp(0.25, 0.75);
    }
    if response.hovered() || response.dragged() {
        let line = if horizontal { [divider.center_top(), divider.center_bottom()] } else { [divider.left_center(), divider.right_center()] };
        ui.painter().line_segment(line, Stroke::new(2., t.accent));
    }
    response.on_hover_cursor(if horizontal { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
    split_rects(rect, *ratio, axis)
}

/// Pure pane geometry shared by rendered dividers and projected drop layouts.
pub fn split_rects(rect: Rect, ratio: f32, axis: SplitAxis) -> [Rect; 2] {
    let horizontal = axis == SplitAxis::Columns || (axis == SplitAxis::Auto && rect.width() >= 900.0);
    let extent = if horizontal { rect.width() } else { rect.height() };
    let gap = Tokens::get().space_12.min(extent);
    let at = (extent - gap) * ratio;
    if horizontal {
        let x = rect.left() + at;
        [Rect::from_min_max(rect.min, pos2(x, rect.bottom())), Rect::from_min_max(pos2(x + gap, rect.top()), rect.max)]
    } else {
        let y = rect.top() + at;
        [Rect::from_min_max(rect.min, pos2(rect.right(), y)), Rect::from_min_max(pos2(rect.left(), y + gap), rect.max)]
    }
}

/// Paint the elevated frame below the peer canvas and its controls.
pub fn peer_card(painter: &egui::Painter, rect: Rect) {
    let frame = crate::workspace::panel_frame(painter.ctx(), true);
    let card = Rect::from_min_max(rect.min + vec2(0., Tokens::get().space_4), rect.max);
    painter.add(frame.shadow.as_shape(card, frame.corner_radius));
    painter.rect_stroke(card, frame.corner_radius, frame.stroke, egui::StrokeKind::Outside);
}

/// Height of a split pane's header, also used to keep workspace cards below it.
pub fn header_height() -> f32 {
    let t = Tokens::get();
    t.space_24 + t.space_8
}

/// Keep shared edge cards below the top pane headers and above any lower row of panes.
/// Their horizontal anchors span the host and do not move when a different pane takes focus.
pub fn panel_area(mut area: Rect, panes: &[Rect], headers: bool, spacing: f32) -> Rect {
    if headers {
        // Split panes are inset from the host. Only a later row limits card height.
        let top = panes.iter().map(Rect::top).reduce(f32::min).unwrap_or(area.top());
        for pane in panes {
            if pane.top() > top {
                area.max.y = area.bottom().min(pane.top() - spacing);
            }
        }
        area.min.y = (top + header_height()).min(area.bottom());
    }
    area
}

/// A pane header addresses its own pane, regardless of keyboard focus.
#[derive(Clone, Copy, Debug)]
pub enum PaneAction {
    OpenBeside,
    Split(DockSide),
    OpenWindow,
    Detach,
    Dock,
    Close,
    Zoom,
    Drag,
}

/// Reserve the same band for both roles. A split's focused view uses a compact drag
/// handle over its own grid, while peers keep a full card header.
/// Keep the entire path accessible when the painted label is elided.
#[allow(clippy::too_many_arguments)]
pub fn pane_header(
    ui: &mut Ui,
    path: &str,
    name: &str,
    scope: &str,
    focused: bool,
    native: bool,
    detached: bool,
    menu: bool,
    split: bool,
) -> (bool, Option<PaneAction>) {
    let t = Tokens::get();
    let spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), header_height()), Sense::hover());
    ui.spacing_mut().item_spacing.y = spacing;
    let font = FontId::proportional(t.font_label);
    let measure = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), t.text);
    let close_width = t.space_24;
    let dock_width = if native && detached { 2.0 * t.space_24 } else { 0.0 };
    let zoom = split && strip.width() > 150.;
    let detach = native && !detached && strip.width() > 180.;
    let tools = (usize::from(zoom) + usize::from(detach)) as f32 * close_width;
    let available = (strip.width() - tools - 2.0 * t.space_4 - 2.0 * t.space_12 - close_width - dock_width).max(0.0);
    let ground = focused && split;
    let mut label = name.to_owned();
    if measure(&label).size().x > available {
        for (index, _) in name.char_indices().skip(1) {
            label = format!("…{}", &name[index..]);
            if measure(&label).size().x <= available {
                break;
            }
        }
    }
    let galley = measure(&label);
    let mut tab = Rect::from_min_max(strip.min + vec2(0., t.space_4), strip.max);
    if ground {
        tab.max.x = (tab.left() + galley.size().x + t.space_24 + t.space_12 + dock_width).min(strip.right() - tools - close_width).max(tab.left());
    }
    let actions_right = if ground { (tab.right() + tools + close_width).min(strip.right()) } else { strip.right() };
    let controls = Rect::from_min_max(tab.min, pos2(actions_right, tab.bottom()));
    let close_rect = Rect::from_min_max(pos2((controls.right() - close_width).max(tab.left()), tab.top()), controls.max);
    let dock_rect = Rect::from_min_max(tab.min, pos2((tab.left() + dock_width).min(close_rect.left()), tab.bottom()));
    let response = ui
        .interact(
            Rect::from_min_max(dock_rect.right_top(), close_rect.left_bottom() - vec2(tools, 0.)),
            ui.scope_id().with("sheet_tab"),
            if native { Sense::click_and_drag() } else { Sense::click() },
        )
        .on_hover_cursor(if !native {
            egui::CursorIcon::Default
        } else if ui.input(|input| input.pointer.primary_down()) {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        });
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, focused, path));
    crate::automation::publish(ui, &response, scope);
    let painter = ui.painter_at(strip);
    let corners = if ground {
        egui::CornerRadius::same((tab.height() / 2.) as u8)
    } else {
        egui::CornerRadius { nw: t.radius_md, ne: t.radius_md, ..Default::default() }
    };
    if ground {
        painter.add(crate::workspace::panel_frame(ui.ctx(), true).shadow.as_shape(tab, corners));
    }
    painter.rect_filled(tab, corners, t.panel_header);
    painter.rect_stroke(tab, corners, Stroke::new(1., t.border), egui::StrokeKind::Inside);
    let left = dock_rect.right() + t.space_12;
    if ground {
        painter.circle_filled(pos2(left, tab.center().y), t.space_3, t.accent);
    }
    let x = if ground { left + t.space_12 } else { left };
    ui.painter_at(response.rect).galley(pos2(x, tab.center().y - galley.size().y / 2.), galley, t.text);
    // Keep the controls mounted as Tab moves focus off the label and between buttons.
    let focus_key = response.id.with("actions_focused");
    let show_actions = !ground
        || ui.rect_contains_pointer(controls.expand(2.))
        || response.has_focus()
        || ui.data(|data| data.get_temp::<bool>(focus_key).unwrap_or(false));
    let mut action = None;
    if show_actions {
        if ground {
            painter.rect_filled(Rect::from_min_max(tab.right_top(), controls.max), t.radius_md, t.panel_header);
        }
        let close = solidcraft_ui_kit::icon_button_at(ui, close_rect, "close", &format!("Close view {path}"));
        crate::automation::publish(ui, &close, format!("{scope}:close"));
        let mut actions_focused = close.has_focus();
        action = close.on_hover_text("Close view").clicked().then_some(PaneAction::Close);
        let mut right = close_rect.left();
        for (visible, key, label, command) in
            [(zoom, "maximize", "Maximize pane", PaneAction::Zoom), (detach, "detach", "Detach pane", PaneAction::Detach)]
        {
            if !visible {
                continue;
            }
            let rect = close_rect.translate(vec2(right - close_rect.right(), 0.));
            right -= close_width;
            let button = if key == "maximize" {
                solidcraft_ui_kit::icon_button_at(ui, rect, "fit", label)
            } else {
                let r = crate::controls::glyph_target(ui, ui.scope_id().with(key), rect, label, true, false);
                crate::menu::MenuIcon::ExternalLink.paint_sized(&painter, rect.center(), t.space_16, t, r.hovered());
                r
            };
            actions_focused |= button.has_focus();
            crate::automation::publish(ui, &button, format!("{scope}:{key}"));
            if button.clicked() {
                action = Some(command);
            }
        }
        ui.data_mut(|data| data.insert_temp(focus_key, actions_focused));
    }
    if zoom && response.double_clicked() {
        action = Some(PaneAction::Zoom);
    }
    if dock_width > 0.0 && dock_rect.width() > t.space_8 {
        let dock = ui.interact(dock_rect, ui.scope_id().with("dock_pane"), Sense::click());
        crate::automation::publish(ui, &dock, format!("{scope}:dock"));
        dock.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Dock in main window"));
        let ink = ui.painter_at(dock_rect);
        let button = dock_rect.shrink(t.space_3);
        ink.rect_filled(button, t.control_radius, if dock.hovered() { t.hover } else { t.panel });
        ink.rect_stroke(button, t.control_radius, Stroke::new(1.0, if dock.has_focus() { t.accent } else { t.border }), egui::StrokeKind::Inside);
        ink.text(dock_rect.center(), egui::Align2::CENTER_CENTER, "Dock", FontId::proportional(t.font_label), t.text);
        if dock.on_hover_text("Dock in main window").clicked() {
            action = Some(PaneAction::Dock);
        }
    }
    if native && response.drag_started_by(egui::PointerButton::Primary) {
        action = Some(PaneAction::Drag);
    }
    if menu {
        tab_menu(&response, scope, native, detached, &mut action);
    }
    (response.on_hover_text(path).clicked(), action)
}

/// Offer the pane header's view actions from its tab's context menu.
fn tab_menu(response: &egui::Response, scope: &str, native: bool, detached: bool, action: &mut Option<PaneAction>) {
    crate::menu::named_context(response, format!("{scope}:menu"), |ui| {
        let mut choices = vec![
            ("Split up", PaneAction::Split(DockSide::Top)),
            ("Split down", PaneAction::Split(DockSide::Bottom)),
            ("Open beside", PaneAction::OpenBeside),
        ];
        if native {
            choices.push(("Open in new window", PaneAction::OpenWindow));
            choices.push(("Detach view", PaneAction::Detach));
            if detached {
                choices.push(("Dock in main window", PaneAction::Dock));
            }
        }
        choices.push(("Close view", PaneAction::Close));
        for (label, choice) in choices {
            if crate::MenuItem::new(label).show(ui) {
                *action = Some(choice);
            }
        }
    });
}

/// The second half created by docking beside a pane, matching the equal split's orientation.
pub fn dock_region(rect: Rect) -> Rect {
    let gap = Tokens::get().space_12;
    if rect.width() >= 900.0 {
        Rect::from_min_max(pos2(rect.center().x + gap / 2.0, rect.top()), rect.max)
    } else {
        Rect::from_min_max(pos2(rect.left(), rect.center().y + gap / 2.0), rect.max)
    }
}

/// Edge bands select explicit split placement; the centre retains ordinary pane movement.
/// Use physical edge distance while preserving an interior region even in very small panes.
pub fn dock_side(rect: Rect, pointer: egui::Pos2) -> Option<DockSide> {
    if !rect.is_positive() || !rect.contains(pointer) {
        return None;
    }
    let extent = rect.width().min(rect.height());
    let band = (extent * 0.22).clamp(20.0, 100.0).min(extent * 0.4);
    [
        (DockSide::Top, pointer.y - rect.top()),
        (DockSide::Bottom, rect.bottom() - pointer.y),
        (DockSide::Left, pointer.x - rect.left()),
        (DockSide::Right, rect.right() - pointer.x),
    ]
    .into_iter()
    .filter(|(_, distance)| *distance <= band)
    .min_by(|a, b| a.1.total_cmp(&b.1))
    .map(|(side, _)| side)
}

/// The incoming half of an explicit split, using the same divider gap as pane layout.
pub fn split_region(rect: Rect, side: DockSide) -> Rect {
    split_rects(rect, 0.5, side.axis())[usize::from(!side.first())]
}

/// Preview the exact half and direction selected by an edge drop.
pub fn split_preview(ui: &Ui, id: egui::Id, rect: Rect, side: DockSide, active: bool, dragging: bool) {
    let caption = match side {
        DockSide::Top => "Split above",
        DockSide::Bottom => "Split below",
        DockSide::Left => "Split left",
        DockSide::Right => "Split right",
    };
    placement_preview(ui, id, split_region(rect, side), caption, active, dragging);
}

/// Full-window placement has a distinct caption and always previews the complete host area.
pub fn window_split_preview(ui: &Ui, id: egui::Id, rect: Rect, side: DockSide, active: bool, dragging: bool) {
    let caption = if side == DockSide::Top { "Split window above" } else { "Split window below" };
    placement_preview(ui, id, split_region(rect, side), caption, active, dragging);
}

/// Animate the area a pane will occupy after docking. The preview and label never take input;
/// calling with `active = false` fades the previous highlight while dragging. Ending a drag
/// clears it immediately so a changed split layout cannot retain an obsolete preview.
pub fn dock_preview(ui: &Ui, id: egui::Id, rect: Rect, active: bool, dragging: bool) {
    placement_preview(ui, id, dock_region(rect), "Dock here", active, dragging);
}

/// Mark the entire existing slot that will receive a pane during an in-window move.
pub fn reorder_preview(ui: &Ui, id: egui::Id, rect: Rect, active: bool, dragging: bool) {
    placement_preview(ui, id, rect, "Move pane here", active, dragging);
}

/// Draw passive, animated placement feedback with an accessible label for its actual region.
fn placement_preview(ui: &Ui, id: egui::Id, rect: Rect, caption: &str, active: bool, dragging: bool) {
    let amount = ui.ctx().animate_bool_with_time(id, active, if dragging { 0.12 } else { 0.0 });
    if amount <= 0.0 && !active {
        return;
    }
    let t = Tokens::get();
    let region = rect.shrink(t.space_4);
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, id));
    painter.rect_filled(region, t.control_radius, t.accent.gamma_multiply(0.22 * amount));
    painter.rect_stroke(region, t.control_radius, Stroke::new(2.0, t.accent.gamma_multiply(amount)), egui::StrokeKind::Inside);
    if active {
        ui.interact(region, id.with("label"), Sense::hover()).widget_info(|| WidgetInfo::labeled(Role::GenericContainer, true, caption));
        let label = painter.layout_no_wrap(caption.to_owned(), FontId::proportional(t.font_label), t.text);
        let badge = Rect::from_center_size(region.center(), label.size() + vec2(t.space_24, t.space_12));
        painter.rect_filled(badge, t.control_radius, t.panel);
        painter.rect_stroke(badge, t.control_radius, Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
        painter.galley(badge.center() - label.size() / 2.0, label, t.text);
    }
}

/// An explicit local drop destination. Hosts validate identities against their own instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowDrop {
    NewWindow,
    Split(DockSide),
    WindowSplit(DockSide),
    Host(u64),
    HostSide(u64, DockSide),
}

/// Captured pointer and valid window-placement capabilities for a pane's destination list.
pub struct WindowDropState {
    pub pointer: Option<egui::Pos2>,
    pub can_detach: bool,
    pub can_split_window: bool,
    pub detaching: bool,
}

/// Show destinations during every native pane drag, including on compositors that hide
/// window positions. Selection uses the host's captured pointer, including a release after
/// native hover leaves the window; the highlighted row is the operation release will commit.
/// The new-window row also highlights while the captured pointer is outside the client.
/// Anchor below the destination pane's header, using the initial press when it is the source.
/// Return the shown bounds so a short or narrow pane can keep control of an overhanging list.
pub fn window_drop_targets(
    ui: &Ui,
    pane: Rect,
    anchor: egui::Pos2,
    targets: &[(u64, String)],
    main: u64,
    state: WindowDropState,
) -> (Option<WindowDrop>, Rect) {
    let mut hovered = None;
    let t = Tokens::get();
    let button_width = ["Above", "Below"]
        .into_iter()
        .map(|label| ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(t.font_label), t.text).size().x)
        .fold(0.0_f32, f32::max)
        + 2.0 * t.space_12;
    let width = (pane.width() - 2.0 * t.space_12).clamp(180.0, 280.0);
    let left = pane.left() + t.space_12;
    let right = (pane.right() - width - t.space_12).max(left);
    let popup = egui::Area::new(ui.scope_id().with("window_drop_targets"))
        .order(egui::Order::Tooltip)
        .fixed_pos(pos2((anchor.x - width).clamp(left, right), pane.top() + header_height() + t.space_4))
        .show(ui.ctx(), |ui| {
            crate::menu::frame().show(ui, |ui| {
                ui.set_width(width);
                let mut choices =
                    vec![(WindowDrop::Split(DockSide::Top), "Split up".to_owned()), (WindowDrop::Split(DockSide::Bottom), "Split down".to_owned())];
                if state.can_split_window {
                    choices.push((WindowDrop::WindowSplit(DockSide::Top), "Split window up".to_owned()));
                    choices.push((WindowDrop::WindowSplit(DockSide::Bottom), "Split window down".to_owned()));
                }
                if state.can_detach {
                    choices.push((WindowDrop::NewWindow, "Open in new window".to_owned()));
                }
                choices.extend(targets.iter().map(|(id, label)| {
                    (
                        WindowDrop::Host(*id),
                        if *id == main { format!("Dock in main window · {label}") } else { format!("Dock in window {id} · {label}") },
                    )
                }));
                for (destination, label) in choices {
                    let (rect, _) = ui.allocate_exact_size(vec2(width, header_height()), Sense::hover());
                    let label_rect = if matches!(destination, WindowDrop::Host(_)) {
                        Rect::from_min_max(rect.min, pos2(rect.right() - 2.0 * button_width, rect.bottom()))
                    } else {
                        rect
                    };
                    let response = ui.interact(label_rect, ui.scope_id().with(("window_drop", label.as_str())), Sense::hover());
                    let under_pointer = state.pointer.is_some_and(|pointer| label_rect.contains(pointer));
                    let selected = under_pointer || (destination == WindowDrop::NewWindow && state.detaching);
                    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &label));
                    let amount = ui.ctx().animate_bool_with_time(response.id, selected, 0.12);
                    ui.painter().rect_filled(rect, t.control_radius, t.accent.gamma_multiply(0.24 * amount));
                    if under_pointer {
                        hovered = Some(destination);
                    }
                    if selected {
                        ui.painter().rect_stroke(rect, t.control_radius, Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
                    }
                    let mut job =
                        egui::text::LayoutJob::simple(label, FontId::proportional(t.font_label), t.text, label_rect.width() - 2.0 * t.space_8);
                    job.wrap.max_rows = 1;
                    let galley = ui.painter().layout_job(job);
                    ui.painter().galley(pos2(rect.left() + t.space_8, rect.center().y - galley.size().y / 2.0), galley, t.text);
                    if let WindowDrop::Host(host) = destination {
                        for (index, (side, text)) in [(DockSide::Top, "Above"), (DockSide::Bottom, "Below")].into_iter().enumerate() {
                            let bounds = Rect::from_min_size(
                                pos2(label_rect.right() + index as f32 * button_width, rect.top()),
                                vec2(button_width, rect.height()),
                            );
                            let selected = state.pointer.is_some_and(|pointer| bounds.contains(pointer));
                            let name = format!("Split {} in window {host}", text.to_lowercase());
                            let button = solidcraft_ui_kit::button_at(
                                ui,
                                &format!("window_drop_{host}_{index}"),
                                bounds,
                                egui::RichText::new(text).size(t.font_label),
                                if selected { solidcraft_ui_kit::Button::Primary } else { solidcraft_ui_kit::Button::Normal },
                            );
                            button.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &name));
                            if selected {
                                hovered = Some(WindowDrop::HostSide(host, side));
                            }
                        }
                    }
                }
            });
        });
    (hovered, popup.response.rect)
}

/// Keep the source pane outlined and shaded until the drag ends, with a brief entrance fade.
pub fn pane_drag_source(ui: &Ui, source: Rect, active: bool) {
    let id = ui.scope_id().with("pane_drag_preview");
    let amount = ui.ctx().animate_bool_with_time(id, active, if active { 0.12 } else { 0.0 });
    if active {
        let t = Tokens::get();
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, id.with("source")));
        painter.rect_filled(source, 0, t.panel.gamma_multiply(0.28 * amount));
        painter.rect_stroke(source.shrink(t.space_4), t.control_radius, Stroke::new(1.0, t.accent.gamma_multiply(amount)), egui::StrokeKind::Inside);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thin panes retain an interior drop region while their visible edges remain selectable.
    #[test]
    fn docking_keeps_a_centre_region_in_thin_and_short_panes() {
        for size in [vec2(30.0, 400.0), vec2(400.0, 30.0), vec2(8.0, 8.0), vec2(100.0, 400.0)] {
            let rect = Rect::from_min_size(pos2(50.0, 80.0), size);
            assert_eq!(dock_side(rect, rect.center()), None);
            for (point, side) in [
                (pos2(rect.left() + 1.0, rect.center().y), DockSide::Left),
                (pos2(rect.right() - 1.0, rect.center().y), DockSide::Right),
                (pos2(rect.center().x, rect.top() + 1.0), DockSide::Top),
                (pos2(rect.center().x, rect.bottom() - 1.0), DockSide::Bottom),
            ] {
                assert_eq!(dock_side(rect, point), Some(side));
            }
        }
        let ordinary = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0));
        assert_eq!(dock_side(ordinary, pos2(99.0, 350.0)), Some(DockSide::Left));
        assert_eq!(dock_side(ordinary, pos2(101.0, 350.0)), None);
        assert_eq!(dock_side(Rect::from_min_size(pos2(0.0, 0.0), vec2(0.0, 400.0)), pos2(0.0, 200.0)), None);
    }
}
