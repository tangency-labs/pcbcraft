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

/// Draw the import button and the theme cards, with `selected` marked. Each card publishes
/// `preferences:theme:<id>`, the import button `preferences:theme_import`, and an imported
/// card's context menu `preferences:theme:<id>:remove`. The selected card is scrolled into view
/// whenever the picker comes back into view.
pub fn show(ui: &mut Ui, choices: &[Choice], selected: &str) -> Option<Action> {
    let t = SharedTokens::get();
    let mut action = None;
    let label = "Import theme file…";
    let import_width = kit::ContentWidth::name(ui, label) + t.space_14 + t.space_6 + t.space_10 * 2.0;
    kit::theme_toolbar(
        ui,
        "pcbcraft_theme",
        import_width,
        0.0,
        |ui| {
            kit::settings_inline_note(ui, "System follows your desktop or browser.");
        },
        |ui| {
            let button = kit::theme_import_button(ui, label);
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
    });
    action
}
