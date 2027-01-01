//! Document-addressed view state. Hosts own placement; the session owns authored data.

use crate::{
    canvas_camera::Camera,
    schematic_canvas::{Draft, LegTarget, Tool},
};
use pcbcraft_engine::{
    Session, SheetTarget,
    board::view::{BoardTarget, BoardView},
    selection::Selection,
};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// Stable arrangement key for the connection overlay, separate from physical layer UUIDs.
pub(super) const RATSNEST_KEY: &str = "ratsnest";
/// Local overlay state stored beside physical layer visibility, never in project history.
pub(super) const NET_NAMES_KEY: &str = "net_names";
/// A view-local switch back to the physical layer palette.
pub(super) const NET_COLORS_KEY: &str = "net_colors";
/// Present when this view dims copper off the active layer. Unlike the other keys it records an
/// enabled setting, so views saved before the option existed keep full-strength copper.
pub(super) const DIM_INACTIVE_KEY: &str = "dim_inactive";
/// Present when this view draws force vectors, the move that would shorten each footprint's
/// connections most. Like [`DIM_INACTIVE_KEY`] it records an enabled setting: off by default.
pub(super) const FORCE_VECTORS_KEY: &str = "force_vectors";
/// Present when this view hides the board's placement dimensions.
const DIMENSIONS_KEY: &str = "dimensions";
/// Present when this view hides the board's alignment relations.
const RELATIONS_KEY: &str = "relations";
/// Present when this view hides the rings round marked test points.
const TEST_POINTS_KEY: &str = "test_points";

/// Whether a saved presentation key is a view overlay setting rather than a physical layer ID.
/// Layer actions and layer-list refreshes keep these keys while replacing layer visibility.
pub(super) fn view_overlay(id: &str) -> bool {
    matches!(
        id,
        RATSNEST_KEY | NET_NAMES_KEY | NET_COLORS_KEY | DIM_INACTIVE_KEY | FORCE_VECTORS_KEY | DIMENSIONS_KEY | RELATIONS_KEY | TEST_POINTS_KEY
    )
}

/// Most persistent nets one view can list in its ratsnest filter, so a saved arrangement stays bounded.
pub(super) const MAX_RATSNEST_NETS: usize = 1024;

/// One change to a view's per-net ratsnest filter, shared by the Net Inspector, the board
/// context menu and the `view.set_ratsnest_net` window command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RatsnestChange {
    /// Draw this persistent net's airwires again.
    Show(uuid::Uuid),
    /// Stop drawing this persistent net's airwires.
    Hide(uuid::Uuid),
    /// Draw only this persistent net's airwires.
    Only(uuid::Uuid),
    /// Draw every net's airwires again.
    All,
}

/// Which nets' airwires one board view hides, keyed by persistent net identity.
///
/// In the default mode `nets` lists hidden nets and every other net is drawn. After
/// [`RatsnestChange::Only`], `only` is set and `nets` lists the nets that are still drawn.
/// IDs that no longer resolve on the board are kept and ignored, so a net removed and restored
/// by Undo keeps its setting. Airwires whose net has no persistent ID are drawn unless `only`
/// is set. This is presentation only: it never changes project data, revisions or Undo.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RatsnestNets {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    only: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    nets: std::collections::BTreeSet<uuid::Uuid>,
}

impl RatsnestNets {
    /// Whether this filter draws every airwire, so saved arrangements can omit it.
    pub(super) fn is_default(&self) -> bool {
        !self.only && self.nets.is_empty()
    }

    /// Whether the airwires of `net` are hidden. `None` is an airwire whose net has no persistent
    /// ID: it is hidden only while the view shows only chosen nets.
    pub(super) fn hides(&self, net: Option<uuid::Uuid>) -> bool {
        net.map_or(self.only, |net| self.only != self.nets.contains(&net))
    }

    /// Count how many of `nets` this filter hides; IDs not in `nets` are not counted.
    #[cfg(test)]
    pub(super) fn hidden_count(&self, nets: impl IntoIterator<Item = uuid::Uuid>) -> usize {
        nets.into_iter().filter(|net| self.hides(Some(*net))).count()
    }

    /// Whether the view shows only the listed nets.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) fn only(&self) -> bool {
        self.only
    }

    /// The listed persistent nets: hidden ones, or the only shown ones when [`Self::only`] is set.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) fn nets(&self) -> &std::collections::BTreeSet<uuid::Uuid> {
        &self.nets
    }

    /// Apply one change. Fails without changing anything when the list would exceed
    /// [`MAX_RATSNEST_NETS`]; showing or hiding a net that is already so is a no-op.
    pub(super) fn apply(&mut self, change: RatsnestChange) -> Result<(), String> {
        match change {
            RatsnestChange::Show(net) | RatsnestChange::Hide(net) => {
                let visible = matches!(change, RatsnestChange::Show(_));
                // Hidden nets are listed in the default mode; shown nets are listed in `only` mode.
                if self.only == visible {
                    if !self.nets.contains(&net) && self.nets.len() >= MAX_RATSNEST_NETS {
                        return Err(format!(
                            "A view can list at most {MAX_RATSNEST_NETS} nets in its ratsnest filter; choose Show all ratsnest first."
                        ));
                    }
                    self.nets.insert(net);
                } else {
                    self.nets.remove(&net);
                }
            }
            RatsnestChange::Only(net) => *self = Self { only: true, nets: std::collections::BTreeSet::from([net]) },
            RatsnestChange::All => *self = Self::default(),
        }
        Ok(())
    }

    /// A saved filter is bounded like the rest of the view record.
    fn valid(&self) -> bool {
        self.nets.len() <= MAX_RATSNEST_NETS
    }
}

/// Most net classes one view can store in its per-class ratsnest filter or color map.
pub(super) const MAX_RATSNEST_CLASSES: usize = pcbcraft_engine::net_classes::MAX_CLASSES;

/// One visibility change to a view's per-class ratsnest filter, shared by the Net Inspector and
/// the `view.set_ratsnest_class` window command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RatsnestClassChange {
    /// Draw this net class's airwires again.
    Show(uuid::Uuid),
    /// Stop drawing this net class's airwires.
    Hide(uuid::Uuid),
    /// Draw only this net class's airwires.
    Only(uuid::Uuid),
    /// Draw every net class's airwires again (keeping per-class airwire colors intact).
    All,
}

/// Per-view net-class ratsnest visibility and airwire colour overrides, keyed by stable net-class
/// UUID and saved inside the view's arrangement record (plain text, separate from design data).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RatsnestClasses {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    only: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    classes: std::collections::BTreeSet<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    colors: std::collections::BTreeMap<uuid::Uuid, [u8; 3]>,
}

impl RatsnestClasses {
    /// Whether this record has neither visibility filters nor custom class airwire colours.
    pub(super) fn is_default(&self) -> bool {
        !self.only && self.classes.is_empty() && self.colors.is_empty()
    }

    /// Whether any per-class visibility filter is active (even if class colours are set).
    pub(super) fn has_hidden_filter(&self) -> bool {
        self.only || !self.classes.is_empty()
    }

    /// Clear visibility filtering while preserving custom per-class airwire colours.
    pub(super) fn show_all(&mut self) {
        self.only = false;
        self.classes.clear();
    }

    /// Whether a single class is currently hidden by this filter.
    pub(super) fn hides_class(&self, class: uuid::Uuid) -> bool {
        self.only != self.classes.contains(&class)
    }

    /// Whether a net belonging to `classes` is hidden by this filter.
    /// In normal mode (`only == false`), hiding any of a net's classes hides that net's airwires.
    /// In show-only mode (`only == true`), a net is drawn only if at least one of its classes is shown.
    pub(super) fn hides(&self, classes: &[uuid::Uuid]) -> bool {
        if self.only { !classes.iter().any(|class| self.classes.contains(class)) } else { classes.iter().any(|class| self.classes.contains(class)) }
    }

    /// Resolve a net's class visibility once per calculation. Keep this cache local to the
    /// board snapshot and filter so edits cannot leave stale bindings on the next frame.
    /// Nets without a persistent ID have no classes, including in show-only mode.
    pub(super) fn net_filter(&self, board: pcbcraft_engine::board::view::BoardView<'_>) -> impl FnMut(Option<uuid::Uuid>) -> bool {
        let mut hidden = std::collections::BTreeMap::new();
        move |net| {
            if !self.has_hidden_filter() {
                return false;
            }
            match net {
                Some(id) => *hidden.entry(id).or_insert_with(|| self.hides(&board.net_class_ids(id))),
                None => self.hides(&[]),
            }
        }
    }

    /// Whether the view shows only the listed net classes.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) fn only(&self) -> bool {
        self.only
    }

    /// The listed net-class UUIDs: hidden classes, or the only shown classes when [`Self::only`] is set.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) fn classes(&self) -> &std::collections::BTreeSet<uuid::Uuid> {
        &self.classes
    }

    /// Whether this view stores a custom airwire colour for `class`.
    pub(super) fn has_color(&self, class: uuid::Uuid) -> bool {
        self.colors.contains_key(&class)
    }

    /// Reclaim deleted classes' colour slots without changing visibility.
    pub(super) fn prune_undefined_colors(&mut self, catalog: &pcbcraft_engine::net_classes::Catalog) {
        self.colors.retain(|id, _| catalog.get(*id).is_some());
    }

    /// Drop stored colour overrides and visibility entries for classes no longer defined in catalog.
    pub(super) fn prune_undefined(&mut self, catalog: &pcbcraft_engine::net_classes::Catalog) {
        self.prune_undefined_colors(catalog);
        self.classes.retain(|id| catalog.get(*id).is_some());
    }

    /// Custom RGB override for a single net class, if configured in this view.
    pub(super) fn class_color(&self, class: uuid::Uuid) -> Option<egui::Color32> {
        self.colors.get(&class).map(|&[r, g, b]| egui::Color32::from_rgb(r, g, b))
    }

    /// Resolve a net's airwire colour from its bound classes using deterministic `(name, id)`
    /// priority when a net belongs to more than one coloured class.
    pub(super) fn color(&self, classes: &[uuid::Uuid], catalog: &pcbcraft_engine::net_classes::Catalog) -> Option<egui::Color32> {
        classes
            .iter()
            .filter_map(|&id| {
                let &[r, g, b] = self.colors.get(&id)?;
                let name = catalog.get(id).map_or("", |def| def.name.as_str());
                Some(((name, id), egui::Color32::from_rgb(r, g, b)))
            })
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, color)| color)
    }

    /// Per-class overrides formatted as `#RRGGBB` keyed by class UUID string for inspection.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) fn colors_hex(&self) -> std::collections::BTreeMap<String, String> {
        self.colors.iter().map(|(id, &[r, g, b])| (id.to_string(), format!("#{r:02X}{g:02X}{b:02X}"))).collect()
    }

    /// At capacity, retry an insertion after reclaiming deleted classes. Preserve the
    /// hide/show-only mode and all colours, including overrides awaiting explicit reset.
    pub(super) fn apply_live(&mut self, change: RatsnestClassChange, catalog: &pcbcraft_engine::net_classes::Catalog) -> Result<(), String> {
        self.apply(change).or_else(|_| {
            self.classes.retain(|id| catalog.get(*id).is_some());
            self.apply(change)
        })
    }

    /// Apply one visibility change without altering per-class airwire colours.
    /// A new entry at capacity returns an error without changing the record.
    pub(super) fn apply(&mut self, change: RatsnestClassChange) -> Result<(), String> {
        match change {
            RatsnestClassChange::Show(class) | RatsnestClassChange::Hide(class) => {
                let visible = matches!(change, RatsnestClassChange::Show(_));
                if self.only == visible {
                    if !self.classes.contains(&class) && self.classes.len() >= MAX_RATSNEST_CLASSES {
                        return Err(format!(
                            "A view can list at most {MAX_RATSNEST_CLASSES} net classes in its ratsnest filter; choose Show all ratsnest first."
                        ));
                    }
                    self.classes.insert(class);
                } else {
                    self.classes.remove(&class);
                }
            }
            RatsnestClassChange::Only(class) => {
                self.only = true;
                self.classes = std::collections::BTreeSet::from([class]);
            }
            RatsnestClassChange::All => self.show_all(),
        }
        Ok(())
    }

    /// Set or clear one net class's airwire RGB colour in this view.
    /// A new override at capacity returns an error without changing the record.
    pub(super) fn set_color(&mut self, class: uuid::Uuid, rgb: Option<[u8; 3]>) -> Result<(), String> {
        match rgb {
            Some(rgb) => {
                if !self.colors.contains_key(&class) && self.colors.len() >= MAX_RATSNEST_CLASSES {
                    return Err(format!("A view can store at most {MAX_RATSNEST_CLASSES} net-class ratsnest colors."));
                }
                self.colors.insert(class, rgb);
            }
            None => {
                self.colors.remove(&class);
            }
        }
        Ok(())
    }

    /// Bounded check for saved view records.
    fn valid(&self) -> bool {
        self.classes.len() <= MAX_RATSNEST_CLASSES && self.colors.len() <= MAX_RATSNEST_CLASSES
    }
}

/// Runtime view identity, independent of its document or native window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct ViewId(pub(super) u64);

/// Built-in document presentations, not a plugin package API. Plugin tools/providers use
/// host contracts without acquiring ownership of the documents they inspect or edit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum Workspace {
    #[default]
    Schematic,
    Board,
}

impl Workspace {
    /// Resolve a presentation name without using it as a persistent identity.
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Schematic => "Schematic",
            Self::Board => "PCB Layout",
        }
    }

    /// The spacing presets offered by this workspace's grid control.
    pub(super) fn grid_presets(self) -> &'static [i64] {
        match self {
            Self::Schematic => &pcbcraft_chrome::grid::SCHEMATIC_SPACING_PRESETS_NM,
            Self::Board => &pcbcraft_chrome::grid::BOARD_SPACING_PRESETS_NM,
        }
    }

    /// The spacing used when this workspace has no remembered choice.
    pub(super) fn grid_default_nm(self) -> i64 {
        match self {
            Self::Schematic => pcbcraft_chrome::grid::SCHEMATIC_SPACING_DEFAULT_NM,
            Self::Board => pcbcraft_chrome::grid::BOARD_SPACING_DEFAULT_NM,
        }
    }
}

/// Captured input expires across focus, workspace, project-opening and revision changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ViewInput {
    view: ViewId,
    target: Option<DocumentTarget>,
    definition: Option<u64>,
    input_epoch: u64,
    pub(super) revision: u64,
}

impl ViewInput {
    /// The input of a board picture, which belongs to no editor view. The canvas reports its
    /// errors only for an addressed input.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn picture(target: BoardTarget) -> Self {
        Self { view: ViewId::default(), target: Some(DocumentTarget::Board(target)), definition: None, input_epoch: 0, revision: 0 }
    }

    /// Address the view independently of where the host currently paints it.
    pub(super) fn view(self) -> ViewId {
        self.view
    }
}

/// Document and empty-workspace targets are distinct from the local view and display name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(super) enum DocumentTarget {
    Sheet(SheetTarget),
    Board(BoardTarget),
    /// A PCB workspace has no physical target until a board is explicitly created.
    BoardWorkspace(uuid::Uuid),
}

impl DocumentTarget {
    /// The workspace displaying this document or the project-scoped empty board.
    fn workspace(self) -> Workspace {
        match self {
            Self::Sheet(_) => Workspace::Schematic,
            Self::Board(_) | Self::BoardWorkspace(_) => Workspace::Board,
        }
    }

    /// Resolve an addressed document or project-scoped empty workspace; names are not identities.
    pub(super) fn available(self, session: &Session) -> bool {
        session.project().is_some_and(|project| match self {
            Self::Sheet(target) => project.for_sheet(target).is_some(),
            Self::Board(target) => project.board_view(target).is_some(),
            Self::BoardWorkspace(project_id) => project.id() == project_id,
        })
    }
}

/// Serializable presentation for an explicitly addressed document, excluding edit authority.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ViewState {
    target: DocumentTarget,
    title: String,
    camera: crate::canvas_camera::CameraState,
    parked_camera: crate::canvas_camera::CameraState,
    board: Option<BoardTarget>,
    #[serde(default)]
    schematic: Option<SheetTarget>,
    hidden_layers: std::collections::BTreeSet<String>,
    active_layer: Option<String>,
    #[serde(default)]
    layers_panel_hidden: bool,
    #[serde(default)]
    properties_panel_hidden: bool,
    layers_collapsed: bool,
    browser_collapsed: bool,
    properties_collapsed: bool,
    #[serde(default)]
    filters: crate::selection_filters::Filters,
    #[serde(default)]
    filters_collapsed: bool,
    #[serde(default = "filters_open_default")]
    filters_open: bool,
    #[serde(default)]
    router_settings_open: bool,
    #[serde(default)]
    router_settings_collapsed: bool,
    #[serde(default = "crate::workspace_panels::saved_defaults")]
    panels: crate::workspace_panels::SavedPanels,
    /// Per-net ratsnest filter, saved beside the Ratsnest and Net names keys in `hidden_layers`.
    #[serde(default, skip_serializing_if = "RatsnestNets::is_default")]
    ratsnest_nets: RatsnestNets,
    /// Per-net-class ratsnest visibility and airwire colours, saved with the view setup.
    #[serde(default, skip_serializing_if = "RatsnestClasses::is_default")]
    ratsnest_classes: RatsnestClasses,
}

/// Existing arrangements predate the card and should show it when first upgraded.
fn filters_open_default() -> bool {
    true
}

impl ViewState {
    /// Bound layer data and validate transforms before replacing live views.
    pub(super) fn valid(&self) -> bool {
        self.title.len() <= 1024
            && self.panels.valid()
            && self.camera.valid()
            && self.parked_camera.valid()
            && self.hidden_layers.len() <= 128
            && self.ratsnest_nets.valid()
            && self.ratsnest_classes.valid()
            && self.hidden_layers.iter().chain(self.active_layer.iter()).all(|id| id.len() <= 128)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Binding {
    target: DocumentTarget,
    history_root_revision: u64,
}

impl Binding {
    /// Resolve a target in the current opening, including an empty PCB workspace or a board
    /// without setup or placements. An explicit missing board never becomes the empty workspace.
    fn current(session: &Session, workspace: Workspace, board: Option<BoardTarget>, sheet: Option<SheetTarget>) -> Option<Self> {
        let project = session.project()?;
        let target = match workspace {
            Workspace::Schematic => DocumentTarget::Sheet(project.for_sheet(sheet.unwrap_or_else(|| project.sheet_target()))?.sheet_target()),
            Workspace::Board => match board {
                Some(board) => DocumentTarget::Board(project.board_view(board)?.target),
                None if project.board_target().is_none() => DocumentTarget::BoardWorkspace(project.id()),
                None => return None,
            },
        };
        Some(Self { target, history_root_revision: session.history_root_revision() })
    }
}

/// Derived copper assignments belong to one board and captured view/revision authority.
#[derive(Debug)]
pub(super) struct CopperConnectivityCache {
    source: ViewInput,
    target: BoardTarget,
    connectivity: Arc<crate::board_appearance::Connectivity>,
    include_ids: bool,
    fill: Option<Arc<pcbcraft_engine::board::fill::Fill>>,
}

/// The persistent net of each airwire, resolved once per ratsnest and copper presentation.
#[derive(Debug, Default)]
pub(super) struct AirwireNets(Option<AirwireNetsEntry>);

/// The snapshots one [`AirwireNets`] result was resolved from, compared by pointer.
#[derive(Debug)]
struct AirwireNetsEntry {
    ratsnest: Arc<pcbcraft_engine::board::ratsnest::Ratsnest>,
    connectivity: Arc<crate::board_appearance::Connectivity>,
    nets: Arc<[Option<uuid::Uuid>]>,
}

impl AirwireNets {
    /// The persistent net of each airwire in `ratsnest` order (`None` where it has no ID),
    /// resolved through `connectivity`. Reused while both are the same snapshots, so a filtered
    /// ratsnest does not resolve its airwires again every frame.
    pub(super) fn get(
        &mut self,
        ratsnest: &Arc<pcbcraft_engine::board::ratsnest::Ratsnest>,
        connectivity: &Arc<crate::board_appearance::Connectivity>,
    ) -> Arc<[Option<uuid::Uuid>]> {
        if let Some(entry) = &self.0
            && Arc::ptr_eq(&entry.ratsnest, ratsnest)
            && Arc::ptr_eq(&entry.connectivity, connectivity)
        {
            return entry.nets.clone();
        }
        let nets: Arc<[Option<uuid::Uuid>]> = ratsnest.lines.iter().map(|line| connectivity.airwire_net(line)).collect();
        self.0 = Some(AirwireNetsEntry { ratsnest: ratsnest.clone(), connectivity: connectivity.clone(), nets: nets.clone() });
        nets
    }

    /// How many airwires of `ratsnest` the per-net and per-class filters hide, from the nets
    /// the canvas last resolved for that same ratsnest snapshot. `None` until the canvas has
    /// resolved them, so the caller never counts from stale nets.
    pub(super) fn hidden(
        &self,
        ratsnest: &Arc<pcbcraft_engine::board::ratsnest::Ratsnest>,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        nets: &RatsnestNets,
        classes: &RatsnestClasses,
    ) -> Option<usize> {
        let entry = self.0.as_ref().filter(|entry| Arc::ptr_eq(&entry.ratsnest, ratsnest))?;
        let mut class_hidden = classes.net_filter(board);
        Some(entry.nets.iter().filter(|&&net| nets.hides(net) || class_hidden(net)).count())
    }
}

/// Schematic interaction state is separate from board selection and input handling.
#[derive(Debug, Default)]
pub(super) struct SchematicState {
    /// Empty is Base. This is neither a project property nor an output choice.
    pub(super) variant_preview: String,
    /// Derived drawing warnings follow this view's lifetime, outside project files and history.
    pub(super) overlap_cache: crate::schematic_canvas::OverlapCache,
    /// Last drag preview, preserved across sync while a drag tool stays active.
    pub(super) preview_cache: crate::schematic_canvas::PreviewCache,
    pub(super) clipboard: crate::clipboard::State,
    pub(super) properties: crate::properties::State,
    pub(super) selection: Selection,
    pub(super) selected_hierarchy: Option<(crate::hierarchy::Kind, u64)>,
    /// The direction the bus entry tool starts with, kept from its last use in this view.
    pub(super) bus_entry_direction: pcbcraft_engine::buses::Direction,
    pub(super) selected_leg: Option<LegTarget>,
    pub(super) whole_wire_drag: bool,
    pub(super) tool: Option<Tool>,
    pub(super) wire_draft: Draft,
    /// A requested quarter turn of the hovered or selected symbol, field or group.
    pub(super) rotate_requested: Option<pcbcraft_engine::schematic::QuarterTurn>,
    /// A requested screen-axis reflection of the hovered or selected symbol.
    pub(super) mirror_requested: Option<pcbcraft_engine::schematic::MirrorAxis>,
    pub(super) edit_requested: bool,
    pub(super) text_edit: Option<crate::inline_text::Edit>,
    pub(super) datasheet_requested: bool,
    pub(super) move_requested: bool,
    /// Enter was pressed this frame while an item followed the pointer; the canvas places it.
    pub(super) place_requested: bool,
    /// Status-bar hint after the last click or box reached only objects the filters exclude.
    pub(super) filter_hint: Option<String>,
}

impl SchematicState {
    /// The bus or bus entry that is the whole item selection, if one is; buses and entries are
    /// part of `selection`. Their own keys and status text apply only then; a larger selection
    /// uses the group commands.
    pub(super) fn selected_bus(&self) -> Option<crate::bus::Item> {
        self.selection.single_bus().map(crate::bus::Item::Bus).or_else(|| self.selection.single_bus_entry().map(crate::bus::Item::Entry))
    }

    /// The sheet symbol, hierarchical label or sheet pin that is the whole item selection, if
    /// one is, so the ribbon's Move picks it up as its own Move does.
    pub(super) fn lone_hierarchy_selection(&self) -> Option<(crate::hierarchy::Kind, u64)> {
        use crate::hierarchy::Kind;
        self.selection
            .single_sheet()
            .map(|id| (Kind::Sheet, id))
            .or_else(|| self.selection.single_hierarchical_label().map(|id| (Kind::Label, id)))
            .or_else(|| self.selection.single_sheet_pin().map(|id| (Kind::SheetPin, id)))
    }

    /// The sheet symbol, hierarchical label or sheet pin that Rotate and Mirror act on: the one
    /// picked by a plain click, otherwise the one that is the whole item selection after a box or
    /// a Ctrl/Shift click, if either.
    pub(super) fn hierarchy_target(&self) -> Option<(crate::hierarchy::Kind, u64)> {
        self.selected_hierarchy.or_else(|| self.lone_hierarchy_selection())
    }
}

/// An offer raised by hiding or showing an outer copper layer in the Layers panel: hide the
/// other visible layers of that copper's side, or show again the ones an earlier offer hid.
/// `layers` is the exact set the offer changes, so accepting it never touches other layers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SideOffer {
    /// The copper layer whose toggle raised the offer.
    pub(super) copper: String,
    /// The side shared by the copper layer and `layers`.
    pub(super) side: pcbcraft_engine::board::setup::Side,
    /// True to hide `layers`, false to show them again.
    pub(super) hide: bool,
    pub(super) layers: std::collections::BTreeSet<String>,
    /// Set when the offer is raised; the panel scrolls it into view once, then clears it.
    pub(super) reveal: bool,
}

/// The other layers on `copper`'s side that a "hide this side" action covers: same side, not
/// copper and not user layers. Layers without a side, such as the board outline and inner
/// copper, never belong to a side. Empty when `copper` is not an outer copper layer.
pub(super) fn side_layers(
    copper: &pcbcraft_engine::board::setup::Layer,
    layers: &[pcbcraft_engine::board::setup::Layer],
) -> std::collections::BTreeSet<String> {
    use pcbcraft_engine::board::setup::LayerPurpose;
    let Some(side) = copper.side.filter(|_| copper.purpose == LayerPurpose::Copper) else {
        return std::collections::BTreeSet::new();
    };
    layers
        .iter()
        .filter(|layer| layer.side == Some(side) && !matches!(layer.purpose, LayerPurpose::Copper | LayerPurpose::User))
        .map(|layer| layer.id.to_string())
        .collect()
}

/// The layers a new board view hides: fabrication and courtyard.
pub(super) fn default_hidden_layers(setup: &pcbcraft_engine::board::setup::BoardSetup) -> impl Iterator<Item = String> + '_ {
    use pcbcraft_engine::board::setup::LayerPurpose;
    setup
        .layers()
        .iter()
        .filter(|layer| matches!(layer.purpose, LayerPurpose::Fabrication | LayerPurpose::Courtyard))
        .map(|layer| layer.id.to_string())
}

/// A board's copper layers from top to bottom.
pub(super) fn copper_layers(setup: &pcbcraft_engine::board::setup::BoardSetup) -> impl DoubleEndedIterator<Item = uuid::Uuid> + '_ {
    use pcbcraft_engine::board::setup::Stratum;
    setup.stackup().strata.iter().filter_map(|stratum| if let Stratum::Copper { layer, .. } = stratum { Some(*layer) } else { None })
}

/// The layer a new board view activates: the top copper layer, or the outline before copper
/// exists.
pub(super) fn default_active_layer(board: pcbcraft_engine::board::view::BoardView<'_>) -> Option<String> {
    use pcbcraft_engine::board::setup::LayerPurpose;
    let copper = board.setup().and_then(|setup| copper_layers(setup).next());
    copper.or_else(|| board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id)).map(|id| id.to_string())
}

/// Inputs that uniquely determine one cached live routing MST preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LiveRouteRatsnestKey {
    pub(super) source: ViewInput,
    pub(super) board: BoardTarget,
    pub(super) net: usize,
    pub(super) preview: pcbcraft_engine::board::ratsnest::RoutePreview,
}

/// Cached live routing MST airwires, invalidated when board input authority, ready zone fill,
/// copper connectivity, affected net or preview geometry changes.
#[derive(Debug)]
pub(super) struct LiveRouteRatsnestCache {
    pub(super) key: LiveRouteRatsnestKey,
    pub(super) fill: Option<Arc<pcbcraft_engine::board::fill::Fill>>,
    pub(super) copper: Arc<crate::board_appearance::Connectivity>,
    pub(super) lines: Arc<[pcbcraft_engine::board::ratsnest::Airwire]>,
}

/// Inputs that uniquely determine the proposed pose of one cached live footprint move preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LiveMoveRatsnestKey {
    pub(super) source: ViewInput,
    pub(super) board: BoardTarget,
    pub(super) footprint: String,
    pub(super) position: pcbcraft_engine::schematic::Point,
    pub(super) rotation: u16,
    pub(super) bottom: bool,
}

/// Cached candidate affected nets and live MST airwires for a footprint move/rotate/flip preview.
/// Holding the `Fill` and `Connectivity` `Arc`s keeps their addresses unique across invalidations.
#[derive(Debug)]
pub(super) struct LiveMoveRatsnestCache {
    pub(super) key: LiveMoveRatsnestKey,
    pub(super) fill: Option<Arc<pcbcraft_engine::board::fill::Fill>>,
    pub(super) copper: Option<Arc<crate::board_appearance::Connectivity>>,
    pub(super) affected_nets: Arc<[usize]>,
    pub(super) built_nets: Option<Arc<[usize]>>,
    pub(super) lines: Arc<[pcbcraft_engine::board::ratsnest::Airwire]>,
}

/// Cached idle ratsnest entry keyed to view input authority and ready zone fill.
pub(super) type RatsnestCacheEntry = (ViewInput, Arc<pcbcraft_engine::board::ratsnest::Ratsnest>, Option<Arc<pcbcraft_engine::board::fill::Fill>>);

/// Inter-footprint airwires grouped by numeric footprint ID as `(its pad, other pad)` pairs.
type IncidentAirwires = std::collections::BTreeMap<u64, Vec<(pcbcraft_engine::schematic::Point, pcbcraft_engine::schematic::Point)>>;

/// Force vectors derived from one resolved ratsnest, along with the moving footprints skipped
/// before solving. Reused unchanged while the same ratsnest stays active and every previously
/// skipped footprint remains suppressed; when the ratsnest changes, stationary footprints whose
/// incident airwires and pose did not change reuse their cached rows.
#[derive(Clone, Debug)]
pub(super) struct ForceVectorsCache {
    pub(super) ratsnest: Arc<pcbcraft_engine::board::ratsnest::Ratsnest>,
    pub(super) excluded: std::collections::BTreeSet<u64>,
    pub(super) forces: Arc<[pcbcraft_engine::board::placement_forces::PlacementForce]>,
}

/// Snapshot-keyed ratsnest for a disposable preview `Project` (such as a group-move preview),
/// reused across redraws while the preview snapshot, board target and ready zone fill stay
/// unchanged.
#[derive(Clone, Debug)]
pub(super) struct PreviewRatsnestCache {
    pub(super) project: Arc<pcbcraft_engine::Project>,
    pub(super) board: BoardTarget,
    pub(super) fill: Option<Arc<pcbcraft_engine::board::fill::Fill>>,
    pub(super) ratsnest: Option<Arc<pcbcraft_engine::board::ratsnest::Ratsnest>>,
}

/// Group inter-footprint airwires by footprint ID as `(its pad, other pad)` pairs so unchanged
/// stationary footprints can reuse cached force vectors across ratsnest updates.
fn incident_airwires(ratsnest: &pcbcraft_engine::board::ratsnest::Ratsnest) -> IncidentAirwires {
    let mut by_footprint = IncidentAirwires::new();
    for line in &ratsnest.lines {
        let (Some(from), Some(to)) = (parse_footprint_id(&line.from.footprint), parse_footprint_id(&line.to.footprint)) else {
            continue;
        };
        if from == to {
            continue;
        }
        by_footprint.entry(from).or_default().push((line.from.position, line.to.position));
        by_footprint.entry(to).or_default().push((line.to.position, line.from.position));
    }
    by_footprint
}

/// Parse a canonical placement ID (`footprint-N`) back to its numeric footprint key.
fn parse_footprint_id(id: &str) -> Option<u64> {
    id.strip_prefix("footprint-").and_then(|digits| digits.parse::<u64>().ok())
}

/// View-local caches for live routing and footprint-move MST previews, stored separately from
/// `tracks` and filter fields so canvas passes can update them without conflicting borrows.
#[derive(Debug, Default)]
pub(super) struct LiveRatsnestCache {
    pub(super) route: Option<LiveRouteRatsnestCache>,
    pub(super) movement: Option<LiveMoveRatsnestCache>,
    /// Number of uncached live route MST builds performed by this view, for cache regression tests.
    #[cfg(test)]
    pub(crate) route_builds: usize,
    /// Number of uncached live move MST builds performed by this view, for cache regression tests.
    #[cfg(test)]
    pub(crate) move_builds: usize,
}

impl LiveRatsnestCache {
    /// Drop cached live routing airwires when no visible route draft is active.
    pub(super) fn clear_route(&mut self) {
        self.route = None;
    }

    /// Drop cached live footprint-move candidates and airwires when no move draft is active.
    pub(super) fn clear_move(&mut self) {
        self.movement = None;
    }

    /// Drop both live preview caches (for example while the Ratsnest overlay is hidden).
    pub(super) fn clear(&mut self) {
        self.route = None;
        self.movement = None;
    }

    /// Reuse live routing MST airwires while board input authority, ready zone fill, copper
    /// connectivity, routed net and preview geometry stay unchanged. Missing input authority
    /// recomputes without caching.
    pub(super) fn route_lines(
        &mut self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        source: Option<ViewInput>,
        connectivity: &Arc<crate::board_appearance::Connectivity>,
        net: usize,
        preview: pcbcraft_engine::board::ratsnest::RoutePreview,
    ) -> Option<Arc<[pcbcraft_engine::board::ratsnest::Airwire]>> {
        let fill = board.filled_zones().and_then(Result::ok);
        if let Some(input) = source
            && let Some(cache) = &self.route
            && cache.key.source == input
            && cache.key.board == board.target
            && cache.key.net == net
            && cache.key.preview == preview
            && cache.fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
            && Arc::ptr_eq(&cache.copper, connectivity)
        {
            return Some(cache.lines.clone());
        }
        #[cfg(test)]
        {
            self.route_builds += 1;
        }
        let lines: Arc<[pcbcraft_engine::board::ratsnest::Airwire]> = board.ratsnest_live_for_net(&connectivity.copper, net, &preview).ok()?.into();
        if let Some(input) = source {
            self.route = Some(LiveRouteRatsnestCache {
                key: LiveRouteRatsnestKey { source: input, board: board.target, net, preview },
                fill,
                copper: connectivity.clone(),
                lines: lines.clone(),
            });
        } else {
            self.route = None;
        }
        Some(lines)
    }

    /// Reuse candidate affected nets for a footprint move preview while board input authority,
    /// ready zone fill, copper connectivity and proposed pose stay unchanged. Combines old
    /// footprint memberships with copper contacted at the proposed pose so gained and lost
    /// contacts are both tested.
    pub(super) fn move_affected_nets(
        &mut self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        source: Option<ViewInput>,
        connectivity: Option<&Arc<crate::board_appearance::Connectivity>>,
        footprint: &pcbcraft_engine::board::view::FootprintView,
        draft: &crate::board_canvas::Draft,
        ratsnest: &pcbcraft_engine::board::ratsnest::Ratsnest,
    ) -> Arc<[usize]> {
        let fill = board.filled_zones().and_then(Result::ok);
        let copper_matches = |cached: Option<&Arc<crate::board_appearance::Connectivity>>| match (cached, connectivity) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if let Some(input) = source
            && let Some(cache) = &self.movement
            && cache.key.source == input
            && cache.key.board == board.target
            && cache.key.footprint == footprint.id
            && cache.key.position == draft.position
            && cache.key.rotation == draft.rotation
            && cache.key.bottom == draft.bottom
            && cache.fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
            && copper_matches(cache.copper.as_ref())
        {
            return cache.affected_nets.clone();
        }
        let mut nets = std::collections::BTreeSet::new();
        nets.extend(footprint.pads.iter().filter_map(|pad| pad.net_membership));
        if let Some(conn) = connectivity {
            nets.extend(footprint.pads.iter().filter_map(|pad| conn.pad_membership(&footprint.id, &pad.number)));
        }
        nets.extend(
            ratsnest.lines.iter().filter(|line| line.from.footprint == footprint.id || line.to.footprint == footprint.id).map(|line| line.net),
        );
        let copper_owned = if connectivity.is_none() { board.copper().ok() } else { None };
        if let Some(copper_ref) = connectivity.map(|c| &c.copper).or(copper_owned.as_ref())
            && let Ok(contacted) = board.ratsnest_moved_footprint_nets(copper_ref, &footprint.id, draft.position, draft.rotation, draft.bottom)
        {
            nets.extend(contacted);
        }
        let affected_nets: Arc<[usize]> = nets.into_iter().collect();
        if let Some(input) = source {
            self.movement = Some(LiveMoveRatsnestCache {
                key: LiveMoveRatsnestKey {
                    source: input,
                    board: board.target,
                    footprint: footprint.id.clone(),
                    position: draft.position,
                    rotation: draft.rotation,
                    bottom: draft.bottom,
                },
                fill,
                copper: connectivity.cloned(),
                affected_nets: affected_nets.clone(),
                built_nets: None,
                lines: Arc::from([]),
            });
        } else {
            self.movement = None;
        }
        affected_nets
    }

    /// Reuse live footprint-move MST airwires while board input authority, ready zone fill,
    /// copper connectivity, proposed pose and visible affected nets stay unchanged.
    pub(super) fn move_lines(
        &mut self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        source: Option<ViewInput>,
        connectivity: Option<&Arc<crate::board_appearance::Connectivity>>,
        footprint: &str,
        draft: &crate::board_canvas::Draft,
        nets: &[usize],
    ) -> Option<Arc<[pcbcraft_engine::board::ratsnest::Airwire]>> {
        if nets.is_empty() {
            return None;
        }
        let fill = board.filled_zones().and_then(Result::ok);
        let copper_matches = |cached: Option<&Arc<crate::board_appearance::Connectivity>>| match (cached, connectivity) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if let Some(input) = source
            && let Some(cache) = &self.movement
            && cache.key.source == input
            && cache.key.board == board.target
            && cache.key.footprint == footprint
            && cache.key.position == draft.position
            && cache.key.rotation == draft.rotation
            && cache.key.bottom == draft.bottom
            && cache.fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
            && copper_matches(cache.copper.as_ref())
            && cache.built_nets.as_deref() == Some(nets)
        {
            return Some(cache.lines.clone());
        }
        let copper_owned = if connectivity.is_none() { board.copper().ok() } else { None };
        let copper_ref = connectivity.map(|c| &c.copper).or(copper_owned.as_ref())?;
        #[cfg(test)]
        {
            self.move_builds += 1;
        }
        let lines: Arc<[pcbcraft_engine::board::ratsnest::Airwire]> =
            board.ratsnest_live_for_moved_footprint(copper_ref, nets, footprint, draft.position, draft.rotation, draft.bottom).ok()?.into();
        if let Some(input) = source {
            if let Some(cache) = &mut self.movement
                && cache.key.source == input
                && cache.key.board == board.target
                && cache.key.footprint == footprint
                && cache.key.position == draft.position
                && cache.key.rotation == draft.rotation
                && cache.key.bottom == draft.bottom
                && cache.fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
                && copper_matches(cache.copper.as_ref())
            {
                cache.built_nets = Some(Arc::from(nets));
                cache.lines = lines.clone();
            } else {
                self.movement = Some(LiveMoveRatsnestCache {
                    key: LiveMoveRatsnestKey {
                        source: input,
                        board: board.target,
                        footprint: footprint.to_owned(),
                        position: draft.position,
                        rotation: draft.rotation,
                        bottom: draft.bottom,
                    },
                    fill,
                    copper: connectivity.cloned(),
                    affected_nets: Arc::from(nets),
                    built_nets: Some(Arc::from(nets)),
                    lines: lines.clone(),
                });
            }
        }
        Some(lines)
    }
}

/// Board interaction state. Layer visibility and selection are local, never authored edits.
/// New views hide fabrication/courtyard layers once setup exists; restores preserve user choices.
#[derive(Debug, Default)]
pub(super) struct BoardState {
    pub(super) fills: crate::board_fills::State,
    pub(super) footprints: crate::board_canvas::FootprintCache,
    pub(super) clipboard: crate::board_clipboard::State,
    pub(super) movement: crate::board_move::State,
    pub(super) nudge: crate::board_nudge::State,
    pub(super) ratsnest_cache: Option<RatsnestCacheEntry>,
    /// Snapshot-keyed ratsnest supplied by disposable preview canvases when `source` is `None`.
    pub(super) preview_ratsnest_cache: Option<PreviewRatsnestCache>,
    /// Force vectors derived from the cached ratsnest, reused while that ratsnest is unchanged.
    pub(super) force_vectors_cache: Option<ForceVectorsCache>,
    /// Number of footprints solved by `placement_forces` on this state, for cache regression tests.
    #[cfg(test)]
    pub(crate) force_vectors_solved: usize,
    /// Number of uncached ratsnest builds performed on this state, for cache regression tests.
    #[cfg(test)]
    pub(crate) ratsnest_builds: usize,
    /// Cached live MST previews for active track routing and footprint moves.
    pub(super) live_ratsnest_cache: LiveRatsnestCache,
    pub(super) drawing: crate::board_drawing::State,
    pub(super) zones: crate::board_drawing::State,
    pub(super) tracks: crate::board_tracks::State,
    /// A focused Properties field whose changed text expires if the panel is hidden.
    pub(super) editing_property: bool,
    pub(super) router_settings_open: bool,
    pub(super) router_settings_collapsed: bool,
    /// The last design rules check run from this view, with its card and focused finding.
    pub(super) drc: crate::board_drc::Drc,
    /// View-scoped, disposable geometry report and native worker.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) reference_check: crate::board_reference_check::State,
    /// The comparison with an earlier copy of the project.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) compare: crate::board_compare::State,
    /// A request-local voltage-drop trial and result, tied to this board view.
    pub(super) voltage_drop: crate::board_voltage_drop::Card,
    /// Read-only Pour Inspector table with Up/Down canvas highlight stepping.
    pub(super) pour_inspector: crate::board_panels::pour_inspector::State,
    /// The view-only ruler and whether its tool is armed.
    pub(super) measure: crate::board_measure::Measure,
    /// The Dimension tool, its Driving choice and a refused driving add offered as a reference.
    pub(super) dimension: crate::board_dimension::Dimension,
    pub(super) draft: Option<crate::board_canvas::Draft>,
    pub(super) reference_drag: Option<crate::board_canvas::ReferenceDrag>,
    pub(super) reference: crate::board_reference::State,
    pub(super) placement: Option<crate::board_canvas::Placement>,
    pub(super) box_drag: Option<crate::board_canvas::BoxDrag>,
    /// Status-bar hint after the last click or box reached only objects the filters exclude.
    pub(super) filter_hint: Option<String>,
    /// Only an idle secondary press may open a context menu on release; tool cancellation cannot.
    pub(super) context_menu_allowed: bool,
    pub(super) vertex_menu: Option<crate::board_drawing::VertexMenu>,
    pub(super) properties_menu: Option<(ViewInput, crate::board_canvas::PropertiesTarget)>,
    /// The track, arc, via or footprint the context menu was opened on, for Select matching.
    pub(super) matching_menu: Option<(ViewInput, String)>,
    pub(super) connectivity_menu: Option<(ViewInput, pcbcraft_engine::board::connectivity_selection::Target)>,
    /// The net under the last right click, offered by the context menu's ratsnest rows.
    pub(super) ratsnest_menu: Option<(ViewInput, crate::board_canvas::RatsnestTarget)>,
    /// The pad or via under the last right click, for the context menu's test point rows.
    pub(super) test_point_menu: Option<(ViewInput, crate::board_test_points::marks::Object)>,
    pub(super) move_requested: bool,
    /// Counterclockwise degrees on screen; the board camera converts this intent to model space.
    pub(super) rotate_requested: u16,
    /// F: flip the hovered or selected footprint, or the footprint being moved, to the other side.
    pub(super) flip_requested: bool,
    /// `: highlight the net under the pointer, or clear the highlight over empty space.
    pub(super) net_highlight_requested: bool,
    /// Reuse derived copper connectivity while the addressed board and revision stay unchanged.
    pub(super) copper_connectivity_cache: Option<CopperConnectivityCache>,
    /// Each airwire's persistent net for the per-net ratsnest filter, reused between frames.
    pub(super) airwire_nets: AirwireNets,
    pub(super) selection: std::collections::BTreeSet<String>,
    /// True on disposable clipboard-paste and mixed-move canvases where selected items are
    /// unconfirmed previews rather than already-placed geometry.
    pub(super) preview_selection: bool,
    /// Additional footprints that move with a preview (such as dimension followers) and commit on
    /// release without being part of the explicit selection.
    pub(super) preview_footprints: std::collections::BTreeSet<String>,
    /// Additional straight tracks that move or reshape with a preview (such as carried pad ends or
    /// contact-preserving reshaped legs) and commit on release without being explicitly selected.
    pub(super) preview_tracks: std::collections::BTreeSet<uuid::Uuid>,
    pub(super) hidden_layers: std::collections::BTreeSet<String>,
    /// The view preset last applied here, for the menu's check mark. Not saved with the view.
    pub(super) view_preset: Option<crate::board_view_presets::Applied>,
    /// Nets whose airwires this view hides, by persistent net ID; saved with the view.
    pub(super) ratsnest_nets: RatsnestNets,
    /// Per-net-class airwire visibility and colours; saved with the view.
    pub(super) ratsnest_classes: RatsnestClasses,
    /// The Layers panel's pending offer to finish hiding or showing one copper layer's side.
    /// View-local and never saved, like the toggle that raised it.
    pub(super) side_offer: Option<SideOffer>,
    /// For each outer copper layer, the other layers of its side that an accepted hide offer
    /// hid. Showing that copper again offers to restore only these layers. A layer leaves its
    /// set when it is shown by any means, and a set is forgotten once its restore is accepted
    /// or the whole visibility set is replaced; a withdrawn or dismissed offer keeps it.
    pub(super) side_hidden: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    pub(super) layer_defaults_applied: bool,
    pub(super) active_layer: Option<String>,
    /// An outline chosen as the only default before copper is available.
    pub(super) default_outline_active: bool,
    pub(super) layers_panel_hidden: bool,
    pub(super) properties_panel_hidden: bool,
    pub(super) layers_collapsed: bool,
    pub(super) browser_collapsed: bool,
    pub(super) properties_collapsed: bool,
    pub(super) target: Option<BoardTarget>,
}

impl BoardState {
    /// Footprints used only for correspondence include a selected reference's owning placement.
    pub(super) fn probe_footprints(&self) -> std::collections::BTreeSet<String> {
        self.selection.iter().cloned().chain(self.reference.selected.iter().cloned()).collect()
    }
    /// Whether a footprint or its reference currently owns a placement gesture.
    pub(super) fn editing_footprint(&self) -> bool {
        self.draft.is_some() || self.reference_drag.is_some() || self.movement.active()
    }

    /// Whether an uncommitted board gesture or captured revision authority would be discarded by
    /// another board edit. Merely arming a tool without points or captured source returns `false`.
    pub(super) fn has_pending_edit(&self) -> bool {
        self.clipboard.active()
            || self.editing_footprint()
            || self.tracks.has_pending_edit()
            || self.drawing.has_pending_edit()
            || self.zones.has_pending_edit()
            || self.placement.is_some()
            || self.box_drag.is_some()
    }

    /// Reuse connectivity for the same board and view/revision authority. Missing authority
    /// recomputes without caching, so disposable previews cannot borrow another opening's data.
    pub(super) fn copper_connectivity(
        &mut self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        source: Option<ViewInput>,
        include_ids: bool,
    ) -> Result<Arc<crate::board_appearance::Connectivity>, String> {
        let fill = board.filled_zones().and_then(Result::ok);
        if let Some(cache) = &self.copper_connectivity_cache
            && Some(cache.source) == source
            && cache.target == board.target
            && (!include_ids || cache.include_ids)
            && cache.fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
        {
            return Ok(cache.connectivity.clone());
        }
        let presentation = board.copper_presentation(include_ids)?;
        let zone_nets = board.zones().iter().filter_map(|zone| Some((zone.net, presentation.zone_membership(zone.net)?))).collect();
        let pcbcraft_engine::board::track::CopperPresentation { copper, names, net_memberships, net_ids, pad_nets, .. } = presentation;
        let connectivity = Arc::new(crate::board_appearance::Connectivity {
            copper,
            nets: names,
            zone_nets,
            net_memberships,
            net_ids,
            pad_nets,
            names_pending: board.net_names_pending(),
        });
        self.copper_connectivity_cache =
            source.map(|source| CopperConnectivityCache { source, target: board.target, connectivity: connectivity.clone(), include_ids, fill });
        Ok(connectivity)
    }

    /// Share revision-keyed accepted geometry between frames; navigation never invalidates it.
    /// Disposable previews with no `ViewInput` authority reuse a snapshot-keyed preview ratsnest
    /// when supplied, so unchanged preview frames avoid rebuilding the ratsnest and force vectors.
    pub(super) fn ratsnest(
        &mut self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        source: Option<ViewInput>,
    ) -> Option<std::sync::Arc<pcbcraft_engine::board::ratsnest::Ratsnest>> {
        let fill = board.filled_zones().and_then(Result::ok);
        if source.is_none()
            && let Some(preview) = &self.preview_ratsnest_cache
            && preview.board == board.target
            && preview.fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
        {
            return preview.ratsnest.clone();
        }
        if let Some((previous, cached, previous_fill)) = &self.ratsnest_cache
            && Some(*previous) == source
            && cached.board == board.target
            && previous_fill.as_ref().map(Arc::as_ptr) == fill.as_ref().map(Arc::as_ptr)
        {
            return Some(cached.clone());
        }
        #[cfg(test)]
        {
            self.ratsnest_builds += 1;
        }
        let result = board.ratsnest().ok().map(std::sync::Arc::new);
        self.ratsnest_cache = source.zip(result.clone()).map(|(input, ratsnest)| (input, ratsnest, fill));
        result
    }

    /// Change only this view's accepted-connection overlay, using its saved presentation set.
    pub(super) fn set_ratsnest_visibility(&mut self, visible: bool) {
        if visible {
            self.hidden_layers.remove(RATSNEST_KEY);
        } else {
            self.hidden_layers.insert(RATSNEST_KEY.into());
        }
    }

    /// Change only this view's copper name overlay, preserving document and routing state.
    pub(super) fn set_net_names_visibility(&mut self, visible: bool) {
        if visible {
            self.hidden_layers.remove(NET_NAMES_KEY);
        } else {
            self.hidden_layers.insert(NET_NAMES_KEY.into());
        }
    }

    /// Hidden physical layer IDs, without the view overlay settings stored beside them. Overlay
    /// toggles such as dimming or net colors change presentation only, so callers that react to
    /// layer visibility (for example a pending Move) compare this set instead of `hidden_layers`.
    pub(super) fn physical_hidden_layers(&self) -> std::collections::BTreeSet<String> {
        self.hidden_layers.iter().filter(|id| !view_overlay(id)).cloned().collect()
    }

    /// Custom net colors are enabled by default, with per-view access to the layer palette.
    pub(super) fn net_colors_visible(&self) -> bool {
        !self.hidden_layers.contains(NET_COLORS_KEY)
    }

    /// Save the display toggle alongside the other per-view presentation settings.
    pub(super) fn set_net_colors_visible(&mut self, visible: bool) {
        if visible {
            self.hidden_layers.remove(NET_COLORS_KEY);
        } else {
            self.hidden_layers.insert(NET_COLORS_KEY.into());
        }
    }

    /// Whether copper off the active layer is drawn dimmed in this view. Off by default.
    pub(super) fn dim_inactive_layers(&self) -> bool {
        self.hidden_layers.contains(DIM_INACTIVE_KEY)
    }

    /// Turn inactive-layer dimming on or off for this view only. Dimmed copper stays visible and
    /// selectable; layer visibility, the document revision and undo history are unchanged.
    pub(super) fn set_dim_inactive_layers(&mut self, dim: bool) {
        if dim {
            self.hidden_layers.insert(DIM_INACTIVE_KEY.into());
        } else {
            self.hidden_layers.remove(DIM_INACTIVE_KEY);
        }
    }

    /// Whether this view draws force vectors. Off by default.
    pub(super) fn force_vectors_visible(&self) -> bool {
        self.hidden_layers.contains(FORCE_VECTORS_KEY)
    }

    /// Show or hide force vectors in this view only. The arrows are advice drawn over the board;
    /// the document revision, undo history and saved board are unchanged.
    pub(super) fn set_force_vectors_visible(&mut self, visible: bool) {
        if visible {
            self.hidden_layers.insert(FORCE_VECTORS_KEY.into());
        } else {
            self.hidden_layers.remove(FORCE_VECTORS_KEY);
        }
    }

    /// Whether `footprint` is currently being moved in this canvas (single-footprint draft,
    /// preview-selected group item, or dimension follower) and should suppress its force vector.
    pub(super) fn is_moving_footprint(&self, draft_footprint: Option<&str>, footprint: &str) -> bool {
        draft_footprint == Some(footprint)
            || (self.preview_selection && self.selection.contains(footprint))
            || self.preview_footprints.contains(footprint)
    }

    /// The force vectors for `ratsnest`, which must be `board`'s current ratsnest, skipping
    /// moving footprints before solving. Results are reused while the ratsnest stays unchanged
    /// and every previously skipped footprint remains suppressed; when the ratsnest changes,
    /// stationary footprints with unchanged pose and incident airwires keep their cached rows so
    /// only affected footprints are re-solved.
    pub(super) fn placement_forces(
        &mut self,
        board: pcbcraft_engine::board::view::BoardView<'_>,
        ratsnest: &Arc<pcbcraft_engine::board::ratsnest::Ratsnest>,
        footprints: &[pcbcraft_engine::board::view::FootprintView<'static>],
        draft_footprint: Option<&str>,
    ) -> Arc<[pcbcraft_engine::board::placement_forces::PlacementForce]> {
        let mut needed = std::collections::BTreeSet::new();
        let mut excluded = std::collections::BTreeSet::new();
        for line in &ratsnest.lines {
            let (Some(from), Some(to)) = (parse_footprint_id(&line.from.footprint), parse_footprint_id(&line.to.footprint)) else {
                continue;
            };
            if from == to {
                continue;
            }
            for (id, footprint) in [(from, line.from.footprint.as_str()), (to, line.to.footprint.as_str())] {
                if self.is_moving_footprint(draft_footprint, footprint) {
                    excluded.insert(id);
                } else {
                    needed.insert(id);
                }
            }
        }
        if let Some(cached) = &self.force_vectors_cache
            && Arc::ptr_eq(&cached.ratsnest, ratsnest)
            && cached.excluded.is_subset(&excluded)
        {
            return Arc::clone(&cached.forces);
        }
        if needed.is_empty() {
            let empty: Arc<[_]> = Arc::from([]);
            self.force_vectors_cache = Some(ForceVectorsCache { ratsnest: Arc::clone(ratsnest), excluded, forces: Arc::clone(&empty) });
            return empty;
        }
        let mut reused: Vec<(u64, pcbcraft_engine::board::placement_forces::PlacementForce)> = Vec::new();
        let mut to_solve = std::collections::BTreeSet::new();
        if let Some(prev) = &self.force_vectors_cache
            && prev.ratsnest.board == ratsnest.board
        {
            let prev_by_id: std::collections::BTreeMap<u64, &pcbcraft_engine::board::placement_forces::PlacementForce> =
                prev.forces.iter().filter_map(|row| parse_footprint_id(&row.footprint).map(|id| (id, row))).collect();
            if Arc::ptr_eq(&prev.ratsnest, ratsnest) {
                for &id in &needed {
                    if let Some(&row) = prev_by_id.get(&id) {
                        reused.push((id, row.clone()));
                    } else {
                        to_solve.insert(id);
                    }
                }
            } else {
                let cur_incident = incident_airwires(ratsnest);
                let prev_incident = incident_airwires(&prev.ratsnest);
                let cur_meta: std::collections::BTreeMap<u64, (pcbcraft_engine::schematic::Point, &str)> =
                    footprints.iter().filter_map(|fp| parse_footprint_id(&fp.id).map(|id| (id, (fp.position, fp.reference.as_ref())))).collect();
                for &id in &needed {
                    let unchanged = prev_by_id.get(&id).is_some_and(|row| {
                        let same_meta = cur_meta.get(&id).is_some_and(|&(pos, name)| row.position == pos && row.reference.as_deref() == Some(name));
                        same_meta && prev_incident.get(&id) == cur_incident.get(&id)
                    });
                    if unchanged {
                        reused.push((id, prev_by_id[&id].clone()));
                    } else {
                        to_solve.insert(id);
                    }
                }
            }
        } else {
            to_solve = needed;
        }
        #[cfg(test)]
        {
            self.force_vectors_solved += to_solve.len();
        }
        let mut rows = reused;
        if !to_solve.is_empty() {
            for row in board.placement_forces(ratsnest, Some(&to_solve)) {
                if let Some(id) = parse_footprint_id(&row.footprint) {
                    rows.push((id, row));
                }
            }
        }
        rows.sort_by(|a, b| b.1.length_nm.cmp(&a.1.length_nm).then(a.0.cmp(&b.0)));
        let forces: Arc<[_]> = rows.into_iter().map(|(_, row)| row).collect();
        self.force_vectors_cache = Some(ForceVectorsCache { ratsnest: Arc::clone(ratsnest), excluded, forces: Arc::clone(&forces) });
        forces
    }

    /// Whether this view draws the board's placement dimensions. On by default.
    pub(super) fn dimensions_visible(&self) -> bool {
        !self.hidden_layers.contains(DIMENSIONS_KEY)
    }

    /// Whether this view draws the board's alignment relations. On by default.
    pub(super) fn relations_visible(&self) -> bool {
        !self.hidden_layers.contains(RELATIONS_KEY)
    }

    /// Show or hide placement dimensions in this view only, saved with its other overlay keys.
    pub(super) fn set_dimensions_visible(&mut self, visible: bool) {
        if visible {
            self.hidden_layers.remove(DIMENSIONS_KEY);
        } else {
            self.hidden_layers.insert(DIMENSIONS_KEY.into());
        }
    }

    /// Show or hide alignment relations in this view only, saved with its other overlay keys.
    pub(super) fn set_relations_visible(&mut self, visible: bool) {
        if visible {
            self.hidden_layers.remove(RELATIONS_KEY);
        } else {
            self.hidden_layers.insert(RELATIONS_KEY.into());
        }
    }

    /// Whether this view rings the board's marked test points. On by default.
    pub(super) fn test_points_visible(&self) -> bool {
        !self.hidden_layers.contains(TEST_POINTS_KEY)
    }

    /// Show or hide the test point rings in this view only, saved with its other overlay keys.
    pub(super) fn set_test_points_visible(&mut self, visible: bool) {
        if visible {
            self.hidden_layers.remove(TEST_POINTS_KEY);
        } else {
            self.hidden_layers.insert(TEST_POINTS_KEY.into());
        }
    }

    /// Replace the view's layer visibility in one action; isolation always reveals the active layer.
    /// Ratsnest visibility is independent of physical layer actions. Neither document revision
    /// nor saved files change, and unfinished drawing gestures expire.
    pub(super) fn set_layer_visibility(&mut self, layers: impl IntoIterator<Item = String>, active_only: bool) {
        let mut hidden: std::collections::BTreeSet<_> = self.hidden_layers.iter().filter(|id| view_overlay(id)).cloned().collect();
        hidden.extend(layers.into_iter().filter(|id| active_only && self.active_layer.as_ref() != Some(id)));
        self.replace_hidden_layers(hidden);
    }

    /// Replace the whole hidden set, overlay keys included. Unfinished drawing gestures are
    /// cancelled, and pending side offers end because their sets no longer describe the view.
    pub(super) fn replace_hidden_layers(&mut self, hidden: std::collections::BTreeSet<String>) {
        self.drawing.cancel();
        self.zones.cancel();
        self.tracks.cancel();
        self.hidden_layers = hidden;
        self.side_offer = None;
        self.side_hidden.clear();
    }

    /// After the Layers panel hides or shows `copper`, offer to finish the job for its side.
    /// Hiding offers the side's other layers that are still visible; showing offers back only
    /// the layers an accepted hide offer hid and that are still hidden, keeping that record
    /// until the restore is accepted. Anything else, including a toggle on a technical or inner
    /// layer, leaves no offer.
    pub(super) fn offer_side(&mut self, copper: &pcbcraft_engine::board::setup::Layer, layers: &[pcbcraft_engine::board::setup::Layer]) {
        self.side_offer = None;
        let Some(side) = copper.side else { return };
        let id = copper.id.to_string();
        let candidates = side_layers(copper, layers);
        let hide = self.hidden_layers.contains(&id);
        let offered: std::collections::BTreeSet<String> = if hide {
            candidates.into_iter().filter(|layer| !self.hidden_layers.contains(layer)).collect()
        } else {
            let hid = self.side_hidden.get(&id).cloned().unwrap_or_default();
            hid.into_iter().filter(|layer| candidates.contains(layer) && self.hidden_layers.contains(layer)).collect()
        };
        if !offered.is_empty() {
            self.side_offer = Some(SideOffer { copper: id, side, hide, layers: offered, reveal: true });
        }
    }

    /// Apply the pending side offer through the ordinary visibility handler, then clear it.
    /// An accepted hide adds its exact set to the copper's record so showing the copper can
    /// offer it back; an accepted restore forgets that record.
    pub(super) fn accept_side_offer(&mut self) {
        let Some(offer) = self.side_offer.take() else { return };
        for layer in &offer.layers {
            self.set_layer(layer, false, Some(!offer.hide));
        }
        if offer.hide {
            self.side_hidden.entry(offer.copper).or_default().extend(offer.layers);
        } else {
            self.side_hidden.remove(&offer.copper);
        }
    }

    /// Apply view-local layer choices through the same handler for Layers and live control.
    /// Changing the active layer or hiding it cancels disposable drawing gestures. Any
    /// visibility change withdraws a pending side offer, whose set may no longer be accurate,
    /// and a shown layer is no longer one that a side offer hid.
    pub(super) fn set_layer(&mut self, id: &str, active: bool, visible: Option<bool>) {
        if active {
            self.default_outline_active = false;
        }
        if active && self.active_layer.as_deref() != Some(id) {
            self.drawing.cancel();
            self.zones.cancel();
            self.active_layer = Some(id.to_owned());
        }
        if let Some(visible) = visible {
            self.side_offer = None;
            if visible {
                self.hidden_layers.remove(id);
                self.side_hidden.retain(|_, hid| {
                    hid.remove(id);
                    !hid.is_empty()
                });
            } else {
                self.drawing.cancel();
                self.zones.cancel();
                self.tracks.cancel();
                self.hidden_layers.insert(id.to_owned());
            }
        }
    }
}

/// One view retains independent navigation and selection for each built-in workspace.
/// Neither its current target nor switching workspaces changes history or saved bytes.
#[derive(Debug)]
pub(super) struct EditorView {
    id: ViewId,
    binding: Option<Binding>,
    input_epoch: u64,
    pub(super) workspace: Workspace,
    pub(super) filters: crate::selection_filters::Filters,
    pub(super) inspection: Vec<pcbcraft_engine::board::correspondence::Source>,
    inspection_layers: std::collections::BTreeSet<String>,
    pub(super) filters_collapsed: bool,
    pub(super) filters_open: bool,
    pub(super) panels: [pcbcraft_chrome::workspace::panels::Panel; crate::workspace_panels::PANEL_COUNT],
    /// Runtime definition document, independent of the parked project workspace/target.
    pub(super) definition: Option<u64>,
    /// Library browsing is a view-local service presentation, never a project target.
    pub(super) library: Option<crate::library_workspace::State>,
    /// The review pane owns a read-only archive and an independent camera.
    pub(super) manufacturing: Option<crate::manufacturing::State>,
    /// Project-scoped read-only 3D inspection.
    pub(super) render: Option<crate::render_workspace::State>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) simulation: Option<crate::circuit_flow::Flow>,
    pub(super) camera: Camera,
    parked_camera: Camera,
    /// Transient pointer-motion navigation toggle state (Pan, Orbit, Zoom) for this view.
    pub(crate) nav_toggle: crate::nav_mode::NavToggleState,
    pub(super) schematic: SchematicState,
    pub(super) board: BoardState,
    unavailable: Option<ViewState>,
    /// Explicit sheet address survives workspace switches; immutable projections are cached per revision.
    sheet: Option<SheetTarget>,
    snapshot_root: Option<std::sync::Arc<pcbcraft_engine::Project>>,
    sheet_snapshot: Option<std::sync::Arc<pcbcraft_engine::Project>>,
    /// Floating cards over this pane's canvas at its last paint, for UI automation coverage.
    pub(super) canvas_cards: Vec<egui::Rect>,
}

impl Default for EditorView {
    fn default() -> Self {
        Self::new(ViewId::default())
    }
}

impl EditorView {
    /// Service and definition panes own no project edit authority.
    pub(super) fn auxiliary(&self) -> bool {
        self.definition.is_some() || self.library.is_some() || self.manufacturing.is_some() || self.render.is_some()
    }

    /// Native schematic views can host Simulation. Auxiliary panes and browser views cannot.
    pub(super) fn is_simulation(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.simulation.as_ref().is_some_and(|flow| flow.active) && !self.auxiliary()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// Whether this view has anything Zoom to selection can frame: selected board objects in a
    /// board view, otherwise selected sheet objects or a selected sheet symbol or label.
    pub(super) fn any_selected(&self) -> bool {
        if self.workspace == Workspace::Board {
            crate::board_clipboard::any_selected(&self.board)
        } else {
            !self.schematic.selection.is_empty() || self.schematic.selected_hierarchy.is_some()
        }
    }

    /// Return a project target only; definition panes and unavailable placeholders grant no project authority.
    pub(super) fn target(&self) -> Option<DocumentTarget> {
        if self.auxiliary() { None } else { self.binding.map(|binding| binding.target) }
    }

    /// Seed the active and parked workspace cameras from their remembered defaults. The workspace
    /// currently showing takes its own spacing, so switching back later restores the other one.
    pub(super) fn set_grid_defaults(&mut self, schematic_nm: i64, board_nm: i64) {
        let (active, parked) = match self.workspace {
            Workspace::Schematic => (schematic_nm, board_nm),
            Workspace::Board => (board_nm, schematic_nm),
        };
        self.camera.set_snap_nm(active);
        self.parked_camera.set_snap_nm(parked);
    }

    /// Seed the active and parked workspace cameras' snapping from the remembered choices, as
    /// [`Self::set_grid_defaults`] does for the spacing.
    pub(super) fn set_snap_defaults(&mut self, schematic: bool, board: bool) {
        let (active, parked) = match self.workspace {
            Workspace::Schematic => (schematic, board),
            Workspace::Board => (board, schematic),
        };
        self.camera.set_snap_enabled(active);
        self.parked_camera.set_snap_enabled(parked);
    }

    /// Start a successfully opened project's default document in this workspace. Runtime identity,
    /// each workspace's snap spacing and snapping, and selection-filter choices survive, while old document
    /// addresses, navigation and edit authority expire.
    /// Saved arrangements are restored separately afterward and still validate explicit targets.
    /// Definition panes retain their document while refreshing the parked project presentation.
    pub(super) fn bind_opened_project(&mut self, session: &Session) {
        let definition = self.definition.take();
        let library = self.library.take();
        let manufacturing = self.manufacturing.take();
        let workspace = self.workspace;
        let (camera, parked_camera) = (self.camera.clone(), self.parked_camera.clone());
        let filters = (self.filters, self.filters_collapsed, self.filters_open);
        let panels = self.panels.clone();
        *self = Self::new_in_workspace(self.id, workspace);
        (self.filters, self.filters_collapsed, self.filters_open) = filters;
        self.panels = panels;
        self.camera.keep_grid(&camera);
        self.parked_camera.keep_grid(&parked_camera);
        self.sync(session);
        self.definition = definition;
        self.library = library;
        self.manufacturing = manufacturing;
    }

    /// Frame an opened project's current document and defer the parked document's fit.
    pub(super) fn fit_opened_project(&mut self) {
        match self.workspace {
            Workspace::Schematic => {
                self.camera.request_initial_fit();
                if self.board.target.is_some() {
                    self.parked_camera.request_initial_fit();
                }
            }
            Workspace::Board => {
                self.camera.request_initial_fit();
                if self.sheet.is_some() {
                    self.parked_camera.request_initial_fit();
                }
            }
        }
    }

    /// Retarget a view and fit an existing drawing once its canvas is available.
    /// Blank sheets start at editing scale so the first placed part is legible.
    pub(super) fn open_document(&mut self, target: DocumentTarget, session: &Session) {
        match target {
            DocumentTarget::Sheet(sheet) => {
                let was_showing_sheet = self.target() == Some(target);
                self.switch(Workspace::Schematic, session);
                self.sheet = Some(sheet);
                self.sync(session);
                // The PCB workspace can restore this binding before sync runs.
                if !was_showing_sheet
                    && self.target() == Some(target)
                    && self.sheet_snapshot.as_ref().is_some_and(|drawing| {
                        !drawing.symbols().is_empty()
                            || !drawing.wires().is_empty()
                            || !drawing.net_labels().is_empty()
                            || !drawing.hierarchical_labels().is_empty()
                            || !drawing.sheet_symbols().is_empty()
                            || !drawing.texts().is_empty()
                            || !drawing.graphics().is_empty()
                            || !drawing.buses().is_empty()
                            || !drawing.bus_entries().is_empty()
                    })
                {
                    self.camera.request_initial_fit();
                }
            }
            DocumentTarget::Board(board) => {
                self.switch(Workspace::Board, session);
                self.board.target = Some(board);
                self.sync(session);
            }
            DocumentTarget::BoardWorkspace(_) => {
                self.switch(Workspace::Board, session);
                self.board.target = session.project().and_then(|project| project.board_target());
                self.sync(session);
            }
        }
    }

    /// Point a fresh copy of a schematic view at another sheet for a counterpart reveal, keeping
    /// the copied camera and parked workspace. Old-sheet edit state and input tokens must not apply.
    pub(super) fn reveal_sheet(&mut self, sheet: SheetTarget, session: &Session) -> Option<Arc<pcbcraft_engine::Project>> {
        if !matches!(self.target(), Some(DocumentTarget::Sheet(current)) if current != sheet) {
            return None;
        }
        let root = session.snapshot()?;
        let projection = root.for_sheet(sheet).map(Arc::new)?;
        self.release_input();
        self.schematic = SchematicState::default();
        self.inspection.clear();
        self.sheet = Some(sheet);
        self.binding = Some(Binding { target: DocumentTarget::Sheet(sheet), history_root_revision: session.history_root_revision() });
        self.sheet_snapshot = Some(projection.clone());
        self.snapshot_root = Some(root);
        Some(projection)
    }

    /// Resolve source labels using the same setup as this view's simulation controls.
    pub(super) fn source_labels(&self, project: &pcbcraft_engine::Project) -> crate::schematic_canvas::fields::SourceLabels {
        #[cfg(not(target_arch = "wasm32"))]
        return crate::circuit_flow::source_labels(project, self.simulation.as_ref());
        #[cfg(target_arch = "wasm32")]
        {
            let _ = project;
            Default::default()
        }
    }

    /// Read a project view's sheet from the current authoritative revision; definition panes return None.
    /// A cached immutable projection avoids rebuilding geometry caches on each frame.
    pub(super) fn snapshot(&self, session: &Session) -> Option<std::sync::Arc<pcbcraft_engine::Project>> {
        if self.auxiliary() {
            return None;
        }
        let root = session.snapshot()?;
        let target = self.sheet.unwrap_or_else(|| root.sheet_target());
        if self.snapshot_root.as_ref().is_some_and(|old| std::sync::Arc::ptr_eq(old, &root))
            && self.sheet_snapshot.as_ref().is_some_and(|p| p.sheet_target() == target)
        {
            return self.sheet_snapshot.clone();
        }
        root.for_sheet(target).map(std::sync::Arc::new).or_else(|| (self.workspace == Workspace::Board).then_some(root))
    }

    /// Capture project presentation only; runtime definition views are excluded from project
    /// arrangements. Unresolved saved targets remain intact instead of being rebound.
    pub(super) fn saved_state(&self, session: &Session) -> Option<ViewState> {
        if self.auxiliary() {
            return None;
        }
        if let Some(state) = &self.unavailable {
            return Some(state.clone());
        }
        Some(self.presentation_state(self.binding?.target, self.sheet_path(session)?))
    }

    /// Capture navigation without resolving a target, including an explicit board that just
    /// became unavailable. Selection, gestures and input authority never enter the record.
    fn presentation_state(&self, target: DocumentTarget, title: String) -> ViewState {
        ViewState {
            target,
            title,
            camera: self.camera.saved_state(),
            parked_camera: self.parked_camera.saved_state(),
            board: self.board.target,
            schematic: self.sheet,
            hidden_layers: self.board.hidden_layers.clone(),
            ratsnest_nets: self.board.ratsnest_nets.clone(),
            ratsnest_classes: self.board.ratsnest_classes.clone(),
            active_layer: self.board.active_layer.clone(),
            layers_panel_hidden: self.board.layers_panel_hidden,
            properties_panel_hidden: self.board.properties_panel_hidden,
            layers_collapsed: self.board.layers_collapsed,
            browser_collapsed: self.board.browser_collapsed,
            properties_collapsed: self.board.properties_collapsed,
            filters: self.filters,
            filters_collapsed: self.filters_collapsed,
            filters_open: self.filters_open,
            router_settings_open: self.board.router_settings_open,
            router_settings_collapsed: self.board.router_settings_collapsed,
            panels: crate::workspace_panels::SavedPanels::capture(&self.panels),
        }
    }

    /// Resolve a saved target with a fresh runtime identity and no selection or gesture.
    /// Empty workspaces may bind the board subsequently created in their project. Missing
    /// explicit targets retain their snapshot and cannot authorize editing another document.
    /// Filter and card choices restore independently of selection, which always starts empty.
    pub(super) fn from_state(id: ViewId, state: &ViewState, session: &Session) -> Self {
        let mut view = Self::new_in_workspace(id, state.target.workspace());
        view.board.target = state.board;
        view.sheet = state.schematic;
        if let DocumentTarget::Sheet(sheet) = state.target {
            view.sheet = Some(sheet);
        }
        view.sync(session);
        let generic_board = matches!(state.target, DocumentTarget::BoardWorkspace(project) if session.project().is_some_and(|p| p.id() == project));
        if !generic_board && view.binding.is_none_or(|binding| binding.target != state.target) {
            view.binding = None;
            view.unavailable = Some(state.clone());
        }
        view.camera = Camera::from_state(&state.camera);
        view.parked_camera = Camera::from_state(&state.parked_camera);
        view.board.hidden_layers = state.hidden_layers.clone();
        view.board.ratsnest_nets = state.ratsnest_nets.clone();
        view.board.ratsnest_classes = state.ratsnest_classes.clone();
        if view.unavailable.is_none()
            && let Some(project) = session.project()
        {
            view.board.ratsnest_classes.prune_undefined(project.net_classes());
        }
        view.board.layer_defaults_applied = true;
        view.board.active_layer = state.active_layer.clone();
        view.board.default_outline_active = false;
        view.board.layers_panel_hidden = state.layers_panel_hidden;
        view.board.properties_panel_hidden = state.properties_panel_hidden;
        view.board.layers_collapsed = state.layers_collapsed;
        view.board.browser_collapsed = state.browser_collapsed;
        view.board.properties_collapsed = state.properties_collapsed;
        view.filters = state.filters;
        view.filters_collapsed = state.filters_collapsed;
        view.filters_open = state.filters_open;
        view.board.router_settings_open = state.router_settings_open;
        view.board.router_settings_collapsed = state.router_settings_collapsed;
        view.panels = state.panels.restore();
        view
    }

    /// Copy the live camera's grid into the retained record of an unavailable view, which
    /// rebuilds the camera when its document returns; available views have no such record.
    pub(super) fn retain_grid(&mut self) {
        if let Some(state) = &mut self.unavailable {
            state.camera.keep_grid(&self.camera);
        }
    }

    /// Unavailable saved documents occupy a closeable view but never become an editing target.
    pub(super) fn unavailable(&self) -> bool {
        self.unavailable.is_some()
    }

    /// Whether the pane paints the unavailable-document placeholder. A library, fabrication or 3D
    /// workspace opened in such a pane covers it, while the missing document stays recorded.
    pub(super) fn shows_unavailable_document(&self) -> bool {
        self.unavailable() && !self.auxiliary()
    }

    /// Create an unbound schematic presentation with fresh navigation and interaction state.
    pub(super) fn new(id: ViewId) -> Self {
        Self::new_in_workspace(id, Workspace::Schematic)
    }

    /// Seed fresh navigation for both workspaces, keeping the closer PCB camera in its correct
    /// active or parked slot when a document binding is created or replaced.
    fn new_in_workspace(id: ViewId, workspace: Workspace) -> Self {
        let (camera, parked_camera) = match workspace {
            Workspace::Schematic => (Camera::default(), Camera::board()),
            Workspace::Board => (Camera::board(), Camera::default()),
        };
        Self {
            id,
            binding: None,
            input_epoch: 0,
            workspace,
            filters: crate::selection_filters::Filters::default(),
            inspection: Vec::new(),
            inspection_layers: Default::default(),
            filters_collapsed: false,
            filters_open: true,
            panels: crate::workspace_panels::defaults(),
            definition: None,
            library: None,
            manufacturing: None,
            render: None,
            #[cfg(not(target_arch = "wasm32"))]
            simulation: None,
            camera,
            parked_camera,
            nav_toggle: crate::nav_mode::NavToggleState::default(),
            schematic: SchematicState::default(),
            board: BoardState::default(),
            unavailable: None,
            sheet: None,
            snapshot_root: None,
            sheet_snapshot: None,
            canvas_cards: Vec::new(),
        }
    }

    /// Duplicate the displayed target/navigation and layer visibility, without copying selection
    /// or unfinished gestures. The two workspace cameras remain independent.
    pub(super) fn fork(&mut self, id: ViewId) -> Self {
        Self {
            binding: self.binding,
            sheet: self.sheet,
            snapshot_root: self.snapshot_root.clone(),
            sheet_snapshot: self.sheet_snapshot.clone(),
            workspace: self.workspace,
            filters: self.filters,
            filters_collapsed: self.filters_collapsed,
            filters_open: self.filters_open,
            panels: self.panels.clone(),
            definition: self.definition,
            library: self.library.clone(),
            manufacturing: self.manufacturing.as_mut().map(crate::manufacturing::State::fork),
            render: self.render.as_ref().map(crate::render_workspace::State::fork),
            camera: self.camera.fork_navigation(),
            parked_camera: self.parked_camera.fork_navigation(),
            unavailable: self.unavailable.clone(),
            board: BoardState {
                target: self.board.target,
                layers_panel_hidden: self.board.layers_panel_hidden,
                properties_panel_hidden: self.board.properties_panel_hidden,
                layers_collapsed: self.board.layers_collapsed,
                browser_collapsed: self.board.browser_collapsed,
                properties_collapsed: self.board.properties_collapsed,
                router_settings_open: self.board.router_settings_open,
                router_settings_collapsed: self.board.router_settings_collapsed,
                hidden_layers: self.board.hidden_layers.clone(),
                ratsnest_nets: self.board.ratsnest_nets.clone(),
                ratsnest_classes: self.board.ratsnest_classes.clone(),
                side_hidden: self.board.side_hidden.clone(),
                layer_defaults_applied: self.board.layer_defaults_applied,
                active_layer: self.board.active_layer.clone(),
                default_outline_active: self.board.default_outline_active,
                ..BoardState::default()
            },
            ..Self::new(id)
        }
    }

    /// Seed a host replacement without consuming this view's deferred navigation. The new
    /// view receives the displayed transforms, while both original cameras keep pending requests.
    pub(super) fn fork_replacement(&mut self, id: ViewId) -> Self {
        let camera = self.camera.clone();
        let parked_camera = self.parked_camera.clone();
        let replacement = self.fork(id);
        self.camera = camera;
        self.parked_camera = parked_camera;
        replacement
    }

    /// Switch only this view and restore that workspace's navigation. Old input remains invalid
    /// even when switching back without any document edit.
    pub(super) fn switch(&mut self, workspace: Workspace, session: &Session) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.simulation.as_mut().is_some_and(crate::circuit_flow::Flow::deactivate) {
            self.release_input();
        }
        let library = self.library.take().is_some();
        let manufacturing = self.manufacturing.take().is_some();
        let render = self.render.take().is_some();
        if self.definition.take().is_some() || library || manufacturing || render {
            self.release_input();
            self.inspection.clear();
        }
        if self.unavailable.is_some() {
            let filters = (self.filters, self.filters_collapsed, self.filters_open);
            let panels = self.panels.clone();
            *self = Self::new(self.id);
            (self.filters, self.filters_collapsed, self.filters_open) = filters;
            self.panels = panels;
            self.sync(session);
        }
        if self.workspace == workspace || session.project().is_none() {
            return;
        }
        self.release_input();
        std::mem::swap(&mut self.camera, &mut self.parked_camera);
        self.inspection.clear();
        self.workspace = workspace;
        self.binding = Binding::current(session, workspace, self.board.target, self.sheet);
    }

    /// Identify the input owner independently of the currently focused host.
    pub(super) fn id(&self) -> ViewId {
        self.id
    }

    /// Resolve the document breadcrumb; a runtime view number is never a sheet name.
    pub(super) fn sheet_path(&self, session: &Session) -> Option<String> {
        if let Some(state) = &self.unavailable {
            return Some(format!("{} (unavailable)", state.title));
        }
        self.input(session)?;
        let name = match self.workspace {
            Workspace::Schematic => self.sheet_snapshot.as_ref()?.sheet_name(),
            Workspace::Board => match self.board.target {
                Some(target) => session.project()?.board_view(target)?.name(),
                None => Workspace::Board.title(),
            },
        };
        Some(format!("{} › {name}", session.project()?.name))
    }

    /// Both targets must resolve in this session's current opening to exchange correspondence.
    pub(super) fn shares_project(&self, other: &Self, session: &Session) -> bool {
        self.input(session).is_some() && other.input(session).is_some()
    }

    /// Two schematic views of the same sheet share literal schematic selection addresses.
    pub(super) fn shares_sheet(&self, other: &Self, session: &Session) -> bool {
        self.workspace == Workspace::Schematic && self.binding == other.binding && self.shares_project(other, session)
    }

    /// Scope widgets to their document; captured actions separately validate the input epoch.
    pub(super) fn widget_id(&self) -> egui::Id {
        egui::Id::unique((self.id, self.binding))
    }

    /// Capture input only while this view is bound to its current document opening.
    pub(super) fn input(&self, session: &Session) -> Option<ViewInput> {
        if self.auxiliary() {
            return None;
        }
        self.project_control_input(session)
    }

    /// Validate the project binding for view controls. Callers decide whether to accept auxiliary panes.
    fn project_control_input(&self, session: &Session) -> Option<ViewInput> {
        let binding = self.binding.filter(|binding| Some(*binding) == Binding::current(session, self.workspace, self.board.target, self.sheet))?;
        Some(ViewInput { view: self.id, target: Some(binding.target), definition: None, input_epoch: self.input_epoch, revision: session.revision() })
    }

    /// Capture a board appearance target and revision, including a read-only 3D view.
    pub(super) fn layer_color_input(&self, session: &Session) -> Option<(ViewInput, BoardTarget)> {
        if let Some(render) = &self.render {
            let target = render.target()?;
            session.project()?.board_view(target)?;
            let source = ViewInput {
                view: self.id,
                target: Some(DocumentTarget::Board(target)),
                definition: None,
                input_epoch: self.input_epoch,
                revision: session.revision(),
            };
            return Some((source, target));
        }
        let DocumentTarget::Board(target) = self.target()? else { return None };
        Some((self.input(session)?, target))
    }

    /// Capture current project input only when it addresses a schematic sheet.
    pub(super) fn sheet_input(&self, session: &Session) -> Option<ViewInput> {
        self.input(session).filter(|input| matches!(input.target, Some(DocumentTarget::Sheet(_))))
    }

    /// Permit layout controls for definition and unavailable views without granting project edit
    /// authority. Definition tokens include runtime document identity and the view's input epoch.
    pub(super) fn control_input(&self, session: &Session) -> Option<ViewInput> {
        if self.library.is_some() || self.manufacturing.is_some() || self.render.is_some() {
            return Some(ViewInput { view: self.id, target: None, definition: None, input_epoch: self.input_epoch, revision: 0 });
        }
        if let Some(document) = self.definition {
            return Some(ViewInput { view: self.id, target: None, definition: Some(document), input_epoch: self.input_epoch, revision: 0 });
        }
        self.project_control_input(session).or_else(|| {
            self.unavailable.as_ref().map(|state| ViewInput {
                view: self.id,
                target: Some(state.target),
                definition: None,
                input_epoch: self.input_epoch,
                revision: session.revision(),
            })
        })
    }

    /// Refuse another view's, old workspace's or stale revision's action.
    pub(super) fn accepts(&self, input: ViewInput, session: &Session) -> bool {
        self.input(session) == Some(input)
    }

    /// Cancel a pending deferred frame on this view's board camera, whether the board is active
    /// or parked behind the schematic workspace.
    pub(super) fn cancel_board_pending_frame(&mut self) {
        match self.workspace {
            Workspace::Board => self.camera.cancel_pending_frame(),
            Workspace::Schematic => self.parked_camera.cancel_pending_frame(),
        }
    }

    /// Cancel a Pour Inspector-owned deferred frame on this view's board camera without
    /// disturbing any newer camera request from another caller.
    pub(super) fn cancel_pour_inspector_pending_frame(&mut self) {
        let camera = match self.workspace {
            Workspace::Board => &mut self.camera,
            Workspace::Schematic => &mut self.parked_camera,
        };
        self.board.pour_inspector.cancel_owned_frame(camera);
    }

    /// Reconcile Pour Inspector's owned deferred frame and island focus against this view's board
    /// camera, whether the board workspace is active or parked behind the schematic workspace.
    /// Never inspects or cancels pending frames on the schematic camera.
    pub(super) fn discard_stale_pour_inspector_deferred_frame(&mut self, opening: u64, revision: u64, board: Option<BoardView<'_>>) -> bool {
        let camera = match self.workspace {
            Workspace::Board => &mut self.camera,
            Workspace::Schematic => &mut self.parked_camera,
        };
        self.board.pour_inspector.discard_stale_deferred_frame(camera, opening, revision, board)
    }

    /// Input and checks that suspending this view would discard, including completed work
    /// still waiting to be polled. Merely arming a tool does not hold up review.
    /// Hidden inspectors may not repaint after suspension; count only drafts still owned by this input.
    pub(super) fn has_pending_input(&self, session: &Session) -> bool {
        use crate::schematic_canvas::Tool;
        let board = &self.board;
        #[cfg(not(target_arch = "wasm32"))]
        if board.reference_check.pending() {
            return true;
        }
        board.drc.pending()
            || board.editing_property
            || self.input(session).is_some_and(|input| {
                board.reference.has_pending_edit(input) || self.schematic.properties.has_pending_edit(input, &self.schematic.selection)
            })
            || board.draft.is_some()
            || board.reference_drag.is_some()
            || board.movement.has_pending_edit()
            || board.placement.is_some()
            || board.clipboard.active()
            || board.drawing.source().is_some()
            || board.zones.source().is_some()
            || board.box_drag.is_some()
            || board.measure.awaiting_end()
            || board.tracks.has_pending_edit()
            || board.dimension.first_name().is_some()
            || self.panels.iter().any(pcbcraft_chrome::workspace::panels::Panel::is_dragging)
            || board.drc.panel.is_dragging()
            || self.library.as_ref().is_some_and(crate::library_workspace::State::is_resizing)
            || self.schematic.clipboard.active()
            || self.schematic.text_edit.is_some()
            || match &self.schematic.tool {
                None | Some(Tool::NoConnect { .. } | Tool::BusEntry { .. } | Tool::Wire { start: None, .. }) => false,
                Some(Tool::Bus { points, .. } | Tool::Graphic { draft: crate::sheet_graphics::Draft::Draw { points, .. }, .. }) => !points.is_empty(),
                Some(_) => true,
            }
    }

    /// Drop unfinished gestures without altering selection or the document.
    pub(super) fn cancel_gesture(&mut self) {
        self.nav_toggle.clear();
        self.cancel_edit_gesture();
    }

    /// Drop editing previews without undoing a navigation command run from Command Search.
    pub(super) fn cancel_edit_gesture(&mut self) {
        if self.board.drc.cancel() {
            self.cancel_board_pending_frame();
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.board.reference_check.cancel();
        self.schematic.clipboard = crate::clipboard::State::default();
        self.board.clipboard = crate::board_clipboard::State::default();
        self.board.movement.cancel();
        self.board.nudge = Default::default();
        self.board.drawing.cancel();
        self.board.zones.cancel();
        self.board.tracks.cancel();
        self.board.measure.cancel();
        self.board.dimension.cancel();
        self.board.editing_property = false;
        self.board.draft = None;
        self.board.reference_drag = None;
        self.board.placement = None;
        self.board.box_drag = None;
        self.board.move_requested = false;
        self.board.rotate_requested = 0;
        self.board.flip_requested = false;
        self.board.net_highlight_requested = false;
        self.schematic.tool = None;
        self.schematic.wire_draft = Draft::default();
        self.schematic.preview_cache.clear();
        self.schematic.rotate_requested = None;
        self.schematic.mirror_requested = None;
        self.schematic.edit_requested = false;
        self.schematic.text_edit = None;
        self.schematic.datasheet_requested = false;
        self.schematic.move_requested = false;
        self.schematic.place_requested = false;
    }

    /// Invalidate captured input and stop wheel animation on focus or host transitions,
    /// retaining the displayed transforms of both cameras. Excluded-object hints are dropped.
    pub(super) fn release_input(&mut self) {
        self.cancel_gesture();
        // A focus change can transfer the Browser before this pane sees the pointer leave.
        self.board.zones.browser_hover = None;
        self.camera.cancel_zoom();
        self.parked_camera.cancel_zoom();
        for panel in &mut self.panels {
            panel.cancel_drag();
        }
        self.board.drc.panel.cancel_drag();
        if let Some(library) = &mut self.library {
            library.cancel_resize();
        }
        // A filter, workspace or document change makes the last gesture's hint stale.
        self.schematic.filter_hint = None;
        self.board.filter_hint = None;
        // A Draw wire press this pane has not consumed must not fire when it regains focus.
        self.schematic.wire_draft.click_requested = None;
        self.input_epoch += 1;
    }

    /// Reopening resets local state while retaining workspace choice, grid and filters. Ordinary edits
    /// prune removed selections/layers. A stale segment clears its whole selection so Delete
    /// cannot widen into a wire deletion; synchronization never mutates the session. Explicit
    /// sheet/board targets that no longer resolve become unavailable, closeable placeholders;
    /// undo restores their address and navigation. Only omitted targets use compatibility defaults.
    /// Inspection expires on authored revisions/openings and is pruned when copper visibility changes.
    /// Switching projects clears both ratsnest visibility filters and class colour overrides.
    pub(super) fn sync(&mut self, session: &Session) -> bool {
        if self.auxiliary() {
            self.inspection.clear();
            return false;
        }
        if let Some(state) = &self.unavailable {
            if state.target.available(session) {
                *self = Self::from_state(self.id, &state.clone(), session);
                return true;
            }
            return false;
        }
        let root = session.snapshot();
        if !self.snapshot_root.as_ref().zip(root.as_ref()).is_some_and(|(old, new)| std::sync::Arc::ptr_eq(old, new)) {
            self.inspection.clear();
        }
        if self.inspection_layers != self.board.hidden_layers {
            self.inspection = self.inspection.iter().copied().filter(|target| crate::inspection_selection::valid(self, session, *target)).collect();
            self.inspection_layers = self.board.hidden_layers.clone();
        }
        if self.snapshot_root.as_ref().zip(root.as_ref()).is_some_and(|(old, new)| !old.same_document(new)) {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.simulation = None;
            }
            self.board.pour_inspector = Default::default();
            self.sheet = None;
            // Another document's nets never match, and a stale "show only" would hide every airwire.
            self.board.ratsnest_nets = RatsnestNets::default();
            self.board.ratsnest_classes = RatsnestClasses::default();
        }
        if self.sheet.is_none() {
            self.sheet = root.as_ref().map(|p| p.sheet_target());
        }
        if self.workspace == Workspace::Schematic
            && self.sheet.is_some()
            && root.as_ref().is_some_and(|p| self.sheet.and_then(|target| p.for_sheet(target)).is_none())
        {
            let target = self.sheet.map(DocumentTarget::Sheet);
            if let Some(target) = target {
                let title = self.sheet_snapshot.as_ref().map_or("Sheet", |p| p.sheet_name()).to_owned();
                self.unavailable = Some(self.presentation_state(target, title));
                self.binding = None;
                self.release_input();
                self.schematic.selection = Selection::default();
                self.sheet_snapshot = None;
            }
            return true;
        }
        let board_target = self.board.target.or_else(|| session.project().and_then(|p| p.board_target()));
        if self.workspace == Workspace::Board
            && let Some(target) = board_target
            && session.project().is_some_and(|project| project.board_view(target).is_none())
        {
            self.unavailable = Some(self.presentation_state(DocumentTarget::Board(target), Workspace::Board.title().into()));
            self.release_input();
            self.binding = None;
            self.schematic = SchematicState::default();
            self.board.selection.clear();
            self.board.reference = Default::default();
            return true;
        }
        let binding = Binding::current(session, self.workspace, board_target, self.sheet);
        let changed = self.binding != binding;
        if changed {
            let (camera, parked_camera) = (self.camera.clone(), self.parked_camera.clone());
            let workspace = self.workspace;
            let sheet = self.sheet;
            let filters = (self.filters, self.filters_collapsed, self.filters_open);
            let panels = self.panels.clone();
            *self = Self::new_in_workspace(self.id, workspace);
            (self.filters, self.filters_collapsed, self.filters_open) = filters;
            self.panels = panels;
            self.sheet = sheet;
            self.camera.keep_grid(&camera);
            self.parked_camera.keep_grid(&parked_camera);
            self.binding = binding;
        }
        self.board.target = board_target;
        if self.board.tracks.last_route.as_ref().is_some_and(|last| !last.matches(self.board.target, session.revision())) {
            self.board.tracks.last_route = None;
        }
        let snapshot_changed = !self.snapshot_root.as_ref().zip(root.as_ref()).is_some_and(|(old, new)| std::sync::Arc::ptr_eq(old, new));
        if snapshot_changed || self.sheet_snapshot.as_ref().map(|p| p.sheet_target()) != self.sheet {
            self.sheet_snapshot = root.as_ref().and_then(|p| {
                let target = self.sheet?;
                if p.sheet_target() == target { Some(p.clone()) } else { p.for_sheet(target).map(std::sync::Arc::new) }
            });
            self.snapshot_root = root;
        }
        if self.board.box_drag.as_ref().is_some_and(|drag| !self.accepts(drag.source, session)) {
            self.cancel_gesture();
        }
        if self.board.placement.as_ref().is_some_and(|placement| !self.accepts(placement.source, session)) {
            self.board.placement = None;
        }
        if self.board.draft.as_ref().is_some_and(|draft| !self.accepts(draft.source, session)) {
            self.cancel_gesture();
        }
        if self.board.reference_drag.as_ref().is_some_and(|draft| !self.accepts(draft.source, session)) {
            self.board.reference_drag = None;
        }
        if self.board.drawing.source().is_some_and(|source| !self.accepts(source, session)) {
            self.cancel_gesture();
        }
        if self.schematic.tool.as_ref().is_some_and(|tool| tool.revision() != session.revision()) {
            self.cancel_gesture();
        }
        if self.schematic.selected_leg.as_ref().is_some_and(|leg| leg.revision != session.revision()) {
            self.schematic.selected_leg = None;
            self.schematic.selection = Selection::default();
        }
        if !matches!(self.schematic.tool, Some(Tool::Wire { .. })) {
            self.schematic.wire_draft = Draft::default();
        }
        if !matches!(self.schematic.tool, Some(Tool::Move { .. } | Tool::MoveItems { .. } | Tool::Reshape { .. })) {
            self.schematic.preview_cache.clear();
        }
        if let Some(project) = session.project() {
            if let Some(sheet) = &self.sheet_snapshot {
                self.schematic.selection.retain(sheet);
                self.schematic.selected_hierarchy = self.schematic.selected_hierarchy.filter(|(kind, id)| kind.exists(sheet, *id));
            } else {
                self.schematic.selection = Selection::default();
                self.schematic.selected_hierarchy = None;
            }
            // A freshly bound view has neither selection. Do not enumerate the whole PCB
            // just to prune an empty selection and reference.
            if !self.board.selection.is_empty() || self.board.reference.selected.is_some() {
                let placed: std::collections::BTreeSet<_> =
                    self.board.target.and_then(|target| project.board_view(target)).into_iter().flat_map(|board| board.footprint_ids()).collect();
                self.board.selection.retain(|id| placed.contains(id));
                if self.board.reference.selected.as_ref().is_some_and(|id| !placed.contains(id)) {
                    self.board.reference = Default::default();
                }
            }
            let board = self.board.target.and_then(|target| project.board_view(target));
            if snapshot_changed
                && !self.filters.include_locked
                && let Some(board) = board
            {
                self.filters.prune_locked_board_selection(board, &mut self.board);
            }
            let setup = board.and_then(|board| board.setup());
            let layers: std::collections::BTreeSet<_> = self
                .board
                .target
                .and_then(|target| project.board_view(target))
                .into_iter()
                .flat_map(|board| board.layers())
                .map(|layer| layer.id.to_string())
                .collect();
            if !self.board.layer_defaults_applied
                && let Some(setup) = setup
            {
                self.board.hidden_layers.extend(default_hidden_layers(setup));
                self.board.layer_defaults_applied = true;
            }
            self.board.hidden_layers.retain(|id| view_overlay(id) || layers.contains(id));
            // Setup now preserves the outline ID. Release the temporary default when copper
            // becomes available, while retaining an outline the user explicitly activated.
            if (self.board.default_outline_active && setup.is_some()) || self.board.active_layer.as_ref().is_none_or(|id| !layers.contains(id)) {
                self.board.active_layer = board.and_then(default_active_layer);
                self.board.default_outline_active = setup.is_none() && self.board.active_layer.is_some();
            }
        }
        if self.board.drc.invalidate_stale_deferred_frame(session, self.board.target) {
            self.cancel_board_pending_frame();
        }
        let pi_opening = session.history_root_revision();
        let pi_revision = session.revision();
        let pi_board = self.board.target.and_then(|target| session.project()?.board_view(target));
        self.discard_stale_pour_inspector_deferred_frame(pi_opening, pi_revision, pi_board);
        self.board.drc.refresh_hidden_layers_hint(session, self.board.target, &self.board.hidden_layers);
        changed
    }
}
