//! The parts of the window around the canvas: app bar, status bar, dialogs.

use egui::{Align, Frame, Label, Layout, Margin, RichText, Sense, Ui, UiBuilder, vec2};

use crate::{fonts, theme::Tokens, titlebar};

pub use crate::titlebar::{resize_window_edges, set_system_window_buttons};

const BRAND_SVG: &[u8] = include_bytes!("../../../assets/branding/pcbcraft.svg");

/// The `UiStack` tag on the app bar's contents. Widgets look for it up their own stack, so it
/// reaches every control on the bar and nothing egui opens from it: menus, dropdown lists and
/// tooltips are root `Ui`s with their own stacks.
const APP_BAR_TAG: &str = "pcbcraft.app_bar";

/// True when `ui` is part of [`app_bar`]'s contents, so it draws on the bar's fill.
pub fn in_app_bar(ui: &Ui) -> bool {
    ui.stack().iter().any(|frame| frame.tags().contains(APP_BAR_TAG))
}

/// The theme's app bar inks for a widget drawn in `ui`: `Some` only on the bar ([`in_app_bar`])
/// under a theme that gives its bar its own inks ([`Tokens::app_bar_ink`]).
pub fn app_bar_ink(ui: &Ui) -> Option<crate::theme::AppBarInk> {
    Tokens::get().app_bar_ink.filter(|_| in_app_bar(ui))
}

/// Lay out the brand, Home button, file and history actions, project title, and right-side utilities.
/// Pass the project name and whether it has unsaved edits, or `None` for the empty workspace.
/// `home` draws beside the brand, before the separator, and stays at compact widths.
/// An integrated title bar adds desktop controls; the brand, project title and free space move the window.
/// Where the OS draws the window buttons ([`set_system_window_buttons`]), the contents start after them.
/// `actions_enabled` gates Home, file/history actions and utilities, leaving native controls usable.
/// Call [`resize_window_edges`] after dialogs to keep native interactions above their backdrop.
/// The utility callback gets the full bar width to decide which controls fit.
/// The title uses the available space, shrinking before the controls and retaining its unsaved marker.
/// `tabs` supplies optional inline controls before the free native drag area.
///
/// The bar's contents are tagged so [`Tokens::for_ui`] and [`app_bar_ink`] know they are on it.
/// When the theme gives the bar its own inks ([`Tokens::app_bar_ink`]), the brand, project
/// title, separators, window controls, PCBcraft's glyph buttons and egui's own menu buttons,
/// dropdown buttons and labels draw in them. Menus, lists and tooltips opened from the bar keep
/// the body palette, as egui draws them in separate root `Ui`s with the global style.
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
    let t = Tokens::get();
    let ink = t.on_app_bar();
    egui::Panel::top("chrome_app_bar")
        .exact_size(t.control_height + t.space_6)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(t.app_bar).inner_margin(Margin::symmetric(t.space_8 as i8, t.space_2 as i8)))
        .show(ui, |ui| {
            let tagged = UiBuilder::new().ui_stack_info(egui::UiStackInfo::default().with_tag(APP_BAR_TAG));
            ui.scope_builder(tagged, |ui| {
                egui::MenuBar::new()
                    .style(move |style: &mut egui::Style| {
                        egui::menu::menu_style(style);
                        // Set the row height before egui places its first widget so the smaller
                        // brand mark and label share the same center as the full-height controls.
                        style.spacing.interact_size.y = t.control_height;
                        style.spacing.item_spacing.x = t.space_2;
                        if let Some(bar_ink) = t.app_bar_ink {
                            app_bar_visuals(&mut style.visuals, bar_ink);
                        }
                    })
                    .ui(ui, |ui| {
                        if integrated {
                            titlebar::skip_system_buttons(ui);
                        }
                        let bar_width = ui.available_width();
                        let compact = bar_width < 380.0;
                        if compact {
                            ui.spacing_mut().item_spacing.x = 0.0;
                        }
                        let brand = brand(ui, ink, !compact);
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
                                titlebar::window_controls(ui, ink, compact);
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
                        // Keep one layout trigger available after the title and separator.
                        let title_budget = title_room - t.space_24 - 2.0 * ui.spacing().item_spacing.x;
                        if !compact && title_budget > t.space_24 {
                            let title = project_title(ui, name, dirty, project.is_some(), title_budget.min((title_room * 0.5).max(120.)), ink);
                            if integrated {
                                titlebar::drag_area(ui, title, "project");
                            }
                            ui.separator();
                        } else if dirty && title_room >= marker_room {
                            let (rect, _) = ui.allocate_exact_size(vec2(title_room.min(t.space_12), t.control_height), Sense::hover());
                            unsaved_marker(ui, rect, ink);
                        }
                        let mut tabs_area = ui.available_rect_before_wrap();
                        tabs_area.max.x = (controls_left - drag_room).max(tabs_area.left());
                        ui.scope_builder(UiBuilder::new().id_salt("arrangements").max_rect(tabs_area), |ui| {
                            ui.set_clip_rect(tabs_area.intersect(ui.clip_rect()));
                            ui.add_enabled_ui(actions_enabled, tabs);
                        });
                        if integrated {
                            let mut gap = ui.available_rect_before_wrap();
                            gap.max.x = controls_left;
                            titlebar::drag_area(ui, gap, "gap");
                        }
                    });
            });
        });
}

/// Recolour egui's own widgets on the bar with the theme's app bar inks: the File and Library
/// menu buttons, dropdown buttons, plain labels and the separators between groups. Only the
/// bar's style changes; egui draws the menus, lists and tooltips they open with the global style.
fn app_bar_visuals(visuals: &mut egui::Visuals, ink: crate::theme::AppBarInk) {
    // Plain labels drawn by the bar's callbacks follow the bar too, not the body text override.
    visuals.override_text_color = Some(ink.text);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_stroke.color = ink.separator;
    for widget in [&mut widgets.noninteractive, &mut widgets.inactive, &mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
        widget.fg_stroke.color = ink.text;
    }
    widgets.hovered.weak_bg_fill = ink.hover;
    widgets.hovered.bg_fill = ink.hover;
    for widget in [&mut widgets.active, &mut widgets.open] {
        widget.weak_bg_fill = ink.hover_strong;
        widget.bg_fill = ink.hover_strong;
    }
}

/// Draw the approved PCBcraft logo and the product name in `t`'s text, the bar's ink.
/// Return its drag rectangle, including the name when visible. Fall back to the default UI
/// font on the first frame, before egui loads the bundled face.
fn brand(ui: &mut Ui, t: Tokens, show_name: bool) -> egui::Rect {
    let size = t.space_16 + t.space_4;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    egui_extras::install_image_loaders(ui.ctx());
    egui::Image::from_bytes("bytes://pcbcraft/brand.svg", BRAND_SVG).fit_to_exact_size(rect.size()).paint_at(ui, rect);
    if !show_name {
        return rect;
    }
    ui.add_space(t.space_3);
    let font = fonts::interface_heading(ui, t.font_button);
    let name = ui.label(RichText::new("PCBCraft").font(font).color(t.text)).rect;
    ui.add_space(t.space_4);
    rect.union(name)
}

/// Fit the plain project label in `t`'s text (dim without a project), reserving space for its
/// unsaved marker when text truncates.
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

/// Draw the unsaved indicator in `t`'s accent and expose its meaning to pointer and assistive
/// technology users.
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

/// The space left for the document, with the workspace backdrop behind it.
pub fn canvas<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = Tokens::get();
    egui::CentralPanel::default().frame(Frame::new().fill(t.backdrop)).show(ui, add).inner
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
    modal_width(ctx, id, title, width, None, &mut (), |ui, _| add(ui), None::<fn(&mut Ui, &mut ())>)
}

/// The body of a [`resizable_dialog`], in points: the size it opens at, and the smallest size
/// its user can drag it to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DialogSize {
    /// Body size the first time the dialog opens in a session.
    pub default: egui::Vec2,
    /// Smallest body the grips allow, unless the window itself is smaller.
    pub min: egui::Vec2,
}

/// Draw a shared modal whose user can resize it by dragging its left, right or bottom edge or
/// a bottom corner; the title bar still moves it. The body is exactly the chosen size, never
/// more than the window leaves, so `add` can give the room that remains to one part, such as a
/// table sized from `Ui::available_height`. A body that needs more than its size scrolls.
///
/// The chosen size is kept per `id` for the session, like the dialog's position, and is not
/// saved to disk. The grips are the live targets `dialog:{id}:resize:left`, `:right`, `:bottom`,
/// `:bottom_left` and `:bottom_right`. Escape, the header close and outside clicks close the
/// dialog as in [`dialog_width`].
pub fn resizable_dialog(ctx: &egui::Context, id: &str, title: &str, size: DialogSize, add: impl FnOnce(&mut Ui)) -> bool {
    modal_width(ctx, id, title, size.default.x, Some(size), &mut (), |ui, _| add(ui), None::<fn(&mut Ui, &mut ())>)
}

/// The body size of a resizable dialog after `growth` from its grips: the remembered size, or
/// `limits.default` at first, kept between `limits.min` and `max`, which wins when the window is
/// smaller than the minimum. A size the user chose is remembered even while a small window
/// shows less of it, and dragging continues from the size that is shown.
pub(crate) fn resized_body(ui: &Ui, limits: DialogSize, growth: egui::Vec2, max: egui::Vec2) -> egui::Vec2 {
    let key = ui.make_persistent_id("dialog_body_size");
    let chosen = ui.data(|data| data.get_temp::<egui::Vec2>(key)).unwrap_or(limits.default);
    let shown = chosen.max(limits.min).min(max);
    if growth == egui::Vec2::ZERO {
        return shown;
    }
    let resized = (shown + growth).max(limits.min).min(max);
    ui.data_mut(|data| data.insert_temp(key, resized));
    resized
}

/// Where the open dialog `id` was drawn in the latest pass, so its owner can keep what the dialog
/// is about in view beside it. A closed dialog keeps the rectangle it had.
pub fn dialog_rect(ctx: &egui::Context, id: &str) -> Option<egui::Rect> {
    crate::movable_modal::card_rect(ctx, egui::Id::unique(id))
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
    modal_width(ctx, id, title, width, None, state, add, Some(footer))
}

/// Draw the shared header and scrolling body. When present, the footer stays outside the scroll
/// area and its measured height accounts for wrapped action rows on narrow viewports.
/// Only dialogs without a form footer close when the backdrop is clicked. The body reserves the
/// width of its scrollbar so the bar never covers fields, and a reopened dialog starts scrolled
/// to the top.
///
/// With `resize` the user sizes the body through the card's grips (see [`resizable_dialog`]):
/// it is then exactly the size [`resized_body`] gives instead of `width` and the height of its
/// content, still bounded by the viewport.
#[allow(clippy::too_many_arguments)]
fn modal_width<T>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    resize: Option<DialogSize>,
    state: &mut T,
    add: impl FnOnce(&mut Ui, &mut T),
    footer: Option<impl FnOnce(&mut Ui, &mut T)>,
) -> bool {
    use solidcraft_ui_kit as kit;
    let t = Tokens::get();
    let backdrop_closes = footer.is_none();
    let mut closed = false;
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let grips = resize.map(|_| format!("dialog:{id}:resize"));
    let modal = crate::movable_modal::show_resizable(ctx, egui::Id::unique(id), frame, grips.as_deref(), |ui, growth| {
        let room = (ctx.content_rect().size() - egui::Vec2::splat(4.0 * t.space_16) - vec2(0.0, kit::header_height())).max(egui::Vec2::ZERO);
        let resized = resize.map(|limits| resized_body(ui, limits, growth, room));
        let width = (resized.map_or(width, |body| body.x) + 2.0 * t.space_16).min((ctx.content_rect().width() - 2.0 * t.space_16).max(0.0));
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
                // A resized body keeps its height whatever its content needs.
                let height = resized.map_or(height, |body| body.y.min(height));
                let mut body = egui::ScrollArea::vertical()
                    .id_salt("dialog_body")
                    .max_height(height)
                    .min_scrolled_height(height)
                    .auto_shrink([false, resized.is_none()]);
                if opened(ui) {
                    body = body.vertical_scroll_offset(0.0);
                }
                let scroll_style = ui.spacing().scroll;
                ui.scope(|ui| {
                    // Reserve the scrollbar's width beside the fields instead of floating it over
                    // them; scroll areas inside the body keep the theme's own style.
                    ui.spacing_mut().scroll.floating = false;
                    body.show(ui, |ui| {
                        ui.spacing_mut().scroll = scroll_style;
                        crate::workspace::describe_scroll_viewport(ui);
                        add(ui, state);
                    });
                });
                if let Some(footer) = footer {
                    // The modal keeps its last size, so a row that fills the remaining height would
                    // take up what a shorter body gave back, and the body would shrink again.
                    let height = ui
                        .scope(|ui| {
                            ui.set_max_height(t.control_height);
                            footer(ui, state);
                        })
                        .response
                        .rect
                        .height();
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

/// Whether the modal hosting `ui` is shown for the first time since it was last closed, that is
/// it wasn't drawn in the previous pass of this viewport. Records this pass as drawn. A reopened
/// dialog uses it to start scrolled to the top.
fn opened(ui: &Ui) -> bool {
    let id = ui.make_persistent_id("dialog_shown_pass");
    let pass = ui.ctx().cumulative_pass_nr();
    let last = ui.data(|data| data.get_temp::<u64>(id));
    ui.data_mut(|data| data.insert_temp(id, pass));
    last.is_none_or(|last| pass > last.saturating_add(1))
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
    use solidcraft_ui_kit as kit;
    let mut closed = false;
    let frame = kit::navigation_popup_frame().inner_margin(0);
    let modal = crate::movable_modal::show(ctx, egui::Id::unique("save_changes"), frame, |ui| {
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

/// [`dim`] text in `ui`'s palette ([`Tokens::for_ui`]): the bar's dim ink on a themed app bar,
/// such as its version label.
pub fn dim_in(ui: &Ui, text: impl Into<String>) -> RichText {
    let t = Tokens::for_ui(ui);
    RichText::new(text.into()).size(t.font_small).color(t.text_dim)
}

/// Small error text.
pub fn error(text: impl Into<String>) -> RichText {
    let t = Tokens::get();
    RichText::new(text.into()).size(t.font_small).color(t.error)
}

/// Show one status-bar message: `error` in the error colour if present, otherwise `notice`
/// dimmed, otherwise nothing. The text is cut to the remaining width; hovering shows all of it,
/// also while the bar sits in a disabled frame.
pub fn status_message(ui: &mut Ui, error: Option<&str>, notice: Option<&str>) {
    let (text, rich) = match (error, notice) {
        (Some(text), _) => (text, self::error(text)),
        (None, Some(text)) => (text, dim(text)),
        (None, None) => return,
    };
    ui.add(egui::Label::new(rich).truncate()).on_hover_text(text).on_disabled_hover_text(text);
}

#[cfg(test)]
mod tests {
    use egui::{Align, Layout, Rect, vec2};

    /// A form whose body gets shorter keeps its body: the footer's right-aligned action row does
    /// not grow into the freed height, and the rows stay visible above the actions.
    #[test]
    fn a_form_body_that_shrinks_stays_visible() {
        crate::install_text();
        let ctx = egui::Context::default();
        let frame = |rows: &mut usize| {
            let (mut last, mut done) = (Rect::NOTHING, Rect::NOTHING);
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                let body = |ui: &mut egui::Ui, rows: &mut usize| {
                    for row in 0..*rows {
                        last = ui.label(format!("Row {row}")).rect.intersect(ui.clip_rect());
                    }
                };
                super::form_dialog_width(ui.ctx(), "shrinking_form", "Form", 400.0, rows, body, |ui, _| {
                    ui.label("A note above the actions.");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| done = ui.button("Done").rect);
                });
            });
            output.textures_delta.clear();
            (last, done)
        };
        for mut rows in [40, 6, 3] {
            let (last, done) = (0..8).map(|_| frame(&mut rows)).last().expect("eight frames");
            if rows < 40 {
                assert!(last.height() > 8.0 && last.bottom() <= done.top(), "{rows} rows: {last:?} above {done:?}");
                assert!(done.top() - last.bottom() < 80.0, "{rows} rows: no gap between {last:?} and {done:?}");
            }
        }
    }

    /// The actual app-bar loader must retain both board colors at title-bar and icon sizes.
    #[test]
    fn approved_brand_svg_decodes_at_display_sizes() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let uri = "bytes://test/pcbcraft-brand.svg";
        ctx.include_bytes(uri, super::BRAND_SVG);
        for size in [20, 64, 256] {
            let Ok(egui::load::ImagePoll::Ready { image }) = ctx.try_load_image(uri, egui::load::SizeHint::Width(size)) else {
                panic!("logo did not decode at {size} px");
            };
            assert_eq!(image.size, [size as usize; 2]);
            assert!(image.pixels.iter().any(|p| p.a() > 128 && p.g() > p.r() && p.g() > p.b()), "green boards missing");
            assert!(image.pixels.iter().any(|p| p.a() > 128 && p.r() > p.g() && p.g() > p.b()), "gold board missing");
        }
    }
}
