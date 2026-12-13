//! Named PCB Layout view presets: layer visibility, view overlays, selection filters and the
//! active layer. Presets are the person's settings and work on every board, so they describe
//! layers by what they are for instead of by one board's layer IDs. Applying one changes only
//! the addressed view, never the project, its revision or undo.
use crate::{
    Dialog, PcbApp,
    editor_view::{BoardState, EditorView, ViewId, Workspace, view_overlay},
    keymap,
    selection_filters::Filters,
};
use pcbcraft_chrome::{automation, controls, menu, shell};
use pcbcraft_engine::board::setup::{Layer, LayerPurpose, Side};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(super) const STORAGE_KEY: &str = "pcbcraft.board-view-presets.v1";
const MAX_PRESETS: usize = 32;
/// Bounds what a damaged settings file can make startup parse, above the largest record that
/// [`MAX_PRESETS`] presets of the largest board can make.
const MAX_STORED_BYTES: usize = 1 << 22;
/// Keymap actions that apply the first saved presets, in the order the menu lists them.
const SAVED_SHORTCUTS: [&str; 4] =
    [keymap::BOARD_VIEW_PRESET_SAVED_1, keymap::BOARD_VIEW_PRESET_SAVED_2, keymap::BOARD_VIEW_PRESET_SAVED_3, keymap::BOARD_VIEW_PRESET_SAVED_4];

/// Presets every installation has. They set layers and, where one side or the inner copper is
/// meant, the active layer; overlays and selection filters stay as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuiltIn {
    All,
    Top,
    Bottom,
    Inner,
    TopAssembly,
    BottomAssembly,
}

impl BuiltIn {
    const ALL: [Self; 6] = [Self::All, Self::Top, Self::Bottom, Self::Inner, Self::TopAssembly, Self::BottomAssembly];

    /// The menu name, which no saved preset may take.
    fn name(self) -> &'static str {
        match self {
            Self::All => "All layers",
            Self::Top => "Top side",
            Self::Bottom => "Bottom side",
            Self::Inner => "Inner copper",
            Self::TopAssembly => "Top assembly",
            Self::BottomAssembly => "Bottom assembly",
        }
    }

    /// The last part of the menu row's live target.
    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Inner => "inner",
            Self::TopAssembly => "top_assembly",
            Self::BottomAssembly => "bottom_assembly",
        }
    }

    /// The keymap ID of the shortcut that applies this preset.
    fn shortcut(self) -> &'static str {
        match self {
            Self::All => keymap::BOARD_VIEW_PRESET_ALL,
            Self::Top => keymap::BOARD_VIEW_PRESET_TOP,
            Self::Bottom => keymap::BOARD_VIEW_PRESET_BOTTOM,
            Self::Inner => keymap::BOARD_VIEW_PRESET_INNER,
            Self::TopAssembly => keymap::BOARD_VIEW_PRESET_TOP_ASSEMBLY,
            Self::BottomAssembly => keymap::BOARD_VIEW_PRESET_BOTTOM_ASSEMBLY,
        }
    }

    /// Whether this preset shows `layer`. The outline gives every preset its board edge.
    fn shows(self, layer: &Layer) -> bool {
        use LayerPurpose::{Copper, Courtyard, Fabrication, Outline, Silkscreen};
        let side = |side| layer.side == Some(side);
        let assembly = matches!(layer.purpose, Silkscreen | Fabrication | Courtyard);
        layer.purpose == Outline
            || match self {
                Self::All => true,
                Self::Top => side(Side::Front) && !matches!(layer.purpose, Fabrication | Courtyard),
                Self::Bottom => side(Side::Back) && !matches!(layer.purpose, Fabrication | Courtyard),
                Self::Inner => layer.purpose == Copper && layer.side.is_none(),
                Self::TopAssembly => side(Side::Front) && assembly,
                Self::BottomAssembly => side(Side::Back) && assembly,
            }
    }

    /// The copper layer this preset makes active, from `layers` in stack order.
    fn active(self, layers: &[Layer]) -> Option<&Layer> {
        let side = match self {
            Self::Top => Some(Side::Front),
            Self::Bottom => Some(Side::Back),
            Self::Inner => None,
            Self::All | Self::TopAssembly | Self::BottomAssembly => return None,
        };
        layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == side)
    }
}

/// What a layer is for, so a preset saved on one board finds the same layer on another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Role {
    purpose: LayerPurpose,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    side: Option<Side>,
    /// An inner copper layer's place among the inner copper layers, counted from 1 at the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inner: Option<usize>,
    name: String,
}

impl Role {
    /// Describe `layers`, which must be in stack order, one role per layer in the same order.
    fn all(layers: &[Layer]) -> Vec<Self> {
        let mut inner = 0;
        layers
            .iter()
            .map(|layer| Self {
                purpose: layer.purpose,
                side: layer.side,
                inner: (layer.purpose == LayerPurpose::Copper && layer.side.is_none()).then(|| {
                    inner += 1;
                    inner
                }),
                name: layer.name.clone(),
            })
            .collect()
    }

    /// The index in `roles` of the layer this role means. Inner copper matches by position.
    /// Other layers match by purpose and side, and by name when several share them. User and
    /// mechanical layers always match by name, as their purpose says nothing about their content;
    /// one of that name with the same purpose and side is preferred, then one with the same
    /// purpose, then either kind.
    fn find(&self, roles: &[Self]) -> Option<usize> {
        if self.inner.is_some() {
            return roles.iter().position(|role| role.inner == self.inner);
        }
        let alike = roles.iter().enumerate().filter(|(_, role)| role.inner.is_none() && role.purpose == self.purpose);
        let mut same = alike.clone().filter(|(_, role)| role.side == self.side);
        let name = self.name.to_lowercase();
        let named = |(_, role): &(usize, &Self)| role.name.to_lowercase() == name;
        if let Some((index, _)) = same.clone().find(named) {
            return Some(index);
        }
        let free = |purpose| matches!(purpose, LayerPurpose::User | LayerPurpose::Mechanical);
        if free(self.purpose) {
            let either = roles.iter().enumerate().filter(|(_, role)| free(role.purpose));
            return alike.clone().chain(either).find(named).map(|(index, _)| index);
        }
        same.next().filter(|_| same.next().is_none()).map(|(index, _)| index)
    }

    /// How a message names a layer the board lacks.
    fn label(&self) -> String {
        self.inner.map_or_else(|| self.name.clone(), |inner| format!("inner copper {inner}"))
    }
}

/// One saved view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preset {
    name: String,
    shown: Vec<Role>,
    hidden: Vec<Role>,
    /// The overlay keys the view kept in its hidden set, such as the ratsnest's.
    overlays: BTreeSet<String>,
    /// Only the board categories apply; the schematic ones are whatever the view held.
    filters: Filters,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active: Option<Role>,
}

impl Preset {
    /// Describe what `view` shows of `layers`, in stack order.
    fn capture(name: String, view: &EditorView, layers: &[Layer]) -> Self {
        let mut preset = Self {
            name,
            shown: Vec::new(),
            hidden: Vec::new(),
            overlays: view.board.hidden_layers.iter().filter(|id| view_overlay(id)).cloned().collect(),
            filters: view.filters,
            active: None,
        };
        for (layer, role) in layers.iter().zip(Role::all(layers)) {
            let id = layer.id.to_string();
            if view.board.active_layer.as_ref() == Some(&id) {
                preset.active = Some(role.clone());
            }
            if view.board.hidden_layers.contains(&id) { &mut preset.hidden } else { &mut preset.shown }.push(role);
        }
        preset
    }
}

/// What a preset means for one view of one board.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    name: String,
    /// The view's complete new hidden set: physical layers and overlay keys.
    hidden: BTreeSet<String>,
    active: Option<String>,
    filters: Option<Filters>,
    /// Layers the preset shows or activates that this board does not have.
    missing: Vec<String>,
}

/// The preset a view last took and the state it left, so the menu marks it only while nothing
/// the preset covers has changed since.
#[derive(Debug)]
pub(super) struct Applied {
    name: String,
    hidden: BTreeSet<String>,
    active: Option<String>,
    filters: Option<Filters>,
}

impl Applied {
    /// The preset's name while `board` and `filters` still show what it set.
    fn current(&self, board: &BoardState, filters: Filters) -> Option<&str> {
        (self.hidden == board.hidden_layers
            && self.active.as_ref().is_none_or(|active| board.active_layer.as_ref() == Some(active))
            && self.filters.is_none_or(|saved| saved == filters))
        .then_some(self.name.as_str())
    }
}

/// The saved presets, in the order they were added. Built-in ones are implicit.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Presets {
    saved: Vec<Preset>,
    #[serde(skip)]
    pub(super) dirty: bool,
}

impl Presets {
    /// Read saved presets. A record this version cannot use leaves only the built-in presets.
    pub(super) fn from_storage(text: Option<String>) -> Self {
        text.filter(|text| text.len() <= MAX_STORED_BYTES)
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .filter(|read| {
                let mut names = BTreeSet::new();
                read.saved.len() <= MAX_PRESETS
                    && read.saved.iter().all(|preset| {
                        crate::arrangements::valid_name(&preset.name) && built_in(&preset.name).is_none() && names.insert(preset.name.to_lowercase())
                    })
            })
            .unwrap_or_default()
    }

    /// The record to store after a change, or `None` when nothing changed, so a record this
    /// version could not read stays in place until the person saves a preset here.
    pub(super) fn storage_text(&self) -> Option<String> {
        self.dirty.then(|| serde_json::to_string(self).ok()).flatten()
    }

    /// Built-in and saved names, as editor inspection reports them.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect(&self) -> serde_json::Value {
        serde_json::json!({
            "built_in": BuiltIn::ALL.map(BuiltIn::name),
            "saved": self.saved.iter().map(|preset| preset.name.as_str()).collect::<Vec<_>>(),
        })
    }

    fn position(&self, name: &str) -> Option<usize> {
        let name = name.trim().to_lowercase();
        self.saved.iter().position(|preset| preset.name.to_lowercase() == name)
    }

    /// The saved preset `name`, or why it cannot be changed.
    fn editable(&self, name: &str) -> Result<usize, String> {
        if built_in(name).is_some() {
            return Err("Built-in view presets cannot be changed.".into());
        }
        self.position(name).ok_or_else(|| format!("There is no view preset named “{}”.", name.trim()))
    }

    /// Why `name` cannot be a saved preset's name. `except` is the preset being renamed.
    fn name_error(&self, name: &str, except: Option<usize>) -> Option<&'static str> {
        let name = name.trim();
        if !crate::arrangements::valid_name(name) {
            Some("Use a name of 1–80 characters on one line.")
        } else if built_in(name).is_some() {
            Some("A built-in view preset has that name.")
        } else if self.position(name).is_some_and(|index| Some(index) != except) {
            Some("A view preset already uses that name.")
        } else {
            None
        }
    }

    /// The first free name in the series View 1, View 2 and so on.
    fn suggested_name(&self) -> String {
        (1..).map(|index| format!("View {index}")).find(|name| self.position(name).is_none()).unwrap_or_default()
    }

    /// Resolve `name` for a view that hides `hidden` on a board with `layers` in stack order.
    /// Layers the preset does not mention keep their visibility. Fails when there is no such
    /// preset, or none of the copper a built-in preset is about.
    fn plan(&self, name: &str, layers: &[Layer], hidden: &BTreeSet<String>) -> Result<Plan, String> {
        let mut next = hidden.clone();
        if let Some(preset) = built_in(name) {
            let active = preset.active(layers);
            if preset == BuiltIn::Inner && active.is_none() {
                return Err("This board has no inner copper layers.".into());
            }
            for layer in layers {
                let id = layer.id.to_string();
                if preset.shows(layer) {
                    next.remove(&id);
                } else {
                    next.insert(id);
                }
            }
            return Ok(Plan {
                name: preset.name().into(),
                hidden: next,
                active: active.map(|layer| layer.id.to_string()),
                filters: None,
                missing: Vec::new(),
            });
        }
        let preset = self.position(name).and_then(|index| self.saved.get(index));
        let preset = preset.ok_or_else(|| format!("There is no view preset named “{}”.", name.trim()))?;
        let roles = Role::all(layers);
        let find = |role: &Role| role.find(&roles).and_then(|index| layers.get(index)).map(|layer| layer.id.to_string());
        next.extend(preset.hidden.iter().filter_map(find));
        let mut missing = Vec::new();
        for role in &preset.shown {
            match find(role) {
                Some(id) => {
                    next.remove(&id);
                }
                None => missing.push(role.label()),
            }
        }
        let active = preset.active.as_ref().and_then(|role| {
            let found = find(role);
            if found.is_none() && !missing.contains(&role.label()) {
                missing.push(role.label());
            }
            found
        });
        next.retain(|id| !view_overlay(id));
        next.extend(preset.overlays.iter().filter(|id| view_overlay(id)).cloned());
        Ok(Plan { name: preset.name.clone(), hidden: next, active, filters: Some(preset.filters), missing })
    }
}

fn built_in(name: &str) -> Option<BuiltIn> {
    let name = name.trim().to_lowercase();
    BuiltIn::ALL.into_iter().find(|preset| preset.name().to_lowercase() == name)
}

/// A row picked in the Layers card's View presets menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Apply(String),
    Update(String),
    Open(Intent),
}

/// What the naming and removal form is for. Names identify saved presets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Intent {
    Save,
    Rename(String),
    Delete(String),
}

/// The open form and the view it belongs to.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) view: ViewId,
    intent: Intent,
    name: String,
    focused: bool,
    error: Option<String>,
}

impl Edit {
    /// The form's Cancel target `board_view_preset:<view>:cancel`, which `editor.inspect`
    /// reports as its dismiss.
    pub(super) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.handle())
    }

    fn handle(&self) -> String {
        format!("board_view_preset:{}", self.view.0)
    }
}

/// Draw the Layers card's **View presets** button and its menu. One click on a name applies it;
/// the check mark is on the preset the view still shows. Returns the picked row.
pub(super) fn menu_button(
    ui: &mut egui::Ui,
    view: ViewId,
    presets: &Presets,
    board: &BoardState,
    filters: Filters,
    layers: &[Layer],
    keymap: &keymap::Keymap,
) -> Option<Action> {
    let handle = format!("board_layers:{}:view_presets", view.0);
    let mut action = None;
    menu::named_button(ui, !layers.is_empty(), "View presets", &handle, |ui| {
        let current = board.view_preset.as_ref().and_then(|applied| applied.current(board, filters));
        for preset in BuiltIn::ALL {
            let enabled = preset != BuiltIn::Inner || preset.active(layers).is_some();
            let row = menu::MenuItem::new(preset.name())
                .shortcut(&keymap.display_or_empty(preset.shortcut()))
                .choice(current == Some(preset.name()))
                .enabled(enabled)
                .named(&format!("{handle}:{}", preset.key()))
                .show(ui);
            if row {
                action = Some(Action::Apply(preset.name().into()));
            }
        }
        if !presets.saved.is_empty() {
            menu::separator(ui);
        }
        for (index, preset) in presets.saved.iter().enumerate() {
            let shortcut = SAVED_SHORTCUTS.get(index).map(|id| keymap.display_or_empty(id)).unwrap_or_default();
            let row = menu::MenuItem::new(&preset.name)
                .shortcut(&shortcut)
                .choice(current == Some(preset.name.as_str()))
                .named(&format!("{handle}:saved:{index}"))
                .show(ui);
            if row {
                action = Some(Action::Apply(preset.name.clone()));
            }
        }
        menu::separator(ui);
        if menu::MenuItem::new("Save this view…").named(&format!("{handle}:save")).enabled(presets.saved.len() < MAX_PRESETS).show(ui) {
            action = Some(Action::Open(Intent::Save));
        }
        type Pick = fn(String) -> Action;
        let manage: [(&str, &str, Pick); 3] = [
            ("Update from this view", "update", Action::Update),
            ("Rename", "rename", |name| Action::Open(Intent::Rename(name))),
            ("Delete", "delete", |name| Action::Open(Intent::Delete(name))),
        ];
        for (label, key, pick) in manage {
            menu::MenuItem::new(label).named(&format!("{handle}:{key}")).enabled(!presets.saved.is_empty()).submenu(ui, |ui| {
                for (index, preset) in presets.saved.iter().enumerate() {
                    let label = if key == "update" { preset.name.clone() } else { format!("{}…", preset.name) };
                    if menu::MenuItem::new(&label).named(&format!("{handle}:{key}:{index}")).show(ui) {
                        action = Some(pick(preset.name.clone()));
                    }
                }
            });
        }
    });
    action
}

impl PcbApp {
    /// The addressed board view's layers in stack order.
    fn preset_layers(&self, view: ViewId) -> Result<Vec<Layer>, String> {
        let state = self
            .views
            .view(view)
            .filter(|view| view.workspace == Workspace::Board && !view.auxiliary())
            .ok_or("The addressed view must show a board")?;
        let target = state.board.target.ok_or("No board is bound to this view")?;
        let board = self.session.project().and_then(|project| project.board_view(target)).ok_or("The view's board is unavailable")?;
        let layers = crate::board_panels::ordered_layers(board);
        if layers.is_empty() { Err("Set up this board's layers first.".into()) } else { Ok(layers) }
    }

    /// Apply the built-in or saved preset `name`, ignoring case, to one board view, as its menu
    /// row does. Unfinished drawing and routing in that view is cancelled, as any layer change
    /// does. Layers the board lacks are skipped and named in the status message. Fails without
    /// changing anything for an unknown preset or a view without board layers.
    pub(super) fn apply_view_preset(&mut self, view: ViewId, name: &str) -> Result<(), String> {
        let layers = self.preset_layers(view)?;
        let state = self.views.view(view).ok_or("The addressed view closed")?;
        let plan = self.view_presets.plan(name, &layers, &state.board.hidden_layers)?;
        if let Some(filters) = plan.filters {
            self.set_selection_filters(view, &filters.board_params())?;
        }
        let state = self.views.view_mut(view).ok_or("The addressed view closed")?;
        state.board.replace_hidden_layers(plan.hidden.clone());
        if let Some(active) = &plan.active {
            state.board.set_layer(active, true, None);
        }
        let filters = plan.filters.map(|_| state.filters);
        state.board.view_preset = Some(Applied { name: plan.name.clone(), hidden: plan.hidden, active: plan.active, filters });
        if !plan.missing.is_empty() {
            self.message = Some(format!("Applied “{}”. This board has no {}.", plan.name, plan.missing.join(", ")));
        }
        self.views.sync(&self.session);
        Ok(())
    }

    /// Save what one board view shows as the preset `name`. An existing saved preset is replaced
    /// only when `replace` is set, and keeps its place in the menu.
    pub(super) fn save_view_preset(&mut self, view: ViewId, name: &str, replace: bool) -> Result<(), String> {
        let layers = self.preset_layers(view)?;
        let existing = self.view_presets.position(name).filter(|_| replace);
        if let Some(error) = self.view_presets.name_error(name, existing) {
            return Err(error.into());
        }
        if existing.is_none() && self.view_presets.saved.len() >= MAX_PRESETS {
            return Err(format!("Up to {MAX_PRESETS} view presets can be saved. Delete one first."));
        }
        let state = self.views.view_mut(view).ok_or("The addressed view closed")?;
        let kept = existing.and_then(|index| self.view_presets.saved.get(index)).map(|preset| preset.name.clone());
        let preset = Preset::capture(kept.unwrap_or_else(|| name.trim().to_owned()), state, &layers);
        let applied = Applied {
            name: preset.name.clone(),
            hidden: state.board.hidden_layers.clone(),
            active: state.board.active_layer.clone(),
            filters: Some(state.filters),
        };
        self.forget_applied(&preset.name);
        if let Some(state) = self.views.view_mut(view) {
            state.board.view_preset = Some(applied);
        }
        match existing.and_then(|index| self.view_presets.saved.get_mut(index)) {
            Some(saved) => *saved = preset,
            None => self.view_presets.saved.push(preset),
        }
        self.view_presets.dirty = true;
        Ok(())
    }

    /// Stop marking `name` in views that took an earlier preset of that name. What they show stays.
    fn forget_applied(&mut self, name: &str) {
        for view in self.views.all_mut() {
            view.board.view_preset.take_if(|applied| applied.name == name);
        }
    }

    /// Rename a saved preset. Views that still show it keep its check mark.
    pub(super) fn rename_view_preset(&mut self, name: &str, new_name: &str) -> Result<(), String> {
        let index = self.view_presets.editable(name)?;
        if let Some(error) = self.view_presets.name_error(new_name, Some(index)) {
            return Err(error.into());
        }
        let preset = self.view_presets.saved.get_mut(index).ok_or("The view preset is gone.")?;
        let old = std::mem::replace(&mut preset.name, new_name.trim().to_owned());
        let new = preset.name.clone();
        for view in self.views.all_mut() {
            if let Some(applied) = view.board.view_preset.as_mut().filter(|applied| applied.name == old) {
                applied.name.clone_from(&new);
            }
        }
        self.view_presets.dirty = true;
        Ok(())
    }

    /// Delete a saved preset. Views that show it stay as they are.
    pub(super) fn delete_view_preset(&mut self, name: &str) -> Result<(), String> {
        let index = self.view_presets.editable(name)?;
        let removed = self.view_presets.saved.remove(index);
        self.forget_applied(&removed.name);
        self.view_presets.dirty = true;
        Ok(())
    }

    /// Run a View presets menu row for the view whose Layers card showed it.
    pub(super) fn view_preset_action(&mut self, view: ViewId, action: Action) {
        let result = match action {
            Action::Apply(name) => self.apply_view_preset(view, &name),
            Action::Update(name) => self.save_view_preset(view, &name, true),
            Action::Open(intent) => {
                if matches!(self.dialog, Dialog::None) {
                    let name = match &intent {
                        Intent::Save => self.view_presets.suggested_name(),
                        Intent::Rename(name) | Intent::Delete(name) => name.clone(),
                    };
                    self.dialog = Dialog::ViewPreset(Edit { view, intent, name, focused: false, error: None });
                }
                Ok(())
            }
        };
        if let Err(error) = result {
            self.message = Some(error);
        }
    }

    /// Apply the preset whose assignable shortcut was pressed in the focused board view. A
    /// running route or drawing keeps the keyboard, so a stray key cannot discard it.
    pub(super) fn view_preset_shortcuts(&mut self, ctx: &egui::Context, view: ViewId) {
        let board = &self.views.active.board;
        if board.tracks.routing() || board.drawing.tool.is_some() || board.zones.tool.is_some() {
            return;
        }
        let built_in = BuiltIn::ALL.into_iter().find(|preset| self.keymap.consume(ctx, preset.shortcut())).map(|preset| preset.name().to_owned());
        let name = built_in.or_else(|| {
            let index = SAVED_SHORTCUTS.iter().position(|id| self.keymap.consume(ctx, id))?;
            match self.view_presets.saved.get(index) {
                Some(preset) => Some(preset.name.clone()),
                None => {
                    self.message = Some(format!("There is no saved view preset {} yet.", index + 1));
                    None
                }
            }
        });
        if let Some(name) = name {
            self.view_preset_action(view, Action::Apply(name));
        }
    }

    /// Draw the form that names a new preset, renames one or confirms its deletion. A refused
    /// name stays editable with the reason under it. Cancelling changes nothing.
    pub(super) fn view_preset_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        let handle = edit.handle();
        let (title, accept) = match edit.intent {
            Intent::Save => ("Save View Preset", "Save"),
            Intent::Rename(_) => ("Rename View Preset", "Rename"),
            Intent::Delete(_) => ("Delete View Preset", "Delete"),
        };
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog(ctx, "board_view_preset", title, |ui| {
            if matches!(edit.intent, Intent::Delete(_)) {
                ui.label(format!("Delete the view preset “{}”? This can't be undone.", edit.name));
            } else {
                let label = ui.label("Name");
                let response = ui.add(egui::TextEdit::singleline(&mut edit.name).desired_width(f32::INFINITY)).labelled_by(label.id);
                automation::publish(ui, &response, format!("{handle}:name"));
                if !edit.focused {
                    response.request_focus();
                    edit.focused = true;
                }
                submit = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            }
            if edit.intent == Intent::Save {
                ui.label("Saves this view's layers, overlays, selection filters and active layer for use on any board.");
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.horizontal(|ui| {
                submit |= controls::named_button(ui, true, accept, format!("{handle}:accept")).clicked();
                cancel = controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if submit {
            let result = match &edit.intent {
                Intent::Save => self.save_view_preset(edit.view, &edit.name, false),
                Intent::Rename(name) => self.rename_view_preset(name, &edit.name),
                Intent::Delete(name) => self.delete_view_preset(name),
            };
            match result {
                Ok(()) => return,
                Err(error) => {
                    edit.error = Some(error);
                    edit.focused = false;
                }
            }
        }
        self.dialog = Dialog::ViewPreset(edit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(index: u128, name: &str, purpose: LayerPurpose, side: Option<Side>) -> Layer {
        Layer { id: uuid::Uuid::from_u128(index), name: name.into(), purpose, side }
    }

    /// A board with `inner` inner copper layers and one technical layer of each kind used here.
    fn layers(base: u128, inner: u128, user: &str) -> Vec<Layer> {
        let mut layers = vec![layer(base, "Top", LayerPurpose::Copper, Some(Side::Front))];
        layers.extend((1..=inner).map(|index| layer(base + index, &format!("L{index}"), LayerPurpose::Copper, None)));
        layers.extend([
            layer(base + 50, "Bottom", LayerPurpose::Copper, Some(Side::Back)),
            layer(base + 51, "Top Silk", LayerPurpose::Silkscreen, Some(Side::Front)),
            layer(base + 52, "Top Courtyard", LayerPurpose::Courtyard, Some(Side::Front)),
            layer(base + 53, "Edge", LayerPurpose::Outline, None),
            layer(base + 54, user, LayerPurpose::User, None),
        ]);
        layers
    }

    fn ids(layers: &[Layer], names: &[&str]) -> BTreeSet<String> {
        layers.iter().filter(|layer| names.contains(&layer.name.as_str())).map(|layer| layer.id.to_string()).collect()
    }

    /// A preset saved on a four-layer board finds the matching layers on a six-layer one, leaves
    /// the extra copper alone and names what that board lacks.
    #[test]
    fn saved_presets_find_layers_by_what_they_are_for() {
        let source = layers(100, 2, "Glue");
        let roles = Role::all(&source);
        let preset = Preset {
            name: "Signals".into(),
            shown: roles.iter().filter(|role| ["L1", "Glue", "Edge"].contains(&role.name.as_str())).cloned().collect(),
            hidden: roles.iter().filter(|role| ["Top", "L2", "Top Silk"].contains(&role.name.as_str())).cloned().collect(),
            overlays: BTreeSet::from([crate::editor_view::DIM_INACTIVE_KEY.to_owned(), "not an overlay".to_owned()]),
            filters: Filters::default(),
            active: roles.iter().find(|role| role.name == "L1").cloned(),
        };
        let presets = Presets { saved: vec![preset], dirty: false };
        let mut target = layers(200, 4, "Notes");
        for layer in &mut target {
            layer.name = format!("New {}", layer.name);
        }
        let before = BTreeSet::from([crate::editor_view::RATSNEST_KEY.to_owned()]).into_iter().chain(ids(&target, &["New L1", "New L3"])).collect();
        let plan = presets.plan(" signals ", &target, &before).unwrap();
        let mut hidden = ids(&target, &["New Top", "New L2", "New L3", "New Top Silk"]);
        hidden.insert(crate::editor_view::DIM_INACTIVE_KEY.to_owned());
        assert_eq!(plan.hidden, hidden, "L3 stays hidden, L4 stays shown, overlays are replaced");
        assert_eq!(plan.active, ids(&target, &["New L1"]).pop_first());
        assert_eq!(plan.missing, ["Glue"]);
        assert!(presets.plan("Other", &target, &before).is_err());
    }

    /// Layers that share a purpose and side are told apart by name, never by guesswork.
    #[test]
    fn layers_sharing_a_purpose_match_only_by_name() {
        let side = Some(Side::Front);
        let roles = Role::all(&[layer(1, "Silk A", LayerPurpose::Silkscreen, side), layer(2, "Silk B", LayerPurpose::Silkscreen, side)]);
        let role = |name: &str| Role { purpose: LayerPurpose::Silkscreen, side, inner: None, name: name.into() };
        assert_eq!(role("silk b").find(&roles), Some(1));
        assert_eq!(role("Silk C").find(&roles), None);
        assert_eq!(role("Silk C").find(&roles[..1]), Some(0));
    }

    /// A user or mechanical layer is found by name on either side and as either kind, its own
    /// kind and side first.
    #[test]
    fn named_layers_match_across_sides() {
        for purpose in [LayerPurpose::User, LayerPurpose::Mechanical] {
            let [front, back] =
                [(1, "Notes", Some(Side::Front)), (2, "notes", Some(Side::Back))].map(|(id, name, side)| layer(id, name, purpose, side));
            let saved = Role::all(std::slice::from_ref(&front)).remove(0);
            assert_eq!(saved.find(&Role::all(std::slice::from_ref(&back))), Some(0));
            assert_eq!(saved.find(&Role::all(&[back, front])), Some(1));
            assert_eq!(saved.find(&Role::all(&[layer(3, "Glue", purpose, Some(Side::Front))])), None);
            for other in [LayerPurpose::User, LayerPurpose::Mechanical] {
                let either = [layer(4, "Notes", other, Some(Side::Front)), layer(5, "Notes", purpose, None)];
                assert_eq!(saved.find(&Role::all(&either[..1])), Some(0));
                assert_eq!(saved.find(&Role::all(&either)), Some(usize::from(other != purpose)));
            }
        }
    }

    /// The most presets of the largest board with the longest names still load after a restart.
    #[test]
    fn the_largest_collection_is_restored() {
        let long = |index: usize| format!("{index:03}{}", "\u{10ffff}".repeat(77));
        let layers: Vec<_> = (0..128).map(|index| layer(index as u128 + 1, &long(index), LayerPurpose::Mechanical, Some(Side::Front))).collect();
        let roles = Role::all(&layers);
        let preset = |index| Preset {
            name: long(index),
            shown: roles.clone(),
            hidden: Vec::new(),
            overlays: [crate::editor_view::DIM_INACTIVE_KEY, crate::editor_view::RATSNEST_KEY].map(str::to_owned).into(),
            filters: Filters::default(),
            active: roles.first().cloned(),
        };
        let saved: Vec<_> = (0..MAX_PRESETS).map(preset).collect();
        let text = Presets { saved, dirty: true }.storage_text();
        assert_eq!(Presets::from_storage(text).saved.len(), MAX_PRESETS);
    }

    /// Built-in presets leave overlays alone, and the inner one needs inner copper.
    #[test]
    fn built_in_presets_show_one_part_of_the_board() {
        let presets = Presets::default();
        let four = layers(100, 2, "Notes");
        let overlay = BTreeSet::from([crate::editor_view::RATSNEST_KEY.to_owned()]);
        let shown = |name: &str| {
            let plan = presets.plan(name, &four, &overlay).unwrap();
            assert!(plan.hidden.contains(crate::editor_view::RATSNEST_KEY) && plan.filters.is_none());
            let names: Vec<_> = four.iter().filter(|layer| !plan.hidden.contains(&layer.id.to_string())).map(|layer| layer.name.clone()).collect();
            (names, plan.active)
        };
        assert_eq!(shown("Top side"), (vec!["Top".into(), "Top Silk".into(), "Edge".into()], ids(&four, &["Top"]).pop_first()));
        assert_eq!(shown("Bottom side"), (vec!["Bottom".into(), "Edge".into()], ids(&four, &["Bottom"]).pop_first()));
        assert_eq!(shown("Inner copper"), (vec!["L1".into(), "L2".into(), "Edge".into()], ids(&four, &["L1"]).pop_first()));
        assert_eq!(shown("Top assembly"), (vec!["Top Silk".into(), "Top Courtyard".into(), "Edge".into()], None));
        assert_eq!(shown("All layers").0.len(), four.len());
        assert!(presets.plan("Inner copper", &layers(200, 0, "Notes"), &overlay).is_err());
    }

    /// Stored presets survive a round trip; damaged, clashing or oversized records are refused
    /// and not written over until something changes.
    #[test]
    fn presets_round_trip_and_reject_invalid_storage() {
        let preset = |name: &str| Preset {
            name: name.into(),
            shown: Role::all(&layers(100, 2, "Notes")),
            hidden: Vec::new(),
            overlays: BTreeSet::new(),
            filters: Filters::default(),
            active: None,
        };
        let text = |saved: Vec<Preset>| Presets { saved, dirty: true }.storage_text();
        let restored = Presets::from_storage(text(vec![preset("One"), preset("Two")]));
        assert_eq!(restored.saved, [preset("One"), preset("Two")]);
        assert_eq!(restored.storage_text(), None);
        for invalid in [
            text(vec![preset("One"), preset("ONE")]),
            text(vec![preset("top side")]),
            text(vec![preset("")]),
            text((0..=MAX_PRESETS).map(|index| preset(&format!("View {index}"))).collect()),
            Some("{\"saved\":[],\"later\":1}".into()),
            Some(" ".repeat(MAX_STORED_BYTES + 1)),
        ] {
            assert!(Presets::from_storage(invalid).saved.is_empty());
        }
    }
}
