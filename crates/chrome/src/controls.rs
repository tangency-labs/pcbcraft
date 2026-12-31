//! Native command controls rendered by the pinned shared Craft toolkit.
use egui::{Response, Ui, Widget, WidgetText};
use solidcraft_ui_kit::{self as kit, Button};

/// Render a secondary command action with native focus and accessibility.
pub fn button(ui: &mut Ui, label: impl Into<WidgetText>) -> Response {
    let label = label.into();
    let name = format!("button:{}", label.text());
    let response = kit::button(ui, label, Button::Normal);
    crate::automation::publish(ui, &response, name);
    response
}

/// Publish a stable identity alongside the shared button's display label and enabled state.
pub fn named_button(ui: &mut Ui, enabled: bool, label: impl Into<WidgetText>, handle: impl Into<String>) -> Response {
    let response = enabled_button(ui, enabled, label);
    crate::automation::publish(ui, &response, handle);
    response
}

/// Compact command action using shared button styling and native small-button sizing.
pub fn small_button(ui: &mut Ui, label: impl Into<WidgetText>) -> Response {
    let label = label.into();
    let name = format!("button:{}", label.text());
    let response = kit::button(ui, label, Button::Small);
    crate::automation::publish(ui, &response, name);
    response
}

/// Shared plain text field; the caller retains focus, validation and Enter submission.
pub fn text(ui: &mut Ui, value: &mut String) -> Response {
    text_with_hint(ui, value, "")
}

/// Display the current fallback inside an empty text field without editing the saved value.
pub fn text_with_hint(ui: &mut Ui, value: &mut String, hint: &str) -> Response {
    kit::text_field_reserving(ui, value, hint, 0.0).1
}

/// Give a single-line text field keyboard focus with all of `value` selected, so typing
/// replaces a suggested or current name. Call it once, on the frame a form opens, with the
/// field's response and its current text; an empty field simply takes focus. The selection
/// is stored in the field's egui state and takes effect from the next frame.
pub fn focus_and_select_all(ui: &Ui, response: &Response, value: &str) {
    response.request_focus();
    let mut state = egui::TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
    state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(value)));
    state.store(ui.ctx(), response.id);
}

/// Shared section disclosure with native persisted collapse state and an indented body.
/// `open` forces the state for a reveal; ordinary clicks toggle it without editing documents.
/// Sibling sections must supply distinct `id` salts; each arrow inherits that identity.
pub fn collapsing<R>(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    title: &str,
    default_open: bool,
    open: Option<bool>,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    collapsing_control(ui, id, title, default_open, open, None, true, add)
}

/// Give a shared disclosure a stable caller-owned name.
pub fn named_collapsing<R>(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    title: &str,
    default_open: bool,
    open: Option<bool>,
    handle: String,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    collapsing_control(ui, id, title, default_open, open, Some(handle), true, add)
}

/// A named disclosure whose fields stay aligned with the surrounding form.
pub fn named_collapsing_unindented<R>(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    title: &str,
    default_open: bool,
    open: Option<bool>,
    handle: String,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    collapsing_control(ui, id, title, default_open, open, Some(handle), false, add)
}

/// Use the persisted open state unless overridden, with an optionally indented body.
#[allow(clippy::too_many_arguments)]
fn collapsing_control<R>(
    ui: &mut Ui,
    id: impl egui::AsIdSalt,
    title: &str,
    default_open: bool,
    open: Option<bool>,
    handle: Option<String>,
    indent: bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let id = ui.make_persistent_id(id);
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, default_open);
    if let Some(open) = open {
        state.set_open(open);
    }
    let rtl = crate::i18n::is_rtl();
    let height = crate::Tokens::get().control_height;
    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), height));
    let arrow_w = height.min(rect.width()).max(0.0);
    let (arrow, label) = if rtl {
        let arrow = egui::Rect::from_min_max(egui::pos2((rect.max.x - arrow_w).max(rect.min.x), rect.min.y), rect.max);
        let label = egui::Rect::from_min_max(rect.min, egui::pos2(arrow.left(), rect.max.y));
        (arrow, label)
    } else {
        let arrow = egui::Rect::from_min_size(rect.min, egui::vec2(arrow_w, height));
        let label = egui::Rect::from_min_max(arrow.right_top(), rect.max);
        (arrow, label)
    };
    let response = kit::panel_host_control(
        ui,
        id.with("title"),
        label,
        kit::HostChrome {
            label: title,
            icon: None,
            icon_only: false,
            attention: false,
            selected: false,
            enabled: ui.is_enabled(),
            drag: false,
            title: false,
            grip_only: false,
            rtl,
        },
    );
    let expanded = state.is_open();
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), expanded, title));
    let verb_key = if expanded { "ui.collapse" } else { "ui.expand" };
    let verb = solidcraft_ui_text::tr(verb_key);
    let logical_verb = crate::i18n::logical_tr(verb_key);
    let action = format!("{verb} {title}");
    let accessible_action = format!("{logical_verb} {title}");
    let mut arrow_ui = ui.new_child(egui::UiBuilder::new().id_salt(id.with("disclosure")).max_rect(arrow));
    let disclosure = panel_disclosure_button(&mut arrow_ui, arrow, expanded, &accessible_action, &action);
    if let Some(handle) = handle {
        crate::automation::publish(&arrow_ui, &disclosure, handle);
    }
    if response.clicked() || disclosure.clicked() {
        state.toggle(ui);
    }
    if indent {
        state.show_body_indented(&response, ui, add).map(|body| body.inner)
    } else {
        state.show_body_unindented(ui, add).map(|body| body.inner)
    }
}

/// Render a panel disclosure button using shared toolkit chrome, keeping `accessible_label` in
/// logical reading order for screen readers while showing `tooltip_label` in display order.
fn panel_disclosure_button(ui: &mut Ui, rect: egui::Rect, open: bool, accessible_label: &str, tooltip_label: &str) -> Response {
    use kit::BackingTooltipExt as _;
    let t = solidcraft_theme::Tokens::get();
    let response = ui.interact(rect, ui.make_persistent_id("disclosure_button"), egui::Sense::click());
    if response.clicked() {
        response.request_focus();
    }
    if response.hovered() {
        kit::panel_header_hover(ui.painter(), rect);
    }
    let ink = if response.hovered() || response.has_focus() { t.form_ink } else { t.form_dim };
    kit::disclosure(ui.painter(), rect.center(), open, ink);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), open, accessible_label));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(open));
    response.on_hover_cursor(egui::CursorIcon::PointingHand).backing_on_hover_text(tooltip_label)
}

/// A wrapping disclosure with one keyboard stop for the whole heading. The caller owns
/// expansion, so temporary lists need neither persisted state nor a collapsing animation.
pub fn disclosure_heading(ui: &mut Ui, handle: String, title: &str, open: bool) -> Response {
    let t = crate::Tokens::get();
    let side = t.control_height;
    let width = ui.available_width();
    let text = ui.painter().layout(title.to_owned(), egui::TextStyle::Button.resolve(ui.style()), t.text, (width - side).max(1.));
    let (_, rect) = ui.allocate_space(egui::vec2(width, side.max(text.size().y + 4.)));
    let response = ui.interact(rect, ui.make_persistent_id(&handle), egui::Sense::click());
    let expanded = open ^ response.clicked();
    if response.hovered() {
        kit::panel_header_hover(ui.painter(), rect);
    }
    if response.has_focus() {
        ui.painter().add(kit::native_button_focus(ui, &response, rect.shrink(1.)));
    }
    let (arrow_x, text_x) = if crate::i18n::is_rtl() {
        (rect.right() - side / 2., rect.right() - side - text.size().x)
    } else {
        (rect.left() + side / 2., rect.left() + side)
    };
    kit::disclosure(ui.painter(), egui::pos2(arrow_x, rect.center().y), expanded, t.text);
    ui.painter().galley(egui::pos2(text_x, rect.center().y - text.size().y / 2.), text, t.text);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, ui.is_enabled(), expanded, title));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(expanded));
    crate::automation::publish(ui, &response, handle);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Shared bounded multiline text input with an accessible label; the caller owns validation.
pub fn text_area(ui: &mut Ui, label: &str, id: egui::Id, value: &mut String, rows: usize, limit: usize) -> Response {
    kit::text_area(ui, label, id, value, rows, limit)
}

/// Render an enabled or disabled command action without changing its command ownership.
pub fn enabled_button(ui: &mut Ui, enabled: bool, label: impl Into<WidgetText>) -> Response {
    ui.add_enabled_ui(enabled, |ui| button(ui, label)).inner
}

/// A command button sized to its label and drawn with the toolkit's form styling, so it reads as
/// a button in a modal body as it does in forms and panels. Disabled buttons stay visible.
/// `handle` is its stable live MCP target, like [`named_button`]'s.
pub fn form_button(ui: &mut Ui, enabled: bool, label: &str, handle: impl Into<String>) -> Response {
    let t = crate::Tokens::get();
    let text = ui.painter().layout_no_wrap(label.to_owned(), egui::TextStyle::Button.resolve(ui.style()), t.text).size().x;
    let response = bounded_button(ui, label, label, text.ceil() + 2.0 * t.space_12, enabled);
    crate::automation::publish(ui, &response, handle);
    response
}

/// A square, control-height button filled with `color`, for a "change this colour" action
/// beside the thing it colours. `label` stays its accessible name and its live MCP handle
/// (`button:{label}`, as [`bounded_button`] publishes), so it can replace a text button without
/// changing its automation target. Callers add their own hover text.
pub fn swatch_button(ui: &mut Ui, enabled: bool, label: &str, color: egui::Color32) -> Response {
    let t = crate::Tokens::get();
    let side = t.control_height.min(ui.available_width().max(0.0));
    let (_, rect) = ui.allocate_space(egui::vec2(side, t.control_height));
    ui.push_id(label, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            let response = kit::button_at(ui, "swatch", rect, "", Button::Normal);
            let patch = rect.shrink(t.space_6);
            let fill = if enabled { color } else { color.gamma_multiply(0.4) };
            ui.painter().rect_filled(patch, t.space_2 as u8, fill);
            ui.painter().rect_stroke(patch, t.space_2 as u8, egui::Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
            crate::automation::publish(ui, &response, format!("button:{label}"));
            response
        })
        .inner
    })
    .inner
}

/// Width-bounded command field with full accessible text; long labels truncate visually.
pub fn bounded_button(ui: &mut Ui, id: impl egui::AsIdSalt, label: &str, width: f32, enabled: bool) -> Response {
    ui.push_id(id, |ui| {
        let (_, rect) = ui.allocate_space(egui::vec2(width.max(0.0).min(ui.available_width().max(0.0)), crate::Tokens::get().control_height));
        ui.add_enabled_ui(enabled, |ui| {
            ui.scope(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let response = kit::button_at(ui, "command", rect, label, Button::Normal);
                crate::automation::publish(ui, &response, format!("button:{label}"));
                response
            })
            .inner
        })
        .inner
    })
    .inner
}

/// Lay out a dialog footer's actions from the right edge. Add the primary action first, then the
/// one that dismisses the dialog, so every dialog ends in the same order.
pub fn footer_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add).inner
}

/// One action in a [`footer_row`] with a stable automation `handle`. A disabled action stays
/// visible and cannot be clicked.
pub fn footer_action(ui: &mut Ui, enabled: bool, label: &str, primary: bool, handle: impl Into<String>) -> Response {
    let response = ui.add_enabled(enabled, action(label, primary));
    crate::automation::publish(ui, &response, handle);
    response
}

/// Supply a shared action for sized/enabled layouts, retaining their minimum control height.
pub fn action(label: &str, primary: bool) -> impl Widget + '_ {
    move |ui: &mut Ui| {
        let height = ui.spacing().interact_size.y;
        ui.spacing_mut().interact_size.y = height.max(crate::Tokens::get().control_height);
        let response = kit::button(ui, label, if primary { Button::Primary } else { Button::Normal });
        crate::automation::publish(ui, &response, format!("button:{label}"));
        ui.spacing_mut().interact_size.y = height;
        response
    }
}

/// Render a shared checkbox while retaining native change, focus and accessibility responses.
pub fn checkbox(ui: &mut Ui, value: &mut bool, label: impl AsRef<str>) -> Response {
    let label = label.as_ref();
    named_checkbox(ui, value, label, format!("checkbox:{label}"))
}

/// Give an otherwise repeated checkbox its caller-owned automation identity.
pub fn named_checkbox(ui: &mut Ui, value: &mut bool, label: &str, handle: impl Into<String>) -> Response {
    let response = kit::checkbox(ui, label, value);
    crate::automation::publish(ui, &response, handle);
    response
}

/// Search field with a stable host-owned identity and accessible name.
pub fn search(ui: &mut Ui, id: egui::Id, value: &mut String, hint: &str, name: &str) -> Response {
    let response = kit::search_field(ui, id, value, hint).accessible_name(name);
    crate::automation::publish(ui, &response, format!("field:{name}"));
    response
}

/// The longest text the command search field takes: a command id and its values as JSON.
pub const COMMAND_SEARCH_LIMIT: usize = 4096;

/// The shared toolkit's open command search field, outlined as an error when `invalid`.
/// `focus` asks for keyboard focus and moves the caret to the end of the text, so typing
/// continues text the caller put in the field; the caller sets it once per request.
pub fn command_search_field(ui: &mut Ui, query: &mut String, invalid: bool, focus: bool) -> Response {
    let t = solidcraft_theme::Tokens::get();
    let geometry =
        kit::SearchFieldGeometry { height: t.control_height + t.space_8, radius: kit::CommandSearch::field_radius(1.0, false), progress: 1.0 };
    let response =
        kit::CommandSearch::field(ui, query, invalid, focus, true, geometry, None, COMMAND_SEARCH_LIMIT).accessible_name("Search commands");
    // A field that has been edited keeps its caret; one never edited starts at the end anyway.
    if focus && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
        let end = egui::text::CCursor::new(query.chars().count());
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
        state.store(ui.ctx(), response.id);
    }
    crate::automation::publish(ui, &response, "field:Search commands");
    response
}

/// The window that shows open command search, kept for this frame's ribbons.
fn command_search_window() -> egui::Id {
    egui::Id::unique("pcbcraft_command_search_window")
}

/// The ribbon's Search commands control in the window `ctx` draws now.
fn command_search_anchor_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique("pcbcraft_command_search_anchor").with(ctx.viewport_id())
}

/// Say which window shows open command search, `None` when it is closed. Set it once per frame
/// before the ribbons are drawn: that window's ribbon gives its control's place to the field.
pub fn set_command_search_window(ctx: &egui::Context, window: Option<egui::ViewportId>) {
    ctx.data_mut(|data| data.insert_temp(command_search_window(), window));
}

/// Open command search is shown in the window `ctx` draws now.
pub fn command_search_open_here(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<Option<egui::ViewportId>>(command_search_window())).flatten() == Some(ctx.viewport_id())
}

/// Remember where this window's ribbon put its Search commands control, for the open field.
pub fn set_command_search_anchor(ctx: &egui::Context, rect: egui::Rect) {
    let id = command_search_anchor_id(ctx);
    ctx.data_mut(|data| data.insert_temp(id, rect));
}

/// Paint the closed Search commands control in `rect` the way the toolkit draws its closed
/// command search field: an input surface with the magnifier, the hint and the `shortcut` keycap,
/// or just the magnifier when `rect` is narrower than the hint needs. It is painted rather than
/// built from the toolkit's field, whose one fixed identity belongs to the open search, so every
/// window's ribbon can show the control while one of them shows the open field.
pub(crate) fn paint_command_search_closed(ui: &Ui, rect: egui::Rect, shortcut: &str, hovered: bool) {
    use egui::{FontId, Rect, pos2, vec2};
    let t = solidcraft_theme::Tokens::get();
    let painter = ui.painter();
    let ink = if hovered { t.form_primary } else { t.control_border };
    painter.rect(rect, kit::CommandSearch::field_radius(0.0, false), t.input_fill(), t.control_border_stroke(ink), egui::StrokeKind::Inside);
    let icon = vec2(t.space_16, t.space_16);
    if rect.width() + 0.5 < kit::CommandSearch::closed_width(ui.ctx(), (!shortcut.is_empty()).then_some(shortcut)) {
        kit::icons::paint_icon(painter, Rect::from_center_size(rect.center(), icon), "zoom", 1.0);
        return;
    }
    let left = rect.left() + t.space_4;
    kit::icons::paint_icon(painter, Rect::from_min_size(pos2(left, rect.center().y - icon.y / 2.0), icon), "zoom", 1.0);
    let hint = painter.layout_no_wrap(solidcraft_ui_text::tr_label("Search commands").to_owned(), FontId::proportional(t.font_button), t.form_dim);
    painter.galley(pos2(left + icon.x + t.space_4, rect.center().y - hint.size().y / 2.0), hint, t.form_dim);
    if !shortcut.is_empty() {
        let cap = painter.layout_no_wrap(shortcut.to_owned(), FontId::monospace(t.font_small), t.form_dim);
        let size = cap.size() + vec2(t.space_4, t.space_4);
        let key = Rect::from_min_size(pos2(rect.right() - t.space_4 - size.x, rect.center().y - size.y / 2.0), size);
        t.container_rect(painter, key, t.radius_xl.saturating_sub(t.space_6 as u8), t.dialog_footer, t.dialog_rule);
        painter.galley(key.min + vec2(t.space_2, t.space_2), cap, t.form_dim);
    }
}

/// Open command search, expanded in place from the ribbon's Search commands control: the focused
/// field takes the control's place and grows to the left, and the results sheet unfolds directly
/// below it. A window without the control shows it at its top right. `add` fills the sheet and
/// gets the query as typed this frame; `command_line` picks the footer for a typed
/// `id {values}` line. Returns whether a click landed outside the field and the sheet.
pub fn command_search_popup(
    ctx: &egui::Context,
    query: &mut String,
    invalid: bool,
    focus: bool,
    command_line: bool,
    add: impl FnOnce(&mut Ui, &str),
) -> bool {
    let t = solidcraft_theme::Tokens::get();
    let screen = ctx.content_rect().shrink(t.space_8);
    let id = command_search_anchor_id(ctx);
    let anchor = ctx
        .data(|data| data.get_temp::<egui::Rect>(id))
        .unwrap_or_else(|| egui::Rect::from_min_size(screen.right_top() - egui::vec2(t.space_24, 0.0), egui::vec2(t.space_24, t.space_24)));
    let width = kit::CommandSearch::width().min(screen.width());
    let left = (anchor.right() - width).max(screen.left());
    let height = t.control_height + t.space_8;
    let top = (anchor.center().y - height / 2.0).max(screen.top());
    let area = egui::Area::new(egui::Id::unique("pcbcraft_command_search")).order(egui::Order::Foreground).fixed_pos(egui::pos2(left, top)).show(
        ctx,
        |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = t.space_4;
            command_search_field(ui, query, invalid, focus);
            kit::CommandSearch::sheet(ui, width, 1.0, command_line, |ui| add(ui, query));
        },
    );
    area.response.clicked_elsewhere()
}

/// The results sheet's heading: Commands and how many match.
pub fn command_search_heading(ui: &mut Ui, count: usize) {
    kit::CommandSearch::heading(ui, "Commands", count);
}

/// One command search result in the shared toolkit's search row: the title with the typed text
/// in bold and the command id below it. A command that needs typed values carries a `{ }` badge.
pub fn command_search_row(ui: &mut Ui, query: &str, title: &str, id: &str, highlighted: bool, needs_values: bool) -> Response {
    let mut row = kit::MenuItem::new(id, title, "");
    row.highlighted = highlighted;
    row.shortcut = if needs_values { "{ }" } else { "" };
    let response = row.search_row(ui, query, id, needs_values.then_some(kit::SearchBadge::Kind));
    // The kit only paints the highlight; selection tells assistive technology which row Enter runs.
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_selected(highlighted));
    crate::automation::publish(ui, &response, format!("command:{id}"));
    response
}

/// Shared quiet hit target for caller-painted command glyphs. The host owns its bounds,
/// identity and action; toolkit hover/focus/selected chrome preserves disabled behavior.
pub fn glyph_target(ui: &mut Ui, id: egui::Id, bounds: egui::Rect, label: &str, enabled: bool, selected: bool) -> Response {
    glyph_target_with_hover(ui, id, bounds, label, label, enabled, selected)
}

/// Draw a host-identified icon target whose single tooltip is `hover_text`. The toolkit renders the
/// tooltip from the chrome label, so callers that would otherwise stack a second `on_hover_text`
/// pass their full text here. The accessible and automation names always stay the plain `label`.
/// On an app bar whose theme gives it its own inks ([`crate::shell::app_bar_ink`]) the target
/// is drawn by [`app_bar_glyph_target`] instead, so hover and selection read on the bar.
pub fn glyph_target_with_hover(
    ui: &mut Ui,
    id: egui::Id,
    bounds: egui::Rect,
    label: &str,
    hover_text: &str,
    enabled: bool,
    selected: bool,
) -> Response {
    if let Some(ink) = crate::shell::app_bar_ink(ui) {
        return app_bar_glyph_target(ui, id, bounds, label, hover_text, enabled, selected, ink);
    }
    let response = kit::panel_host_control(
        ui,
        id,
        bounds,
        kit::HostChrome {
            label: hover_text,
            icon: None,
            icon_only: true,
            attention: false,
            selected,
            enabled,
            drag: false,
            title: false,
            grip_only: false,
            rtl: crate::i18n::is_rtl(),
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, enabled, label));
    crate::automation::publish_enabled(ui, &response, format!("button:{label}"), enabled);
    response
}

/// The app bar form of [`glyph_target_with_hover`], for a theme whose bar has its own inks: the
/// same hit target, names and single tooltip, with SolidCraft's translucent app bar fills (the
/// strong one while `selected`, the button one while hovered) and a focus ring in the bar's ink.
/// A disabled target, or one in a disabled `Ui`, senses hover only and never reports a click.
#[allow(clippy::too_many_arguments)]
pub fn app_bar_glyph_target(
    ui: &mut Ui,
    id: egui::Id,
    bounds: egui::Rect,
    label: &str,
    hover_text: &str,
    enabled: bool,
    selected: bool,
    ink: crate::theme::AppBarInk,
) -> Response {
    use kit::BackingTooltipExt as _;
    let t = crate::Tokens::get();
    let active = enabled && ui.is_enabled();
    let response = ui.interact(bounds, id, if active { egui::Sense::click() } else { egui::Sense::hover() });
    let fill = if selected {
        Some(ink.hover_strong)
    } else if active && response.hovered() {
        Some(ink.hover_button)
    } else {
        None
    };
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(bounds));
    let paint_bounds = bounds.shrink(t.space_2.min(bounds.width() / 2.0).min(bounds.height() / 2.0));
    if let Some(fill) = fill {
        painter.rect_filled(paint_bounds, t.control_radius, fill);
    }
    if response.has_focus() {
        painter.rect_stroke(paint_bounds, t.radius_sm, egui::Stroke::new(1.5, ink.text), egui::StrokeKind::Inside);
    }
    if active && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, enabled, label));
    crate::automation::publish_enabled(ui, &response, format!("button:{label}"), enabled);
    response.backing_on_hover_text(hover_text)
}

/// A host-identified choice menu rendered by the shared dropdown. The app supplies typed rows
/// and owns their changes; the adapter preserves native response and popup-result handling.
pub struct Choice {
    id: egui::IdSalt,
    selected: String,
    width: Option<f32>,
    label: Option<String>,
}

impl Choice {
    /// Identify the menu within its UI scope, independently of the selected display text.
    pub fn from_id_salt(id: impl egui::AsIdSalt) -> Self {
        Self { id: egui::IdSalt::new(id), selected: String::new(), width: None, label: None }
    }

    /// Identify and label a menu using its field name.
    pub fn from_label(label: &str) -> Self {
        Self { label: Some(label.to_owned()), ..Self::from_id_salt(label) }
    }

    /// Display the current value while preserving full text for accessibility.
    pub fn selected_text(mut self, text: impl Into<WidgetText>) -> Self {
        self.selected = text.into().text().to_owned();
        self
    }

    /// Bound the trigger and popup to the requested nonnegative width and available UI space.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width.max(0.0));
        self
    }

    /// Fit the trigger and its popup to the selected text and the widest of `rows`, so choosing
    /// another row does not resize the menu. The available width still bounds it; text that needs
    /// more is truncated, so give it in hover text too.
    pub fn fit<'a>(self, ui: &Ui, rows: impl IntoIterator<Item = &'a str>) -> Self {
        let spacing = ui.spacing();
        let frame = 2.0 * (spacing.button_padding.x + spacing.icon_spacing) + spacing.icon_width;
        let font = egui::TextStyle::Button.resolve(ui.style());
        let width = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::PLACEHOLDER).size().x;
        let widest = rows.into_iter().map(width).fold(width(&self.selected), f32::max);
        self.width(widest.ceil() + frame)
    }

    /// Draw shared dropdown chrome and run the host's rows only while its popup is open.
    /// Escape closes the popup before it can dismiss an enclosing modal.
    pub fn show_ui<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<Option<R>> {
        let width = self.width.unwrap_or(ui.spacing().combo_width).min(ui.available_width().max(0.0));
        let mut inner = None;
        let draw = |ui: &mut Ui| {
            let response = kit::bounded_dropdown_menu(ui, self.id, &self.selected, width, |ui| inner = Some(add(ui)));
            crate::shell::keep_dropdown_above(ui, &response);
            response
        };
        let response = if let Some(label) = &self.label {
            ui.horizontal(|ui| {
                let label = ui.label(label);
                draw(ui).labelled_by(label.id)
            })
            .inner
        } else {
            draw(ui)
        };
        if let Some(label) = &self.label {
            crate::automation::publish(ui, &response, format!("field:{label}"));
        }
        egui::InnerResponse { inner, response }
    }
}

/// One-line form warning with the toolkit's shared warning glyph and colour, so the icon and
/// the words carry the message together. `key` names the line for scenario tests.
pub fn warning(ui: &mut Ui, key: &str, label: &str) -> Response {
    kit::check_status_line(ui, key, label, kit::CheckStatus::Warning)
}

/// Determinate operation progress using the pinned toolkit's accessible meter and tokens.
pub fn progress(ui: &mut Ui, key: &str, fraction: f32) -> Response {
    kit::progress(ui, key, fraction)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drc_disclosure_wraps_and_reports_the_callers_expansion_state() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::install(&ctx);
        let title = "Unrouted connections not checked · Warning · 2 on this page of 14 matches";
        let mut id = None;
        for open in [false, true] {
            let mut output = ctx.run_ui(
                egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(220., 200.))), ..Default::default() },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let row = disclosure_heading(ui, "test_group".into(), title, open);
                        assert_eq!(row.id, *id.get_or_insert(row.id));
                        assert!(row.rect.height() > crate::Tokens::get().control_height);
                        assert!(ui.clip_rect().contains_rect(row.rect));
                    });
                },
            );
            output.textures_delta.clear();
            let update = output.platform_output.accesskit_update.unwrap();
            let (_, node) = update.nodes.iter().find(|(_, node)| node.label() == Some(title)).unwrap();
            assert_eq!(node.role(), egui::Role::DisclosureTriangle);
            assert_eq!(node.is_expanded(), Some(open));
        }
    }

    #[test]
    fn collapsing_disclosure_uses_logical_hebrew_accessible_name() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::install(&ctx);
        let _guard = solidcraft_ui_text::scope(crate::i18n::HEBREW);
        let mut output = ctx.run_ui(
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 200.0))), ..Default::default() },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    collapsing(ui, "test_section", "Details", false, None, |ui| {
                        ui.label("Body");
                    });
                });
            },
        );
        output.textures_delta.clear();
        let labels: Vec<&str> = output
            .platform_output
            .accesskit_update
            .as_ref()
            .map(|update| update.nodes.iter().filter_map(|(_, node)| node.label()).collect())
            .unwrap_or_default();
        assert!(labels.contains(&"הרחבה Details"), "expected logical Hebrew accessible label in {labels:?}");
    }

    /// A tooltip that adds a shortcut must not replace the automation/accessibility name. The
    /// toolkit renders the tooltip from the chrome label, so the helper restores the plain label.
    #[test]
    fn glyph_tooltip_keeps_the_plain_accessible_name() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::install(&ctx);
        let mut output = ctx.run_ui(
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 200.0))), ..Default::default() },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    glyph_target_with_hover(
                        ui,
                        ui.scope_id().with("save"),
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(24.0, 24.0)),
                        "Save Project",
                        "Save Project (Ctrl+S)",
                        true,
                        false,
                    );
                });
            },
        );
        output.textures_delta.clear();
        let labels: Vec<&str> = output
            .platform_output
            .accesskit_update
            .as_ref()
            .map(|update| update.nodes.iter().filter_map(|(_, node)| node.label()).collect())
            .unwrap_or_default();
        assert!(labels.contains(&"Save Project"), "plain automation name lost in {labels:?}");
        assert!(!labels.contains(&"Save Project (Ctrl+S)"), "tooltip text leaked into the accessible name in {labels:?}");
    }
}
