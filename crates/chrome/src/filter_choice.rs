//! A choice menu whose long option lists filter as the user types.
//!
//! The pinned toolkit's dropdowns can only be scrolled, which does not scale to a list of
//! hundreds of entries such as the terminals of a large package. This adapter composes the
//! toolkit's dropdown, search field and menu rows: the open popup gets a focused filter field
//! above the rows, typing narrows the rows, and the keyboard picks among the matches. Short
//! lists keep the plain [`crate::controls::Choice`] menu unchanged.
//!
//! [`rank`] holds the matching rules apart from the drawing so they can be tested alone.
use egui::{Key, Modifiers, Response, Ui, vec2};
use solidcraft_ui_kit as kit;

/// Lists with more options than this get the filter field; shorter ones stay plain menus.
pub const FILTER_THRESHOLD: usize = 12;

/// Room allowed for the popup's own frame, above and below its contents together.
fn popup_frame() -> f32 {
    crate::Tokens::get().space_24 * 2.0
}

/// The tallest the popup's contents may be before the toolkit scrolls all of them: its fixed
/// dropdown height, or less in a short window. The rows scroll within what the filter field
/// leaves of it, so the field always stays in view.
fn popup_height(ctx: &egui::Context) -> f32 {
    (crate::Tokens::get().space_24 * 14.0).min(ctx.content_rect().height() - popup_frame())
}

/// One option of a [`FilterChoice`]: a stable key, its display label and the words it matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterOption {
    key: String,
    label: String,
    /// Lowercased match terms, such as a terminal's number and name.
    terms: Vec<String>,
}

impl FilterOption {
    /// An option shown as `label`, published under `key` and matched against each of `terms`
    /// without regard to case. Empty terms are dropped, since they would match every query.
    pub fn new<T: AsRef<str>>(key: impl Into<String>, label: impl Into<String>, terms: impl IntoIterator<Item = T>) -> Self {
        let terms = terms.into_iter().map(|term| term.as_ref().to_lowercase()).filter(|term| !term.is_empty()).collect();
        Self { key: key.into(), label: label.into(), terms }
    }

    /// The stable key used in the option's live target name.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The text the row shows.
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// The indices of `options` that match `query`, best first.
///
/// An empty or all-blank query keeps every option in its original order. Otherwise the query
/// is trimmed and compared without regard to case: options with a term that starts with it come
/// first, then options with a term that contains it elsewhere. Each group keeps the original
/// order, and options matching neither are left out.
pub fn rank(options: &[FilterOption], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..options.len()).collect();
    }
    let mut prefix = Vec::new();
    let mut inner = Vec::new();
    for (index, option) in options.iter().enumerate() {
        if option.terms.iter().any(|term| term.starts_with(&query)) {
            prefix.push(index);
        } else if option.terms.iter().any(|term| term.contains(&query)) {
            inner.push(index);
        }
    }
    prefix.extend(inner);
    prefix
}

/// Give the open popup its full height for one frame. egui otherwise lays the contents out within
/// the last frame's size, so a list shortened by a filter could not get longer again.
fn let_popup_grow(ui: &Ui, popup: egui::Id) {
    let Some(mut area) = egui::containers::AreaState::load(ui.ctx(), popup) else { return };
    if let Some(size) = &mut area.size {
        size.y = size.y.max(popup_height(ui.ctx()) + popup_frame());
    }
    ui.memory_mut(|memory| memory.areas_mut().set_state(egui::LayerId::new(egui::Order::Foreground, popup), area));
}

/// What the open popup remembers between frames; it is dropped when the popup closes.
#[derive(Clone, Debug, Default)]
struct FilterState {
    query: String,
    /// Position of the keyboard's row within the ranked matches.
    highlight: usize,
    /// The field has had the keyboard since the popup opened.
    focused: bool,
    /// Up or Down moved the highlight since the text last changed.
    navigated: bool,
    /// How many rows the last frame showed.
    rows: usize,
    /// The popup to enlarge on the next frame, because its list just got longer.
    grow: Option<egui::Id>,
}

/// The result of drawing a [`FilterChoice`].
pub struct FilterChoiceResponse {
    /// The trigger's response, as for any dropdown.
    pub response: Response,
    /// Index into the options of the row picked this frame, by click or by Enter.
    pub picked: Option<usize>,
}

/// A host-identified choice menu that adds type-to-filter to long option lists.
///
/// The host supplies the options and the current key and applies a picked index itself. With a
/// stable handle `h`, the trigger publishes `h`, the filter field `h:filter` and each visible row
/// `h:option:{key}`; rows also keep the shared menu's `menu:{label}` target.
pub struct FilterChoice<'a> {
    id: egui::IdSalt,
    selected: String,
    width: Option<f32>,
    options: &'a [FilterOption],
    current: Option<&'a str>,
    handle: Option<&'a str>,
    hint: &'a str,
}

impl<'a> FilterChoice<'a> {
    /// Identify the menu within its UI scope, independently of the selected text.
    pub fn new(id: impl egui::AsIdSalt, options: &'a [FilterOption]) -> Self {
        Self { id: egui::IdSalt::new(id), selected: String::new(), width: None, options, current: None, handle: None, hint: "Type to filter" }
    }

    /// Display the current value on the trigger.
    pub fn selected_text(mut self, text: impl Into<String>) -> Self {
        self.selected = text.into();
        self
    }

    /// Bound the trigger and popup to the requested nonnegative width and available UI space.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width.max(0.0));
        self
    }

    /// Mark the option with this key as the current choice.
    pub fn current(mut self, key: &'a str) -> Self {
        self.current = Some(key);
        self
    }

    /// Publish the trigger, filter field and rows under this stable live target name.
    pub fn named(mut self, handle: &'a str) -> Self {
        self.handle = Some(handle);
        self
    }

    /// The filter field's hint and accessible name.
    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = hint;
        self
    }

    /// Draw the trigger and, while open, the popup. Lists of up to [`FILTER_THRESHOLD`] options
    /// use the plain shared menu; longer ones get the filter field described on [`FilterChoice`].
    pub fn show(self, ui: &mut Ui) -> FilterChoiceResponse {
        if self.options.len() <= FILTER_THRESHOLD {
            return self.show_plain(ui);
        }
        let width = self.width.unwrap_or(ui.spacing().combo_width).min(ui.available_width().max(0.0));
        let base = ui.make_persistent_id(self.id);
        let state_id = base.with("filter_state");
        let field_id = base.with("filter_field");
        let mut picked = None;
        let mut by_keyboard = false;
        let mut shown = false;
        let height = ui.spacing().interact_size.y;
        if let Some(popup) = ui.data(|data| data.get_temp::<FilterState>(state_id)).and_then(|state| state.grow) {
            let_popup_grow(ui, popup);
        }
        let response = ui
            .allocate_ui_with_layout(vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_width(width);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                // Clicks in the filter field must not dismiss the popup; picking a row closes it.
                kit::dropdown_menu_with_close_behavior(ui, self.id, &self.selected, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
                    shown = true;
                    ui.set_max_width(width);
                    (picked, by_keyboard) = self.popup(ui, state_id, field_id);
                })
            })
            .inner;
        crate::shell::keep_dropdown_above(ui, &response);
        if !shown {
            ui.data_mut(|data| data.remove::<FilterState>(state_id));
        }
        if by_keyboard {
            response.request_focus();
        }
        if let Some(handle) = self.handle {
            crate::automation::publish(ui, &response, handle);
        }
        FilterChoiceResponse { response, picked }
    }

    /// The short-list menu: the shared [`crate::controls::Choice`] with named rows.
    fn show_plain(self, ui: &mut Ui) -> FilterChoiceResponse {
        let mut picked = None;
        let mut choice = crate::controls::Choice::from_id_salt(self.id).selected_text(self.selected.as_str());
        if let Some(width) = self.width {
            choice = choice.width(width);
        }
        let response = choice
            .show_ui(ui, |ui| {
                for (index, option) in self.options.iter().enumerate() {
                    if self.row(ui, option, false).clicked() {
                        picked = Some(index);
                    }
                }
            })
            .response;
        if let Some(handle) = self.handle {
            crate::automation::publish(ui, &response, handle);
        }
        FilterChoiceResponse { response, picked }
    }

    /// One shared menu row; a click closes the popup.
    fn row(&self, ui: &mut Ui, option: &FilterOption, highlighted: bool) -> Response {
        let handle = self.handle.map(|handle| format!("{handle}:option:{}", option.key));
        let mut item = crate::MenuItem::new(&option.label).choice(self.current == Some(option.key.as_str())).highlighted(highlighted);
        if let Some(handle) = handle.as_deref() {
            item = item.named(handle);
        }
        item.show_response(ui)
    }

    /// The open popup: the filter field, then the ranked rows. Returns the picked option index
    /// and whether the keyboard picked it.
    ///
    /// The field takes focus when the popup opens. The current choice is highlighted until text is
    /// typed, then the first match is. While it has focus, Up and Down move the
    /// highlight and Enter picks the highlighted match; Escape clears typed text and is left for
    /// the popup to close on only when the text is already empty.
    fn popup(&self, ui: &mut Ui, state_id: egui::Id, field_id: egui::Id) -> (Option<usize>, bool) {
        let mut state = ui.data(|data| data.get_temp::<FilterState>(state_id)).unwrap_or_default();
        let focused = ui.memory(|memory| memory.has_focus(field_id));
        let (enter, up, down) = if focused {
            ui.input_mut(|input| {
                (
                    input.consume_key(Modifiers::NONE, Key::Enter),
                    input.consume_key(Modifiers::NONE, Key::ArrowUp),
                    input.consume_key(Modifiers::NONE, Key::ArrowDown),
                )
            })
        } else {
            (false, false, false)
        };
        let before = state.query.clone();
        let field = kit::search_field(ui, field_id, &mut state.query, self.hint).accessible_name(self.hint);
        // After the field, whose own right-click menu takes Escape first when it is open.
        if !state.query.is_empty() && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            state.query.clear();
            ui.ctx().request_repaint();
        }
        // Asked until granted: egui can drop the request made on the opening's first frame.
        if !state.focused {
            if field.has_focus() {
                state.focused = true;
            } else {
                field.request_focus();
                ui.ctx().request_repaint();
            }
        }
        if field.has_focus() {
            // Keep arrows and Escape on the field so egui does not move or drop focus with them.
            let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: true, ..Default::default() };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(field_id, filter));
        }
        if let Some(handle) = self.handle {
            crate::automation::publish(ui, &field, format!("{handle}:filter"));
        }
        let filtered = state.query != before;
        if filtered {
            state.highlight = 0;
            state.navigated = false;
        }
        let ranked = rank(self.options, &state.query);
        let last = ranked.len().saturating_sub(1);
        // Before any typing or arrows the current choice is the keyboard's row, so Enter keeps it.
        if !state.navigated && state.query.trim().is_empty() {
            state.highlight = ranked.iter().position(|&index| self.options.get(index).map(FilterOption::key) == self.current).unwrap_or(0);
        }
        state.navigated |= up || down;
        if down {
            state.highlight = (state.highlight + 1).min(last);
        }
        if up {
            state.highlight = state.highlight.saturating_sub(1);
        }
        state.highlight = state.highlight.min(last);
        let mut picked = None;
        let mut by_keyboard = false;
        if enter && let Some(&index) = ranked.get(state.highlight) {
            picked = Some(index);
            by_keyboard = true;
            ui.close();
        }
        state.grow = (state.rows > 0 && ranked.len() > state.rows).then(|| ui.layer_id().id);
        // "No matches" takes a row too, and zero means that no frame was drawn yet.
        state.rows = ranked.len().max(1);
        if state.grow.is_some() {
            ui.ctx().request_repaint();
        }
        let room = (popup_height(ui.ctx()) - ui.min_rect().height() - ui.spacing().item_spacing.y).max(0.0);
        egui::ScrollArea::vertical().id_salt("filter_rows").max_height(room).min_scrolled_height(room).auto_shrink([false, true]).show(ui, |ui| {
            if ranked.is_empty() {
                ui.label(crate::shell::dim("No matches"));
            }
            for (position, &index) in ranked.iter().enumerate() {
                let Some(option) = self.options.get(index) else { continue };
                let highlighted = position == state.highlight;
                let response = self.row(ui, option, highlighted);
                // The row's checked state is the current choice; selection tells assistive
                // technology which row Enter picks while the keyboard stays in the field.
                ui.ctx().accesskit_node_builder(response.id, |node| node.set_selected(highlighted));
                if highlighted {
                    ui.ctx().accesskit_node_builder(field_id, |node| node.set_active_descendant(response.id.accesskit_id()));
                }
                if highlighted && (up || down || filtered) {
                    response.scroll_to_me(Some(egui::Align::Center));
                }
                if response.clicked() {
                    picked = Some(index);
                }
            }
        });
        ui.data_mut(|data| data.insert_temp(state_id, state));
        (picked, by_keyboard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Terminal-style options: Unassigned and Unconnected first, then number · name rows.
    fn options() -> Vec<FilterOption> {
        let mut options =
            vec![FilterOption::new("unassigned", "Unassigned", ["Unassigned"]), FilterOption::new("unconnected", "Unconnected", ["Unconnected"])];
        for (number, name) in [("1", "GND"), ("2", "VDD1P0"), ("3", "VDDIO"), ("4", "AVDD"), ("10", "CLK"), ("A1", "NC_1")] {
            options.push(FilterOption::new(number, format!("{number} · {name}"), [number, name]));
        }
        options
    }

    /// Labels of the ranked options, for readable assertions.
    fn labels(options: &[FilterOption], query: &str) -> Vec<String> {
        rank(options, query).into_iter().map(|index| options[index].label().to_owned()).collect()
    }

    /// An empty or blank filter keeps every option in order, Unassigned and Unconnected first.
    #[test]
    fn empty_query_keeps_original_order() {
        let options = options();
        assert_eq!(rank(&options, ""), (0..options.len()).collect::<Vec<_>>());
        assert_eq!(rank(&options, "   "), (0..options.len()).collect::<Vec<_>>());
    }

    /// Prefix matches on number or name come before substring matches, each in original order.
    #[test]
    fn prefix_matches_rank_before_substring_matches() {
        let options = options();
        assert_eq!(labels(&options, "vdd"), ["2 · VDD1P0", "3 · VDDIO", "4 · AVDD"]);
        assert_eq!(labels(&options, "1"), ["1 · GND", "10 · CLK", "2 · VDD1P0", "A1 · NC_1"]);
    }

    /// Matching ignores case and surrounding blanks, and covers the fixed rows by their names.
    #[test]
    fn matching_ignores_case_and_covers_fixed_rows() {
        let options = options();
        assert_eq!(labels(&options, " UNC "), ["Unconnected"]);
        assert_eq!(labels(&options, "un"), ["Unassigned", "Unconnected"]);
        assert_eq!(labels(&options, "nc"), ["A1 · NC_1", "Unconnected"]);
    }

    /// A query nothing matches leaves no rows.
    #[test]
    fn unmatched_query_is_empty() {
        assert!(rank(&options(), "zzz").is_empty());
    }

    /// In a window too short for the whole popup the arrows scroll only the rows, and typing
    /// brings the first match back into view.
    #[test]
    fn a_short_window_keeps_the_filter_field_and_the_highlighted_row_in_view() {
        let options: Vec<_> =
            (0..20).map(|index| FilterOption::new(index.to_string(), format!("{index} · IO{index}"), [format!("IO{index}")])).collect();
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(500.0, 220.0)));
            let mut output = ctx.run_ui(egui::RawInput { screen_rect, events, ..Default::default() }, |ui| {
                crate::automation::begin(ui.ctx(), true);
                FilterChoice::new("terminals", &options).width(200.0).current("0").named("pad").show(ui);
            });
            output.textures_delta.clear();
        };
        let target = |name: &str| crate::automation::targets(&ctx).into_iter().find(|target| target.name == name).map(|target| target.rect);
        // Enough frames for the popup to settle and a scroll animation to finish.
        let settle = || (0..40).for_each(|_| frame(vec![]));
        settle();
        let pos = target("pad").expect("the trigger is a live target").center();
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frame(vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(vec![button(false)]);
        settle();
        let field = target("pad:filter").expect("the filter field is in view");
        assert!(target("pad:option:19").is_none(), "the list is longer than the window");

        for _ in 1..options.len() {
            frame(vec![egui::Event::Key { key: Key::ArrowDown, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        }
        settle();
        assert!(target("pad:option:19").is_some(), "the arrows bring the last row into view");
        let moved = target("pad:filter").expect("the filter field is still in view");
        assert!((moved.top() - field.top()).abs() < 1.0 && (moved.height() - field.height()).abs() < 1.0, "the field stays put: {field} -> {moved}");

        frame(vec![egui::Event::Text("io".to_owned())]);
        settle();
        assert!(target("pad:option:0").is_some(), "typing brings the first match into view");
    }

    /// Empty terms are dropped so an option without a name matches only by its number.
    #[test]
    fn empty_terms_do_not_match_everything() {
        let options = [FilterOption::new("5", "5", ["5", ""])];
        assert!(rank(&options, "x").is_empty());
        assert_eq!(rank(&options, "5"), [0]);
    }
}
