//! Preferences › Appearance › Theme: the shared toolkit's theme browser, composed for PCBcraft.
//! The cards are System, Dark and Light, then the toolkit's built-in themes, then the person's
//! imported theme files. The app owns the saved choice and the imported files; this module only
//! draws them and reports what was asked for.

use egui::Ui;
use solidcraft_theme::Tokens as SharedTokens;
use solidcraft_ui_kit as kit;

use crate::theme::{ThemeFile, theme_files};

/// Where a choice comes from, shown under its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// System, Dark or Light: PCBcraft's own palettes.
    Mode,
    /// A theme shipped with the shared toolkit.
    BuiltIn,
    /// A theme file the person imported.
    Imported,
}

/// One card in the browser.
#[derive(Clone, Debug)]
pub struct Choice {
    /// `system`, `dark`, `light`, or a theme file's ID.
    pub id: String,
    pub name: String,
    pub source: Source,
    /// Whether the card's palette is dark-based.
    pub dark: bool,
    /// The resolved palette the card's picture is drawn from.
    palette: SharedTokens,
}

/// What the person asked for this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Use the theme with this ID.
    Choose(String),
    /// Open the file picker to import a theme file.
    Import,
    /// Remove the imported theme with this ID.
    Remove(String),
}

/// Every theme on offer, in browser order: System, Dark and Light, the built-in themes, then
/// `custom`. `system_dark` picks the picture of the System card.
pub fn choices(custom: &[ThemeFile], system_dark: bool) -> Vec<Choice> {
    let mode = |id: &str, name: &str, dark: bool| Choice {
        id: id.into(),
        name: name.into(),
        source: Source::Mode,
        dark,
        palette: if dark { SharedTokens::dark() } else { SharedTokens::light() },
    };
    let file = |theme: &ThemeFile, source| Choice {
        id: theme.id.clone(),
        name: theme.name.clone(),
        source,
        dark: theme.base.is_dark(),
        palette: theme_files::resolve(theme),
    };
    let mut all = vec![mode("system", "System", system_dark), mode("dark", "Dark", true), mode("light", "Light", false)];
    all.extend(theme_files::builtin().iter().map(|theme| file(theme, Source::BuiltIn)));
    all.extend(custom.iter().map(|theme| file(theme, Source::Imported)));
    all
}

/// High contrast: near-maximal text on the window ground, as SolidCraft's picker marks it.
fn high_contrast(t: &SharedTokens) -> bool {
    solidcraft_theme::contrast_ratio(t.form_ink, t.dialog_footer) >= 20.0
}

/// Give a card browser the room it is drawn for, wherever it sits on a scrolled page.
///
/// The toolkit's grid browser takes at most two and a half rows of cards but never more than the
/// height still available, and inside a scrolled settings page that is only what is left of the
/// visible area below it. A browser lower on the page was squeezed to a slit; this lays it out
/// in a child with that full height, so it is the same size as at the top of the page. Only the
/// height the browser uses is allocated.
pub(crate) fn with_browser_room<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = SharedTokens::get();
    let width = ui.available_width();
    let gap = t.space_8;
    // The same card size as `theme_browser`'s grid, plus its frame and inner padding.
    let card_width = ((width - t.space_10 * 2.0 - gap * 4.0) / 5.0).max(1.0);
    let card_height = (card_width - t.space_8) * 76.0 / 124.0 + t.space_16 + t.space_14 + t.space_8 + t.space_6;
    let height = (card_height + gap) * 2.5 + t.space_10 * 4.0;
    // The shared browser's frame bevel uses the viewport clip. Restrict just this browser's
    // paint to the settings well's clip, while leaving layout and separate popup layers alone.
    let layer = ui.layer_id();
    let clip = ui.clip_rect();
    let start = ui.ctx().graphics_mut(|layers| layers.entry(layer).next_idx().0);
    let result = ui.allocate_ui(egui::vec2(width, height), add).inner;
    ui.ctx().graphics_mut(|layers| {
        let paint = layers.entry(layer);
        for index in start..paint.next_idx().0 {
            paint.mutate_shape(egui::layers::ShapeIdx(index), |shape| {
                shape.clip_rect = shape.clip_rect.intersect(clip);
            });
        }
    });
    result
}

/// Draw the import button and the theme cards, with `selected` marked. On a page too narrow for
/// the button's full label it reads "Import…" or shows only its icon, keeping the full name for
/// hover and accessibility, and goes under the note. Each card publishes
/// `preferences:theme:<id>`, the import button `preferences:theme_import`, and an imported
/// card's context menu `preferences:theme:<id>:remove`. The selected card is scrolled into view
/// whenever the picker comes back into view.
pub fn show(ui: &mut Ui, choices: &[Choice], selected: &str) -> Option<Action> {
    let t = SharedTokens::get();
    let mut action = None;
    let full = "Import theme file…";
    let button_width = |ui: &Ui, label: &str| kit::ContentWidth::name(ui, label) + t.space_14 + t.space_6 + t.space_10 * 2.0;
    // The kit's button keeps its text on one line, so a narrow page gets a shorter label, and the
    // narrowest only the icon.
    let available = ui.available_width().min((ui.clip_rect().right() - ui.next_widget_position().x).max(0.0));
    let label = [full, "Import…"].into_iter().find(|label| button_width(ui, label) <= available).unwrap_or("");
    let import_width = button_width(ui, label);
    kit::theme_toolbar(
        ui,
        "pcbcraft_theme",
        import_width,
        // Below about three button widths the note gets its own line and the button goes under it.
        import_width * 3.0,
        |ui| {
            kit::settings_inline_note(ui, "System follows your desktop or browser.");
        },
        |ui| {
            let mut button = kit::theme_import_button(ui, label);
            if label != full {
                // A shortened button keeps the full name for hover and accessibility.
                button = button.on_hover_text(full);
                button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), full));
            }
            crate::automation::publish(ui, &button, "preferences:theme_import");
            if button.clicked() {
                action = Some(Action::Import);
            }
        },
    );
    ui.add_space(t.space_8);
    let shown_key = ui.make_persistent_id("pcbcraft_theme_picker_shown");
    let pass = ui.ctx().cumulative_pass_nr();
    let returning = ui.data_mut(|d| {
        let returning = d.get_temp::<u64>(shown_key).is_none_or(|last| last.saturating_add(1) < pass);
        d.insert_temp(shown_key, pass);
        returning
    });
    let reveal = returning.then(|| choices.iter().position(|c| c.id == selected)).flatten();
    let arrows = kit::PageLabels { previous: "Previous themes", next: "Next themes" };
    with_browser_room(ui, |ui| {
        kit::theme_browser(ui, "pcbcraft_theme_picker", choices.len(), true, reveal, &arrows, |ui, index, width| {
            let Some(choice) = choices.get(index) else { return };
            let high = high_contrast(&choice.palette);
            let source = match choice.source {
                Source::Mode => "PCBCraft",
                Source::BuiltIn => "Built in",
                Source::Imported => "Imported file",
            };
            let note = if high { format!("{source} · High contrast") } else { source.to_owned() };
            let response = kit::theme_card(
                ui,
                &kit::ThemeCard {
                    name: &choice.name,
                    note: &note,
                    options: None,
                    sample: kit::ThemeSample::from_tokens(&choice.palette),
                    selected: choice.id == selected,
                    dark: choice.dark,
                    high,
                    day: false,
                    night: false,
                },
                width,
            );
            let handle = format!("preferences:theme:{}", choice.id);
            crate::automation::publish(ui, &response, handle.clone());
            if response.clicked() {
                action = Some(Action::Choose(choice.id.clone()));
            }
            if choice.source == Source::Imported {
                crate::menu::context(&response, |ui| {
                    let remove = format!("{handle}:remove");
                    if crate::menu::MenuItem::new("Remove").named(&remove).show(ui) {
                        action = Some(Action::Remove(choice.id.clone()));
                    }
                });
            }
        })
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_bevel_stays_inside_the_scrolled_settings_well() {
        crate::theme::install_themes();
        let ctx = egui::Context::default();
        let theme = theme_files::find("solidcraft-95", &[]).unwrap();
        crate::theme::apply_theme(&ctx, theme.base.is_dark(), Some(theme));
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))), ..Default::default() };

        let mut checked = false;
        let mut output = ctx.run_ui(input, |ui| {
            let content = ui.available_rect_before_wrap();
            let clip = egui::Rect::from_min_max(content.min + egui::vec2(0.0, 60.0), content.min + egui::vec2(content.width(), 150.0));
            ui.set_clip_rect(clip);
            let layer = ui.layer_id();
            let start = ctx.graphics_mut(|layers| layers.entry(layer).next_idx().0);
            with_browser_room(ui, |ui| {
                let labels = kit::PageLabels { previous: "Previous", next: "Next" };
                kit::theme_browser(ui, "clipping-test", 30, true, None, &labels, |ui, _, width| {
                    ui.allocate_space(egui::vec2(width, 90.0));
                });
            });
            ctx.graphics(|layers| {
                let shapes = layers.get(layer).unwrap().all_entries().skip(start);
                for shape in shapes.filter(|shape| shape.clip_rect.is_positive() && !matches!(shape.shape, egui::Shape::Noop)) {
                    checked = true;
                    assert!(clip.contains_rect(shape.clip_rect), "card paint escaped {clip:?} into {:?}", shape.clip_rect);
                }
            });
        });
        output.textures_delta.clear();
        assert!(checked, "the visible part of the browser must still paint");
    }
}
