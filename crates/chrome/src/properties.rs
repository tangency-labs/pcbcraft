//! Selection inspectors and detailed forms share the Craft field rhythm and hierarchy.
use crate::{Tokens, fonts};
use egui::{Align, Layout, RichText, Ui, vec2};

/// Render a compact selected-object heading with a secondary value and no instructional copy.
pub fn identity(ui: &mut Ui, reference: &str, value: &str) {
    identity_with_state(ui, reference, value, None);
}

/// [`identity`] with an optional state line under the value, such as "Do not populate", in the
/// body ink so it reads apart from the dimmed value. `None` draws exactly [`identity`].
pub fn identity_with_state(ui: &mut Ui, reference: &str, value: &str, state: Option<&str>) {
    let t = Tokens::get();
    ui.label(RichText::new(reference).font(fonts::interface_heading(ui, t.font_intro)));
    ui.add(egui::Label::new(RichText::new(value).color(t.text_dim)).truncate());
    if let Some(state) = state {
        ui.add(egui::Label::new(RichText::new(state).color(t.text)).truncate());
    }
    ui.add_space(t.space_8);
}

/// Width of the label column every labelled row shares unless a [`label_column`] widens it.
const LABEL_WIDTH: f32 = 72.0;

/// The label column of the innermost [`label_column`]: its width this frame and the widest label
/// drawn in it so far.
#[derive(Clone, Copy, Default)]
struct LabelColumn {
    width: f32,
    widest: f32,
}

fn label_column_id() -> egui::Id {
    egui::Id::unique("properties_label_column")
}

/// Rows added in `add` share a label column as wide as their widest label (measured the frame
/// before), at least the default 72 points and at most `max`; only a label wider than `max` is
/// truncated. Row heights do not change.
pub fn label_column<R>(ui: &mut Ui, max: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let id = ui.scope_id().with("label_column");
    let ctx = ui.ctx().clone();
    let width = ctx.data(|d| d.get_temp::<f32>(id)).unwrap_or(LABEL_WIDTH).min(max);
    let outer = ctx.data_mut(|d| d.remove_temp::<LabelColumn>(label_column_id()));
    ctx.data_mut(|d| d.insert_temp(label_column_id(), LabelColumn { width, widest: 0. }));
    let inner = add(ui);
    let widest = ctx.data_mut(|d| d.remove_temp::<LabelColumn>(label_column_id())).map_or(width, |column| column.widest.ceil().max(LABEL_WIDTH));
    if let Some(outer) = outer {
        ctx.data_mut(|d| d.insert_temp(label_column_id(), outer));
    }
    if ctx.data(|d| d.get_temp::<f32>(id)) != Some(widest) {
        ctx.data_mut(|d| d.insert_temp(id, widest));
        ctx.request_repaint();
    }
    inner
}

/// A row's label, left-aligned in a fixed-width column so every value starts at one x. A longer
/// label is truncated, keeping the row height, and shows in full on hover. (`add_sized` centres
/// a narrower label and lets a wider one push its value right.)
fn label_cell(ui: &mut Ui, label: &str) -> egui::Response {
    let t = Tokens::get();
    let column = ui.ctx().data(|d| d.get_temp::<LabelColumn>(label_column_id()));
    let width = column.map_or(LABEL_WIDTH, |column| column.width);
    let response = ui
        .allocate_ui_with_layout(vec2(width, t.control_height), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(vec2(width, t.control_height));
            ui.add(egui::Label::new(label).truncate())
        })
        .inner;
    if let (Some(column), Some(size)) = (column, response.intrinsic_size()) {
        let widest = column.widest.max(size.x);
        ui.ctx().data_mut(|d| d.insert_temp(label_column_id(), LabelColumn { widest, ..column }));
    }
    response
}

/// One mutually exclusive anchor selection. Every cell has a stable live handle and a
/// spoken label even though the visible control is just a three-by-three group of checks.
pub fn text_anchor(ui: &mut Ui, current: egui::Align2, handle: &str) -> Option<egui::Align2> {
    let mut selected = None;
    field(ui, "Anchor", |ui| {
        let group = ui.vertical(|ui| {
            for (y, row) in [(Align::Min, "top"), (Align::Center, "middle"), (Align::Max, "bottom")] {
                ui.horizontal(|ui| {
                    for (x, column) in [(Align::Min, "left"), (Align::Center, "center"), (Align::Max, "right")] {
                        let choice = egui::Align2([x, y]);
                        let mut checked = current == choice;
                        let name = format!("Text anchor {row} {column}");
                        let response = crate::controls::named_checkbox(ui, &mut checked, "", format!("{handle}:{row}:{column}"))
                            .accessible_name(&name)
                            .on_hover_text(name);
                        if response.clicked() {
                            selected = Some(choice);
                        }
                    }
                });
            }
        });
        crate::automation::publish(ui, &group.response, handle);
    });
    selected
}

/// Align a short label with a flexible field; stacked forms use the same control height.
pub fn field<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        label_cell(ui, label);
        ui.with_layout(Layout::left_to_right(Align::Center), add).inner
    })
    .inner
}

/// Align one focusable control with its visible label and expose the same name to assistive tools.
pub fn labelled_field(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> egui::Response) -> egui::Response {
    ui.horizontal(|ui| {
        let label = label_cell(ui, label);
        ui.with_layout(Layout::left_to_right(Align::Center), add).inner.labelled_by(label.id)
    })
    .inner
}

/// Shared single-line input padding and height keep table cells and labelled forms aligned.
pub fn input(value: &mut String) -> egui::TextEdit<'_> {
    let t = Tokens::get();
    egui::TextEdit::singleline(value)
        .margin(egui::Margin::symmetric(t.space_8 as i8, t.space_4 as i8))
        .min_size(vec2(0., t.control_height))
        .align(egui::Align2::LEFT_CENTER)
}

/// A single-line editable field with a stable accessible name, independent of label placement.
pub fn text(ui: &mut Ui, label: &str, value: &mut String) -> egui::Response {
    text_with_hint(ui, label, value, "")
}

/// [`text`] showing greyed `hint` while the field is empty; the hint is never part of the value.
pub fn text_with_hint(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> egui::Response {
    ui.horizontal(|ui| {
        let label_response = label_cell(ui, label);
        let response = crate::controls::text_with_hint(ui, value, hint).labelled_by(label_response.id);
        crate::automation::publish(ui, &response, format!("field:{label}"));
        response
    })
    .inner
}

/// Register a caller-owned identity for the shared labelled text field.
pub fn named_text(ui: &mut Ui, label: &str, value: &mut String, handle: impl Into<String>) -> egui::Response {
    let response = text(ui, label, value);
    crate::automation::publish(ui, &response, handle);
    response
}

/// [`named_text`] showing greyed `hint` while the field is empty.
pub fn named_text_with_hint(ui: &mut Ui, label: &str, value: &mut String, hint: &str, handle: impl Into<String>) -> egui::Response {
    let response = text_with_hint(ui, label, value, hint);
    crate::automation::publish(ui, &response, handle);
    response
}

/// A labelled multi-line field in the same label column as [`text`], for text whose line breaks
/// are content, such as a sheet note: Enter starts a new line. It shows `rows` lines (1–16,
/// scrolling past them) and takes at most `limit` characters; the caller owns validation. Its
/// accessible name is `label`, and it publishes `field:{label}` and `handle` as live targets.
pub fn named_text_area(ui: &mut Ui, label: &str, value: &mut String, handle: impl Into<String>, rows: usize, limit: usize) -> egui::Response {
    let handle = handle.into();
    ui.horizontal_top(|ui| {
        let label_response = label_cell(ui, label);
        let id = ui.make_persistent_id(("named_text_area", handle.as_str()));
        let response = crate::controls::text_area(ui, label, id, value, rows, limit).labelled_by(label_response.id);
        crate::automation::publish(ui, &response, format!("field:{label}"));
        crate::automation::publish(ui, &response, handle);
        response
    })
    .inner
}

/// A labelled single-line field whose empty state shows `hint` dimmed, such as an inherited
/// value. Its accessible and automation names come from `label`, like [`text`].
pub fn text_hint(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> egui::Response {
    ui.horizontal(|ui| {
        let label_response = label_cell(ui, label);
        let response = solidcraft_ui_kit::text_field_reserving(ui, value, hint, 0.0).1.labelled_by(label_response.id);
        crate::automation::publish(ui, &response, format!("field:{label}"));
        response
    })
    .inner
}

/// Keep a labelled value and its trailing action inside the form, reserving the action's measured width.
/// The returned flag reports only the action. A supplied handle also names the field and its action.
pub fn text_action(ui: &mut Ui, label: &str, value: &mut String, action: &str, handle: Option<&str>) -> bool {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        let label_response = label_cell(ui, label);
        let action_width =
            egui::WidgetText::from(action).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button).size().x
                + ui.spacing().button_padding.x * 2.0
                + ui.spacing().item_spacing.x;
        let field_width = (ui.available_width() - action_width).max(0.0);
        ui.allocate_ui_with_layout(vec2(field_width, t.control_height), Layout::left_to_right(Align::Center), |ui| {
            let response = crate::controls::text(ui, value).labelled_by(label_response.id);
            if let Some(handle) = handle {
                crate::automation::publish(ui, &response, handle);
            }
        });
        let response = crate::controls::bounded_button(ui, label, action, action_width - ui.spacing().item_spacing.x, true);
        if let Some(handle) = handle {
            crate::automation::publish(ui, &response, format!("{handle}:remove"));
        }
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{action} {label}")));
        response.clicked()
    })
    .inner
}

/// A labelled choice field keeps stored enum names separate from readable option labels and
/// supplies an accessible name even when the selected value contains no field identity.
/// The shared dropdown resolves the supplied salt within its UI scope.
pub fn choice(ui: &mut Ui, label: &str, id: impl egui::AsIdSalt, value: &mut String, options: &[(&str, String)]) -> egui::Response {
    choice_control(ui, label, id, value, options, None)
}

/// Name a choice trigger and its open options using a caller-owned feature scope and stable keys.
pub fn named_choice(
    ui: &mut Ui,
    label: &str,
    id: impl egui::AsIdSalt,
    value: &mut String,
    options: &[(&str, String)],
    handle: &str,
) -> egui::Response {
    choice_control(ui, label, id, value, options, Some(handle))
}

/// Choose several stored keys in one labelled dropdown aligned with [`named_choice`]. Each
/// option is a checkbox published as `{handle}:{key}`, and the popup stays open while options
/// are toggled, so a caller can commit every change. `values` keeps the options' order; the
/// trigger reads "None" when nothing is chosen. Callers validate empty or invalid sets.
pub fn named_multi_choice(
    ui: &mut Ui,
    label: &str,
    id: impl egui::AsIdSalt,
    values: &mut Vec<String>,
    options: &[(&str, String)],
    handle: &str,
) -> egui::Response {
    ui.horizontal(|ui| {
        let label = label_cell(ui, label);
        let chosen: Vec<_> = options.iter().filter(|(key, _)| values.iter().any(|value| value == key)).map(|(_, text)| text.as_str()).collect();
        let selected = if chosen.is_empty() { "None".to_owned() } else { chosen.join(", ") };
        let escape = escape_pending(ui);
        let response = solidcraft_ui_kit::dropdown_menu_with_close_behavior(ui, id, &selected, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            for (key, text) in options {
                let mut checked = values.iter().any(|value| value == key);
                if crate::controls::named_checkbox(ui, &mut checked, text, format!("{handle}:{key}")).changed() {
                    if checked {
                        values.push((*key).into());
                    } else {
                        values.retain(|value| value != key);
                    }
                }
            }
            values.sort_by_key(|value| options.iter().position(|(key, _)| key == value));
        });
        release_after_escape(ui, &response, escape);
        crate::shell::keep_dropdown_above(ui, &response);
        crate::automation::publish(ui, &response, handle);
        response.labelled_by(label.id)
    })
    .inner
}

/// Keep ordinary and named choices on the same accessible control and popup path.
fn choice_control(
    ui: &mut Ui,
    label: &str,
    id: impl egui::AsIdSalt,
    value: &mut String,
    options: &[(&str, String)],
    handle: Option<&str>,
) -> egui::Response {
    ui.horizontal(|ui| {
        let label = label_cell(ui, label);
        let selected = options.iter().find(|(key, _)| *key == value.as_str()).map(|(_, text)| text.as_str()).unwrap_or(value.as_str()).to_owned();
        let escape = escape_pending(ui);
        let response = solidcraft_ui_kit::dropdown_menu(ui, id, &selected, |ui| {
            for (key, text) in options {
                let option = ui.selectable_value(value, (*key).into(), text);
                if let Some(handle) = handle {
                    crate::automation::publish(ui, &option, format!("{handle}:{key}"));
                }
            }
        });
        release_after_escape(ui, &response, escape);
        crate::shell::keep_dropdown_above(ui, &response);
        if let Some(handle) = handle {
            crate::automation::publish(ui, &response, handle);
        }
        response.labelled_by(label.id)
    })
    .inner
}

/// Report an unhandled Escape press before a dropdown is shown, for [`release_after_escape`].
fn escape_pending(ui: &Ui) -> bool {
    ui.input(|input| input.key_pressed(egui::Key::Escape))
}

/// Release keyboard focus when this dropdown's open popup consumed a pending Escape.
///
/// The shared dropdown closes its popup on Escape and hands focus back to its trigger, but the
/// application ignores editor shortcuts such as Undo while any widget holds focus. Releasing it
/// here lets Escape followed by Ctrl/Cmd+Z undo the choice just committed. A closed dropdown leaves
/// Escape unconsumed, so other owners of that key keep their behaviour and focus is unchanged.
fn release_after_escape(ui: &Ui, response: &egui::Response, escape_before: bool) {
    if escape_before && !escape_pending(ui) && response.has_focus() {
        response.surrender_focus();
    }
}

/// Compose a value selector with one creation action using the shared dropdown and aligned
/// menu rows. The host owns the selected key and handles creation after the popup dismisses.
pub fn choice_with_action(ui: &mut Ui, label: &str, id: egui::Id, value: &mut String, options: &[(&str, String)], action: &str, scope: &str) -> bool {
    let selected = options.iter().find(|(key, _)| *key == value.as_str()).map(|(_, name)| name.as_str()).unwrap_or("Choose library…");
    let mut create = false;
    field(ui, label, |ui| {
        let response = crate::controls::Choice::from_id_salt(id).selected_text(selected).width(ui.available_width()).show_ui(ui, |ui| {
            for (key, name) in options {
                if crate::MenuItem::new(name).named(&format!("{scope}:source:{key}")).choice(*key == value.as_str()).show(ui) {
                    *value = (*key).into();
                }
            }
            if !options.is_empty() {
                ui.separator();
            }
            create = crate::MenuItem::new(action).named(&format!("{scope}:new")).show(ui);
        });
        crate::automation::publish(ui, &response.response, scope);
    });
    create
}

/// Align a typed selector with the inspector's text fields, using the full value column and shared control height.
pub fn select(ui: &mut Ui, label: &str, id: egui::Id, selected: &str, add: impl FnOnce(&mut Ui)) -> egui::Response {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        let label = ui.add_sized(vec2(72., t.control_height), egui::Label::new(label).halign(Align::Min));
        ui.spacing_mut().interact_size.y = t.control_height;
        let response = egui::ComboBox::from_id_salt(id).width(ui.available_width()).selected_text(selected).show_ui(ui, add).response;
        crate::shell::keep_dropdown_above(ui, &response);
        response.labelled_by(label.id)
    })
    .inner
}

/// Present a whole-degree angle with the same label column, width and height as adjacent inputs.
pub fn angle(ui: &mut Ui, label: &str, degrees: &mut u16) -> egui::Response {
    let t = Tokens::get();
    ui.horizontal(|ui| {
        let label = ui.add_sized(vec2(72., t.control_height), egui::Label::new(label).halign(Align::Min));
        ui.add_sized(vec2(ui.available_width(), t.control_height), egui::DragValue::new(degrees).range(0..=359).suffix("°")).labelled_by(label.id)
    })
    .inner
}

/// Reserve the inspector's heading and action footer when scrolling a form in a short host.
pub fn form_body_height(area: egui::Rect) -> f32 {
    let height = Tokens::get().control_height;
    (area.height() - 6. * height).max(2. * height)
}

/// Distinguish symbol terminal identities from footprint pad identities above mapping rows.
/// Both columns keep the same proportions as [`mapping_choice`] in narrow and wide previews.
pub fn mapping_header(ui: &mut Ui) {
    let t = Tokens::get();
    let label_width = mapping_label_width(ui.available_width());
    ui.horizontal(|ui| {
        field_name(ui, "Symbol terminal", label_width, true);
        ui.label(RichText::new("Footprint pad").size(t.font_small).color(t.text_dim));
    });
}

/// A mapping row uses the Preferences control height and a full-width pad selector.
/// Long terminal names wrap within their column; the accessible name remains complete.
pub fn mapping_choice(ui: &mut Ui, label: &str, id: egui::Id, value: &mut String, options: &[(&str, String)], handle: &str) -> egui::Response {
    let t = Tokens::get();
    let label_width = mapping_label_width(ui.available_width());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = t.space_8;
        ui.spacing_mut().interact_size.y = t.control_height;
        let label = field_name(ui, label, label_width, false);
        let selected = options.iter().find(|(key, _)| *key == value.as_str()).map(|(_, text)| text.as_str()).unwrap_or(value.as_str());
        let response = crate::controls::Choice::from_id_salt(id)
            .width(ui.available_width())
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (key, text) in options {
                    let response = ui.selectable_value(value, (*key).into(), text);
                    let option = if key.is_empty() { format!("{handle}:none") } else { format!("{handle}:value:{key}") };
                    crate::automation::publish(ui, &response, option);
                }
            })
            .response
            .labelled_by(label.id);
        crate::automation::publish(ui, &response, handle);
        response
    })
    .inner
}

/// Edit a terminal's physical pad set in the same aligned row as a single-pad mapping.
/// Checkbox choices keep the popup open; callers validate exclusive ownership across rows.
pub fn mapping_multi_choice(
    ui: &mut Ui,
    label: &str,
    id: egui::Id,
    values: &mut Vec<String>,
    options: &[(&str, String)],
    handle: &str,
) -> egui::Response {
    let t = Tokens::get();
    let label_width = mapping_label_width(ui.available_width());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = t.space_8;
        ui.spacing_mut().interact_size.y = t.control_height;
        let label = field_name(ui, label, label_width, false);
        let selected = if values.is_empty() { "None".into() } else { values.join(", ") };
        let response = solidcraft_ui_kit::dropdown_menu_with_close_behavior(ui, id, &selected, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            for (key, text) in options {
                let mut checked = values.iter().any(|value| value == key);
                if crate::controls::named_checkbox(ui, &mut checked, text, format!("{handle}:value:{key}")).changed() {
                    if checked {
                        values.push((*key).into());
                    } else {
                        values.retain(|value| value != key);
                    }
                }
            }
        });
        crate::shell::keep_dropdown_above(ui, &response);
        crate::automation::publish(ui, &response, handle);
        response.labelled_by(label.id)
    })
    .inner
}

/// Reserve enough of the preview for named terminals without shrinking pad controls off-screen.
fn mapping_label_width(width: f32) -> f32 {
    (width * 0.48).min(Tokens::get().form_label_width * 3.)
}

/// A quarter-turn field shares its label and alignment in compact and expanded properties.
pub fn rotation(ui: &mut Ui, degrees: &mut u16) {
    rotation_control(ui, degrees, None);
}

/// Name the rotation trigger and angle choices using the object's property scope.
pub fn named_rotation(ui: &mut Ui, degrees: &mut u16, handle: &str) {
    rotation_control(ui, degrees, Some(handle));
}

/// Ordinary and named rotation fields use the same shared choice and accessible label.
fn rotation_control(ui: &mut Ui, degrees: &mut u16, handle: Option<&str>) {
    ui.horizontal(|ui| {
        let label = label_cell(ui, "Rotation");
        let response = crate::controls::Choice::from_id_salt("property_rotation")
            .selected_text(format!("{degrees}°"))
            .show_ui(ui, |ui| {
                for rotation in [0, 90, 180, 270] {
                    let response = ui.selectable_value(degrees, rotation, format!("{rotation}°"));
                    if let Some(handle) = handle {
                        crate::automation::publish(ui, &response, format!("{handle}:{rotation}"));
                    }
                }
            })
            .response
            .labelled_by(label.id);
        if let Some(handle) = handle {
            crate::automation::publish(ui, &response, handle);
        }
    });
}

/// Preserve a practical field width in compact hosts, bounded by the actual window edges.
pub fn inspector(ui: &Ui, id: egui::Id, area: egui::Rect, collapsed: bool, add: impl FnOnce(&mut Ui)) -> (egui::Rect, bool) {
    let width = if area.width() < 600.0 { area.width() } else { 260.0 };
    crate::workspace::floating_card_width(ui, id, "Properties", area, collapsed, true, width, add)
}

/// Stack the inspector below Browser on compact hosts instead of overlapping two edge cards.
pub fn inspector_area(mut area: egui::Rect, browser: egui::Rect) -> egui::Rect {
    if area.width() < 600.0 && browser.is_positive() {
        area.min.y = browser.bottom() + Tokens::get().space_8;
    }
    area
}

/// Keep room for the stacked inspector while retaining Browser's header and scrolling tree.
pub fn browser_area(mut area: egui::Rect) -> egui::Rect {
    if area.width() < 600.0 {
        area.max.y = area.top() + area.height() * 0.4;
    }
    area
}

/// Label a quiet field group using the shared heading weight and standard vertical gap.
pub fn section(ui: &mut Ui, title: &str) {
    let t = Tokens::get();
    ui.add_space(t.space_8);
    ui.label(RichText::new(title).font(fonts::interface_heading(ui, t.font_heading)));
    ui.add_space(t.space_4);
}

/// Use two columns only when each can retain a practical field width.
pub fn columns(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    if ui.available_width() >= 600.0 {
        ui.columns(2, |cols| {
            left(&mut cols[0]);
            right(&mut cols[1]);
        });
    } else {
        left(ui);
        ui.separator();
        right(ui);
    }
}

/// Render related sections sequentially in two responsive columns, allowing one shared draft
/// to flow from a chooser into its details without overlapping mutable borrows.
pub fn split(ui: &mut Ui, mut section: impl FnMut(&mut Ui, usize)) {
    if ui.available_width() >= 600.0 {
        ui.columns(2, |columns| {
            section(&mut columns[0], 0);
            section(&mut columns[1], 1);
            let height = columns.iter().map(|column| column.min_rect().height()).fold(0., f32::max);
            for column in columns {
                column.set_min_height(height);
            }
        });
    } else {
        section(ui, 0);
        ui.separator();
        section(ui, 1);
    }
}

/// Give definition previews a bounded canvas with the board palette and normal card insets.
pub fn preview(ui: &mut Ui, paint: impl FnOnce(&egui::Painter, egui::Rect)) {
    let t = Tokens::get();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.file_preview_max_height), egui::Sense::hover());
    ui.painter().rect_filled(rect, t.radius_md, crate::canvas_scheme::active().background);
    paint(&ui.painter().with_clip_rect(rect), rect.shrink(t.space_16));
}

/// Allocate a large footprint canvas with shared sizing, palette and clipping in either host.
/// The response covers the complete canvas; the returned rectangle reserves its inner margin.
pub fn footprint_preview(ui: &mut Ui, label: &str) -> (egui::Rect, egui::Response) {
    let t = Tokens::get();
    let height = if ui.available_width() > 360. { 320. } else { 240. };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Pane, true, label));
    ui.painter_at(rect).rect_filled(rect, t.radius_md, crate::canvas_scheme::active().background);
    (rect.shrink(t.space_12), response)
}

/// Keep a compact inspector's footprint stable across selection changes so a new selection
/// cannot move the canvas's navigation target. The body scrolls in short windows.
pub fn inspector_body(ui: &mut Ui) {
    ui.set_min_height(300.0_f32.min(ui.available_height()));
}

/// Property sections reuse Preferences rather than introducing a separate raised-card style.
pub fn group<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    crate::settings::form_section(ui, title, add)
}

/// Keep an action such as Footprint in the same value column as the editable component fields.
pub fn field_action(ui: &mut Ui, name: &str, action: &str, enabled: bool) -> egui::Response {
    let t = Tokens::get();
    let width = ui.available_width();
    let label_width = field_label_width(width);
    ui.horizontal(|ui| {
        field_name(ui, name, label_width, false);
        crate::controls::bounded_button(
            ui,
            ("field_action", name),
            action,
            (width - label_width - 3. * t.space_8 - 2. * t.space_24).max(40.),
            enabled,
        )
    })
    .inner
}

/// A raised property group establishes hierarchy without adding a separate page or dialog.
pub fn card<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = Tokens::get();
    egui::Frame::new()
        .fill(t.panel_header)
        .stroke(egui::Stroke::new(1., t.dialog_rule))
        .corner_radius(t.radius_md)
        .inner_margin(t.space_12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(fonts::interface_heading(ui, t.font_heading)));
            ui.add_space(t.space_8);
            add(ui)
        })
        .inner
}

/// Column labels keep the visibility eye understandable without repeating a caption on every row.
pub fn field_header(ui: &mut Ui) {
    let t = Tokens::get();
    let width = ui.available_width();
    let label_width = field_label_width(width);
    ui.horizontal(|ui| {
        field_name(ui, "Field", label_width, true);
        field_name(ui, "Content", (width - label_width - 3. * t.space_8 - 2. * t.space_24).max(40.), true);
        field_name(ui, "Link", t.space_24, true);
        ui.label(RichText::new("Visible").small().color(t.text_dim));
    });
}

/// Allocate a left-aligned label column without the centered layout imposed by `add_sized`.
fn field_name(ui: &mut Ui, name: &str, width: f32, header: bool) -> egui::Response {
    let t = Tokens::get();
    ui.allocate_ui_with_layout(vec2(width, t.control_height), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(width);
        let text = if header { RichText::new(name).small().color(t.text_dim) } else { RichText::new(name) };
        ui.add(egui::Label::new(text).halign(Align::Min).wrap())
    })
    .inner
}

/// Editable field rows use a fixed left-aligned name column and the same eye toggle as layers.
/// The accessible input/toggle names do not depend on the displayed icon or column headings.
/// Web values expose an open-link action; `link` names an explicit link action even when its URL is empty.
pub fn field_row(ui: &mut Ui, name: &str, value: &mut String, visible: Option<&mut bool>, link: Option<&str>, handle: &str) -> egui::Response {
    let t = Tokens::get();
    let width = ui.available_width();
    let label_width = field_label_width(width);
    ui.horizontal(|ui| {
        let label = field_name(ui, name, label_width, false);
        let response = ui.add(input(value).desired_width((width - label_width - 3. * t.space_8 - 2. * t.space_24).max(40.))).labelled_by(label.id);
        crate::automation::publish(ui, &response, handle);
        let url = web_link(value);
        if url.is_some() || link.is_some() {
            let label = format!("Open {} link", link.unwrap_or(name));
            let response = crate::menu::quick_action(ui, crate::menu::MenuIcon::ExternalLink, &label, "", url.is_some());
            crate::automation::publish_enabled(ui, &response, format!("{handle}:open_link"), url.is_some());
            if response.clicked()
                && let Some(url) = url
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        } else {
            ui.allocate_space(vec2(t.space_24, t.space_24));
        }
        let visibility = if let Some(visible) = visible {
            let visibility = crate::board::visibility(ui, name, *visible);
            if visibility.clicked() {
                *visible = !*visible;
            }
            visibility
        } else {
            ui.add_enabled_ui(false, |ui| crate::board::visibility(ui, name, false)).inner
        };
        crate::automation::publish(ui, &visibility, format!("{handle}:visibility"));
        response
    })
    .inner
}

/// Long metadata names wrap within the compact column instead of pushing inputs off-screen.
fn field_label_width(width: f32) -> f32 {
    if width >= 600. { Tokens::get().form_label_width * 2. + Tokens::get().space_8 } else { 112. }
}

/// Property navigation uses shared segmented choices, falling back to a dropdown in narrow rows.
pub fn tabs<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, options: &[(T, &str)]) {
    crate::settings::segmented(ui, current, options);
    ui.add_space(Tokens::get().space_8);
}

/// Expose form pages through shared segments, or a named dropdown when the labels cannot fit.
pub fn named_tabs<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, options: &[(T, &str, &str)], scope: &str) {
    let mut selected = options.iter().position(|(option, _, _)| option == current).unwrap_or(options.len());
    let labels = options.iter().map(|(_, _, label)| *label).collect::<Vec<_>>();
    let handles = options.iter().map(|(_, key, _)| format!("{scope}:{key}")).collect::<Vec<_>>();
    let tokens = solidcraft_theme::Tokens::get();
    let required: f32 = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap(
                    solidcraft_ui_text::tr_label(label).to_owned(),
                    solidcraft_ui_kit::type_face::semibold(tokens.font_label),
                    tokens.form_ink,
                )
                .size()
                .x
                .ceil()
                + tokens.space_16
        })
        .sum();
    if ui.available_width() >= required {
        let targets = handles.iter().map(String::as_str).collect::<Vec<_>>();
        solidcraft_ui_kit::segmented(
            ui,
            &mut selected,
            &labels,
            solidcraft_ui_kit::Segments { dense: true, intrinsic: true, enabled: &vec![true; labels.len()], targets: &targets, ..Default::default() },
        );
        for handle in &handles {
            if let Some(rect) = solidcraft_ui_registry::rect_of(handle) {
                crate::automation::region(ui, handle, rect, true);
            }
        }
    } else {
        let current_label = solidcraft_ui_text::tr_label(labels.get(selected).copied().unwrap_or_default());
        let dropdown = crate::controls::Choice::from_id_salt(scope).selected_text(current_label).show_ui(ui, |ui| {
            for (index, (label, handle)) in labels.iter().zip(&handles).enumerate() {
                let option = ui.selectable_value(&mut selected, index, solidcraft_ui_text::tr_label(label));
                crate::automation::publish(ui, &option, handle);
            }
        });
        crate::automation::publish(ui, &dropdown.response, scope);
    }
    if let Some((option, _, _)) = options.get(selected) {
        *current = *option;
    }
    ui.add_space(Tokens::get().space_8);
}

/// Recognize absolute HTTP(S) field links with a nonempty authority. Whitespace, control
/// characters and backslashes are rejected; opening stays a host action, separate from editing.
pub fn web_link(value: &str) -> Option<&str> {
    let value = value.trim();
    let (scheme, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    ((scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !authority.is_empty()
        && !authority.starts_with(':')
        && !value.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\'))
    .then_some(value)
}

/// A canvas-local field editor has no window or popup. It stays inside the owning canvas,
/// uses a readable zoom-aware font and shows validation errors beside the current draft.
#[allow(clippy::too_many_arguments)]
pub fn inline_text(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    value: &mut String,
    canvas: egui::Rect,
    anchor: egui::Rect,
    size: f32,
    focus: bool,
    error: Option<&str>,
) -> egui::Response {
    let t = Tokens::get();
    let font = egui::FontId::proportional(size.clamp(t.font_label, t.font_page_heading * 2.));
    let measured = ui.painter().layout_no_wrap(value.clone(), font.clone(), t.text).size();
    let width = (measured.x + 2. * t.space_8).max(anchor.width()).max(t.space_24 * 4.).min(canvas.width().max(1.));
    let height = (measured.y + 2. * t.space_4).max(t.control_height).min(canvas.height().max(1.));
    let left = (anchor.left() - t.space_8).clamp(canvas.left(), (canvas.right() - width).max(canvas.left()));
    let top = (anchor.center().y - height / 2.).clamp(canvas.top(), (canvas.bottom() - height).max(canvas.top()));
    let rect = egui::Rect::from_min_size(egui::pos2(left, top), vec2(width, height));
    let response = ui.put(rect, input(value).id(id).font(font).char_limit(2048));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
    if focus {
        response.request_focus();
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(value.chars().count()))));
            state.store(ui.ctx(), id);
        }
    }
    if let Some(error) = error {
        ui.painter().rect_stroke(rect, t.radius_sm, egui::Stroke::new(1., t.error), egui::StrokeKind::Outside);
        let below = rect.bottom() + t.space_4;
        let at = if below + t.control_height * 2. < canvas.bottom() { below } else { (rect.top() - t.control_height * 2.).max(canvas.top()) };
        ui.put(
            egui::Rect::from_min_size(egui::pos2(rect.left(), at), vec2((canvas.right() - rect.left()).max(width), t.control_height * 2.)),
            egui::Label::new(RichText::new(error).color(t.error)).wrap(),
        );
    }
    response
}

/// Read-only Library geometry grows with the Preview's width and shares the
/// ordinary symbol/board palettes, card corners, hit target and inset rhythm.
pub fn geometry_preview(ui: &mut Ui, label: &str, footprint: bool) -> (egui::Rect, egui::Response) {
    let height = (ui.available_width() * 0.75).clamp(180., 360.);
    geometry_preview_sized(ui, label, footprint, height)
}

/// A bounded preview canvas lets a catalog show two navigable drawings above its metadata.
pub fn geometry_preview_sized(ui: &mut Ui, label: &str, footprint: bool, height: f32) -> (egui::Rect, egui::Response) {
    let t = Tokens::get();
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height.max(40.)), egui::Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Pane, ui.is_enabled(), label));
    // A symbol sits on the schematic's opaque sheet; a footprint on the board canvas.
    if footprint {
        ui.painter_at(rect).rect_filled(rect, t.radius_md, crate::canvas_scheme::active().background);
    } else {
        ui.painter().extend(crate::paper::card(rect, t.radius_md.into(), t.canvas));
    }
    (rect.shrink(t.space_12), response)
}

#[cfg(test)]
mod link_tests {
    /// Ordinary URL fields open on either host, while non-web values remain plain metadata.
    #[test]
    fn only_absolute_web_links_are_openable() {
        for value in ["https://example.com/data.pdf", "http://localhost:8080/a?b=c#d", "HTTPS://example.com"] {
            assert_eq!(super::web_link(value), Some(value));
        }
        assert_eq!(super::web_link(" https://example.com "), Some("https://example.com"));
        for value in [
            "",
            "~",
            "manual.pdf",
            "file:///tmp/manual.pdf",
            "javascript:alert(1)",
            "https:///file",
            "https://:80/file",
            "https://exa mple.com",
            "https://example.com\nfile",
            "https://example.com\\file",
        ] {
            assert!(super::web_link(value).is_none(), "{value:?}");
        }
    }
}

#[cfg(test)]
mod field_tests {
    use egui::{Pos2, Rect, vec2};

    /// Short and long labels start at one left edge and every value starts at one column.
    #[test]
    fn field_labels_and_values_share_columns() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let labels = ["Code", "Power", "Description", "Manufacturer part", "Supplier order code #"];
        let mut values = Vec::new();
        let output =
            ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 400.))), ..Default::default() }, |ui| {
                for label in labels {
                    values.push(super::field(ui, label, |ui| ui.label("value").rect.left()));
                }
            });
        let label_x: Vec<f32> = labels
            .iter()
            .map(|label| {
                output
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        egui::Shape::Text(text) if text.galley.text() == *label => Some(text.pos.x + text.galley.rect.left()),
                        _ => None,
                    })
                    .unwrap_or(f32::NAN)
            })
            .collect();
        output.drop_without_applying_deltas();
        assert!(label_x.iter().all(|x| (x - label_x[0]).abs() < 0.5), "label x {label_x:?}");
        assert!(values.iter().all(|x| (x - values[0]).abs() < 0.5), "value x {values:?}");
    }

    /// A label column fits its widest label up to the cap, a frame after first measuring it.
    #[test]
    fn label_column_fits_the_widest_label_up_to_its_cap() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let value_x = |max: f32| {
            let mut values = Vec::new();
            for _ in 0..2 {
                values.clear();
                let output =
                    ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 400.))), ..Default::default() }, |ui| {
                        super::label_column(ui, max, |ui| {
                            for label in ["Code", "Manufacturer part"] {
                                values.push(super::field(ui, label, |ui| ui.label("value").rect.left()));
                            }
                        });
                    });
                output.drop_without_applying_deltas();
            }
            assert_eq!(values[0], values[1]);
            values[0]
        };
        let fitted = value_x(300.);
        assert!(fitted > 100., "{fitted}");
        let capped = value_x(80.);
        assert!(capped < 100. && capped > 80., "{capped}");
    }
}
