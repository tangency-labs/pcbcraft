//! Preferences › Appearance › PCB color scheme: the shared toolkit's theme browser and picture
//! cards, composed for canvas colour schemes. The cards are Follow interface theme, then the
//! built-in schemes, then the person's saved and imported schemes, each pictured as a small board
//! drawn in that scheme. The app owns the saved choice and schemes; this module only draws them
//! and reports what was asked for.
//!
//! The toolkit's `theme_card` only pictures an interface ([`kit::ThemeSample`]: sidebar, toolbar
//! and model), so the cards use its `picture_card` with [`paint_sample`] as the figure.

use egui::{Painter, Rect, Stroke, Ui, pos2, vec2};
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
    scheme: CanvasScheme,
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

/// Paint a small board in `scheme` filling `rect`, with corners rounded by `radius`: the canvas
/// with grid dots, the board edge, a back and a front copper track, an inner track, a
/// through-hole pad with its hole, a via, and a silkscreen part outline.
pub fn paint_sample(p: &Painter, rect: Rect, scheme: &CanvasScheme, radius: f32) {
    p.rect_filled(rect, radius, scheme.background);
    let unit = rect.height() / 12.0;
    let at = |x: f32, y: f32| pos2(rect.left() + x * rect.width(), rect.top() + y * rect.height());
    let step = unit * 1.5;
    let dot = (unit * 0.12).max(0.6);
    let mut y = rect.top() + step / 2.0;
    while y < rect.bottom() {
        let mut x = rect.left() + step / 2.0;
        while x < rect.right() {
            p.circle_filled(pos2(x, y), dot, scheme.grid);
            x += step;
        }
        y += step;
    }
    let edge = Rect::from_min_max(at(0.1, 0.14), at(0.9, 0.86));
    p.rect_stroke(edge, unit * 0.6, Stroke::new((unit * 0.25).max(1.0), scheme.outline), egui::StrokeKind::Middle);
    let track = |points: &[egui::Pos2], color| p.add(egui::Shape::line(points.to_vec(), Stroke::new(unit * 0.55, color)));
    track(&[at(0.2, 0.7), at(0.5, 0.7), at(0.62, 0.55), at(0.8, 0.55)], scheme.copper_back);
    track(&[at(0.2, 0.42), at(0.36, 0.42), at(0.48, 0.28), at(0.72, 0.28)], scheme.copper_front);
    track(&[at(0.24, 0.8), at(0.8, 0.8)], scheme.inner(0));
    let pad = at(0.72, 0.28);
    p.circle_filled(pad, unit * 1.2, scheme.through_hole_pad);
    p.circle_filled(pad, unit * 0.5, scheme.plated_hole);
    let via = at(0.8, 0.55);
    p.circle_filled(via, unit * 0.7, scheme.via);
    p.circle_filled(via, unit * 0.3, scheme.plated_hole);
    let part = Rect::from_center_size(at(0.27, 0.42), vec2(unit * 2.6, unit * 2.0));
    p.rect_stroke(part, 0.0, Stroke::new((unit * 0.2).max(1.0), scheme.silkscreen.front), egui::StrokeKind::Middle);
}

/// Every scheme on offer, in browser order: Follow interface theme, the built-in schemes, then
/// `custom`. The Follow card is pictured with `followed`, the scheme it resolves to now.
pub fn choices(custom: &[CanvasScheme], followed: &CanvasScheme) -> Vec<Choice> {
    let card = |scheme: &CanvasScheme, source| Choice {
        id: scheme.id.clone(),
        name: scheme.name.clone(),
        source,
        dark: scheme.dark,
        scheme: scheme.clone(),
    };
    let mut all = vec![Choice {
        id: canvas_scheme::FOLLOW.into(),
        name: "Follow interface theme".into(),
        source: Source::Follow,
        dark: followed.dark,
        scheme: followed.clone(),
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
            kit::settings_inline_note(ui, "Follow uses the interface theme's scheme, or Classic when dark and Light when light.");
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
    crate::theme_picker::with_browser_room(ui, |ui| {
        kit::theme_browser(ui, "pcbcraft_canvas_scheme_picker", choices.len(), true, reveal, &arrows, |ui, index, width| {
            let Some(choice) = choices.get(index) else { return };
            let note = match choice.source {
                Source::Follow => "Interface theme",
                Source::BuiltIn => "Built in",
                Source::Saved => "Saved",
            };
            let radius = (f32::from(t.radius_lg) - 2.0).max(0.0);
            let response = kit::picture_card(
                ui,
                &kit::Card {
                    label: &choice.name,
                    sub: Some(note),
                    selected: choice.id == selected,
                    enabled: true,
                    options: None,
                    check: false,
                    aspect: 124.0 / 76.0,
                    figure: &|p, r| paint_sample(p, r, &choice.scheme, radius),
                },
                width,
            );
            // The interface theme cards on the same page share names such as Dark and Light, so the
            // accessible name says these are PCB colours.
            let selected_card = choice.id == selected;
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected_card, format!("{} PCB colors", choice.name)));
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
        })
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
        let all = choices(std::slice::from_ref(&mine), canvas_scheme::light());
        assert_eq!(all[0].id, canvas_scheme::FOLLOW);
        assert_eq!(all[0].scheme, *canvas_scheme::light());
        assert!(!all[0].dark);
        assert_eq!(all.len(), 2 + canvas_scheme::builtin().len());
        assert_eq!((all.last().unwrap().id.as_str(), all.last().unwrap().source), ("mine", Source::Saved));
        assert!(all[1..all.len() - 1].iter().all(|c| c.source == Source::BuiltIn));
    }

    /// A card's picture is the scheme's own board: its background, grid, copper on both sides,
    /// pad, hole, silkscreen and edge are all painted.
    #[test]
    fn the_card_picture_paints_the_scheme() {
        let ctx = egui::Context::default();
        let scheme = canvas_scheme::find("realistic", &[]).unwrap();
        let mut colors = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_sample(ui.painter(), Rect::from_min_size(pos2(0.0, 0.0), vec2(124.0, 76.0)), scheme, 4.0);
        });
        output.textures_delta.clear();
        for clipped in &output.shapes {
            match &clipped.shape {
                egui::Shape::Rect(r) => colors.extend([r.fill, r.stroke.color]),
                egui::Shape::Circle(c) => colors.push(c.fill),
                egui::Shape::Path(path) => colors.extend(match path.stroke.color {
                    egui::epaint::ColorMode::Solid(c) => Some(c),
                    _ => None,
                }),
                _ => {}
            }
        }
        for color in [
            scheme.background,
            scheme.grid,
            scheme.outline,
            scheme.copper_front,
            scheme.copper_back,
            scheme.through_hole_pad,
            scheme.plated_hole,
            scheme.silkscreen.front,
        ] {
            assert!(colors.contains(&color), "{color:?} painted");
        }
    }
}
