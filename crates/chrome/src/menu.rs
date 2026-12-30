//! Shared Craft menu surfaces and rows with PCBcraft's popup routing and action glyphs.

use egui::{FontId, Frame, Response, RichText, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use solidcraft_ui_kit::Menu;

use crate::theme::Tokens;

mod icons;
pub use icons::MenuIcon;

/// The surface every menu sits on.
pub fn frame() -> Frame {
    Menu::frame()
}

/// Apply the shared popup frame to egui menu hosts that take their surface from style.
fn popup_style(ui: &mut Ui) {
    let surface = frame();
    let style = ui.style_mut();
    style.spacing.menu_margin = surface.inner_margin;
    style.visuals.menu_corner_radius = surface.corner_radius;
    style.visuals.popup_shadow = surface.shadow;
    style.visuals.window_fill = surface.fill;
    style.visuals.window_stroke = surface.stroke;
}

/// Anchor a popup under its label and restore the caller's style after drawing it. On a bar
/// with its own inks ([`crate::shell::app_bar_ink`]) the trigger label keeps the bar's text ink.
fn top<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<Option<R>> {
    let t = Tokens::get();
    // Read before the popup style replaces the bar's widget inks: the trigger sits on the bar.
    let bar_ink = crate::shell::app_bar_ink(ui);
    let previous = ui.style().clone();
    popup_style(ui);
    let style = ui.style_mut();
    // Fills the bar's height, so an open menu starts below the bar rather than over it.
    style.spacing.button_padding = vec2(t.space_8, t.space_4);
    style.spacing.interact_size.y = t.control_height;
    let text = RichText::new(label).size(t.font_label);
    // On a bar with its own inks the trigger keeps the bar's text colour; the popup keeps the
    // menu surface's colours.
    let text = match bar_ink {
        Some(ink) => text.color(ink.text),
        None => text,
    };
    let response = ui.menu_button(text, |ui| {
        ui.set_min_width(200.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        add(ui)
    });
    ui.set_style(previous);
    crate::automation::publish(ui, &response.response, format!("menu:{label}"));
    response
}

/// Draw a named dropdown with the shared menu surface and radio rows.
pub fn named_choice<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, options: &[(T, &str, &str)], handle: &str) -> bool {
    let before = *value;
    let current = options.iter().find(|(option, _, _)| *option == before).map_or("", |(_, _, name)| *name);
    solidcraft_ui_kit::named_control(ui, label, |ui| {
        let previous = ui.style().clone();
        popup_style(ui);
        let mut picked = false;
        let response = solidcraft_ui_kit::dropdown_menu(ui, label, solidcraft_ui_text::tr_label(current), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (option, key, name) in options {
                if MenuItem::new(solidcraft_ui_text::tr_label(name)).named(&format!("{handle}:{key}")).choice(before == *option).show(ui) {
                    *value = *option;
                    picked = true;
                }
            }
        });
        ui.set_style(previous);
        if picked {
            response.request_focus();
            ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        }
        crate::shell::keep_dropdown_above(ui, &response);
        crate::automation::publish(ui, &response, handle);
    });
    *value != before
}

/// Draw a quick action whose label is available to assistive technology.
/// Disabled actions still show their tooltip and never report a click. The caller runs the action.
/// The glyph takes `ui`'s palette ([`Tokens::for_ui`]), so on a themed app bar it draws in the
/// bar's ink.
pub fn quick_action(ui: &mut Ui, icon: MenuIcon, label: &str, shortcut: &str, enabled: bool) -> Response {
    let t = Tokens::for_ui(ui);
    let (_, rect) = ui.allocate_space(vec2(t.space_24, t.control_height));
    let tooltip = if shortcut.is_empty() { label.to_owned() } else { format!("{label} ({shortcut})") };
    let response = crate::controls::glyph_target_with_hover(ui, ui.scope_id().with(("quick_action", label)), rect, label, &tooltip, enabled, false);
    let mut painter = ui.painter().clone();
    if !enabled {
        painter.multiply_opacity(0.4);
    }
    icon.paint(&painter, rect.center(), t, enabled);
    // The toolkit already shows `tooltip` for enabled pointers; disabled pointers need it explicitly.
    response.on_disabled_hover_text(tooltip)
}

/// Draw a bordered app bar action with its icon leading the visible label. The label and icon
/// keep the body inks even on a themed app bar, as they sit on the shared button's own surface.
pub fn labeled_action(ui: &mut Ui, icon: MenuIcon, label: &str) -> Response {
    let t = Tokens::get();
    let text = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(t.font_label), t.text);
    let width = t.space_16 + t.space_6 + text.size().x + 2.0 * t.space_8;
    let (_, rect) = ui.allocate_space(vec2(width, t.control_height - t.space_2));
    let response = solidcraft_ui_kit::button_at(ui, label, rect, "", solidcraft_ui_kit::Button::Normal).accessible_name(label);
    let painter = ui.painter();
    icon.paint(painter, rect.left_center() + vec2(t.space_8 + t.space_16 / 2.0, 0.0), t, true);
    painter.galley(pos2(rect.left() + t.space_8 + t.space_16 + t.space_6, rect.center().y - text.size().y / 2.0), text, t.text);
    response
}

/// Draw the File trigger and render the fixed-width popup only while it is open.
/// The inner response contains the popup content's return value when it is shown.
/// Long menus scroll within the room below the bar instead of overlapping it.
pub fn file<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<Option<R>> {
    let t = Tokens::get();
    let bar_bottom = ui.max_rect().bottom();
    let max_height = (ui.ctx().content_rect().bottom() - bar_bottom - frame().total_margin().sum().y - t.space_12).max(t.control_height * 3.0);
    top(ui, "File", |ui| {
        ui.set_width(t.control_height * 8.0 + t.space_12);
        let scroll =
            egui::ScrollArea::vertical().id_salt("file_menu").max_height(max_height).min_scrolled_height(max_height).auto_shrink([false, true]);
        scroll
            .show(ui, |ui| {
                crate::workspace::describe_scroll_viewport(ui);
                add(ui)
            })
            .inner
    })
}

/// Definition actions use the same anchored menu surface, rows and keyboard routing as File.
pub fn library<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<Option<R>> {
    top(ui, "Library", add)
}

/// Draw the ? button and, while it is open, the Help menu under it, on the same surface and rows
/// as File. Returns the content's value while the menu shows. Picking a row closes it.
pub fn help<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let t = Tokens::get();
    let response = quick_action(ui, MenuIcon::Help, "Help", "", true);
    // A fixed width, as File has: menu rows fill whatever width they are given. The ? button sits
    // at the right of the bar, so the menu hangs from its right edge.
    egui::Popup::menu(&response)
        .frame(frame())
        .align(egui::RectAlign::BOTTOM_END)
        .show(|ui| {
            ui.set_width(t.control_height * 8.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        })
        .map(|shown| shown.inner)
}

/// Draw a compact button that opens a menu of [`MenuItem`] rows below it, on the same surface as
/// File. `handle` names the button for live control; a disabled button opens nothing. Returns the
/// content's value while the menu shows.
pub fn named_button<R>(ui: &mut Ui, enabled: bool, label: &str, handle: &str, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let t = Tokens::get();
    let response = ui.add_enabled_ui(enabled, |ui| crate::controls::small_button(ui, label)).inner;
    crate::automation::publish_enabled(ui, &response, handle, enabled);
    // A fixed width, as File and Help have: menu rows fill whatever width they are given.
    egui::Popup::menu(&response)
        .frame(frame())
        .show(|ui| {
            ui.set_width(t.control_height * 8.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        })
        .map(|shown| shown.inner)
}

/// Open a menu of [`MenuItem`] rows below `response` when it is clicked, on the same surface as File.
/// `id` is the popup's, so a caller can ask egui whether the menu is open. Rows beyond `max_height`
/// scroll. Returns the content's value while the menu shows.
pub fn list_below<R>(response: &Response, id: egui::Id, max_height: f32, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let t = Tokens::get();
    egui::Popup::menu(response)
        .id(id)
        .frame(frame())
        .show(|ui| {
            ui.set_width(t.control_height * 8.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().max_height(max_height).show(ui, add).inner
        })
        .map(|shown| shown.inner)
}

/// Open a pointer context menu with the same surface and rows as the menu bar.
pub fn context<R>(response: &Response, add: impl FnOnce(&mut Ui) -> R) -> Option<egui::InnerResponse<R>> {
    context_with_click(response, None, add)
}

/// Draw the normal context menu, optionally opening it with an explicitly routed pointer click
/// in `response.layer_id`'s local coordinates.
pub fn context_with_click<R>(response: &Response, routed: Option<egui::Pos2>, add: impl FnOnce(&mut Ui) -> R) -> Option<egui::InnerResponse<R>> {
    let popup = egui::Popup::context_menu(response);
    let anchor = response.id.with("routed_context_anchor");
    if let Some(pos) = routed {
        let pos = response.ctx.layer_transform_to_global(response.layer_id).map_or(pos, |transform| transform * pos);
        response.ctx.data_mut(|d| d.insert_temp(anchor, pos));
    } else if response.secondary_clicked() || !response.context_menu_opened() {
        response.ctx.data_mut(|d| d.remove::<egui::Pos2>(anchor));
    }
    let popup = if let Some(pos) = response.ctx.data(|d| d.get_temp::<egui::Pos2>(anchor)) { popup.at_position(pos) } else { popup };
    let popup = if routed.is_some() { popup.open_memory(egui::SetOpenCommand::Bool(true)) } else { popup };
    popup.frame(frame()).show(|ui| {
        ui.set_min_width(120.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        add(ui)
    })
}

const AUTOMATION_SCOPE: &str = "pcbcraft_menu_automation_scope";

/// Open a context menu whose actions can be addressed within its owning view and mode.
pub fn named_context<R>(response: &Response, scope: String, add: impl FnOnce(&mut Ui) -> R) -> Option<egui::InnerResponse<R>> {
    named_context_with_click(response, scope, None, add)
}

/// Open a named context menu, optionally with an explicitly routed pointer click.
pub fn named_context_with_click<R>(
    response: &Response,
    scope: String,
    routed: Option<egui::Pos2>,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<egui::InnerResponse<R>> {
    context_with_click(response, routed, |ui| with_automation_scope(ui, scope, add))
}

fn automation_scope(ui: &Ui) -> Option<&String> {
    ui.stack().iter().find_map(|stack| stack.tags().get_downcast::<String>(AUTOMATION_SCOPE))
}

fn with_automation_scope<R>(ui: &mut Ui, scope: String, add: impl FnOnce(&mut Ui) -> R) -> R {
    // Egui uses menu kinds to find the popup that owns submenu state.
    ui.scope_builder(egui::UiBuilder::new().ui_stack_info(egui::UiStackInfo::default().with_tag_value(AUTOMATION_SCOPE, scope)), add).inner
}

/// Draw a divider across the popup without expanding its provisional sizing-pass width.
/// Once content is measured, dividers fill the same width as the menu rows.
pub fn separator(ui: &mut Ui) {
    let t = Tokens::get();
    let width = if ui.is_sizing_pass() { ui.min_rect().width() } else { ui.available_width() };
    let (r, _) = ui.allocate_exact_size(vec2(width, t.space_8 + 1.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, egui::Stroke::new(1.0, t.border));
}

/// Activation semantics for a menu row with a check mark.
#[derive(Clone, Copy, Debug)]
pub enum CheckKind {
    /// Select a value without clearing it when it is already selected.
    Choice,
    /// Flip an independent Boolean value on each activation.
    Toggle,
}

/// One row with a label and optional icon and shortcut.
#[derive(Clone, Copy, Debug)]
pub struct MenuItem<'a> {
    pub label: &'a str,
    pub shortcut: &'a str,
    pub enabled: bool,
    icon: Option<MenuIcon>,
    /// A ribbon glyph in the leading column, for rows that repeat a ribbon action.
    tool: Option<crate::workspace::ToolIcon>,
    /// `Some` for a row that displays a check mark when checked.
    checked: Option<(CheckKind, bool)>,
    handle: Option<&'a str>,
    /// Draw the label, shortcut and glyph in the toolkit's danger ink.
    danger: bool,
    /// Paint the row as the keyboard's current row, as the toolkit does for its search rows.
    highlighted: bool,
}

impl<'a> MenuItem<'a> {
    /// Open nested choices from the shared row painter, retaining egui's submenu behavior
    /// and the Craft popup surface. Disabled rows cannot open a submenu.
    pub fn submenu<R>(&self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> Option<egui::InnerResponse<R>> {
        let response = self.row(ui, true);
        if !self.enabled || !ui.is_enabled() {
            return None;
        }
        let scope = automation_scope(ui).map(|scope| format!("{scope}:{}", self.label));
        ui.scope(|ui| {
            popup_style(ui);
            egui::containers::menu::SubMenu::default()
                .show(ui, &response, |ui| if let Some(scope) = scope { with_automation_scope(ui, scope, add) } else { add(ui) })
        })
        .inner
    }

    /// Start with an enabled text row. Use the builders to add a glyph or shortcut.
    pub fn new(label: &'a str) -> Self {
        Self { label, shortcut: "", enabled: true, icon: None, tool: None, checked: None, handle: None, danger: false, highlighted: false }
    }

    /// Mark an action that removes or discards work, such as Delete, with the shared menu's
    /// danger ink on its label, shortcut and glyph. It changes only the row's look: activation,
    /// enabled state and the live MCP target stay the same.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// Paint this row as the one Enter would pick, such as the first match of a typed filter.
    /// It changes only the row's look; the caller handles the keys.
    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    /// Give this action an identity scoped to the object or menu that owns it.
    pub fn named(mut self, handle: &'a str) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Add a theme-aware glyph in the row's leading column.
    pub fn icon(mut self, icon: MenuIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Show a ribbon action's glyph in the leading column, as its ribbon group menu does.
    pub fn tool_icon(mut self, icon: crate::workspace::ToolIcon) -> Self {
        self.tool = Some(icon);
        self
    }

    /// Expose a mutually exclusive choice as a radio button; activation always selects it.
    /// The caller must apply that selection when this row is activated.
    pub fn choice(self, selected: bool) -> Self {
        self.with_check(CheckKind::Choice, selected)
    }

    /// Expose an independent checkbox toggle and report its new state on activation.
    /// The caller must flip the value when this row is activated.
    pub fn toggle(self, checked: bool) -> Self {
        self.with_check(CheckKind::Toggle, checked)
    }

    /// Apply explicit choice or toggle semantics supplied by a ribbon action.
    pub(crate) fn with_check(self, kind: CheckKind, checked: bool) -> Self {
        Self { checked: Some((kind, checked)), ..self }
    }

    /// Display a shortcut in its own column. The caller handles keyboard input.
    pub fn shortcut(mut self, shortcut: &'a str) -> Self {
        self.shortcut = shortcut;
        self
    }

    /// Keep the row visible but prevent activation when disabled.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Draw the row. True when it was clicked, and the menu closes.
    pub fn show(&self, ui: &mut Ui) -> bool {
        self.show_response(ui).clicked()
    }

    /// Draw the row and return its response, so the caller can preview what a hovered row will
    /// do. A click closes the menu, as with [`Self::show`].
    pub fn show_response(&self, ui: &mut Ui) -> Response {
        let response = self.row(ui, false);
        if response.clicked() {
            ui.close();
        }
        response
    }

    /// Draw and size the shared row. Its check state takes precedence over a PCBcraft glyph.
    /// A danger row paints its glyph in the same danger ink the toolkit gives its label.
    fn row(&self, ui: &mut Ui, submenu: bool) -> Response {
        let mut item = solidcraft_ui_kit::MenuItem::new(self.handle.unwrap_or(self.label), self.label, "");
        item.enabled = self.enabled && ui.is_enabled();
        item.shortcut = self.shortcut;
        item.checked = self.checked.map(|(_, checked)| checked);
        item.submenu = submenu;
        item.danger = self.danger;
        item.highlighted = self.highlighted;
        let response = item.show(ui);
        crate::automation::publish_enabled(ui, &response, format!("menu:{}", self.label), self.enabled);
        if let Some(handle) = self.handle {
            crate::automation::publish_enabled(ui, &response, handle, self.enabled);
        } else if let Some(scope) = automation_scope(ui) {
            crate::automation::publish_enabled(ui, &response, format!("{scope}:{}", self.label), self.enabled);
        }
        response.widget_info(|| match self.checked {
            Some((CheckKind::Choice, selected)) => WidgetInfo::selected(Role::RadioButton, item.enabled, selected || response.clicked(), self.label),
            Some((CheckKind::Toggle, checked)) => WidgetInfo::selected(Role::CheckBox, item.enabled, checked ^ response.clicked(), self.label),
            None => WidgetInfo::labeled(Role::Button, item.enabled, self.label),
        });
        if self.checked.is_none() && (self.tool.is_some() || self.icon.is_some()) {
            let t = Tokens::get();
            let shared = solidcraft_theme::Tokens::get();
            let lead = response.rect.left_center() + vec2(shared.control_height / 2.0, 0.0);
            let mut painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(response.rect));
            if !item.enabled {
                painter.multiply_opacity(0.4);
            }
            let danger = self.danger.then_some(shared.form_error);
            if let Some(tool) = self.tool {
                crate::workspace::paint_menu_glyph(&painter, tool, lead, shared.space_16, danger);
            } else if let Some(icon) = self.icon {
                let t = danger.map_or(t, |ink| Tokens { text: ink, text_dim: ink, accent: ink, ..t });
                icon.paint_sized(&painter, lead, shared.space_16, t, item.enabled && (response.hovered() || response.has_focus()));
            }
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hovering an app-bar action paints one tooltip, including when the action is disabled.
    #[test]
    fn quick_action_paints_one_shortcut_tooltip() {
        for (enabled, parent_enabled) in [(true, true), (false, true), (true, false)] {
            let ctx = egui::Context::default();
            crate::install(&ctx);
            ctx.global_style_mut(|style| {
                style.interaction.tooltip_delay = 0.0;
                style.interaction.show_tooltips_only_when_still = false;
            });
            let mut pointer = None;
            let mut render = |frame| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))),
                    time: Some(f64::from(frame) * 0.1),
                    events: pointer.map(egui::Event::PointerMoved).into_iter().collect(),
                    focused: true,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    crate::automation::begin(ui.ctx(), true);
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.add_enabled_ui(parent_enabled, |ui| {
                            let response = quick_action(ui, MenuIcon::Save, "Save Project", "Ctrl+S", enabled);
                            pointer = Some(response.rect.center());
                        });
                    });
                });
                output.textures_delta.clear();
                output
            };
            // Lay out the action before moving the pointer, then let the tooltip settle.
            render(0);
            render(1);
            let output = render(2);
            let text: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(glyphs) => Some(glyphs.galley.job.text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(text, ["Save Project (Ctrl+S)"], "enabled={enabled}, parent_enabled={parent_enabled}");
            let target = crate::automation::targets(&ctx).into_iter().find(|target| target.name == "button:Save Project");
            assert_eq!(target.map(|target| target.enabled), Some(enabled && parent_enabled));
        }
    }

    /// A danger row draws its label in the toolkit's error ink and an ordinary row does not; the
    /// danger style keeps the row's live MCP target and click behaviour.
    #[test]
    fn danger_row_uses_error_ink_and_keeps_target() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))),
            focused: true,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            crate::automation::begin(ui.ctx(), true);
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_width(240.0);
                MenuItem::new("Copy").tool_icon(crate::workspace::ToolIcon::Sheet).shortcut("Ctrl+C").show(ui);
                MenuItem::new("Delete").tool_icon(crate::workspace::ToolIcon::Delete).shortcut("Del").danger().show(ui);
            });
        });
        output.textures_delta.clear();
        let ink = |label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => Some(text.fallback_color),
                _ => None,
            })
        };
        let error = solidcraft_theme::Tokens::get().form_error;
        assert_eq!(ink("Delete"), Some(error));
        assert_eq!(ink("Del"), Some(error), "the shortcut takes the danger ink too");
        assert_ne!(ink("Copy"), Some(error));
        let targets = crate::automation::targets(&ctx);
        assert!(targets.iter().any(|target| target.name == "menu:Delete" && target.enabled));
    }

    /// A danger row whose glyph has a shared master (Delete maps to the pinned `delete` master)
    /// paints the toolkit's danger finish of that master, the same texture `paint_danger` gives,
    /// while an ordinary Delete row paints the theme-coloured master.
    #[test]
    fn danger_row_paints_shared_master_in_danger_finish() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        // Each frame paints one thing; the image textures it uses identify the artwork.
        let textures = |paint: &dyn Fn(&mut Ui)| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))),
                focused: true,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.set_width(240.0);
                    paint(ui);
                });
            });
            output.textures_delta.clear();
            let mut ids: Vec<_> = output.shapes.iter().map(|shape| shape.shape.texture_id()).filter(|id| *id != egui::TextureId::default()).collect();
            ids.dedup();
            ids
        };
        let size = solidcraft_theme::Tokens::get().space_16;
        let danger = textures(&|ui| {
            let rect = egui::Rect::from_center_size(ui.max_rect().center(), vec2(size, size));
            solidcraft_ui_kit::icons::paint_danger(ui.painter(), rect, "delete", 1.0);
        });
        let ordinary = textures(&|ui| {
            MenuItem::new("Delete").tool_icon(crate::workspace::ToolIcon::Delete).shortcut("Del").show(ui);
        });
        let danger_row = textures(&|ui| {
            MenuItem::new("Delete").tool_icon(crate::workspace::ToolIcon::Delete).shortcut("Del").danger().show(ui);
        });
        assert_eq!(danger.len(), 1, "paint_danger draws one image");
        assert_eq!(danger_row, danger, "the danger row's glyph is the danger finish of the shared master");
        assert_eq!(ordinary.len(), 1, "the ordinary row draws its glyph as one image");
        assert_ne!(ordinary, danger, "an ordinary row keeps the theme-coloured master");
    }

    /// Routed context menus convert layer-local click coordinates to global popup coordinates.
    #[test]
    fn context_with_click_converts_routed_anchor_to_global_coordinates() {
        let local_pos = egui::pos2(30.0, 40.0);
        let transform = egui::emath::TSTransform::new(vec2(120.0, 80.0), 1.5);
        let run_case = |layer_transform: Option<egui::emath::TSTransform>| {
            let ctx = egui::Context::default();
            crate::install(&ctx);
            let mut stored_anchor = None;
            let mut origins = Vec::new();
            for (frame, routed) in [(0, Some(local_pos)), (1, None), (2, None)] {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))),
                    time: Some(f64::from(frame) * 0.1),
                    focused: true,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(200.0, 200.0));
                        let response = ui.allocate_rect(rect, Sense::click());
                        if let Some(transform) = layer_transform {
                            ui.ctx().set_transform_layer(response.layer_id, transform);
                        }
                        if let Some(shown) = context_with_click(&response, routed, |ui| MenuItem::new("Inspect").show(ui))
                            && frame > 0
                        {
                            origins.push(shown.response.rect.min);
                        }
                        if frame == 0 {
                            stored_anchor = response.ctx.data(|d| d.get_temp::<egui::Pos2>(response.id.with("routed_context_anchor")));
                        }
                    });
                });
                output.textures_delta.clear();
            }
            (stored_anchor, origins)
        };
        let (identity_anchor, identity) = run_case(None);
        let (transformed_anchor, transformed) = run_case(Some(transform));
        let expected_global = transform * local_pos;
        assert_eq!(identity_anchor, Some(local_pos));
        assert_eq!(transformed_anchor, Some(expected_global));
        assert_eq!(identity.len(), 2, "identity routed menu opens and stays open");
        assert_eq!(transformed.len(), 2, "transformed routed menu opens and stays open");
        for frame in 0..2 {
            assert!(identity[frame].distance(local_pos) <= 8.0, "identity frame {frame} near local click: {:?}", identity[frame]);
            assert!(
                transformed[frame].distance(expected_global) <= 8.0,
                "transformed frame {frame} near global click: {:?} vs {:?}",
                transformed[frame],
                expected_global,
            );
            assert!(
                ((transformed[frame] - identity[frame]) - (expected_global - local_pos)).length() < 0.01,
                "transformed frame {frame} shifted by layer transform: identity={:?}, transformed={:?}",
                identity[frame],
                transformed[frame],
            );
        }
    }
}
