//! The Preferences window and its form rows, on the shared toolkit's Preferences window.
//!
//! The toolkit window draws the grouped page list, the title-bar search, Restore Defaults and the
//! footer; the caller owns the settings and what Cancel, Apply and the page defaults mean. Rows
//! take part in the toolkit's search by being drawn: nothing registers for search.

use egui::{Align, FontId, Label, Layout, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, vec2};
use solidcraft_ui_kit::{self as kit, prefs_window, settings_search as search};

pub use prefs_window::{Button, Host, HostPage, Page, State};
pub use solidcraft_ui_kit::Icon;

use crate::{Tokens, fonts};

/// The automation prefix of the Preferences window: `preferences:ok`, `preferences:page:Views`.
const PREFIX: &str = "preferences";

/// Show the Preferences window titled `title` over `pages` and return the footer button pressed
/// this frame; closing the window (×, Esc) reports `Cancel`. The caller keeps the window open by
/// leaving `host.window().open` set, and applies what each button means after this returns.
pub fn window<S: Host>(ctx: &egui::Context, title: &str, host: &mut S, pages: &[Page<S>]) -> Option<Button> {
    let id = egui::Id::unique("preferences_window");
    let options = prefs_window::Options {
        id,
        prefix: PREFIX,
        labels: prefs_window::Labels {
            title,
            icon: "settings",
            ok: "OK",
            cancel: "Cancel",
            apply: "Apply",
            restore_defaults_hint: "Reset the settings on this page",
        },
        sidebar_footer: None,
        above_page: None,
    };
    let button = prefs_window::show(ctx, host, pages, &options, |_| {});
    // The window is not modal, but a floating readout a setting turns on (the frame-time graph)
    // must not open over its footer.
    let layer = egui::LayerId::new(egui::Order::Middle, id);
    ctx.move_to_top(layer);
    // Typing anywhere goes to the search unless a field had the keyboard last frame. The toolkit's
    // own fields say so as they draw; PCBCraft's fields and number entries are told apart here.
    if ctx.egui_wants_keyboard_input() {
        search::note_key_sink(ctx);
    }
    // The toolkit publishes its controls to the shared registry; automation reads its own list.
    let apply = prefs_window::apply_pending(host);
    let handles = pages.iter().map(|Page::Host(page)| (page.handle.to_owned(), true));
    let fixed = [("ok", true), ("cancel", true), ("apply", apply), ("defaults", true), ("search:frame", true)];
    for (name, enabled) in fixed.into_iter().map(|(part, enabled)| (format!("{PREFIX}:{part}"), enabled)).chain(handles) {
        if let Some(rect) = solidcraft_ui_registry::rect_of(&name) {
            // The window owns its controls; automation leaves out any a popup covers.
            crate::automation::layer_region(ctx, layer, name.replace(":search:frame", ":search"), rect, enabled);
        }
    }
    button
}

/// Whether the window is showing search results. A page that draws its own controls rather than
/// [`row`]s uses this to offer a searchable row in their place.
pub fn is_searching(ui: &Ui) -> bool {
    search::querying(ui)
}

/// The shared Preferences search, for pages with custom table rows.
pub use search::{query as search_query, shows_all as page_matched};

/// Keep the matching table rows’ controls visible even when their button labels do not match.
pub fn custom_rows(ui: &mut Ui, draw: impl FnOnce(&mut Ui)) {
    search::push_passthrough(ui);
    draw(ui);
    search::pop_passthrough(ui);
}

/// Invisible search probes count matches but must not process input or register rectangles.
pub fn is_probing(ui: &Ui) -> bool {
    !ui.is_visible()
}

/// Test text against the shared search syntax without counting a hit.
pub fn matches_query(query: &str, text: &str) -> bool {
    search::matches_text(query, &[text])
}

/// Whether the window search field owns keyboard focus instead of a page control.
pub fn search_focused(ui: &Ui) -> bool {
    ui.memory(|memory| memory.has_focus(prefs_window::search_id(egui::Id::unique("preferences_window"))))
}

/// A custom row has already matched, including by its key or section. Count the hit in both
/// the page probe and the visible pass; navigation needs the final rectangle below.
pub fn record_search_hit(ui: &mut Ui) {
    search::reveal(ui);
}

/// Whether a result was opened for this row ID, so its group must be expanded.
pub fn is_revealing(ui: &Ui, id: &str) -> bool {
    search::current_reveal(ui.ctx()).is_some_and(|hit| hit.label == id)
}

/// After counting a hit with [`record_search_hit`], register its visible rectangle for
/// cursor navigation. Once search closes, follow the reveal using the same stable ID.
pub fn outline_custom_row(ui: &mut Ui, id: &str, rect: Rect) {
    if search::querying(ui) {
        search::remember_matched(ui, id, Some(&search::query(ui)), rect);
    } else {
        search::follow(ui, id, rect);
        if is_revealing(ui, id) {
            ui.ctx().request_repaint();
        }
    }
}

/// A page's title and the line under it. Hidden while searching, where results are grouped by page.
pub fn heading(ui: &mut Ui, title: &str, description: &str) {
    kit::settings_heading(ui, title, description);
}

/// A small heading for a group of rows inside a [`section`], in the toolkit's dim caption style.
/// Hidden while searching, where matching rows show on their own. The toolkit has headings for
/// pages and sections but none for a group within a section.
pub fn subheading(ui: &mut Ui, title: &str) {
    if search::querying(ui) {
        return;
    }
    let t = Tokens::get();
    ui.add_space(t.space_8);
    ui.label(RichText::new(title).font(fonts::semibold(t.font_label)).color(t.form_dim));
}

/// A titled group of rows under a rule. While searching it shows only when its title, its page
/// or one of its rows matches, and a title match shows every row in it.
pub fn section(ui: &mut Ui, title: &str, add: impl FnMut(&mut Ui)) {
    counted_section(ui, title, None, add);
}

/// A [`section`] whose heading is followed by `count`, such as "28 themes", in the heading's
/// dim style. While searching, the toolkit draws the result headings and this only decides,
/// with an off-screen pass, whether any row in the section matches.
pub fn counted_section(ui: &mut Ui, title: &str, count: Option<&str>, mut add: impl FnMut(&mut Ui)) {
    if !search::querying(ui) {
        section_heading(ui, title, count, add);
        return;
    }
    search::begin_section(ui, title);
    // An off-screen probe of an enclosing section only counts.
    if !ui.is_visible() {
        add(ui);
        return;
    }
    if !search::shows_all(ui) {
        let mark = search::search_layout_mark(ui);
        let before = search::hits(ui);
        add(&mut search::detached_child(ui, ("settings_probe_section", title), true));
        let gained = search::hits(ui) > before;
        search::restore_search_layout(ui, mark);
        if !gained {
            return;
        }
        search::reveal(ui);
    }
    let mut child = search::detached_child(ui, ("settings_section", title), false);
    add(&mut child);
    search::place_search_child(ui, &child);
}

/// Draw the Preferences section treatment without search state or repeated probe calls.
/// Object-property forms share its heading, rule and row rhythm while owning their own draft.
pub fn form_section<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    section_heading(ui, title, None, add)
}

/// The section heading, followed by `count` when there is one, its rule, and the rows `add` draws.
fn section_heading<R>(ui: &mut Ui, title: &str, count: Option<&str>, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = Tokens::get();
    ui.add_space(t.space_16);
    let heading = RichText::new(title.to_uppercase()).font(fonts::semibold(t.font_small)).color(t.form_dim);
    match count {
        Some(count) => {
            ui.horizontal(|ui| {
                ui.label(heading);
                ui.label(RichText::new(count).size(t.font_small).color(t.form_dim));
            });
        }
        None => {
            ui.label(heading);
        }
    }
    let (rule, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.space_6), Sense::hover());
    ui.painter().hline(rule.x_range(), rule.center().y, Stroke::new(1., t.dialog_rule));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = t.space_8;
        add(ui)
    })
    .inner
}

/// Dialog actions share the Preferences palette, corner radius and minimum control size.
pub fn action_button(label: &str, primary: bool) -> impl egui::Widget + '_ {
    crate::controls::action(label, primary)
}

/// A label and its control. See [`row_with_keywords`].
pub fn row<R>(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    row_with_keywords(ui, label, &[], control)
}

/// A label in the form's label column and a control beside it. While searching, the row is
/// drawn only when its label, one of `keywords`, its section or its page matches, and `None` is
/// returned when it is skipped. A row opened from search results is outlined for a moment.
pub fn row_with_keywords<R>(ui: &mut Ui, label: &str, keywords: &[&str], control: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    searched(ui, label, keywords, |ui| {
        let t = Tokens::get();
        let label_width = label_column(ui);
        let text = RichText::new(label).size(t.font_label).color(t.text);
        let controls = |ui: &mut Ui| {
            let room = ui.available_width().max(0.0);
            ui.allocate_ui_with_layout(vec2(room, t.control_height), Layout::left_to_right(Align::Center).with_main_wrap(true), |ui| {
                solidcraft_ui_kit::named_control(ui, label, control)
            })
            .inner
        };
        let inner = if label_width == 0.0 {
            ui.vertical(|ui| {
                ui.add(Label::new(text).wrap());
                controls(ui)
            })
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(t.control_height);
                ui.spacing_mut().item_spacing.x = t.space_8;
                ui.allocate_ui_with_layout(vec2(label_width, t.control_height), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(label_width);
                    ui.add(Label::new(text).truncate());
                });
                controls(ui)
            })
        };
        (inner.inner, inner.response.rect)
    })
}

/// Gate a row on the toolkit's search, as the toolkit's own rows are: while searching, a row
/// whose label, keywords, section or page does not match draws nothing and returns `None`. A
/// shown row is an arrow-key stop, and a row opened from a result is outlined and scrolled to.
fn searched<R>(ui: &mut Ui, label: &str, keywords: &[&str], draw: impl FnOnce(&mut Ui) -> (R, Rect)) -> Option<R> {
    if !search::querying(ui) {
        let (result, rect) = draw(ui);
        search::follow(ui, label, rect);
        return Some(result);
    }
    let words = keywords.join(" ");
    let forced = search::texts_hit(ui, keywords);
    if forced {
        search::push_force(ui);
    }
    search::set_control(ui, label);
    let result = if search::visible(ui, &[label]) {
        search::push_passthrough(ui);
        let (result, rect) = draw(ui);
        search::pop_passthrough(ui);
        search::remember_matched(ui, label, Some(&words), rect);
        Some(result)
    } else {
        None
    };
    if forced {
        search::pop_force(ui);
    }
    result
}

/// A searchable label with a control below it across the whole form width, for a control too
/// large for the label column, such as the theme browser. Search treats it as [`row_with_keywords`]
/// does: when it does not match, nothing is drawn and `None` is returned, and an opened search
/// result is outlined and scrolled into view.
pub fn wide_row<R>(ui: &mut Ui, label: &str, keywords: &[&str], control: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    searched(ui, label, keywords, |ui| {
        let t = Tokens::get();
        let inner = ui.vertical(|ui| {
            ui.label(RichText::new(label).size(t.font_label).color(t.text));
            control(ui)
        });
        (inner.inner, inner.response.rect)
    })
}

/// Reserve a label column only when there is room left for a slider and its value.
/// Zero means the label and control stack within the page width.
fn label_column(ui: &Ui) -> f32 {
    let t = Tokens::get();
    let width = t.form_label_width * 2.0 + t.space_8;
    if ui.available_width() >= width + t.space_24 * 7.0 { width } else { 0.0 }
}

/// A line of explanation under a row, aligned with its control. Hidden in search results unless
/// its whole section or page is shown.
pub fn hint(ui: &mut Ui, text: &str) {
    if search::suppress_chrome(ui) {
        return;
    }
    let t = Tokens::get();
    let column = label_column(ui);
    ui.horizontal(|ui| {
        if column > 0.0 {
            ui.add_space(column + t.space_8);
        }
        ui.add(Label::new(RichText::new(text).size(t.font_small).color(t.form_dim)).wrap());
    });
}

/// Choose a single option in the shared dropdown.
/// The label supplies a stable accessible name; returns whether the value changed.
pub fn choice<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, options: &[(T, &str)]) -> bool {
    choose_option(value, options, |selected, labels| {
        kit::named_control(ui, label, |ui| {
            let response = kit::dropdown(ui, label, selected, labels);
            crate::shell::keep_dropdown_above(ui, &response);
        });
    })
}

/// Choose a typed value through the same settings row, naming each option by its supplied key.
pub fn named_choice<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, options: &[(T, &str, &str)], handle: &str) -> bool {
    let before = *value;
    let current = options.iter().find(|(key, _, _)| *key == before).map_or("", |(_, _, name)| *name);
    kit::named_control(ui, label, |ui| {
        let response = kit::dropdown_menu(ui, label, solidcraft_ui_text::tr_label(current), |ui| {
            for (option, key, name) in options {
                let response = ui.selectable_value(value, *option, solidcraft_ui_text::tr_label(name));
                crate::automation::publish(ui, &response, format!("{handle}:{key}"));
            }
        });
        crate::shell::keep_dropdown_above(ui, &response);
        crate::automation::publish(ui, &response, handle);
    });
    *value != before
}

/// Choose one of `options` with the shared segments, which fall back to a dropdown in a narrow row.
/// Returns whether the setting changed.
pub fn segmented<T: Copy + PartialEq>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    choose_option(value, options, |selected, labels| {
        solidcraft_ui_kit::segmented(ui, selected, labels, solidcraft_ui_kit::Segments { dense: true, intrinsic: true, ..Default::default() });
    })
}

/// Give an indexed widget the labels and the current selection, keeping the setting's typed value.
/// A value absent from the options stays in place until the widget selects a valid option.
fn choose_option<T: Copy + PartialEq>(value: &mut T, options: &[(T, &str)], draw: impl FnOnce(&mut usize, &[&str])) -> bool {
    let before = *value;
    let mut selected = options.iter().position(|(option, _)| *option == before).unwrap_or(options.len());
    let labels: Vec<_> = options.iter().map(|(_, label)| *label).collect();
    draw(&mut selected, &labels);
    if let Some((option, _)) = options.get(selected) {
        *value = *option;
    }
    *value != before
}

/// Draw a shared checkbox with a visible label and an accessible setting name.
pub fn checkbox(ui: &mut Ui, label: &str, accessible_name: &str, value: &mut bool) -> Response {
    solidcraft_ui_kit::checkbox(ui, label, value).accessible_name(accessible_name)
}

/// The pinned Craft opaque RGB field, with the host's setting name for accessibility.
pub fn color(ui: &mut Ui, name: &str, rgb: &mut [u8; 3]) -> Response {
    let response = solidcraft_ui_kit::color_field(ui, rgb);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ColorWell, ui.is_enabled(), name));
    response
}

/// Register the swatch and the toolkit's popup controls on their respective layers.
pub fn named_color(ui: &mut Ui, name: &str, rgb: &mut [u8; 3], scope: &str) -> Response {
    let (response, controls) = solidcraft_ui_registry::isolated(|| {
        let response = color(ui, name, rgb);
        (response, color_picker_regions())
    });
    crate::automation::publish(ui, &response, scope);
    if ui.is_visible() && !ui.is_sizing_pass() && response.enabled() {
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Popup::default_response_id(&response));
        for (key, rect) in controls {
            crate::automation::layer_region(ui.ctx(), layer, format!("{scope}:picker:{key}"), rect.intersect(ui.ctx().content_rect()), true);
        }
    }
    response
}

/// Draw the same Craft picker inline, clipping targets to the enclosing scroll viewport.
pub(crate) fn color_picker(ui: &mut Ui, rgb: &mut [u8; 3], scope: &str) {
    let controls = solidcraft_ui_registry::isolated(|| {
        kit::color_popover(ui, rgb);
        color_picker_regions()
    });
    for (key, rect) in controls {
        crate::automation::region(ui, format!("{scope}:picker:{key}"), rect, true);
    }
}

/// Read interactive bounds published by this picker, including actual format segment rectangles.
fn color_picker_regions() -> Vec<(String, Rect)> {
    let mut controls = solidcraft_ui_registry::rects("color:")
        .into_iter()
        .filter_map(|(name, rect)| {
            let key = name.strip_prefix("color:")?;
            let interactive =
                matches!(key, "copy" | "hex" | "sv" | "hue") || ["channel:", "spin:", "recent:"].iter().any(|prefix| key.starts_with(prefix));
            interactive.then(|| (key.to_owned(), rect))
        })
        .collect::<Vec<_>>();
    let options = solidcraft_ui_registry::rects("dialog:");
    for (key, label) in [("rgb", "U8"), ("linear", "F"), ("hex", solidcraft_ui_text::tr("color.hex"))] {
        if let Some((_, rect)) = options.iter().find(|(name, _)| name.strip_suffix(label).is_some_and(|prefix| prefix.ends_with(':'))) {
            controls.push((format!("format:{key}"), *rect));
        }
    }
    controls
}

/// A keyboard key or gesture as a bordered chip, for read-only shortcut lists.
pub fn key_chip(ui: &mut Ui, text: &str) -> Response {
    let t = Tokens::get();
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::monospace(t.font_small), t.text);
    let size = galley.size() + vec2(t.space_12, t.space_6);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    ui.painter().rect(rect, t.radius_sm, t.dialog_footer, Stroke::new(1.0, t.border), StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, t.text);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Prefs(State<()>);

    impl Host for Prefs {
        type Snapshot = ();
        fn window(&mut self) -> &mut State<()> {
            &mut self.0
        }
        fn window_ref(&self) -> &State<()> {
            &self.0
        }
        fn take_snapshot(&self) {}
        fn matches(&self, _: &()) -> bool {
            true
        }
        fn restore(&mut self, _: &()) -> Result<(), String> {
            Ok(())
        }
    }

    /// A popup over a Preferences control hides it from automation instead of claiming it.
    #[test]
    fn a_covered_control_is_not_offered_to_automation() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let pages = [Page::Host(HostPage {
            icon: Icon::Kit("settings"),
            label: "General",
            group: None,
            handle: "preferences:page:General",
            scroll: true,
            draw: |_, _| {},
            defaults: |_| {},
        })];
        let mut prefs = Prefs(State::default());
        prefs.0.open = true;
        let mut ok: Option<Rect> = None;
        for _ in 0..6 {
            let mut output = ctx.run_ui(
                egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 800.))), ..Default::default() },
                |ui| {
                    crate::automation::begin(ui.ctx(), true);
                    window(ui.ctx(), "Preferences", &mut prefs, &pages);
                    if let Some(rect) = ok {
                        egui::Area::new(egui::Id::unique("popup")).order(egui::Order::Foreground).fixed_pos(rect.min).show(ui.ctx(), |ui| {
                            ui.allocate_exact_size(rect.size(), Sense::hover());
                        });
                    }
                },
            );
            output.textures_delta.clear();
            ok = ok.or_else(|| crate::automation::targets(&ctx).into_iter().find(|t| t.name == "preferences:ok").map(|t| t.rect));
        }
        assert!(ok.is_some(), "OK is offered while nothing covers it");
        let names: Vec<_> = crate::automation::targets(&ctx).into_iter().map(|t| t.name).collect();
        assert!(!names.contains(&"preferences:ok".to_owned()), "{names:?}");
        assert!(names.contains(&"preferences:cancel".to_owned()), "{names:?}");
    }
}
