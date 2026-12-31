//! Library-aware selection shared by the large Craft chooser and compact dock. Browsing
//! leaves the project untouched; placement uses captured view input and shared engine commands.
use crate::{editor_view::ViewInput, schematic_canvas::paint_preview};
use egui::{Rect, Ui};
use pcbcraft_chrome::{
    catalog as chrome, properties,
    workspace::catalog::{self, View},
};
use pcbcraft_engine::{library, schematic::SymbolDefinition};
use std::sync::Arc;

/// Collections are presentation filters, not electrical identities or source registrations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Collection {
    #[default]
    All,
    Library(String),
}
impl Collection {
    /// Stable selection key shared by the catalog's list and dropdown presentations.
    fn key(&self) -> String {
        match self {
            Self::All => "all".to_owned(),
            Self::Library(id) => format!("library:{id}"),
        }
    }
}

/// Category navigation merges same-named category records across libraries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum CategoryFilter {
    #[default]
    All,
    Named(String),
    Uncategorized,
}
impl CategoryFilter {
    /// Stable selection key for live automation targets.
    fn key(&self) -> String {
        match self {
            Self::All => "all".to_owned(),
            Self::Named(name) => format!("named:{name}"),
            Self::Uncategorized => "uncategorized".to_owned(),
        }
    }
    /// Whether a row with this category name, or none, belongs to the filter.
    fn contains(&self, category: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Named(name) => category == Some(name.as_str()),
            Self::Uncategorized => category.is_none(),
        }
    }
}

/// The shared list's order: by library, keeping each library's catalog order (the default,
/// as before), or by part name and then library.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sort {
    #[default]
    Library,
    Name,
}

/// Everything a cached query result depends on besides the catalog generation.
/// Query, library, category, "Has manufacturer parts" and sort.
type QueryScope = (String, Collection, CategoryFilter, bool, Sort);

/// Exact item keys prevent display-name collisions and stale source revisions from aliasing.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    Symbol(String, String, u32),
    Part(String, String, u32),
}

impl Key {
    /// Name the exact typed catalog identity without relying on labels or delimiter restrictions.
    fn automation_handle(&self) -> String {
        let (kind, library, id, revision) = match self {
            Self::Symbol(library, id, revision) => ("symbol", library, id, revision),
            Self::Part(library, id, revision) => ("part", library, id, revision),
        };
        format!("catalog:item:{kind}:{}", serde_json::json!([library, id, revision]))
    }
}

pub(crate) mod comparison;
mod native_parts;
mod results;
use native_parts::Entry;
/// The host owns the placement tool or source manager; compact catalogs can remain visible.
pub(crate) enum Pick {
    Filters,
    Place(Placement),
    Unit { definition: Arc<SymbolDefinition>, component: String, unit: String, value: String },
    Libraries,
    Stale,
}

/// One instance template shared by native library selection, drag/drop and canvas tools.
#[derive(Clone, Debug)]
pub(crate) struct Placement {
    pub definition: Arc<SymbolDefinition>,
    pub value: String,
    pub part: Option<pcbcraft_engine::part_instances::Selection>,
}
impl Placement {
    /// Copy definition defaults without altering the pinned library item.
    pub fn new(definition: Arc<SymbolDefinition>) -> Self {
        Self { value: definition.default_value().to_owned(), definition, part: None }
    }
}

/// The full chooser is the normal entry point; the compact catalog retains its own dock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Mode {
    #[default]
    Expanded,
    Compact,
}

/// Result widgets report input ownership as well as explicit placement and drag gestures.
#[derive(Default)]
struct Choices {
    confirm: bool,
    dragging: bool,
    focused: bool,
}

#[derive(Debug)]
pub(crate) struct PartsBrowser {
    pub(crate) open: bool,
    query: String,
    view: View,
    collection: Collection,
    category: CategoryFilter,
    sort: Sort,
    /// "Has manufacturer parts": list only parts with an eligible orderable option.
    manufacturer_only: bool,
    /// A placement-filter change made in the Filters menu, for the host to save.
    filter_edit: Option<library::filter::Filter>,
    selected: Option<Key>,
    value: String,
    part: Option<pcbcraft_engine::part_instances::Selection>,
    source: Option<ViewInput>,
    focus: bool,
    focus_ids: Vec<egui::Id>,
    reveal_selection: bool,
    mode: Mode,
    panel: catalog::Panel,
    rect: Rect,
    repeat: bool,
    filter: library::filter::Filter,
    results: Option<(Arc<()>, Arc<results::Results>)>,
    query_results: Option<(QueryScope, Arc<Vec<Entry>>)>,
    side_width: pcbcraft_chrome::library_workspace::ColumnWidth,
    preview_width: pcbcraft_chrome::library_workspace::ColumnWidth,
    symbol_camera: crate::library_preview::Camera,
    footprint_camera: crate::library_preview::Camera,
    preview_footprint: Option<pcbcraft_engine::library::parts::Reference>,
    /// Up to two candidates picked with Add to comparison, from the details or a row's context
    /// menu; two open the Comparison tab beside the parts list until Close comparison.
    compare: comparison::Comparison,
}
impl Default for PartsBrowser {
    /// Catalogs open explicitly and start with readable list rows and a separate large preview.
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            view: View::List,
            collection: Collection::All,
            category: CategoryFilter::All,
            sort: Sort::Library,
            manufacturer_only: false,
            filter_edit: None,
            selected: None,
            value: String::new(),
            part: None,
            source: None,
            focus: false,
            focus_ids: Vec::new(),
            reveal_selection: false,
            mode: Mode::Expanded,
            panel: catalog::Panel::at_position(catalog::Position::Left),
            rect: Rect::NOTHING,
            repeat: true,
            filter: Default::default(),
            results: None,
            query_results: None,
            side_width: Default::default(),
            preview_width: Default::default(),
            symbol_camera: Default::default(),
            footprint_camera: Default::default(),
            preview_footprint: None,
            compare: Default::default(),
        }
    }
}
/// Save compact presentation while keeping open modal forms and pointer gestures transient.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PartsState {
    open: bool,
    view: View,
    panel: catalog::PanelState,
    #[serde(default)]
    mode: Mode,
    #[serde(default = "repeat_default")]
    repeat: bool,
    #[serde(default)]
    preview_width: Option<f32>,
    #[serde(default)]
    side_width: Option<f32>,
}
/// New and pre-repeat catalog settings keep placement armed; an explicit false stays one-shot.
fn repeat_default() -> bool {
    true
}
impl Default for PartsState {
    /// New compact catalogs start docked beneath Browser; the full chooser starts closed.
    fn default() -> Self {
        PartsBrowser::default().saved_state()
    }
}
impl PartsState {
    /// Previously saved dock coordinates remain validated compatibility data.
    pub(super) fn valid(&self) -> bool {
        self.panel.valid()
            && self.preview_width.is_none_or(|w| w.is_finite() && (240.0..=65535.).contains(&w))
            && self.side_width.is_none_or(|w| w.is_finite() && (180.0..=640.).contains(&w))
    }
}
impl PartsBrowser {
    /// Persist dock placement, density, side and preview widths, never an open modal or live input.
    pub(super) fn saved_state(&self) -> PartsState {
        PartsState {
            open: self.open && self.mode == Mode::Compact,
            view: self.view,
            panel: self.panel.saved_state(),
            mode: self.mode,
            repeat: self.repeat,
            preview_width: self.preview_width.preferred(),
            side_width: self.side_width.preferred(),
        }
    }
    /// Restore a compact dock and density; older states have no mode and keep the chooser closed.
    pub(super) fn from_state(state: &PartsState) -> Self {
        let mut preview_width = pcbcraft_chrome::library_workspace::ColumnWidth::default();
        if let Some(width) = state.preview_width {
            let _ = preview_width.set_preview_width(width);
        }
        let mut side_width = pcbcraft_chrome::library_workspace::ColumnWidth::default();
        if let Some(width) = state.side_width {
            let _ = side_width.set_width(width);
        }
        Self {
            side_width,
            preview_width,
            open: state.open && state.mode == Mode::Compact,
            mode: state.mode,
            repeat: state.repeat,
            view: state.view,
            panel: catalog::Panel::from_state(&state.panel),
            ..Default::default()
        }
    }
    /// Release only this catalog's keyboard ownership when another native host takes focus.
    pub(super) fn release_focus(&mut self, ctx: &egui::Context) {
        self.focus = false;
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }
    /// A reopens the current library, retaining ordinary search text between placements.
    /// After power placement it returns to all libraries and clears the power search.
    pub(crate) fn focus_search(&mut self) {
        if self.collection == Collection::Library("power".into()) {
            self.query.clear();
            self.collection = Collection::All;
            self.selected = None;
        }
        self.open = true;
        self.panel.expand();
        self.focus = true;
        self.source = None;
    }
    /// P opens the same catalog with the power collection and all categories selected, without
    /// a property form. It clears "Has manufacturer parts", which no power symbol meets; the saved
    /// placement requirements stay in effect.
    pub(crate) fn focus_power(&mut self) {
        self.collection = Collection::Library("power".into());
        self.category = CategoryFilter::All;
        self.manufacturer_only = false;
        self.query.clear();
        self.selected = None;
        self.reveal_selection = true;
        self.open = true;
        self.panel.expand();
        self.focus = true;
        self.source = None;
    }
    /// Closing a chooser discards its interaction authority, not its retained browsing choices.
    pub(crate) fn close(&mut self, ctx: &egui::Context) {
        self.open = false;
        self.source = None;
        self.focus = false;
        self.rect = Rect::NOTHING;
        self.panel.cancel_drag();
        egui::DragAndDrop::clear_payload(ctx);
        ctx.request_repaint();
    }
    /// Escape first cancels a panel drag. Modal Escape closes the chooser; compact search
    /// yields keyboard focus before the canvas can cancel its active placement tool.
    pub(crate) fn take_escape(&mut self, ctx: &egui::Context) -> bool {
        if !self.open {
            return false;
        }
        let pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if self.mode == Mode::Compact {
            if pressed && self.panel.cancel_drag() {
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                ctx.request_repaint();
                return true;
            }
            if pressed && self.focused(ctx) {
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                self.release_focus(ctx);
                return true;
            }
            return false;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.close(ctx);
            true
        } else {
            false
        }
    }
    /// Only an open compact catalog covers the canvas and participates in camera fitting.
    pub(crate) fn rect(&self) -> Rect {
        if self.open && self.mode == Mode::Compact { self.rect } else { Rect::NOTHING }
    }
    /// Finish a catalog header drop against this view's visible cards.
    pub(super) fn settle_drop(&mut self, canvas: Rect, cards: impl Iterator<Item = Rect>) {
        self.panel.settle_drop(canvas, self.rect(), cards);
    }

    /// Only the compact dock reserves a column. The expanded chooser and floating catalog overlay it.
    pub(super) fn dock_side(&self) -> Option<pcbcraft_chrome::workspace::panels::Position> {
        use pcbcraft_chrome::workspace::panels::Position;
        if !self.open || self.mode != Mode::Compact {
            return None;
        }
        match self.panel.position() {
            catalog::Position::Left => Some(Position::Left),
            catalog::Position::Right => Some(Position::Right),
            catalog::Position::Floating => None,
        }
    }

    /// Keep a docked compact catalog beneath Browser without resizing the canvas.
    pub(crate) fn browser_area(&self, canvas: Rect) -> Rect {
        if self.open && self.mode == Mode::Compact { self.panel.browser_area(canvas) } else { canvas }
    }

    /// The expanded catalog owns modal input; compact catalogs leave ordinary canvas tools usable.
    pub(crate) fn is_modal(&self) -> bool {
        self.open && self.mode == Mode::Expanded
    }

    /// An active compact-header drag owns pointer capture until released or cancelled.
    pub(crate) fn is_dragging(&self) -> bool {
        self.open && self.mode == Mode::Compact && self.panel.is_dragging()
    }

    /// Repetition is a per-window placement preference shared by parts and named anchors.
    pub(super) fn repeats(&self) -> bool {
        self.repeat
    }

    /// GUI and live controls update the same preference without changing project data.
    pub(super) fn set_repeat(&mut self, repeat: bool) {
        self.repeat = repeat;
    }

    /// Expose the same placement choice in either catalog presentation.
    fn placement_options(&mut self, ui: &mut Ui) {
        let mut repeat = self.repeat;
        if chrome::repeat_placement(ui, &mut repeat).changed() {
            self.set_repeat(repeat);
        }
    }

    /// Name the window's current catalog presentation for editor inspection.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn presentation(&self) -> &'static str {
        if self.mode == Mode::Compact { "compact" } else { "expanded" }
    }

    /// GUI and live window commands switch the same catalog state and keep it visible.
    pub(super) fn set_compact(&mut self, ctx: &egui::Context, compact: bool) {
        self.open = true;
        self.set_mode(if compact { Mode::Compact } else { Mode::Expanded }, ctx);
    }

    /// Only fields belonging to this catalog may consume compact-mode Enter or Escape.
    fn focused(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.focused().is_some_and(|id| self.focus_ids.contains(&id)))
    }

    /// Change presentation without losing browsing state. A new presentation captures fresh
    /// view authority; unfinished panel drags and drag payloads cannot cross that boundary.
    fn set_mode(&mut self, mode: Mode, ctx: &egui::Context) {
        self.panel.cancel_drag();
        self.panel.expand();
        self.mode = mode;
        self.source = None;
        self.rect = Rect::NOTHING;
        self.focus_ids.clear();
        self.focus = true;
        self.reveal_selection = true;
        egui::DragAndDrop::clear_payload(ctx);
        ctx.request_repaint();
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    /// Share catalog state across the expanded chooser and compact dock. Modal choices retain
    /// their opening view/revision; nonmodal placement gestures capture the current view.
    pub(crate) fn show(
        &mut self,
        ui: &Ui,
        canvas: Rect,
        docks: [Rect; 2],
        source: ViewInput,
        libraries: &library::sources::Catalog,
        project: Option<&pcbcraft_engine::Project>,
    ) -> Option<Pick> {
        if !self.open {
            return None;
        }
        let expanded = self.mode == Mode::Expanded;
        let owner = if expanded { *self.source.get_or_insert(source) } else { source };
        let catalog_results = self.catalog_results(libraries);
        let sources = &catalog_results.sources;
        let categories = self.category_rows(&catalog_results);
        if !categories.iter().any(|(category, _, _)| *category == self.category) {
            self.category = CategoryFilter::All;
        }
        let query = self.query.trim().to_lowercase();
        let filtered = self.query_results(&catalog_results, &query);
        let entries = filtered.as_ref();
        if self.selected.as_ref().is_some_and(|key| !entries.iter().any(|e| e.key() == *key)) {
            self.selected = None;
            self.part = None;
        }
        // An exact MPN search selects the part that lists it, with that option.
        if self.selected.is_none()
            && let Some(entry) = entries.iter().find(|e| e.has_exact_option(&self.query)).or(entries.first())
        {
            self.select_entry(entry);
        }
        self.focus_ids.clear();
        let enabled =
            entries.iter().find(|e| Some(e.key()) == self.selected).is_some_and(|entry| self.capture_placement(entry, &self.value).is_some());
        let mut choices = Choices::default();
        let mut picked_unit = None;
        let mut filters_requested = false;
        let mut repeat = self.repeat;
        let mut action = if expanded {
            chrome::parts_form(ui.ctx(), enabled, ui.is_enabled(), &mut repeat, |ui| {
                let narrow = ui.available_width() < 900.;
                let has_units = project.is_some_and(|p| p.components().any(|part| !p.available_units(&part.id()).is_empty()));
                chrome::toolbar(ui, if narrow { 2 + usize::from(has_units) } else { 1 }, |ui| {
                    if narrow {
                        self.search(ui);
                    }
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - if !narrow && has_units { 220. } else { 80. }).max(140.);
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, pcbcraft_chrome::Tokens::get().control_height),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                if narrow {
                                    self.library_selector(ui, sources);
                                } else {
                                    self.search(ui);
                                }
                            },
                        );
                        filters_requested |= self.filters_menu(ui);
                        if !narrow {
                            picked_unit = existing_units(ui, project);
                        }
                    });
                    if narrow && has_units {
                        picked_unit = existing_units(ui, project);
                    }
                });
                let mut side_width = std::mem::take(&mut self.side_width);
                let mut preview_width = std::mem::take(&mut self.preview_width);
                chrome::panes(ui, &mut side_width, &mut preview_width, |ui, region| match region {
                    chrome::Region::Libraries => {
                        // A chosen category kept with no records still needs a way back to All.
                        if !catalog_results.categories.is_empty() || self.category != CategoryFilter::All {
                            // The All categories row is not itself a category.
                            pcbcraft_chrome::library_sources::heading(ui, "Categories", categories.len() - 1);
                            let height = ui.available_height() * 0.45;
                            pcbcraft_chrome::library_sources::bounded_list(ui, "catalog_categories", height, |ui| {
                                self.category_list(ui, &categories);
                            });
                        }
                        pcbcraft_chrome::library_sources::heading(ui, "Libraries", collections(sources).len());
                        pcbcraft_chrome::library_sources::list(ui, "catalog_libraries", |ui| self.library_rows(ui, &catalog_results, sources));
                    }
                    chrome::Region::Results => {
                        if self.compare.tabs(ui, "catalog:compare:tab") {
                            self.comparison(ui, libraries);
                        } else {
                            pcbcraft_chrome::library_sources::heading(ui, "Parts", entries.len());
                            if narrow {
                                self.category_selector(ui, &catalog_results, &categories);
                            }
                            choices = self.results(ui, entries, &catalog_results, owner, false);
                        }
                    }
                    chrome::Region::Preview => self.preview(ui, entries, sources, libraries),
                });
                self.side_width = side_width;
                self.preview_width = preview_width;
                choices.confirm |= ui.is_enabled() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !egui::Popup::is_any_open(ui.ctx());
            })
        } else {
            let picks = self.compare.picks.len();
            let mut action = chrome::FormAction::default();
            let mut panel = std::mem::take(&mut self.panel);
            let (rect, header) = panel.show(ui, canvas, docks, |ui, short| {
                self.search(ui);
                self.library_selector(ui, sources);
                self.category_selector(ui, &catalog_results, &categories);
                filters_requested |= self.filters_menu(ui);
                self.placement_options(ui);
                picked_unit = existing_units(ui, project);
                let field = properties::text(ui, "Value", &mut self.value);
                self.part_controls(ui, libraries);
                self.focus_ids.push(field.id);
                choices = self.results(ui, entries, &catalog_results, owner, short);
                choices.confirm |= ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && (choices.focused || self.focused(ui.ctx()))
                    && !egui::Popup::is_any_open(ui.ctx());
                ui.horizontal(|ui| {
                    let response = pcbcraft_chrome::controls::button(ui, "Libraries…");
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Manage libraries…"));
                    action.libraries = response.clicked();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let response = pcbcraft_chrome::controls::enabled_button(ui, enabled, "Place");
                        pcbcraft_chrome::automation::publish(ui, &response, "catalog:place");
                        action.primary = response.clicked();
                    });
                });
            });
            self.panel = panel;
            self.rect = rect;
            // Compact mode has no room for the comparison, so the second pick opens the expanded catalog.
            if header.expand || (picks < 2 && self.compare.picks.len() == 2) {
                self.set_compact(ui.ctx(), false);
                return None;
            }
            action.close = header.close;
            action
        };
        if expanded {
            self.set_repeat(repeat);
        }
        if !ui.is_enabled() {
            return None;
        }
        if filters_requested {
            self.close(ui.ctx());
            return Some(Pick::Filters);
        }
        if let Some(pick) = picked_unit {
            self.close(ui.ctx());
            return Some(if owner == source { pick } else { Pick::Stale });
        }
        if action.compact {
            self.set_compact(ui.ctx(), true);
            return None;
        }
        if choices.dragging {
            if expanded {
                self.open = false;
                self.source = None;
            }
            self.release_focus(ui.ctx());
            return None;
        }
        if action.close {
            self.close(ui.ctx());
            return None;
        }
        if action.libraries {
            self.close(ui.ctx());
            return Some(Pick::Libraries);
        }
        action.primary |= choices.confirm;
        if action.primary && enabled && valid_value(&self.value) {
            if owner != source {
                self.close(ui.ctx());
                return Some(Pick::Stale);
            }
            let picked =
                entries.iter().find(|e| Some(e.key()) == self.selected).and_then(|entry| self.capture_placement(entry, &self.value)).map(Pick::Place);
            if expanded {
                self.close(ui.ctx());
            } else {
                self.release_focus(ui.ctx());
            }
            return picked;
        }
        None
    }

    /// Both catalog presentations edit the same query and explicitly own their search focus.
    fn search(&mut self, ui: &mut Ui) {
        let response = catalog::search(ui, &mut self.query);
        self.focus_ids.push(response.id);
        if response.changed() {
            self.query_changed();
        }
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
    }

    /// A new search text drops the selected row and its part, so the next paint selects among
    /// the new results (an exact manufacturer part number first) and scrolls to that row, and a
    /// text that matches nothing leaves no part of the earlier row behind.
    fn query_changed(&mut self) {
        self.selected = None;
        self.part = None;
        self.reveal_selection = true;
    }

    /// Whether the compact dock shows only its header, which hides **Search parts**.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn header_only(&self) -> bool {
        self.mode == Mode::Compact && self.panel.is_collapsed()
    }

    /// The search text both presentations show, kept while the catalog is closed.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn query(&self) -> &str {
        &self.query
    }

    /// Replace the search text as typing in **Search parts** does. A different text reselects
    /// as a typed one does; the text the field already holds changes nothing, so a picked row
    /// stays. Library, category, filters, presentation and keyboard focus are kept, and the
    /// project is never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_query(&mut self, query: &str) {
        if self.query != query {
            query.clone_into(&mut self.query);
            self.query_changed();
        }
    }

    /// A new library choice drops the selected row and its part as a new search text does, so
    /// the next paint selects among that library's results, and a library that holds nothing for
    /// the search text leaves no part of the earlier row behind. The library the catalog already
    /// shows changes nothing, so a picked row stays, whichever control or command chose it.
    fn collection_changed(&mut self, collection: Collection) {
        if self.collection != collection {
            self.collection = collection;
            self.query_changed();
        }
    }

    /// The stable key of the library both presentations show, kept while the catalog is closed:
    /// `all`, or `library:<ID>` for one library, also after its source was removed.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn collection_key(&self) -> String {
        self.collection.key()
    }

    /// Choose a library by its key as its **Libraries** row or the **Library** list does, among
    /// the choices `sources` gives those controls. Another library reselects as a clicked one
    /// does; the library the catalog already shows changes nothing, so a picked row stays, and
    /// that holds for a library kept after its source was removed. A key the controls do not
    /// offer is refused and changes nothing. Search text, category, filters, presentation and
    /// keyboard focus are kept, and the project is never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_collection(&mut self, key: &str, sources: &serde_json::Value) -> Result<(), String> {
        if self.collection.key() == key {
            return Ok(());
        }
        let Some((collection, _)) = collections(sources).into_iter().find(|(collection, _)| collection.key() == key) else {
            return Err("`collection` must be `all` or `library:<ID>` of a library the Parts Catalog lists (library.list_sources)".into());
        };
        self.collection_changed(collection);
        Ok(())
    }

    /// Library filters use stable source IDs and retain unavailable selections until an explicit
    /// choice, so removing a source cannot silently substitute a remaining part.
    fn library_selector(&mut self, ui: &mut Ui, sources: &serde_json::Value) {
        let mut choices = collections(sources);
        if let Collection::Library(id) = &self.collection
            && !choices.iter().any(|(collection, _)| collection == &self.collection)
        {
            choices.push((self.collection.clone(), format!("{id} (unavailable)")));
        }
        let keys: Vec<_> = choices.iter().map(|(choice, _)| choice.key()).collect();
        let mut value = choices.iter().position(|(choice, _)| *choice == self.collection).map(|i| keys[i].clone()).unwrap_or_else(|| "all".into());
        let options: Vec<_> = keys.iter().zip(&choices).map(|(key, (_, name))| (key.as_str(), name.clone())).collect();
        properties::named_choice(ui, "Library", ui.scope_id().with("catalog_library"), &mut value, &options, "catalog:library");
        if let Some(index) = keys.iter().position(|key| *key == value)
            && self.collection != choices[index].0
        {
            self.collection_changed(choices[index].0.clone());
        }
    }

    /// Render identical selected identities and drag payloads in either presentation. Compact
    /// rows keep selection separate from placement; double-click and focused Enter can confirm.
    /// Automation handles retain the row's typed library identity even when labels collide.
    /// Show the revision before the name when multiple revisions are offered, so even a
    /// truncated tile distinguishes the reviewed part from the latest one.
    fn results(&mut self, ui: &mut Ui, entries: &[Entry], rows: &results::Results, owner: ViewInput, short: bool) -> Choices {
        let mut choices = Choices::default();
        let reveal = self.reveal_selection.then(|| entries.iter().position(|entry| Some(entry.key()) == self.selected)).flatten();
        if reveal.is_some() {
            self.reveal_selection = false;
        }
        let labels = |entry: &Entry| {
            let (Key::Part(library, id, revision) | Key::Symbol(library, id, revision)) = entry.key();
            let address = (library, id);
            if entry.1.is_some() && rows.multiple_revisions.contains(&address) {
                return (Some(format!("r{revision} · {}", entry.name())), Some(format!("{}/{}", address.0, address.1)));
            }
            (None, rows.duplicates.contains(entry.name()).then(|| format!("{}/{} r{revision}", address.0, address.1)))
        };
        if self.mode == Mode::Expanded {
            chrome::part_list(ui, entries, reveal, |ui, table, entry| {
                let (label, identity) = labels(entry);
                let response = chrome::part_row(
                    ui,
                    table,
                    label.as_deref().unwrap_or_else(|| entry.name()),
                    entry.default_value(),
                    entry.library(),
                    identity.as_deref(),
                    self.selected == Some(entry.key()),
                );
                self.row_action(ui, entry, response, owner, &mut choices);
            });
        } else {
            let view = catalog::view_picker(ui, &mut self.view, short);
            catalog::grid(ui, view, entries, reveal, |ui, entry, width| {
                let (label, identity) = labels(entry);
                let response = catalog::tile(
                    ui,
                    view,
                    width,
                    catalog::Item {
                        name: label.as_deref().unwrap_or_else(|| entry.name()),
                        value: entry.default_value(),
                        identity: identity.as_deref(),
                        selected: self.selected == Some(entry.key()),
                    },
                    |p, r, ink| paint_entry(p, r, entry, ink),
                );
                self.row_action(ui, entry, response, owner, &mut choices);
            });
        }
        choices
    }

    /// Dense rows and dock tiles share the same captured placement, focus and drag behavior.
    /// Publish the exact typed identity from either presentation before applying ordinary input.
    fn row_action(&mut self, ui: &Ui, entry: &Entry, response: egui::Response, owner: ViewInput, choices: &mut Choices) {
        pcbcraft_chrome::automation::publish(ui, &response, entry.key().automation_handle());
        self.row_menu(ui, entry, &response);
        let name = if self.selected == Some(entry.key()) { &self.value } else { entry.default_value() };
        if let Some(placement) = self.capture_placement(entry, name) {
            response.dnd_set_drag_payload(crate::schematic_canvas::PartDrag { placement, source: owner });
            choices.dragging |= response.drag_started();
        }
        if (response.clicked() || response.drag_started()) && self.selected != Some(entry.key()) {
            self.select_entry(entry);
        }
        choices.confirm |= response.double_clicked();
        choices.focused |= response.has_focus();
    }

    /// Keep definition metadata and custom rail names in the full preview pane; compact mode
    /// uses the same tile painter and name field without duplicating this large preview.
    fn preview(&mut self, ui: &mut Ui, entries: &[Entry], sources: &serde_json::Value, catalog: &library::sources::Catalog) {
        let Some(entry) = entries.iter().find(|e| Some(e.key()) == self.selected) else {
            return;
        };
        // Detail rows share one label column as wide as their widest label, up to half the pane.
        properties::label_column(ui, ui.available_width() / 2., |ui| {
            chrome::title(ui, entry.name());
            let canvas_height = ((ui.available_height() - 240.) / 2.).clamp(64., 160.);
            crate::library_preview::workspace_symbol_sized(ui, &entry.0, &mut self.symbol_camera, Some(canvas_height));
            if self.part.is_some() {
                self.package_control(ui);
            }
            let footprint = self.part.as_ref().and_then(|p| p.package.as_ref().and_then(|id| p.resolved.footprints.get(id))).cloned();
            let reference = footprint.as_ref().map(|f| pcbcraft_engine::library::parts::Reference {
                library: f.library.clone(),
                id: f.id.clone(),
                revision: f.revision,
            });
            if self.preview_footprint != reference {
                self.preview_footprint = reference;
                self.footprint_camera = Default::default();
            }
            if let Some(footprint) = footprint {
                crate::library_preview::workspace_footprint_sized(ui, &footprint, &mut self.footprint_camera, Some(canvas_height));
            } else {
                ui.label("Footprint");
                let (rect, _) = properties::geometry_preview_sized(ui, "Footprint preview", true, canvas_height);
                ui.put(
                    rect,
                    egui::Label::new(if self.part.as_ref().is_some_and(|p| !p.resolved.definition.packages.is_empty()) {
                        "Choose a package"
                    } else {
                        "No footprint assigned"
                    }),
                );
            }
            egui::ScrollArea::vertical().id_salt("catalog_preview_metadata").auto_shrink([false, false]).show(ui, |ui| {
                let field = properties::text(ui, "Value", &mut self.value);
                self.focus_ids.push(field.id);
                self.part_controls(ui, catalog);
                self.compare_control(ui);
                properties::field(ui, "Pins", |ui| {
                    ui.label(entry.0.pins().len().to_string());
                });
                properties::section(ui, "Source");
                let revision = entry.1.as_ref().map_or_else(|| entry.0.revision(), |part| part.definition.revision);
                ui.label(format!("{} · r{revision}", collection_name(&Collection::Library(entry.library().to_owned()), sources)));
            });
        });
    }

    /// Render actual loaded library identities independently of search terms and display names.
    fn library_rows(&mut self, ui: &mut Ui, rows: &results::Results, sources: &serde_json::Value) {
        for (collection, name) in collections(sources) {
            let count = match &collection {
                Collection::All => rows.all.len(),
                Collection::Library(id) => rows.library_counts.get(id).copied().unwrap_or(0),
            };
            let response = pcbcraft_chrome::library_sources::row(ui, self.collection == collection, &name, count);
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.collection == collection, name.as_str()));
            pcbcraft_chrome::automation::publish(ui, &response, format!("catalog:library:{}", collection.key()));
            if response.clicked() {
                self.collection_changed(collection);
            }
        }
    }

    /// Category rows with counts; the choice combines with the library choice.
    fn category_list(&mut self, ui: &mut Ui, categories: &[(CategoryFilter, String, usize)]) {
        for (category, name, count) in categories {
            let selected = self.category == *category;
            let label = if *category == CategoryFilter::All { name.clone() } else { format!("Category {name}") };
            let response = pcbcraft_chrome::library_sources::row(ui, selected, name, *count);
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label.as_str()));
            pcbcraft_chrome::automation::publish(ui, &response, format!("catalog:category:{}", category.key()));
            if response.clicked() {
                self.set_category(category.clone());
            }
        }
    }

    /// Compact and narrow catalogs choose the category from a dropdown instead of the tree,
    /// shown when a category record is loaded or a category other than All is chosen.
    fn category_selector(&mut self, ui: &mut Ui, rows: &results::Results, categories: &[(CategoryFilter, String, usize)]) {
        if rows.categories.is_empty() && self.category == CategoryFilter::All {
            return;
        }
        let keys: Vec<_> = categories.iter().map(|(category, _, _)| category.key()).collect();
        let mut value = self.category.key();
        let options: Vec<_> = keys.iter().zip(categories).map(|(key, (_, name, count))| (key.as_str(), format!("{name} ({count})"))).collect();
        properties::named_choice(ui, "Category", ui.scope_id().with("catalog_category"), &mut value, &options, "catalog:category");
        if let Some(index) = keys.iter().position(|key| *key == value) {
            self.set_category(categories[index].0.clone());
        }
    }

    /// A new category clears the row selection so the first matching row is selected.
    fn set_category(&mut self, category: CategoryFilter) {
        if self.category != category {
            self.category = category;
            self.selected = None;
            self.reveal_selection = true;
        }
    }

    /// The Filters menu: the shared list's sort and "Has manufacturer parts" choices beside the
    /// saved Parts Catalog placement requirements and package/manufacturer names, whose changes
    /// the host saves. Typed category fields stay in Preferences; returns whether Library
    /// preferences was chosen.
    fn filters_menu(&mut self, ui: &mut Ui) -> bool {
        use pcbcraft_chrome::{automation::publish, controls};
        let button = controls::button(ui, "Filters…");
        publish(ui, &button, "catalog:filters");
        let mut preferences = false;
        egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            for (sort, label, key) in [(Sort::Library, "Sort by library", "library"), (Sort::Name, "Sort by part name", "name")] {
                let response = ui.selectable_label(self.sort == sort, label);
                publish(ui, &response, format!("catalog:filters:sort:{key}"));
                if response.clicked() {
                    self.sort = sort;
                }
            }
            controls::named_checkbox(ui, &mut self.manufacturer_only, "Has manufacturer parts", "catalog:filters:has_manufacturer_parts");
            ui.separator();
            let mut filter = self.filter.clone();
            controls::named_checkbox(ui, &mut filter.enabled, "Use placement filters", "catalog:filters:enabled");
            controls::named_checkbox(ui, &mut filter.manufacturer, "Require manufacturer and MPN", "catalog:filters:manufacturer");
            controls::named_checkbox(ui, &mut filter.footprint, "Require footprint and pin map", "catalog:filters:footprint");
            if let Some((_, rows)) = &self.results {
                let [packages, manufacturers] = &rows.names;
                name_choice(ui, "Package name", "Any package", &mut filter.package_name, packages);
                name_choice(ui, "Manufacturer name", "Any manufacturer", &mut filter.manufacturer_name, manufacturers);
            }
            if filter != self.filter {
                self.filter_edit = Some(filter.clone());
                self.set_filter(filter);
            }
            let response = controls::button(ui, "Library preferences…");
            publish(ui, &response, "catalog:filters:preferences");
            if response.clicked() {
                preferences = true;
                ui.close();
            }
        });
        preferences
    }

    /// A placement-filter change from the Filters menu, taken once for the host to save.
    pub(crate) fn take_filter_edit(&mut self) -> Option<library::filter::Filter> {
        self.filter_edit.take()
    }
}

/// One placement-filter name submenu of the Filters menu over the loaded names; its first row
/// clears the name. A saved name no loaded source declares stays shown until another is chosen.
fn name_choice(ui: &mut Ui, label: &str, any: &str, value: &mut Option<String>, names: &[String]) {
    use pcbcraft_chrome::automation::publish;
    let key = format!("catalog:filters:{}", label.to_lowercase().replace(' ', "_"));
    let menu = ui.menu_button(format!("{label}: {}", value.as_deref().unwrap_or(any)), |ui| {
        let response = ui.selectable_value(value, None, any);
        publish(ui, &response, format!("{key}:any"));
        for name in names {
            let response = ui.selectable_value(value, Some(name.clone()), name);
            publish(ui, &response, format!("{key}:{}", serde_json::json!(name)));
        }
    });
    publish(ui, &menu.response, key);
}

/// Native drawings use one painter for bundled, folder and portable-bundle sources.
fn paint_entry(p: &egui::Painter, r: Rect, entry: &Entry, ink: egui::Color32) {
    paint_preview(p, &entry.0, r, ink);
}
/// Equivalent registrations share a library filter, while the source manager keeps each
/// registration inspectable. Display ordering uses library names, never source delivery kind.
fn collections(sources: &serde_json::Value) -> Vec<(Collection, String)> {
    let mut libraries = std::collections::BTreeMap::new();
    for source in sources.as_array().into_iter().flatten() {
        if let (Some(id), Some(name)) = (source["library"].as_str(), source["name"].as_str()) {
            libraries.entry(id.to_owned()).or_insert_with(|| name.to_owned());
        }
    }
    let mut choices: Vec<_> = libraries.into_iter().map(|(id, name)| (Collection::Library(id), name)).collect();
    choices.sort_by(|(_, a), (_, b)| a.cmp(b));
    choices.insert(0, (Collection::All, "All libraries".into()));
    choices
}

/// Resolve a library display name without changing its stable filter key.
fn collection_name(collection: &Collection, sources: &serde_json::Value) -> String {
    match collection {
        Collection::All => "All libraries".into(),
        Collection::Library(id) => {
            sources.as_array().into_iter().flatten().find(|s| s["library"].as_str() == Some(id)).and_then(|s| s["name"].as_str()).unwrap_or(id).into()
        }
    }
}
/// Placement values share the component validator's bounds before creating any gesture.
fn valid_value(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && value.chars().count() <= 64 && !value.chars().any(char::is_control)
}
/// Search current unambiguous source revisions without separately injecting bundled items.
fn entries(query: &str, catalog: &library::sources::Catalog) -> Vec<Entry> {
    native_parts::entries(query, catalog)
}
/// Qualified source identities, revisions and attribution survive into placement.
fn matches_sources(query: &str, catalog: &library::sources::Catalog) -> Vec<Arc<SymbolDefinition>> {
    let mut parts: Vec<_> = catalog.search(query, Some(library::sources::Kind::Symbol)).into_iter().filter_map(|(_, item)| item.symbol()).collect();
    let sources = catalog.inspect();
    parts.sort_by_cached_key(|part| collection_name(&Collection::Library(part.library.clone()), &sources));
    parts
}

#[cfg(test)]
pub(crate) mod tests;

/// Offer unplaced units of pinned project parts on whichever sheet owns this chooser.
fn existing_units(ui: &mut Ui, project: Option<&pcbcraft_engine::Project>) -> Option<Pick> {
    let project = project?;
    let available: Vec<_> =
        project.components().flat_map(|part| project.available_units(&part.id()).into_iter().map(move |unit| (part, unit))).collect();
    if available.is_empty() {
        return None;
    }
    let mut picked = None;
    let menu = ui.menu_button("Existing part units", |ui| {
        for (part, unit) in &available {
            let component = part.id();
            let response = ui.button(format!("{} {} · {}", part.reference(), unit.unit_id().to_uppercase(), part.definition.name));
            pcbcraft_chrome::automation::publish(ui, &response, format!("catalog:existing_unit:{}", serde_json::json!([component, unit.unit_id()])));
            if response.clicked() {
                picked = Some(Pick::Unit {
                    definition: part.definition.clone(),
                    component: part.id(),
                    unit: unit.unit_id().to_owned(),
                    value: part.value().to_owned(),
                });
                ui.close();
            }
        }
    });
    pcbcraft_chrome::automation::publish(ui, &menu.response, "catalog:existing_unit");
    picked
}
