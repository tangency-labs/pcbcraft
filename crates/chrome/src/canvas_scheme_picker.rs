//! Preferences › PCB colors: the shared toolkit's theme browser, composed for canvas colour
//! schemes. The cards are Follow interface theme, then the built-in schemes, then the person's
//! saved and imported schemes. The app owns the saved choice and schemes; this module only draws
//! them and reports what was asked for.

use egui::Ui;
use solidcraft_ui_kit as kit;

use crate::canvas_scheme::{self, CanvasScheme};

/// Where a choice comes from, shown under its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Follow interface theme.
    Follow,
    /// A scheme shipped with PCBCraft.
    BuiltIn,
    /// A scheme the person saved or imported.
    Saved,
}

/// One card in the browser.
#[derive(Clone, Debug)]
pub struct Choice {
    /// [`canvas_scheme::FOLLOW`] or a scheme ID.
    pub id: String,
    pub name: String,
    pub source: Source,
    /// Whether the card's scheme is meant for a dark canvas.
    pub dark: bool,
    /// The scheme the card's picture is drawn from.
    sample: kit::ThemeSample,
}

/// What the person asked for this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Use the scheme with this ID, or follow the interface with [`canvas_scheme::FOLLOW`].
    Choose(String),
    /// Open the file picker to import a scheme file.
    Import,
    /// Remove the saved scheme with this ID.
    Remove(String),
}

/// A card picture from the scheme's colours: the canvas, copper on both sides and inner,
/// silkscreen, grid, pads and the board outline.
fn sample(scheme: &CanvasScheme) -> kit::ThemeSample {
    kit::ThemeSample {
        slots: [
            scheme.background,
            scheme.copper_back,
            scheme.silkscreen.front,
            scheme.copper_front,
            scheme.background,
            scheme.background,
            scheme.grid,
            scheme.through_hole_pad,
            scheme.outline,
            scheme.inner(0),
            scheme.copper_back,
            scheme.outline,
        ],
    }
}

/// Every scheme on offer, in browser order: Follow interface theme, the built-in schemes, then
/// `custom`. `dark` is the interface's base, which picks the Follow card's picture.
pub fn choices(custom: &[CanvasScheme], dark: bool) -> Vec<Choice> {
    let card = |scheme: &CanvasScheme, source| Choice {
        id: scheme.id.clone(),
        name: scheme.name.clone(),
        source,
        dark: scheme.dark,
        sample: sample(scheme),
    };
    let followed = canvas_scheme::follow(dark);
    let mut all = vec![Choice {
        id: canvas_scheme::FOLLOW.into(),
        name: "Follow interface theme".into(),
        source: Source::Follow,
        dark: followed.dark,
        sample: sample(followed),
    }];
    all.extend(canvas_scheme::builtin().iter().map(|scheme| card(scheme, Source::BuiltIn)));
    all.extend(custom.iter().map(|scheme| card(scheme, Source::Saved)));
    all
}

/// Draw the import button and the scheme cards, with `selected` marked. Each card publishes
/// `preferences:canvas_scheme:<id>`, the import button `preferences:canvas_scheme_import`, and a
/// saved card's context menu `preferences:canvas_scheme:<id>:remove`. The selected card is
/// scrolled into view whenever the picker comes back into view.
pub fn show(ui: &mut Ui, choices: &[Choice], selected: &str) -> Option<Action> {
    let t = solidcraft_theme::Tokens::get();
    let mut action = None;
    let label = "Import color scheme…";
    let import_width = kit::ContentWidth::name(ui, label) + t.space_14 + t.space_6 + t.space_10 * 2.0;
    kit::theme_toolbar(
        ui,
        "pcbcraft_canvas_scheme",
        import_width,
        import_width * 3.0,
        |ui| {
            kit::settings_inline_note(ui, "Follow uses Classic with a dark interface and Light with a light one.");
        },
        |ui| {
            let button = kit::theme_import_button(ui, label);
            crate::automation::publish(ui, &button, "preferences:canvas_scheme_import");
            if button.clicked() {
                action = Some(Action::Import);
            }
        },
    );
    ui.add_space(t.space_8);
    let shown_key = ui.make_persistent_id("pcbcraft_canvas_scheme_picker_shown");
    let pass = ui.ctx().cumulative_pass_nr();
    let returning = ui.data_mut(|d| {
        let returning = d.get_temp::<u64>(shown_key).is_none_or(|last| last.saturating_add(1) < pass);
        d.insert_temp(shown_key, pass);
        returning
    });
    let reveal = returning.then(|| choices.iter().position(|c| c.id == selected)).flatten();
    let arrows = kit::PageLabels { previous: "Previous color schemes", next: "Next color schemes" };
    kit::theme_browser(ui, "pcbcraft_canvas_scheme_picker", choices.len(), true, reveal, &arrows, |ui, index, width| {
        let Some(choice) = choices.get(index) else { return };
        let note = match choice.source {
            Source::Follow => "Interface theme",
            Source::BuiltIn => "Built in",
            Source::Saved => "Saved",
        };
        let response = kit::theme_card(
            ui,
            &kit::ThemeCard {
                name: &choice.name,
                note,
                options: None,
                sample: choice.sample,
                selected: choice.id == selected,
                dark: choice.dark,
                high: false,
                day: false,
                night: false,
            },
            width,
        );
        let handle = format!("preferences:canvas_scheme:{}", choice.id);
        crate::automation::publish(ui, &response, handle.clone());
        if response.clicked() {
            action = Some(Action::Choose(choice.id.clone()));
        }
        if choice.source == Source::Saved {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Follow comes first and pictures the followed scheme, then the built-ins, then saved ones.
    #[test]
    fn choices_list_follow_built_ins_then_saved() {
        let mine = canvas_scheme::classic().renamed("Mine").unwrap();
        let all = choices(std::slice::from_ref(&mine), false);
        assert_eq!(all[0].id, canvas_scheme::FOLLOW);
        assert_eq!(all[0].sample, sample(canvas_scheme::light()));
        assert!(!all[0].dark);
        assert_eq!(all.len(), 2 + canvas_scheme::builtin().len());
        assert_eq!((all.last().unwrap().id.as_str(), all.last().unwrap().source), ("mine", Source::Saved));
        assert!(all[1..all.len() - 1].iter().all(|c| c.source == Source::BuiltIn));
    }
}
