//! Reference text settings shared by several selected footprints, in the Properties panel.
//!
//! Each row shows the value every selected footprint has, or "Mixed" when they differ. Choosing
//! or entering a value changes that one setting on all of them, and each Reset returns one
//! setting to its inherited value, through one `pcb.set_footprint_reference_settings` edit.
//! Reference positions and custom printed text are not offered, so they stay as they are.
use super::mark_property_edit;
use egui::Ui;
use pcbcraft_chrome::{automation, controls, properties, units};
use pcbcraft_engine::{
    board::{reference::Text, view::FootprintView},
    schematic::TextAlign,
};
use serde_json::{Value, json};

/// Stored font IDs with their display labels and live target keys.
const FONTS: [(&str, &str, &str); 2] = [("pcbcraft-technical-1", "Technical", "technical"), ("pcbcraft-stroke-1", "Legacy stroke", "legacy_stroke")];
/// Stored alignments with their display labels and live target keys.
const ALIGNMENTS: [(TextAlign, &str, &str); 3] =
    [(TextAlign::Start, "Left", "left"), (TextAlign::Middle, "Center", "center"), (TextAlign::End, "Right", "right")];
/// Shown and hidden, with their display labels and live target keys.
const VISIBILITY: [(bool, &str, &str); 2] = [(true, "Shown", "shown"), (false, "Hidden", "hidden")];
/// Every setting Reset all returns to its inherited value.
const ALL: [&str; 5] = ["visible", "font", "size", "rotation", "align"];
/// Largest text height the engine accepts, in nanometres.
const MAX_HEIGHT_NM: i64 = 10_000_000;

/// The value all footprints share, or `None` when they differ.
fn common<'a, 'b: 'a, T: PartialEq>(footprints: &'a [FootprintView<'b>], value: impl Fn(&'a FootprintView<'b>) -> T) -> Option<T> {
    let first = value(footprints.first()?);
    footprints.iter().all(|footprint| value(footprint) == first).then_some(first)
}

/// Whether any footprint overrides a setting, so its Reset has something to remove.
fn overridden(footprints: &[FootprintView<'_>], set: impl Fn(&Text) -> bool) -> bool {
    footprints.iter().any(|footprint| footprint.reference_text.as_ref().is_some_and(&set))
}

/// The width a row keeps free for its Reset action, sized like the toolkit's form buttons,
/// including the gap before it.
fn action_width(ui: &Ui) -> f32 {
    let t = pcbcraft_chrome::Tokens::get();
    let text = ui.painter().layout_no_wrap("Reset".to_owned(), egui::TextStyle::Button.resolve(ui.style()), t.text).size().x;
    text.ceil() + 2.0 * t.space_12 + ui.spacing().item_spacing.x
}

/// One labelled row: `control` in the value column and, when `reset` names a setting, a Reset
/// action at the right edge. `reset` is the setting's display name, its live target and whether
/// any footprint overrides it; a row without one keeps the same value width. Returns whether
/// Reset was clicked.
fn row(ui: &mut Ui, label: &str, reset: Option<(&str, String, bool)>, control: impl FnOnce(&mut Ui)) -> bool {
    properties::field(ui, label, |ui| {
        let action = action_width(ui);
        let height = pcbcraft_chrome::Tokens::get().control_height;
        let width = (ui.available_width() - action).max(0.0);
        ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), control);
        let Some((name, handle, enabled)) = reset else { return false };
        let response = controls::bounded_button(ui, ("reference_reset", label), "Reset", action - ui.spacing().item_spacing.x, enabled)
            .on_hover_text(format!("Follow the board or library {name} again"));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("Reset {name}")));
        automation::publish(ui, &response, handle);
        response.clicked()
    })
}

/// A dropdown over `options` (display label, live target key) showing the shared choice or
/// "Mixed". Returns the index of a clicked option the footprints do not already all have.
/// Publishes `handle` for the dropdown and `{handle}:{key}` for each option.
fn choice(ui: &mut Ui, name: &str, handle: &str, current: Option<usize>, options: &[(&str, &str)]) -> Option<usize> {
    let shown = current.and_then(|index| options.get(index)).map_or("Mixed", |option| option.0);
    let mut picked = None;
    let response = controls::Choice::from_id_salt(handle).selected_text(shown).width(ui.available_width()).show_ui(ui, |ui| {
        for (index, (label, key)) in options.iter().enumerate() {
            let option = ui.selectable_label(current == Some(index), *label);
            automation::publish(ui, &option, format!("{handle}:{key}"));
            if option.clicked() && current != Some(index) {
                picked = Some(index);
            }
        }
    });
    response.response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name);
        info.current_text_value = Some(shown.to_owned());
        info
    });
    automation::publish(ui, &response.response, handle);
    picked
}

/// Text typed into one row and not yet committed, for the selection and revision it started from.
#[derive(Clone, Debug)]
struct Draft {
    text: String,
    pass: u64,
    edited: bool,
    error: Option<String>,
}

/// A text field that shows the shared value, or an empty field with a "Mixed" hint. It returns
/// the parsed value once, on Enter or when focus leaves with changed text. Untouched text
/// submits nothing, Escape restores the shown value, and text that does not parse stays
/// editable with its error. `salt` carries the selection and revision, so a draft never reaches
/// another selection, a newer board or another display unit. Publishes `handle`.
fn committed<T>(
    ui: &mut Ui,
    (name, handle): (&str, &str),
    salt: impl std::hash::Hash + std::fmt::Debug,
    shown: Option<String>,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> Option<T> {
    let hint = if shown.is_none() { "Mixed" } else { "" };
    let shown = shown.unwrap_or_default();
    let id = ui.scope_id().with((name, salt, &shown));
    let pass = ui.ctx().cumulative_pass_nr();
    let fresh = || Draft { text: shown.clone(), pass, edited: false, error: None };
    let mut draft = ui.data(|data| data.get_temp::<Draft>(id)).filter(|draft| draft.pass + 1 >= pass).unwrap_or_else(fresh);
    draft.pass = pass;
    let mut value = None;
    ui.vertical(|ui| {
        let response = controls::text_with_hint(ui, &mut draft.text, hint).accessible_name(name);
        automation::publish(ui, &response, handle);
        if response.gained_focus() {
            // Like the other committed Properties fields, focusing selects the value so typing replaces it.
            let mut state = egui::TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&draft.text)));
            state.store(ui.ctx(), response.id);
        }
        if response.changed() {
            (draft.edited, draft.error) = (true, None);
        }
        // egui drops focus on Escape before the board's shortcuts run; keep Escape for the field.
        let escaped = response.has_focus() && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if response.has_focus() && !escaped {
            // Without this lock egui takes the focus on Escape before the field sees the key, and the board clears the selection.
            let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: true, ..Default::default() };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
        }
        if escaped {
            response.surrender_focus();
            draft = fresh();
        } else if response.lost_focus() {
            if draft.edited && draft.text != shown {
                match parse(&draft.text) {
                    Ok(parsed) => (value, draft) = (Some(parsed), fresh()),
                    Err(error) => draft.error = Some(error),
                }
            } else {
                draft = fresh();
            }
        }
        if let Some(error) = &draft.error {
            ui.label(pcbcraft_chrome::shell::error(error.as_str()));
        }
        if response.has_focus() && draft.edited && draft.text != shown {
            mark_property_edit(ui);
        }
        if response.has_focus() || draft.text != shown || draft.error.is_some() {
            ui.data_mut(|data| data.insert_temp(id, draft.clone()));
        } else {
            ui.data_mut(|data| data.remove::<Draft>(id));
        }
    });
    value
}

/// Parse a length in the display unit and require it inside `1..=max_nm`.
fn length(text: &str, unit: units::Unit, max_nm: i64) -> Result<i64, String> {
    let nm = units::parse_length(text, unit).map_err(|error| error.to_string())?;
    if (1..=max_nm).contains(&nm) { Ok(nm) } else { Err(format!("Enter {} to {}", units::label(1, unit), units::label(max_nm, unit))) }
}

/// Parse whole degrees from 0 through 359, with or without a degree sign.
fn degrees(text: &str) -> Result<u16, String> {
    text.trim().trim_end_matches('°').trim().parse::<u16>().ok().filter(|degrees| *degrees < 360).ok_or_else(|| "Enter 0 to 359".to_owned())
}

/// Show the shared reference text settings of two or more selected footprints. Returns at most
/// one `pcb.set_footprint_reference_settings` request: one changed setting, one reset setting or
/// Reset all. The caller adds the board and revision, and the engine applies it to every
/// footprint or to none. Live targets are `reference_settings:{view}:{setting}`, with
/// `:{choice}` per dropdown option, `:reset` per setting and `reference_settings:{view}:reset_all`.
pub(super) fn show(
    ui: &mut Ui,
    footprints: &[FootprintView<'_>],
    unit: units::Unit,
    view: crate::editor_view::ViewId,
    revision: u64,
) -> Option<(&'static str, Value)> {
    let handle = format!("reference_settings:{}", view.0);
    let ids: Vec<&str> = footprints.iter().map(|footprint| footprint.id.as_str()).collect();
    // The unit is part of a draft's identity: a mixed field shows the same empty text in every unit.
    let salt = (view, revision, format!("{unit:?}"), &ids);
    let (mut set, mut reset) = (None, None);
    let target = |setting: &str| format!("{handle}:{setting}");
    let resets = |name: &'static str, setting: &str, any: bool| Some((name, format!("{handle}:{setting}:reset"), any));

    ui.separator();
    ui.horizontal(|ui| {
        ui.strong("Reference text");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let any = overridden(footprints, |text| Text { text: None, ..text.clone() } != Text::default());
            let response = controls::named_button(ui, any, "Reset all", target("reset_all"))
                .on_hover_text("Follow the board and library reference settings again. Positions and custom text stay.");
            if response.clicked() {
                reset = Some(json!(ALL));
            }
        });
    });

    let visible = common(footprints, |footprint| footprint.reference_appearance.visible);
    let current = visible.and_then(|visible| VISIBILITY.iter().position(|option| option.0 == visible));
    let options = VISIBILITY.map(|(_, label, key)| (label, key));
    if row(ui, "Visibility", resets("visibility", "visible", overridden(footprints, |text| text.visible.is_some())), |ui| {
        if let Some(index) = choice(ui, "Reference visibility", &target("visible"), current, &options) {
            set = Some(json!({"visible": VISIBILITY[index].0}));
        }
    }) {
        reset = Some(json!(["visible"]));
    }

    let font = common(footprints, |footprint| footprint.reference_appearance.font.as_str());
    let current = font.and_then(|font| FONTS.iter().position(|option| option.0 == font));
    let options = FONTS.map(|(_, label, key)| (label, key));
    if row(ui, "Font", resets("font", "font", overridden(footprints, |text| text.font.is_some())), |ui| {
        if let Some(index) = choice(ui, "Reference font", &target("font"), current, &options) {
            set = Some(json!({"font": FONTS[index].0}));
        }
    }) {
        reset = Some(json!(["font"]));
    }

    let height = common(footprints, |footprint| footprint.reference_appearance.size.height_nm).map(|nm| units::edit_label(nm, unit));
    if row(ui, "Height", resets("size", "size", overridden(footprints, |text| text.size.is_some())), |ui| {
        if let Some(nm) = committed(ui, ("Reference height", &target("height")), &salt, height, |text| length(text, unit, MAX_HEIGHT_NM)) {
            set = Some(json!({"height_nm": nm}));
        }
    }) {
        reset = Some(json!(["size"]));
    }
    let stroke = common(footprints, |footprint| footprint.reference_appearance.size.stroke_width_nm).map(|nm| units::edit_label(nm, unit));
    row(ui, "Stroke", None, |ui| {
        if let Some(nm) =
            committed(ui, ("Reference stroke width", &target("stroke_width")), &salt, stroke, |text| length(text, unit, MAX_HEIGHT_NM / 2))
        {
            set = Some(json!({"stroke_width_nm": nm}));
        }
    });

    let rotation = common(footprints, |footprint| footprint.reference_appearance.rotation).map(|degrees| format!("{degrees}°"));
    if row(ui, "Rotation", resets("rotation", "rotation", overridden(footprints, |text| text.rotation.is_some())), |ui| {
        if let Some(degrees) = committed(ui, ("Reference rotation", &target("rotation")), &salt, rotation, degrees) {
            set = Some(json!({"rotation": degrees}));
        }
    }) {
        reset = Some(json!(["rotation"]));
    }

    let align = common(footprints, |footprint| footprint.reference_appearance.align);
    let current = align.and_then(|align| ALIGNMENTS.iter().position(|option| option.0 == align));
    let options = ALIGNMENTS.map(|(_, label, key)| (label, key));
    if row(ui, "Alignment", resets("alignment", "align", overridden(footprints, |text| text.align.is_some())), |ui| {
        if let Some(index) = choice(ui, "Reference alignment", &target("align"), current, &options) {
            set = Some(json!({"align": ALIGNMENTS[index].0}));
        }
    }) {
        reset = Some(json!(["align"]));
    }

    let edit = match (reset, set) {
        (Some(reset), _) => json!({"footprints": ids, "reset": reset}),
        (None, Some(set)) => json!({"footprints": ids, "set": set}),
        (None, None) => return None,
    };
    Some((pcbcraft_engine::SET_FOOTPRINT_REFERENCE_SETTINGS, edit))
}
