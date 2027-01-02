//! Shared workspace surfaces and tool buttons. Command state stays with the caller.

use egui::{
    Align, Align2, Color32, FontId, Frame, Label, Layout, Margin, Panel, Pos2, Rect, Response, RichText, Role, ScrollArea, Sense, Shape, Stroke, Ui,
    WidgetInfo, pos2, vec2,
};

use solidcraft_ui_kit::LayoutMode;

use crate::{Tokens, fonts, menu::CheckKind};

pub mod catalog;
mod fitting;
pub mod panels;
mod placement;

pub use fitting::MORE_TARGET as RIBBON_MORE_TARGET;

/// Shared tab/group metrics; the command row fits its width, so it needs no scroll gutter.
const RIBBON_HEIGHT: f32 = solidcraft_ui_kit::ribbon::TAB_ROW_HEIGHT + solidcraft_ui_kit::ribbon::GROUP_HEIGHT + 1.0;
/// Match SolidCraft's compact workspace card; long editor names wrap inside it.
const WORKSPACE_WIDTH: f32 = 88.0;
/// The single-line picker in narrow ribbons retains room for editor names and its caret.
const WORKSPACE_COMPACT_WIDTH: f32 = 120.0;
/// Shared ribbon height with PCBcraft's qualified command glyphs and inline field widths.
const RIBBON_TOOL_HEIGHT: f32 = solidcraft_ui_kit::ribbon::BUTTON_HEIGHT;
const RIBBON_TOOL_ICON: f32 = 24.0;
const RIBBON_GROUP_PADDING: f32 = 6.0;
const RIBBON_SEPARATOR_WIDTH: f32 = 12.0;
const RIBBON_CAPTION_GAP: f32 = 5.0;

/// Host source operations share one folder silhouette instead of borrowing electronics glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryFolderAction {
    Add,
    Relocate,
    Remove,
}

/// The glyphs used by the schematic ribbon actions and Browser rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolIcon {
    /// Source management composes the shared folder master with an original action badge.
    LibraryFolder(LibraryFolderAction),
    /// Pure source refresh has no matching standalone master in the pinned toolkit.
    LibraryRefresh,
    /// Generic interface masters come directly from the pinned Craft icon set. The generic
    /// command variants below (Select, Line, Delete, Fit, Settings and similar) map to shared
    /// masters too, through `ribbon_icons::shared_master`.
    Shared(&'static str),
    /// Original lead-and-cross intentional-disconnection glyph.
    NoConnect,
    Select,
    Pin,
    Pad,
    Line,
    Rectangle,
    /// Chamfered outline corner glyph (two straight edges joined by a bevel).
    Chamfer,
    /// Tangent round between sketch lines.
    Fillet,
    Circle,
    Subsheet,
    Power,
    /// Original three-bar ground marker for direct placement actions.
    Ground,
    Text,
    Bus,
    NetLabel,
    Move,
    Rotate,
    Mirror,
    /// Top-to-bottom mirror (Mirror Y): the Mirror glyph across a horizontal axis.
    MirrorVertical,
    Rules,
    Erc,
    Annotate,
    Bom,
    Sync,
    Sheet,
    HierarchicalLabel,
    Symbol,
    Wire,
    Slice,
    Break,
    Heal,
    Delete,
    Nets,
    Fit,
    /// The canvas navigation bar's zoom masters: a plus, a minus, or the framed object for
    /// Zoom to selection.
    ZoomIn,
    ZoomOut,
    ZoomSelection,
    /// The shared grid master for the drawing-grid visibility control.
    Grid,
    Browser,
    SplitView,
    EditorWindow,
    Settings,
    /// PCB layout glyphs: a package, copper routing and board-level actions. Align, Measure and
    /// Outputs draw shared masters; the others are drawn natively.
    Footprint,
    Track,
    Via,
    Zone,
    Pair,
    /// Several nets routed side by side.
    TrackGroup,
    Tune,
    Align,
    Drc,
    Measure,
    FlipView,
    Outputs,
    Factory,
    Refill,
}

/// The glyph at the start of a Browser row: a container or one of the ribbon's own glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeIcon {
    Folder,
    Sheet,
    Board,
    Tool(ToolIcon),
    /// A layer uses the same tree row surface, with an explicit active arrow and color key.
    Layer {
        color: Color32,
        active: bool,
        editable: bool,
    },
}

/// One row of a Browser tree. The caller owns the tree and its fold state; the row only draws.
#[derive(Clone, Copy, Debug)]
pub struct TreeRow<'a> {
    /// Nesting depth; each level indents the row by one step.
    pub depth: usize,
    /// `Some(open)` for a row that folds, drawn with a disclosure arrow.
    pub fold: Option<bool>,
    pub icon: Option<TreeIcon>,
    /// The visible name; also the accessible label unless overridden below.
    pub label: &'a str,
    /// Optional semantic name distinguishes matching symbol/footprint labels for assistive technology.
    pub accessibility_label: Option<&'a str>,
    /// Hover text with more about the row. Empty for none.
    pub tip: &'a str,
    /// Drawn with the selection fill and a semibold label.
    pub selected: bool,
}

/// What happened on a [`tree_row`] this frame. A click on the disclosure arrow only folds.
#[derive(Clone, Debug)]
pub struct TreeResponse {
    /// The stable row response supports contextual actions owned by the navigator.
    pub response: Response,
    pub clicked: bool,
    /// An editable layer swatch has a separate button; this never activates the row.
    pub icon: Option<Response>,
    pub icon_clicked: bool,
    pub fold: bool,
}

/// PCBcraft Next's Browser metrics: row height, indent per level, the disclosure arrow's hit
/// target, the glyph size and where the glyph and label sit past the arrow.
const TREE_ROW_HEIGHT: f32 = 26.0;
const TREE_INDENT: f32 = 16.0;
const TREE_FOLD_WIDTH: f32 = 18.0;
const TREE_ICON: f32 = 15.0;
const TREE_ICON_CENTER: f32 = 11.0;
const TREE_LABEL_LEFT: f32 = 25.0;
/// The floating card's distance from the canvas edges, inner margin, corner radius and header.
const FLOATING_GAP: f32 = 12.0;
const FLOATING_MARGIN: f32 = 10.0;
const FLOATING_RADIUS: u8 = 12;
const FLOATING_HEADER: f32 = 24.0;

/// How the workspace shell is framed, following SolidCraft's Panel style preference.
///
/// Floating keeps the ribbon, workspace tile and edge-anchored cards as separate rounded cards
/// with a gap to the window edge and each other. Compact uses the toolkit's joined container:
/// those surfaces lose their gaps, shadows and outer corner radii and meet the window edge and
/// their neighbours. Cards a person explicitly placed over the canvas stay floating in either
/// style. PCBcraft owns the saved names; the frame value is the toolkit's `LayoutMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelStyle {
    #[default]
    Floating,
    Compact,
}

impl PanelStyle {
    /// Publish this frame's style as the toolkit's `LayoutMode`, so shared containers built with
    /// `Container::new` (including `panel_host_frame(ctx, false)`) adopt it. Call once per frame
    /// before any workspace chrome is drawn.
    pub fn publish(self, ctx: &egui::Context) {
        match self {
            Self::Floating => LayoutMode::Floating,
            Self::Compact => LayoutMode::Docked,
        }
        .publish(ctx);
    }

    /// Read the style published for this frame; Floating when no host published one.
    pub fn current(ctx: &egui::Context) -> Self {
        match LayoutMode::current(ctx) {
            LayoutMode::Floating => Self::Floating,
            LayoutMode::Docked => Self::Compact,
        }
    }

    /// Whether `ctx` is drawing the joined Compact shell this frame.
    pub fn compact(ctx: &egui::Context) -> bool {
        Self::current(ctx) == Self::Compact
    }
}

/// Distance between an edge-anchored card and the edge it is anchored to: PCBcraft's 12-point
/// floating gap, or none in the Compact style.
fn edge_gap(ctx: &egui::Context) -> f32 {
    if PanelStyle::compact(ctx) { 0.0 } else { FLOATING_GAP }
}

/// Content inset of a compact card: tighter than the floating card's 10-point margin.
const COMPACT_MARGIN: Margin = Margin { left: 8, right: 8, top: 4, bottom: 6 };

/// Select the toolkit's panel container with PCBcraft's content inset. `floating` cards (placed
/// over the canvas) always keep the rounded card; edge-anchored cards follow the published style.
///
/// A compact card uses the toolkit's square, unshadowed compact container without its stroke:
/// that stroke outlines every side and only merges with a neighbour through a negative outer
/// margin, which `panel_host_frame` resets, so adjoining cards would show doubled lines. The
/// caller paints single dividers on canvas-facing sides with [`paint_dividers`] instead.
pub(crate) fn panel_frame(ctx: &egui::Context, floating: bool) -> Frame {
    if !floating && PanelStyle::compact(ctx) {
        solidcraft_ui_kit::panel_host_frame(ctx, false).stroke(Stroke::NONE).inner_margin(COMPACT_MARGIN)
    } else {
        solidcraft_ui_kit::panel_host_frame(ctx, floating).inner_margin(Margin::same(FLOATING_MARGIN as i8))
    }
}

/// Which sides of a compact surface face the canvas and receive a one-line divider. Sides
/// against the window edge or another compact surface are left open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Dividers {
    pub left: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Dividers {
    /// Dividers for a card anchored to the left or `right` edge of `area`: its canvas-facing
    /// side and its bottom, unless the card reaches the area's bottom edge.
    pub(crate) fn edge_card(rect: Rect, area: Rect, right: bool) -> Self {
        Self { left: right, right: !right, bottom: rect.bottom() < area.bottom() - 1.0 }
    }
}

/// Paint single theme-border lines just inside the requested sides of `rect`.
pub(crate) fn paint_dividers(painter: &egui::Painter, rect: Rect, dividers: Dividers) {
    let t = solidcraft_theme::Tokens::get();
    let stroke = t.primary_border(t.border);
    let inner = rect.shrink(stroke.width / 2.0);
    if dividers.left {
        painter.vline(inner.left(), rect.y_range(), stroke);
    }
    if dividers.right {
        painter.vline(inner.right(), rect.y_range(), stroke);
    }
    if dividers.bottom {
        painter.hline(rect.x_range(), inner.bottom(), stroke);
    }
}

/// Height of a card's header, frame border and inner margin, excluding the floating gap.
pub(crate) fn card_header_height() -> f32 {
    let t = solidcraft_theme::Tokens::get();
    FLOATING_HEADER + 2.0 * (FLOATING_MARGIN + t.primary_border(t.border).width)
}

/// The drawing on a workspace's tile in the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceIcon {
    Library,
    Schematic,
    Layout,
    Factory,
    Render,
    Simulate,
}

/// One row of the workspace picker. The app owns the list; the picker only draws it.
#[derive(Clone, Copy, Debug)]
pub struct Workspace<'a> {
    /// Stable application-owned workspace key, independent of its label and visual order.
    pub id: &'a str,
    pub title: &'a str,
    /// Whether this workspace supports split or native-window placements.
    pub multiple_views: bool,
    pub description: &'a str,
    /// The ribbon tabs the workspace offers. `None` marks a planned workspace, which is drawn
    /// dimmed with a Planned badge and can't be picked.
    pub tabs: Option<&'a str>,
    pub icon: WorkspaceIcon,
    /// The workspace on screen, drawn with a Current badge.
    pub current: bool,
}

/// What the workspace tile offers: the workspaces in order and a note under them.
#[derive(Clone, Copy, Debug)]
pub struct Workspaces<'a> {
    pub entries: &'a [Workspace<'a>],
    pub footer: &'a str,
    pub native_windows: bool,
    /// The key that opens command search. `Some` puts the compact Search commands control at
    /// the right end of the ribbon's tab row, showing this key (or just the hint when empty);
    /// `None` leaves it out.
    pub search: Option<&'a str>,
}

/// How a chosen workspace is presented; document state remains owned by the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Here,
    Beside,
    Window,
}

/// A picker action identifies both a workspace entry and its requested placement.
#[derive(Clone, Copy, Debug)]
pub struct WorkspacePick {
    pub index: usize,
    pub placement: Placement,
}

/// Workspace navigation and compact header controls are separate caller-owned intents.
#[derive(Default)]
pub struct RibbonResponse {
    pub workspace: Option<WorkspacePick>,
    pub quick: Option<usize>,
    /// The Search commands control was clicked; the host opens command search.
    pub search: bool,
    /// Paint slot the host completes with the current pane grids after drawing the workspace.
    pub background: Option<RibbonBackground>,
}

/// A reserved paint slot below the ribbon cards. The host completes it after the pane cameras
/// have processed this frame's navigation, keeping the exposed grid aligned with each canvas.
pub struct RibbonBackground {
    /// The whole ribbon band, including the exposed margins around its cards.
    pub area: Rect,
    painter: egui::Painter,
    shape: egui::layers::ShapeIdx,
}

impl RibbonBackground {
    /// The painter the backdrop goes to, for laying out text in it.
    pub fn painter(&self) -> &egui::Painter {
        &self.painter
    }

    /// Complete the backdrop beneath the existing ribbon controls without registering input.
    pub fn paint(self, shapes: Vec<Shape>) {
        self.painter.set(self.shape, Shape::Vec(shapes));
    }
}

/// Put a tabbed command strip above the viewport. `tabs` names the ribbon tabs and `tab` is the
/// index of the one shown; clicking another tab selects it. `add` describes the actions of the
/// tab shown, whose index it receives, including a tab clicked this frame. It runs twice per
/// frame (see [`ribbon_with_controls`]), so it must only act on what its group calls return.
/// The workspace tile yields space to longer tab lists at narrow widths; the actions fit the
/// row's width, folding into their groups' drop-downs and the » menu rather than scrolling.
/// Narrow headers tighten and wrap tabs. Search commands sits at the right end of the tab row, with the quick
/// controls beside it; when tabs leave too little room, both move to a row of their own, so
/// neither is ever hidden. Extra header rows reserve space above the action strip.
///
/// The workspace tile returns a workspace/placement request. Picking the current row closes
/// the picker; the split and window icons within its card create another view.
pub fn ribbon(
    ui: &mut Ui,
    workspace: &str,
    tabs: &[&str],
    tab: &mut usize,
    workspaces: Workspaces<'_>,
    quick: &[RibbonTool<'_>],
    mut add: impl FnMut(&mut Ui, usize),
) -> RibbonResponse {
    ribbon_with_controls(ui, workspace, tabs, tab, RibbonLayout { workspaces, quick, pinned_fields: 0, controls_label: "" }, |ui, section| {
        if let RibbonSection::Commands(shown) = section {
            add(ui, shown);
        }
    })
}

/// Host-owned options for the command ribbon and its persistent editing fields.
pub struct RibbonLayout<'a> {
    pub workspaces: Workspaces<'a>,
    pub quick: &'a [RibbonTool<'a>],
    /// Number of standard-width fields kept outside the tab's fitted commands.
    pub pinned_fields: usize,
    /// Noninteractive section caption for the persistent editing fields; empty hides it.
    pub controls_label: &'a str,
}

/// The command strip changes with its tab; editing fields keep their own identity and position.
/// `Commands` is requested twice per frame: once to describe the tab's groups to the fitting
/// toolkit row, and once to hand each group call what was chosen on it.
pub enum RibbonSection {
    Commands(usize),
    /// Narrow windows place compact, wrapping fields below the command strip.
    Controls {
        compact: bool,
    },
}

/// Compose a tab ribbon with persistent fields at the right. At narrow widths fields wrap
/// below the commands, staying visible. The tab's commands are fitted to the room left by the
/// toolkit's adaptive row (`ribbon::fit`): buttons narrow, then groups hand their trailing
/// buttons to their drop-downs and collapse, and the last groups move into the » menu. Order
/// is kept and every command stays reachable, under the same live MCP name in every layout.
/// The workspace card follows the ribbon's measured outer height, including wrapped rows.
pub fn ribbon_with_controls(
    ui: &mut Ui,
    workspace: &str,
    tabs: &[&str],
    tab: &mut usize,
    layout: RibbonLayout<'_>,
    mut add: impl FnMut(&mut Ui, RibbonSection),
) -> RibbonResponse {
    let RibbonLayout { workspaces, quick, pinned_fields, controls_label } = layout;
    let t = Tokens::get();
    // Search and the quick controls share the tab row's right end; they always keep the room of
    // a compact search and every quick control, wrapping onto their own row when tabs take it.
    let search_shortcut = workspaces.search;
    let quick_width = quick.len() as f32 * (t.space_24 + ui.spacing().item_spacing.x);
    let trailing_min = quick_width + if search_shortcut.is_some() { solidcraft_ui_kit::CommandSearch::compact_width(t.space_24) } else { 0.0 };
    let wide = ui.available_width() >= 600.0;
    let tab_gap = if wide { t.space_6 } else { t.space_2 };
    let tab_padding = if wide { t.space_8 } else { t.space_4 };
    let tab_width = tabs.iter().map(|title| ribbon_tab_label_width(ui, title) + 2.0 * tab_padding + tab_gap).sum::<f32>() + trailing_min;
    let tab_room = (ui.available_width() - if wide { WORKSPACE_WIDTH + t.space_8 * 5.0 } else { t.space_8 * 4.0 }).max(1.0);
    let extra_tab_rows = (tab_width / tab_room).ceil().max(1.0) - 1.0;
    let field_width = t.control_height * 6.0;
    let fixed_width = pinned_fields as f32 * field_width + pinned_fields.saturating_sub(1) as f32 * t.space_8;
    let side_controls = pinned_fields > 0 && tab_room >= fixed_width + 240.0;
    let compact_width = t.control_height * 5.5;
    let columns = ((tab_room + t.space_8) / (compact_width + t.space_8)).floor().max(1.0) as usize;
    let control_rows = pinned_fields.div_ceil(columns);
    let compact_height = t.control_height + t.font_small + t.space_8;
    let controls_height = control_rows as f32 * (compact_height + 1.0);
    // Wrapped fields need their caption and the card's bottom padding below the shared group.
    let extra_controls = if pinned_fields > 0 && !side_controls { controls_height + t.space_24 + t.space_12 + 1.0 } else { 0.0 };
    let height = RIBBON_HEIGHT + if wide { 0.0 } else { t.space_24 } + extra_tab_rows * t.control_height + extra_controls;
    let painter = ui.painter().clone();
    let background = painter.add(Shape::Noop);
    // Floating cards sit inside a margin; Compact cards meet the window edges and each other.
    let compact_shell = PanelStyle::compact(ui.ctx());
    let shell_margin = if compact_shell { Margin::ZERO } else { Margin::symmetric(t.space_8 as i8, t.space_6 as i8) };
    let panel = Panel::top("workspace_ribbon")
        .default_size(height + shell_margin.sum().y)
        .min_size(height + shell_margin.sum().y)
        .resizable(false)
        .show_separator_line(false)
        // A compact shell fills any rounding slack with the cards' own surface, so no seam shows.
        .frame(Frame::new().fill(if compact_shell { card(ui.ctx(), 0.0).fill } else { Color32::TRANSPARENT }).inner_margin(shell_margin))
        .show(ui, |ui| {
            let mut picked = None;
            let mut quick_pick = None;
            let mut searched = false;
            ui.horizontal_top(|ui| {
                let spacing = ui.spacing().item_spacing;
                if compact_shell {
                    ui.spacing_mut().item_spacing.x = 0.0;
                }
                // Reserve the leading column, then measure the command card before drawing its peer.
                let workspace_rect = wide.then(|| ui.allocate_space(vec2(WORKSPACE_WIDTH, height)).1);
                let ribbon_card = card(ui.ctx(), t.space_4).show(ui, |ui| {
                    // The joined-card spacing applies only between the two cards.
                    ui.spacing_mut().item_spacing = spacing;
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        ui.set_min_height(height - 2.0 * (t.space_4 + 1.0));
                        if !wide {
                            let was_open = egui::Popup::is_id_open(ui.ctx(), picker_id(ui.ctx()));
                            let (rect, _) = ui.allocate_exact_size(vec2(WORKSPACE_COMPACT_WIDTH, t.space_24), Sense::hover());
                            let tile = solidcraft_ui_kit::button_at(ui, workspace, rect, workspace, solidcraft_ui_kit::Button::Small);
                            let c = tile.rect.right_center() - vec2(t.space_6, 0.0);
                            ui.painter()
                                .add(Shape::line(vec![c + vec2(-3.0, -1.5), c + vec2(0.0, 1.5), c + vec2(3.0, -1.5)], Stroke::new(1.0, t.text_dim)));
                            tile.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Choose workspace"));
                            crate::automation::publish(ui, &tile, "toolbar:workspace");
                            picked = picker(ui, &tile, workspaces, !was_open);
                        }
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = tab_gap;
                            for (index, title) in tabs.iter().enumerate() {
                                if ribbon_tab(ui, title, index == *tab, wide).clicked() {
                                    *tab = index;
                                }
                            }
                            if wide {
                                crate::controls::enabled_button(ui, false, "+").on_disabled_hover_text("Ribbon customization is not available yet.");
                            }
                            if ui.available_width() < trailing_min {
                                ui.end_row();
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if let Some(shortcut) = search_shortcut {
                                    searched = ribbon_search(ui, shortcut, quick_width);
                                }
                                for (index, tool) in quick.iter().enumerate().rev() {
                                    let (_, rect) = ui.allocate_space(vec2(t.space_24, t.space_24));
                                    let response = crate::controls::glyph_target_with_hover(
                                        ui,
                                        ui.scope_id().with(("ribbon_quick", tool.description)),
                                        rect,
                                        tool.description,
                                        tool.description,
                                        tool.enabled,
                                        tool.active,
                                    );
                                    response.widget_info(|| {
                                        WidgetInfo::selected(Role::Button, tool.enabled && ui.is_enabled(), tool.active, tool.description)
                                    });
                                    crate::automation::publish_enabled(ui, &response, format!("toolbar:quick:{}", tool.description), tool.enabled);
                                    paint_icon(ui.painter(), tool.icon, rect.center(), t.space_16, t, tool.enabled);
                                    if response.clicked() {
                                        quick_pick = Some(index);
                                    }
                                }
                            });
                        });
                        ui.separator();
                        let width = ui.available_width();
                        let commands_width = if side_controls { (width - fixed_width - t.space_12).max(1.0) } else { width };
                        let (_, row) = ui.allocate_space(vec2(width, solidcraft_ui_kit::ribbon::GROUP_HEIGHT));
                        let commands = Rect::from_min_size(row.min, vec2(commands_width, row.height()));
                        let mut command_ui = ui
                            .new_child(egui::UiBuilder::new().id_salt("ribbon_command_host").max_rect(commands).layout(Layout::top_down(Align::Min)));
                        command_ui.set_clip_rect(ui.clip_rect().intersect(commands));
                        let groups = fitting::collect(&mut command_ui, |ui| add(ui, RibbonSection::Commands(*tab)));
                        let placed = fitting::show(&mut command_ui, &groups, commands);
                        fitting::dispatch(&mut command_ui, placed, |ui| add(ui, RibbonSection::Commands(*tab)));
                        if pinned_fields > 0 {
                            let controls = if side_controls {
                                ui.painter().vline(commands.right() + t.space_6, row.top()..=row.bottom(), Stroke::new(1.0, t.border));
                                Rect::from_min_size(pos2(row.right() - fixed_width, row.top()), vec2(fixed_width, row.height()))
                            } else {
                                ui.add_space(t.space_8);
                                ui.allocate_space(vec2(width, controls_height)).1
                            };
                            let mut controls_ui = ui.new_child(
                                egui::UiBuilder::new()
                                    .id_salt("ribbon_controls")
                                    .max_rect(controls)
                                    .layout(Layout::left_to_right(Align::Min).with_main_wrap(!side_controls)),
                            );
                            controls_ui.set_clip_rect(ui.clip_rect().intersect(controls));
                            controls_ui.spacing_mut().item_spacing.x = t.space_8;
                            add(&mut controls_ui, RibbonSection::Controls { compact: !side_controls });
                            if !controls_label.is_empty() {
                                let fields = controls_ui.min_rect();
                                if side_controls {
                                    use solidcraft_ui_kit::ribbon as shared;
                                    let center = row.top() + shared::GROUP_HEIGHT - shared::SECTION_HEIGHT / 2.0 - (shared::CARD_INSET - 1.0);
                                    shared::text(
                                        ui,
                                        pos2(fields.center().x, center),
                                        controls_label,
                                        solidcraft_theme::Tokens::get().font_caption,
                                        t.text_dim,
                                        false,
                                    );
                                } else {
                                    ui.painter().text(
                                        pos2(fields.center().x, fields.bottom() + t.space_4),
                                        Align2::CENTER_TOP,
                                        controls_label,
                                        FontId::proportional(t.font_small),
                                        t.text_dim,
                                    );
                                }
                            }
                        }
                    });
                });
                if let Some(mut rect) = workspace_rect {
                    rect.max.y = ribbon_card.response.rect.bottom();
                    let mut workspace_ui =
                        ui.new_child(egui::UiBuilder::new().id_salt("workspace_card").max_rect(rect).layout(Layout::top_down(Align::Min)));
                    let was_open = egui::Popup::is_id_open(ui.ctx(), picker_id(ui.ctx()));
                    let tile = card(ui.ctx(), t.space_8)
                        .show(&mut workspace_ui, |ui| {
                            workspace_tile(
                                ui,
                                workspace,
                                workspaces.entries.iter().find(|entry| entry.current).map_or(WorkspaceIcon::Schematic, |entry| entry.icon),
                                ribbon_card.response.rect.height(),
                            )
                        })
                        .inner;
                    if compact_shell {
                        // One divider between the joined workspace tile and command card.
                        paint_dividers(ui.painter(), rect, Dividers { right: true, ..Dividers::default() });
                    }
                    crate::automation::publish(&workspace_ui, &tile, "toolbar:workspace");
                    picked = picker(ui, &tile, workspaces, !was_open);
                }
            });
            (picked, quick_pick, searched)
        });
    if compact_shell {
        // The joined ribbon's only outline is its edge against the canvas.
        paint_dividers(ui.painter(), panel.response.rect, Dividers { bottom: true, ..Dividers::default() });
    }
    RibbonResponse {
        workspace: panel.inner.0,
        quick: panel.inner.1,
        search: panel.inner.2,
        background: Some(RibbonBackground { area: panel.response.rect, painter, shape: background }),
    }
}

/// Draw the compact Search commands control at the ribbon's right end, showing `shortcut`. It
/// shows its hint where the row has room for it beside `reserved` (the quick controls), else just
/// the magnifier. While command search is open in this window the control leaves its place empty
/// for the expanded field ([`crate::controls::command_search_popup`]). Returns a click on it.
fn ribbon_search(ui: &mut Ui, shortcut: &str, reserved: f32) -> bool {
    use solidcraft_ui_kit::CommandSearch;
    let t = Tokens::get();
    let full = CommandSearch::closed_width(ui.ctx(), (!shortcut.is_empty()).then_some(shortcut));
    let width = if ui.available_width() >= full + reserved { full } else { CommandSearch::compact_width(t.space_24) };
    let (_, rect) = ui.allocate_space(vec2(width, t.space_24));
    crate::controls::set_command_search_anchor(ui.ctx(), rect);
    if crate::controls::command_search_open_here(ui.ctx()) {
        return false;
    }
    let enabled = ui.is_enabled();
    let hover = if shortcut.is_empty() { "Search commands".to_owned() } else { format!("Search commands ({shortcut})") };
    let response = ui.interact(rect, ui.scope_id().with("ribbon_search"), Sense::click()).on_hover_text(hover);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, "Search commands"));
    crate::controls::paint_command_search_closed(ui, rect, shortcut, enabled && (response.hovered() || response.has_focus()));
    crate::automation::publish(ui, &response, "toolbar:search");
    response.clicked()
}

/// Draw the workspace tile: the accent rule, icon, workspace name and a "Workspace" caption with
/// a caret that points up while the picker is open. Its width is fixed; `height` follows
/// the measured ribbon card, including wrapped control rows. Titles wrap between
/// words. An oversized word uses the title's side margins and scales down if needed.
fn workspace_tile(ui: &mut Ui, workspace: &str, icon: WorkspaceIcon, height: f32) -> Response {
    let t = Tokens::get();
    let inset = t.space_8 + 1.0;
    let (rect, response) = ui.allocate_exact_size(vec2(WORKSPACE_WIDTH - 2.0 * inset, height - 2.0 * inset), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Choose workspace"));
    let open = egui::Popup::is_id_open(ui.ctx(), picker_id(ui.ctx()));
    let center = rect.center();
    let p = ui.painter();
    if open || response.hovered() || response.has_focus() {
        p.rect_filled(rect.expand(inset - 1.0), t.radius_md, t.hover);
    }
    p.hline(rect.x_range(), rect.top() - t.space_6, Stroke::new(t.space_2, t.accent));
    paint_workspace_glyph(p, icon, center - vec2(0.0, t.space_24), t.control_height + t.space_2, t, true);
    let mut font = fonts::interface_heading(ui, t.font_button);
    let widest_word = workspace.split_whitespace().map(|word| p.layout_no_wrap(word.to_owned(), font.clone(), t.text).size().x).fold(0.0, f32::max);
    let title_width = widest_word.clamp(rect.width(), WORKSPACE_WIDTH - 2.0 * t.space_4);
    if widest_word > title_width {
        font.size *= (title_width - 1.0) / widest_word;
    }
    let mut title = egui::text::LayoutJob::simple(workspace.to_owned(), font, t.text, title_width);
    title.halign = Align::Center;
    let title = p.layout_job(title);
    p.galley(pos2(center.x, center.y + t.space_12 - t.space_2 - title.size().y / 2.0), title, t.text);
    let caption = p.layout_no_wrap("Workspace".to_owned(), FontId::proportional(t.font_small), t.text_dim);
    let caret = t.space_4 + t.space_3;
    let caption_center = center + vec2(-caret / 2.0, t.space_24 + t.space_12);
    let tip = caption_center + vec2(caption.size().x / 2.0 + caret, 0.0);
    p.galley(caption_center - caption.size() / 2.0, caption, t.text_dim);
    let direction = if open { -1.0 } else { 1.0 };
    let arm = t.space_3;
    p.add(Shape::line(
        vec![tip + vec2(-arm, -arm / 2.0 * direction), tip + vec2(0.0, arm / 2.0 * direction), tip + vec2(arm, -arm / 2.0 * direction)],
        Stroke::new(1.2, t.text_dim),
    ));
    response.on_hover_text("Choose workspace")
}

/// Keep a picker in its native viewport when several hosts draw the same ribbon.
fn picker_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("workspace_picker", ctx.viewport_id()))
}

/// Show the workspace picker under the tile while it's open. Clicking an available row, or
/// Enter or Space for the current one, closes it; a planned row never responds. `opening` is
/// true on the frame the tile opens it, when Enter or Space is the key that opened it and must
/// not also pick a row. Returns the requested workspace and placement, including new views of
/// the current workspace.
fn picker(ui: &Ui, tile: &Response, workspaces: Workspaces<'_>, opening: bool) -> Option<WorkspacePick> {
    let t = Tokens::get();
    // SolidCraft's picker width, kept inside narrow windows.
    let width =
        (t.form_card_width + t.form_label_width * 2.0 + t.space_24 + t.space_16 + t.space_6).min(ui.ctx().content_rect().width() - t.space_24);
    let height = (ui.ctx().content_rect().bottom() - tile.rect.bottom() - t.space_4).max(160.0);
    egui::Popup::from_toggle_button_response(tile)
        .id(picker_id(ui.ctx()))
        .kind(egui::PopupKind::Menu)
        .align(egui::RectAlign::BOTTOM_START)
        .align_alternatives(&[])
        .gap(t.space_4)
        .width(width)
        .layout(Layout::top_down(Align::Min))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(crate::menu::frame().inner_margin(Margin::same((t.space_8 + 1.0) as i8)))
        .show(|ui| picker_rows(ui, workspaces, width, height, opening))
        .and_then(|shown| shown.inner)
}

/// The picker's heading, rows and footer. Arrows cycle available workspace rows; Tab can focus
/// placement actions. Enter and Space activate the focused choice (or current row), except on
/// the opening frame. Consumed keys never reach the canvas underneath.
fn picker_rows(ui: &mut Ui, workspaces: Workspaces<'_>, width: f32, height: f32, opening: bool) -> Option<WorkspacePick> {
    let t = Tokens::get();
    ui.set_width(width);
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space(t.space_4);
    ui.label(RichText::new("WORKSPACE").font(fonts::interface_heading(ui, t.font_small)).color(t.text_dim));
    ui.add_space(t.space_8);
    // Keys stay in the picker so they don't reach the canvas underneath.
    let (navigate, activate) = ui.input_mut(|i| {
        let navigate = if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
            Some(true)
        } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
            Some(false)
        } else {
            None
        };
        let activate = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) || i.consume_key(egui::Modifiers::NONE, egui::Key::Space);
        (navigate, activate && !opening)
    });
    let mut picked = None;
    let mut choices = Vec::new();
    ScrollArea::vertical().id_salt("workspace_rows").max_height((height - 116.0).max(60.0)).show(ui, |ui| {
        for (index, entry) in workspaces.entries.iter().enumerate() {
            let (response, actions) = workspace_row(ui, entry, width, workspaces.native_windows);
            let scope = format!("toolbar:workspace:{}", entry.id);
            crate::automation::publish_enabled(ui, &response, &scope, entry.tabs.is_some());
            if entry.tabs.is_some() && response.clicked() {
                if !entry.current {
                    picked = Some(WorkspacePick { index, placement: Placement::Here });
                }
                ui.close();
            }
            if entry.tabs.is_some() {
                choices.push((WorkspacePick { index, placement: Placement::Here }, response));
                for (placement, button) in actions {
                    let key = match placement {
                        Placement::Here => "here",
                        Placement::Beside => "beside",
                        Placement::Window => "window",
                    };
                    crate::automation::publish(ui, &button, format!("{scope}:{key}"));
                    if button.clicked() {
                        picked = Some(WorkspacePick { index, placement });
                        ui.close();
                    }
                    choices.push((WorkspacePick { index, placement }, button));
                }
            }
        }
    });
    let current = workspaces.entries.iter().position(|entry| entry.current);
    let focused = choices.iter().find(|(_, response)| response.has_focus());
    if let Some(forward) = navigate {
        // egui computes directional focus before widgets consume keys; this picker owns that move.
        ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        let rows: Vec<_> = choices.iter().filter(|(pick, _)| pick.placement == Placement::Here).collect();
        if !rows.is_empty() {
            let from = focused.map(|(pick, _)| pick.index).or(current);
            let position = rows.iter().position(|(pick, _)| Some(pick.index) == from).unwrap_or(0);
            let next = if forward { (position + 1) % rows.len() } else { (position + rows.len() - 1) % rows.len() };
            rows[next].1.request_focus();
            rows[next].1.scroll_to_me(None);
        }
    }
    if activate
        && let Some((pick, _)) = focused.or_else(|| choices.iter().find(|(pick, _)| Some(pick.index) == current && pick.placement == Placement::Here))
    {
        if pick.placement != Placement::Here || Some(pick.index) != current {
            picked = Some(*pick);
        }
        ui.close();
    }
    ui.add_space(t.space_6);
    ui.separator();
    ui.add_space(t.space_6);
    ui.add(Label::new(RichText::new(workspaces.footer).size(t.font_small).color(t.text_dim)).wrap());
    ui.add_space(t.space_4);
    picked
}

/// Draw one workspace row with an accent bar on the current workspace, the icon tile, the title
/// with its Current or Planned badge, the description, and the tabs for available workspaces.
/// Planned rows are dimmed, only respond to hover, and report themselves disabled. Available
/// rows reserve separate hit targets for in-card split/window icons; those never activate the row.
/// Icon tooltips leave room below the button for the pointer's visible cursor.
fn workspace_row(ui: &mut Ui, entry: &Workspace<'_>, width: f32, native: bool) -> (Response, Vec<(Placement, Response)>) {
    let t = Tokens::get();
    let available = entry.tabs.is_some();
    let accent = if available { t.accent } else { t.text_dim };
    let soft = t.panel.lerp_to_gamma(accent, 0.10);
    let row_height = if available { t.space_24 * 3.0 } else { t.space_24 * 2.0 + t.space_12 };
    let (rect, allocated) = ui.allocate_exact_size(vec2(width, row_height), Sense::hover());
    let action_count = if available && entry.multiple_views { if native { 2 } else { 1 } } else { 0 };
    let action_width = action_count as f32 * (t.space_24 + t.space_4);
    let text_right = rect.right() - t.space_8 - action_width;
    let body = Rect::from_min_max(rect.min, pos2(text_right, rect.bottom()));
    let response = ui.interact(body, allocated.id.with("workspace"), if available { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::selected(Role::Button, available, entry.current, entry.title));
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    if entry.current || (available && (response.hovered() || response.has_focus())) {
        painter.rect_filled(rect, t.control_radius, soft);
    }
    if available && (response.hovered() || response.has_focus()) {
        painter.rect_stroke(rect.shrink(0.5), t.control_radius, Stroke::new(1.0, accent), egui::StrokeKind::Inside);
    }
    if entry.current {
        let bar = Rect::from_min_max(rect.min + vec2(t.space_2, t.space_6 + 1.0), pos2(rect.left() + t.space_6, rect.bottom() - t.space_6 - 1.0));
        painter.rect_filled(bar, t.radius_sm / 2, accent);
    }
    let side = t.space_24 + t.space_16 + t.space_4;
    let tile = Rect::from_center_size(pos2(rect.left() + 40.0, rect.center().y), vec2(side, side));
    painter.rect_filled(tile, t.radius_md, if available { soft } else { t.panel_header });
    paint_workspace_glyph(&painter, entry.icon, tile.center(), side - 2.0 * (t.space_6 + 1.0), t, available);

    let ink = if available { t.text } else { t.text_dim };
    let x = rect.left() + 74.0;
    let y = rect.top() + 17.0;
    let title = painter.layout_no_wrap(entry.title.to_owned(), fonts::interface_heading(ui, t.font_heading), ink);
    let badge_x = x + title.size().x + t.space_8 + 1.0;
    painter.galley(pos2(x, y - title.size().y / 2.0), title, ink);
    if entry.current || !available {
        let (fill, ink) = if entry.current { (t.badge, t.badge_ink) } else { (soft, accent) };
        let badge = painter.layout_no_wrap(if entry.current { "Current" } else { "Planned" }.into(), FontId::proportional(t.font_small), ink);
        let badge_rect = Rect::from_min_size(pos2(badge_x, y - t.space_8), badge.size() + vec2(t.space_12, t.space_3));
        painter.rect_filled(badge_rect, t.radius_lg, fill);
        painter.galley(badge_rect.min + vec2(t.space_6, t.space_3 / 2.0), badge, ink);
    }
    let line = |text: &str, y: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(t.font_body), ink);
        job.wrap.max_width = (text_right - x - t.space_6).max(0.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = false;
        painter.galley(pos2(x, y), painter.layout_job(job), ink);
    };
    line(entry.description, rect.top() + 29.0);
    if let Some(tabs) = entry.tabs {
        line(tabs, rect.top() + 47.0);
    }
    if available && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let mut actions = Vec::new();
    if available {
        for (index, (placement, label)) in [
            (Placement::Beside, format!("Open {} beside current view", entry.title)),
            (Placement::Window, format!("Open {} in new window", entry.title)),
        ]
        .into_iter()
        .take(action_count)
        .enumerate()
        {
            let target = Rect::from_min_size(
                pos2(text_right + t.space_4 + index as f32 * (t.space_24 + t.space_4), rect.center().y - t.space_12),
                vec2(t.space_24, t.space_24),
            );
            let action = ui.interact(target, allocated.id.with(index), Sense::click());
            action.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
            if action.hovered() || action.has_focus() {
                painter.rect_filled(target, t.control_radius, t.hover);
            }
            paint_placement(&painter, target, placement, t, action.hovered() || action.has_focus());
            egui::Tooltip::for_enabled(&action).gap(t.space_24 + t.space_8).show(|ui| {
                ui.label(&label);
            });
            actions.push((placement, action));
        }
    }
    (response, actions)
}

/// The shared external-link glyph does not distinguish a new window from a link.
/// In both picker icons the accent marks where the new view will appear.
fn paint_placement(p: &egui::Painter, target: Rect, placement: Placement, t: Tokens, hot: bool) {
    let center = target.center();
    let ink = if hot { t.text } else { t.text_dim.lerp_to_gamma(t.text, 0.45) };
    let accent = t.accent.lerp_to_gamma(t.text, if hot { 0.35 } else { 0.16 });
    let frame = |rect, color| {
        p.rect_stroke(rect, 2, Stroke::new(1.5, color), egui::StrokeKind::Inside);
    };
    match placement {
        Placement::Beside => {
            let window = Rect::from_center_size(center, vec2(18., 14.));
            let (_, right) = window.shrink(1.).split_left_right_at_x(center.x);
            p.rect_filled(right, 1, t.panel.lerp_to_gamma(accent, if hot { 0.8 } else { 0.6 }));
            frame(window, ink);
            p.vline(center.x, window.y_range().shrink(1.), Stroke::new(1.5, ink));
        }
        Placement::Window => {
            let window = Rect::from_center_size(center, vec2(13., 11.));
            frame(window.translate(vec2(-2.5, -2.5)), ink);
            let front = window.translate(vec2(2.5, 2.5));
            p.rect_filled(front.expand(1.), 3, if hot { t.hover } else { t.panel });
            p.rect_filled(front, 2, t.panel.lerp_to_gamma(accent, if hot { 0.38 } else { 0.22 }));
            frame(front, accent);
            p.hline(front.x_range().shrink(1.), front.top() + 3.5, Stroke::new(1., accent));
        }
        Placement::Here => {}
    }
}

/// Draw one ribbon tab as PCBcraft Next does, a quiet button, with the selected one marked as in
/// the shared toolkit's `ribbon::tabs`: a semibold label on the tab style's fill. The weight still
/// tells it apart where the selected fill is the ribbon's own colour (1-bit). The style's outline
/// is drawn too; the toolkit gives one only to contextual tabs.
fn ribbon_tab(ui: &mut Ui, title: &str, selected: bool, wide: bool) -> Response {
    let t = Tokens::get();
    let width = ribbon_tab_label_width(ui, title);
    let size = vec2(width + 2.0 * if wide { t.space_8 } else { t.space_4 }, t.space_24);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, title));
    crate::automation::publish(ui, &response, format!("tab:{title}"));
    if ui.is_rect_visible(rect) {
        let shared = solidcraft_theme::Tokens::get();
        let style = solidcraft_ui_kit::ribbon::tab_style(
            &shared,
            solidcraft_theme::TabAccent::current(ui.ctx()),
            false,
            selected,
            response.hovered() || response.has_focus(),
        );
        let p = ui.painter();
        p.rect(rect, t.radius_sm, style.fill, Stroke::new(1.0, style.outline), egui::StrokeKind::Inside);
        p.text(rect.center(), Align2::CENTER_CENTER, title, ribbon_tab_font(selected, t.font_body), style.ink);
    }
    response
}

/// The width of a ribbon tab's label, measured semibold whether or not the tab is selected: a tab
/// keeps its width when selected, and the ribbon's height counts the rows the tabs really take.
fn ribbon_tab_label_width(ui: &Ui, title: &str) -> f32 {
    let t = Tokens::get();
    ui.painter().layout_no_wrap(title.to_owned(), fonts::semibold(t.font_body), t.text).size().x
}

/// The face of a ribbon tab's label: semibold when the tab is selected, regular otherwise.
fn ribbon_tab_font(selected: bool, size: f32) -> FontId {
    if selected { fonts::semibold(size) } else { FontId::proportional(size) }
}

/// Draw one panel tree row (Layers, Net Inspector) with a stable `id`, so a press and its
/// release stay on the same row while rows above it open or close. The disclosure arrow is its
/// own target, labelled "Expand …" or "Collapse …": clicking it folds the row without clicking
/// the row. Only the part right of the arrow highlights when the row is selected. The kit draws
/// the disclosure, while the row owns the PCBcraft glyph and any independent layer color
/// target. Browsers use [`browser_row`].
pub fn tree_row(ui: &mut Ui, id: egui::Id, row: &TreeRow<'_>) -> TreeResponse {
    let t = Tokens::get();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), TREE_ROW_HEIGHT), Sense::hover());
    let left = rect.left() + row.depth as f32 * TREE_INDENT;
    let fold_rect = Rect::from_min_max(pos2(left, rect.top()), pos2(left + TREE_FOLD_WIDTH, rect.bottom()));
    let body = Rect::from_min_max(pos2(fold_rect.right(), rect.top()), rect.max);
    let editable = matches!(row.icon, Some(TreeIcon::Layer { editable: true, .. }));
    let icon_rect = Rect::from_min_max(body.min, pos2(body.left() + TREE_LABEL_LEFT, body.bottom()));
    let activation = if editable { Rect::from_min_max(pos2(icon_rect.right(), body.top()), body.max) } else { body };
    let response = ui.interact(activation, id, Sense::click());
    let icon_response = editable.then(|| {
        let response = ui.interact(icon_rect, id.with("layer_color"), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("Change color for layer {}", row.label)));
        response
    });
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, row.selected, row.accessibility_label.unwrap_or(row.label)));
    let fold = row.fold.map(|open| {
        let action = if open { "Collapse" } else { "Expand" };
        let mut arrow = ui.new_child(egui::UiBuilder::new().id_salt(id.with("fold")).max_rect(fold_rect));
        arrow.set_clip_rect(arrow.clip_rect().intersect(fold_rect));
        solidcraft_ui_kit::panel_disclosure_button_at(&mut arrow, fold_rect, open, &format!("{action} {}", row.label))
    });
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if row.selected {
            p.rect_filled(body, t.radius_sm, t.accent_soft);
        } else if response.hovered() || response.has_focus() {
            p.rect_filled(body, t.radius_sm, t.hover);
        }
        if icon_response.as_ref().is_some_and(|response| response.hovered() || response.has_focus()) {
            p.rect_filled(icon_rect, t.radius_sm, t.hover);
        }
        let cy = rect.center().y;
        if let Some(icon) = row.icon {
            paint_tree_icon(p, icon, pos2(body.left() + TREE_ICON_CENTER, cy), TREE_ICON, t);
        }
        let x = body.left() + TREE_LABEL_LEFT;
        let font = if row.selected { fonts::interface_heading(ui, t.font_body) } else { FontId::proportional(t.font_body) };
        let galley = elided(p, row.label, font, t.text, (body.right() - t.space_6 - x).max(0.0));
        p.galley(pos2(x, cy - galley.size().y / 2.0), galley, t.text);
    }
    let fold_clicked = fold.is_some_and(|fold| fold.clicked());
    let response = if row.tip.is_empty() { response } else { response.on_hover_text(row.tip) };
    let icon_clicked = icon_response.as_ref().is_some_and(|response| response.clicked());
    let icon = icon_response.map(|icon| icon.on_hover_text(format!("Change color for layer {}", row.label)));
    TreeResponse { clicked: response.clicked() && !fold_clicked && !icon_clicked, icon, icon_clicked, fold: fold_clicked, response }
}

/// Draw one Browser row with the toolkit's tree row: its hover, label roles and disclosure arrow,
/// and for a selected row the workspace tint with the solid accent bar the toolkit gives a lit
/// item, so the selection still shows in themes whose tint is the panel colour (1-bit). The
/// host paints the PCBcraft glyph in the row's icon slot, which stays reserved without a glyph
/// so labels line up. The arrow is also a labelled disclosure ("Expand …" or "Collapse …");
/// clicking it folds without clicking the row, and Left/Right fold a focused row. With a
/// `handle`, the row is published as `handle` and its disclosure as `handle:fold`; a folding
/// row's handle starts right of the arrow, so a named click on its centre never folds. Editable
/// layer swatches are not supported; Layers keeps [`tree_row`].
pub fn browser_row(ui: &mut Ui, id: egui::Id, row: &TreeRow<'_>, handle: Option<String>) -> TreeResponse {
    let t = Tokens::get();
    let out = solidcraft_ui_kit::tree_row(
        ui,
        id,
        &solidcraft_ui_kit::Row {
            depth: row.depth,
            fold: row.fold,
            icon: crate::ribbon_icons::HOST_PAINTED,
            label: row.label,
            name: true,
            selected: row.selected,
            mark: if row.selected { solidcraft_ui_kit::Mark::Here } else { solidcraft_ui_kit::Mark::None },
            tip: (!row.tip.is_empty()).then_some(row.tip),
            ..Default::default()
        },
    );
    let rect = out.rect.unwrap_or(Rect::NOTHING);
    let Some(response) = out.resp else {
        // Scrolled out of view: the toolkit only reserved the row's space.
        let response = ui.interact(rect, id, Sense::hover());
        return TreeResponse { response, clicked: false, icon: None, icon_clicked: false, fold: false };
    };
    // The toolkit draws its 16-point icon slot 21 points before the label.
    if let (Some(icon), Some(label)) = (row.icon, out.label_left) {
        paint_tree_icon(ui.painter(), icon, pos2(label - 13.0, rect.center().y), TREE_ICON, t);
    }
    browser_pointer_focus(ui, &response, out.clicked);
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), row.selected, row.accessibility_label.unwrap_or(row.label)));
    // The toolkit row paints no keyboard focus; outline it as panel header controls do.
    if response.has_focus() {
        remember_browser_keyboard_focus(ui, response.id);
        ui.painter().add(solidcraft_ui_kit::native_button_focus(ui, &response, rect.shrink(1.0)));
    }
    // A target over the toolkit's arrow, which keeps drawing it; only focus is painted here.
    let disclosure = row.fold.zip(out.fold_at).map(|(open, at)| {
        let label = format!("{} {}", if open { "Collapse" } else { "Expand" }, row.label);
        let target = Rect::from_center_size(at, vec2(19.0, rect.height()));
        let disclosure = ui.interact(target, id.with("fold"), Sense::click());
        browser_pointer_focus(ui, &disclosure, disclosure.clicked());
        if disclosure.has_focus() {
            remember_browser_keyboard_focus(ui, disclosure.id);
            ui.painter().add(solidcraft_ui_kit::native_button_focus(ui, &disclosure, target.shrink(1.0)));
        }
        disclosure.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, ui.is_enabled(), open, &label));
        ui.ctx().accesskit_node_builder(disclosure.id, |node| node.set_expanded(open));
        disclosure.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label)
    });
    if let Some(handle) = handle {
        let mut row_target = response.clone();
        if let Some(disclosure) = &disclosure {
            crate::automation::publish(ui, disclosure, format!("{handle}:fold"));
            // Named clicks aim at the centre, so the row's handle starts right of its arrow.
            row_target.interact_rect.min.x = row_target.interact_rect.min.x.max(disclosure.rect.max.x);
        }
        crate::automation::publish(ui, &row_target, handle);
    }
    let mut fold = disclosure.as_ref().is_some_and(|disclosure| disclosure.clicked());
    if let Some(open) = row.fold {
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(open));
        let focused = std::iter::once(&response).chain(disclosure.as_ref()).find(|target| target.has_focus());
        if let Some(focused) = focused {
            let filter = egui::EventFilter { horizontal_arrows: true, ..Default::default() };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(focused.id, filter));
            let key = if open { egui::Key::ArrowLeft } else { egui::Key::ArrowRight };
            fold |= ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key));
        }
    }
    TreeResponse { clicked: out.clicked && !fold, icon: None, icon_clicked: false, fold, response }
}

/// Identify Browser row or disclosure focus in the current viewport. These controls retain
/// their own navigation keys while allowing the editor to handle its registered shortcuts.
pub fn browser_has_keyboard_focus(ctx: &egui::Context) -> bool {
    let target = browser_keyboard_focus_id(ctx);
    ctx.memory(|memory| memory.focused()).is_some_and(|focused| ctx.data(|data| data.get_temp::<egui::Id>(target)) == Some(focused))
}

fn browser_keyboard_focus_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("browser_keyboard_focus", ctx.viewport_id()))
}

fn remember_browser_keyboard_focus(ui: &Ui, focused: egui::Id) {
    let target = browser_keyboard_focus_id(ui.ctx());
    ui.data_mut(|data| data.insert_temp(target, focused));
}

/// Focus on the pass after a click so the remainder of the pointer pass cannot clear it.
/// A new pointer press takes precedence over a pending focus request.
fn browser_pointer_focus(ui: &Ui, response: &Response, clicked: bool) {
    let pending = response.id.with("browser_pointer_focus");
    let pass = ui.ctx().cumulative_pass_nr();
    if ui.data_mut(|data| data.remove_temp::<u64>(pending)) == Some(pass) && !ui.input(|input| input.pointer.any_pressed()) {
        response.request_focus();
    }
    if clicked {
        ui.data_mut(|data| data.insert_temp(pending, pass.saturating_add(1)));
        ui.ctx().request_repaint();
    }
}

/// Lay out one line of text no wider than `width`, ending in an ellipsis when it is cut short.
pub(crate) fn elided(p: &egui::Painter, text: &str, font: FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    p.layout_job(job)
}

/// Draw tree glyphs using shared workspace icons, qualified artwork and original layer markers.
fn paint_tree_icon(p: &egui::Painter, icon: TreeIcon, center: Pos2, size: f32, t: Tokens) {
    match icon {
        TreeIcon::Layer { color, active, .. } => {
            p.circle_filled(center, t.space_4, color);
            p.circle_stroke(center, t.space_4, Stroke::new(1.0, t.border));
            if active {
                let c = center - vec2(TREE_LABEL_LEFT - t.space_3, 0.0);
                p.add(Shape::convex_polygon(
                    vec![c + vec2(-t.space_3, -t.space_4), c + vec2(t.space_3, 0.0), c + vec2(-t.space_3, t.space_4)],
                    t.accent,
                    Stroke::NONE,
                ));
            }
        }
        TreeIcon::Board => paint_workspace_glyph(p, WorkspaceIcon::Layout, center, size, t, true),
        TreeIcon::Folder => paint_folder(p, center, size, t.icon_line),
        TreeIcon::Sheet => {
            let at = |x: f32, y: f32| center + vec2(x - 32.0, y - 32.0) * (size / 64.0);
            let stroke = |width: f32, color| Stroke::new(width * size / 64.0, color);
            let outline = [(15.0, 6.0), (38.0, 6.0), (50.0, 18.0), (50.0, 58.0), (15.0, 58.0), (15.0, 6.0)];
            p.add(Shape::line(outline.iter().map(|&(x, y)| at(x, y)).collect(), stroke(4.0, t.icon_line)));
            p.add(Shape::line(vec![at(38.0, 6.0), at(38.0, 20.0), at(50.0, 20.0)], stroke(4.0, t.icon_line)));
            for y in [33.0, 43.0] {
                p.line_segment([at(24.0, y), at(41.0, y)], stroke(3.0, t.icon_active_2));
            }
        }
        TreeIcon::Tool(tool) => paint_icon(p, tool, center, size, t, true),
    }
}

/// PCBcraft Next's filled folder glyph, drawn as two convex parts: the tab and the body.
fn paint_folder(p: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let at = |x: f32, y: f32| center + vec2(x - 32.0, y - 32.0) * (size / 64.0);
    let tab = [(8.0, 18.5), (8.0, 15.0), (10.5, 12.5), (26.0, 12.5), (32.0, 18.5)];
    p.add(Shape::convex_polygon(tab.iter().map(|&(x, y)| at(x, y)).collect(), color, Stroke::NONE));
    let body = Rect::from_min_max(at(8.0, 18.0), at(56.0, 51.5));
    p.rect_filled(body, (2.5 * size / 64.0) as u8, color);
}

/// One action in a ribbon group: its button, and its row in the group's menu.
#[derive(Clone, Copy, Debug)]
pub struct RibbonTool<'a> {
    pub icon: ToolIcon,
    pub label: &'a str,
    /// The button's accessible name and tooltip, such as "Add symbol (A)".
    pub description: &'a str,
    /// The key shown in the group's menu. Empty for none; the caller handles the key itself.
    pub shortcut: &'a str,
    pub enabled: bool,
    /// Drawn pressed: a tool in use, or a panel that is shown.
    pub active: bool,
    /// A checked menu row declares whether it selects a choice or flips an independent state.
    pub menu_check: Option<CheckKind>,
}

/// Lay out a ribbon group as PCBcraft Next does: the tools' buttons side by side, and under them
/// the group's caption with a caret. The caption is a button that opens a menu listing the
/// same tools with their glyphs, shortcuts and, for toggles, check marks. Returns the index of
/// the tool picked from either this frame. See [`ribbon_group_with_popups`] for how the group
/// fits a narrow command row.
pub fn ribbon_group(ui: &mut Ui, title: &str, tools: &[RibbonTool<'_>]) -> Option<usize> {
    ribbon_group_with_menu(ui, title, tools, &[])
}

/// Align an inline control and its non-interactive caption with neighboring ribbon groups.
/// The caller owns control state; chrome owns the group's height and caption metrics. In a
/// fitted command row it is placed like a group; when its group is collapsed or in the » menu
/// the control opens in that group's drop-down.
pub fn ribbon_control(ui: &mut Ui, title: &str, width: f32, add: impl FnOnce(&mut Ui)) {
    // In a fitted command row the toolkit places it like a group, or folds it into a drop-down.
    let mut add = Some(add);
    if fitting::control(ui, title, width, |ui| {
        if let Some(add) = add.take() {
            add(ui);
        }
    }) {
        return;
    }
    let Some(add) = add else { return };
    let t = Tokens::get();
    let height = RIBBON_TOOL_HEIGHT + RIBBON_CAPTION_GAP + t.font_small + t.space_4;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let body = Rect::from_min_size(rect.min + vec2(t.space_6, t.space_8), vec2(width - t.space_12, RIBBON_TOOL_HEIGHT - t.space_8));
    ui.scope_builder(egui::UiBuilder::new().max_rect(body), add);
    ui.painter().text(
        pos2(rect.center().x, rect.top() + RIBBON_TOOL_HEIGHT + RIBBON_CAPTION_GAP),
        Align2::CENTER_TOP,
        title,
        FontId::proportional(t.font_small),
        t.text_dim,
    );
}

/// Draw a ribbon group with additional menu-only options after a separator. Returned indices
/// address the visible tools first, then the extra entries; toggles use the shared checked row.
/// Buttons are measured from their labels, which wrap; a wider caption grows its group evenly.
/// In a fitted command row the toolkit draws the separators and may narrow the buttons, move
/// trailing ones into the drop-down, collapse the group or move it into the » menu.
pub fn ribbon_group_with_menu(ui: &mut Ui, title: &str, tools: &[RibbonTool<'_>], menu_tools: &[RibbonTool<'_>]) -> Option<usize> {
    ribbon_group_with_popups(ui, title, tools, menu_tools, |_, _, _| {})
}

/// Draw a ribbon group with additional menu-only options whose automation identities are supplied
/// separately from their display labels, keeping user-named items distinct from built-in actions
/// and from other menu items sharing the same label.
pub fn ribbon_group_with_named_menu(ui: &mut Ui, title: &str, tools: &[RibbonTool<'_>], menu_tools: &[(&str, RibbonTool<'_>)]) -> Option<usize> {
    ribbon_group_inner(ui, title, tools, menu_tools, |_, _, _| {})
}

/// Attach host-owned choice menus to actual shared ribbon button responses. The host
/// renders menu rows through chrome and handles choices after the ribbon pass. `popup` runs
/// only for buttons drawn on the row this frame; a command folded into the group's drop-down
/// or the » menu is chosen from its row there instead.
///
/// Inside [`ribbon_with_controls`] the group joins the tab's fitted row: the first call of the
/// frame only describes it and returns `None`, the second returns what was chosen on it.
/// Called elsewhere, the group is drawn on its own at its natural width.
pub fn ribbon_group_with_popups(
    ui: &mut Ui,
    title: &str,
    tools: &[RibbonTool<'_>],
    menu_tools: &[RibbonTool<'_>],
    popup: impl FnMut(&mut Ui, usize, &Response),
) -> Option<usize> {
    let menu_tools: Vec<_> = menu_tools.iter().map(|&tool| (tool.label, tool)).collect();
    ribbon_group_inner(ui, title, tools, &menu_tools, popup)
}

/// Shared body of the public ribbon-group helpers: draws `tools` as ribbon buttons and lists them,
/// followed by `menu_tools` after a separator, in the group's caption menu.
///
/// The returned index addresses the visible tools first (`0..tools.len()`), then the menu-only
/// entries (`tools.len() + i` for `menu_tools[i]`), whether the pick came from a button or a menu row.
///
/// Each menu row's automation handle is `toolbar:{title}:menu:{key}` and its egui id is salted with
/// `key`, where a visible tool's key is its label and a menu-only tool's key is the first element
/// of its pair. Callers keep these keys unique within the group (user-named items take keys distinct
/// from built-in labels and from each other), or handles and row ids collide.
///
/// The group joins the fitted row inside [`ribbon_with_controls`] (folding commands into its
/// drop-down or the » menu as width requires) and is drawn alone at its natural width elsewhere.
/// `popup` runs once per button drawn on the row this frame with its index and response, so the
/// host owns any choice popup it attaches to that button and handles the choice after the ribbon
/// pass; chrome owns the group's drop-down.
fn ribbon_group_inner(
    ui: &mut Ui,
    title: &str,
    tools: &[RibbonTool<'_>],
    menu_tools: &[(&str, RibbonTool<'_>)],
    mut popup: impl FnMut(&mut Ui, usize, &Response),
) -> Option<usize> {
    let (picked, buttons) = match fitting::group(title, tools, menu_tools) {
        fitting::Hosted::Collected => return None,
        fitting::Hosted::Dispatched(picked, buttons) => (picked, buttons),
        fitting::Hosted::Unmanaged => fitting::standalone(ui, title, tools, menu_tools),
    };
    for (index, response) in &buttons {
        popup(ui, *index, response);
    }
    picked
}

/// Standard themed layer dropdown with a color patch in its closed field and every popup row.
/// Labels and color targets stay independent; selecting a row changes only the supplied value.
/// The returned response carries the trigger bounds and reports whether its value changed.
pub fn layer_choice<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, options: &[(T, &str, Color32)]) -> Response {
    let before = *value;
    let selected = options.iter().find(|(option, _, _)| option == value);
    let selected_name = selected.map_or("Layer", |(_, name, _)| *name);
    let mut response = solidcraft_ui_kit::bounded_dropdown_menu(ui, label, "", ui.available_width(), |ui| {
        // The toolkit caps the popup at the trigger width; widen it to the longest row, within the
        // viewport, so a long authored name is not cut in the open list.
        let longest = options.iter().map(|(_, name, _)| ui.painter().layout_job(layer_choice_label(ui, name)).size().x).fold(0.0_f32, f32::max);
        let room = (ui.ctx().content_rect().width() - Tokens::get().space_24 * 2.0).max(0.0);
        let row_width = (longest + ui.spacing().button_padding.x * 2.0).min(room);
        if row_width > ui.max_rect().width() {
            ui.set_max_width(row_width);
            ui.set_min_width(row_width);
        }
        describe_scroll_viewport(ui);
        for (option, name, color) in options {
            let text = layer_choice_label(ui, name);
            let response = ui.selectable_value(value, *option, text).on_hover_text(*name);
            layer_choice_patch(ui, response.rect, *color);
        }
    });
    crate::shell::keep_dropdown_above(ui, &response);
    let t = Tokens::get();
    let text_rect = response.rect.shrink2(ui.spacing().button_padding);
    let mut text = layer_choice_label(ui, selected_name);
    text.wrap.max_width = (text_rect.width() - t.space_24).max(0.0);
    text.wrap.max_rows = 1;
    // Elide within a word too: a one-word name wider than the field ("Bottom") would otherwise
    // wrap whole onto the cut-off second row and leave the visible row empty.
    text.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(text);
    ui.painter().with_clip_rect(text_rect).galley(pos2(text_rect.left(), text_rect.center().y - galley.size().y / 2.0), galley, t.text);
    if let Some((_, _, color)) = selected {
        layer_choice_patch(ui, response.rect, *color);
    }
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), label);
        info.current_text_value = Some(selected_name.to_owned());
        info
    });
    if before != *value {
        response.mark_changed();
    }
    response
}

/// Reserve actual layout space for a swatch rather than padding the visible or accessible text.
fn layer_choice_label(ui: &Ui, name: &str) -> egui::text::LayoutJob {
    let t = Tokens::get();
    let mut job = egui::text::LayoutJob::simple(name.to_owned(), egui::TextStyle::Button.resolve(ui.style()), t.text, f32::INFINITY);
    if let Some(section) = job.sections.first_mut() {
        section.leading_space = t.space_12 + t.space_8;
    }
    job
}

/// Use the same palette and quiet border as the layer rows, with a rectangular toolbar key.
fn layer_choice_patch(ui: &Ui, rect: Rect, color: Color32) {
    let t = Tokens::get();
    let left = rect.left() + ui.spacing().button_padding.x;
    let patch = Rect::from_center_size(pos2(left + t.space_6, rect.center().y), vec2(t.space_12, t.space_12));
    ui.painter().rect_filled(patch, t.space_2 as u8, color);
    ui.painter().rect_stroke(patch, t.space_2 as u8, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
}

/// Place a standard themed field in the ribbon using the existing group height and caption.
/// Its own control opens any menu; the caption adds no second popup or interaction target.
/// Compact fields place the caption above the control for a wrapping persistent settings row.
/// The caption uses the rendered control's center, including any host-imposed size constraints.
pub fn ribbon_field(ui: &mut Ui, title: &str, compact: bool, add: impl FnOnce(&mut Ui) -> Response) -> Response {
    ribbon_field_with_extra_width(ui, title, compact, 0.0, add)
}

/// The `extra_controls` of [`ribbon_field_with_extra_width`] for a field that holds one short length.
pub const NARROW_FIELD: f32 = -2.5;

/// A [`ribbon_field`] widened by `extra_controls` control heights, for a field whose control
/// shares its slot with a companion button or shows long names, such as the active layer
/// picker beside its **Color…** button. A negative value narrows the field, to no less than
/// [`NARROW_FIELD`], for a short length among many fields.
pub fn ribbon_field_with_extra_width(
    ui: &mut Ui,
    title: &str,
    compact: bool,
    extra_controls: f32,
    add: impl FnOnce(&mut Ui) -> Response,
) -> Response {
    let t = Tokens::get();
    let width = t.control_height * (if compact { 5.5 } else { 6.0 } + extra_controls.max(NARROW_FIELD));
    let height =
        if compact { t.control_height + t.font_small + t.space_8 } else { RIBBON_TOOL_HEIGHT + RIBBON_CAPTION_GAP + t.font_small + t.space_4 };
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let field = if compact {
        Rect::from_min_max(rect.min + vec2(RIBBON_GROUP_PADDING, t.font_small + t.space_4), rect.max - vec2(RIBBON_GROUP_PADDING, 0.0))
    } else {
        Rect::from_min_max(
            rect.min + vec2(RIBBON_GROUP_PADDING, t.space_8),
            pos2(rect.right() - RIBBON_GROUP_PADDING, rect.top() + RIBBON_TOOL_HEIGHT),
        )
    };
    let mut field_ui = ui.new_child(egui::UiBuilder::new().id_salt(("ribbon_field", title)).max_rect(field).layout(Layout::top_down(Align::Center)));
    let result = add(&mut field_ui);
    ui.painter().text(
        pos2(result.rect.center().x, if compact { rect.top() } else { result.rect.bottom() + RIBBON_CAPTION_GAP }),
        Align2::CENTER_TOP,
        title,
        FontId::proportional(t.font_small),
        t.text_dim,
    );
    result
}

/// Show a panel body's scroll area with the theme's floating scrollbar in its own space beside
/// the content, so the bar never covers a control, not even at its full width under the pointer.
/// The space is taken only while the content overflows. Scroll areas inside the content keep
/// the theme's own style.
fn show_beside_scrollbar<R>(ui: &mut Ui, area: ScrollArea, add: impl FnOnce(&mut Ui) -> R) -> egui::scroll_area::ScrollAreaOutput<R> {
    let style = ui.spacing().scroll;
    ui.spacing_mut().scroll.floating_allocated_width = style.bar_width + style.bar_outer_margin;
    let output = area.show(ui, |ui| {
        ui.spacing_mut().scroll = style;
        add(ui)
    });
    ui.spacing_mut().scroll = style;
    output
}

/// Tell assistive technology which part of a scroll area's content is on screen. Call it first
/// thing inside `ScrollArea::show`: the content `ui`'s accessibility node gets the visible
/// viewport, its clip rectangle, as its bounds and is marked as clipping its children. egui
/// leaves these containers without bounds, so without this a control scrolled under the edge
/// of the area still reports its full rectangle as if it were visible.
pub fn describe_scroll_viewport(ui: &Ui) {
    let viewport = ui.clip_rect();
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_bounds(egui::accesskit::Rect {
            x0: viewport.min.x.into(),
            y0: viewport.min.y.into(),
            x1: viewport.max.x.into(),
            y1: viewport.max.y.into(),
        });
        node.set_clips_children();
    });
}

/// The quiet rule between two ribbon groups, in a slot as tall as the groups.
pub fn ribbon_separator(ui: &mut Ui) {
    // A fitted command row draws its own separators between groups.
    if fitting::active() {
        return;
    }
    let t = Tokens::get();
    let height = RIBBON_TOOL_HEIGHT + RIBBON_CAPTION_GAP + t.font_small + t.space_4;
    let (rect, _) = ui.allocate_exact_size(vec2(RIBBON_SEPARATOR_WIDTH, height), Sense::hover());
    ui.painter().vline(rect.center().x, rect.top() + t.space_2..=rect.bottom(), Stroke::new(1.0, t.border));
}

/// Paint a ribbon glyph in a menu row's leading column.
/// With `danger`, any glyph with a pinned shared master (`ToolIcon::Shared` and the generic
/// commands `ribbon_icons::shared_master` maps, such as Delete) uses the toolkit's danger finish;
/// other glyphs draw every line and accent role in that ink. Either way a destructive row's
/// glyph matches its label.
pub(crate) fn paint_menu_glyph(p: &egui::Painter, icon: ToolIcon, center: Pos2, size: f32, danger: Option<Color32>) {
    match (crate::ribbon_icons::shared_master(icon), danger) {
        (_, None) => paint_icon(p, icon, center, size, Tokens::get(), true),
        (Some(name), Some(_)) => solidcraft_ui_kit::icons::paint_danger(p, Rect::from_center_size(center, vec2(size, size)), name, 1.0),
        (None, Some(ink)) => {
            let t = Tokens::get();
            let t = Tokens { icon_ink: ink, icon_line: ink, icon_active_1: ink, icon_active_2: ink, icon_active_3: ink, ..t };
            paint_icon(p, icon, center, size, t, true);
        }
    }
}

/// Paint the sheet path beside the visible Browser, or at the canvas's left inset when the
/// Browser rectangle is not finite. The sheet count sits at the right, as in PCBcraft Next.
/// Paint after the canvas so the text overlays it without reserving space or taking input.
/// `backing` is the canvas colour the text sits on; see [`canvas_heading`].
pub fn sheet_heading(p: &egui::Painter, canvas: Rect, left: Rect, right: Rect, title: &str, count: &str, backing: Color32) {
    let t = Tokens::get();
    canvas_heading(p, canvas, left, right, title, count, [t.text, t.text_dim], Some(backing));
}

/// A full-width notice strip above an editor canvas, saying what the open document is and
/// where saving it goes: `icon` and wrapped body text on the theme's soft accent, so it stands
/// apart from the panel rows around it. It takes no input and shows for as long as its owner
/// draws it. The shared toolkit offers only timed, floating notices, so this composes its
/// icon renderer and theme tokens instead.
pub fn info_strip(ui: &mut egui::Ui, icon: ToolIcon, text: &str) -> egui::Response {
    let t = Tokens::get();
    let size = 16.0;
    egui::Frame::new()
        .fill(t.accent_soft)
        .inner_margin(egui::Margin::symmetric(t.space_8 as i8, t.space_4 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
                paint_icon(ui.painter(), icon, rect.center(), size, t, true);
                ui.add(egui::Label::new(egui::RichText::new(text).color(t.text)).wrap());
            });
        })
        .response
}

/// The height [`canvas_heading`] centres on: the Browser header's, which sits at the edge gap of the
/// current Panel style.
fn canvas_heading_center(ctx: &egui::Context, canvas: Rect) -> f32 {
    let inset = if PanelStyle::compact(ctx) { f32::from(COMPACT_MARGIN.top) } else { FLOATING_MARGIN };
    canvas.top() + edge_gap(ctx) + FLOATING_HEADER / 2.0 + inset
}

/// The lower edge of the band at the top of `canvas` that [`canvas_heading`] draws in. Other canvas
/// labels stay below it.
pub fn canvas_heading_bottom(ctx: &egui::Context, canvas: Rect) -> f32 {
    canvas_heading_center(ctx, canvas) + FLOATING_HEADER / 2.0
}

/// Keep document labels clear of edge panels, using the displayed workspace's canvas ink.
/// With `backing`, each text gets a rounded patch of that colour first, so grid marks and
/// drawing beneath never run through it; pass the canvas fill the ink was chosen for.
/// Without it, the text is painted straight onto the canvas, for views without a grid.
/// An empty `count` paints nothing on the right and leaves the title the whole width between the panels.
#[allow(clippy::too_many_arguments)]
pub fn canvas_heading(
    p: &egui::Painter,
    canvas: Rect,
    left_panel: Rect,
    right_panel: Rect,
    title: &str,
    count: &str,
    ink: [Color32; 2],
    backing: Option<Color32>,
) {
    let t = Tokens::get();
    let y = canvas_heading_center(p.ctx(), canvas);
    let left = if left_panel.y_range().contains(y) { left_panel.right() + FLOATING_GAP } else { canvas.left() + FLOATING_GAP };
    let right = if right_panel.y_range().contains(y) { right_panel.left() - FLOATING_GAP } else { canvas.right() - FLOATING_GAP };
    let count_galley = p.layout_no_wrap(count.to_owned(), FontId::proportional(t.font_body), ink[1]);
    let count_width = count_galley.size().x;
    // The gap keeps the title off the count; with no count the title takes that width too.
    let gap = if count.is_empty() { 0.0 } else { t.space_24 };
    let width = (right - count_width - gap - left).max(0.0);
    let galley = elided(p, title, FontId::proportional(t.font_button + 1.0), ink[0], width);
    let back = |rect: Rect| {
        if let Some(fill) = backing.filter(|_| rect.width() > 0.0) {
            p.rect_filled(rect.expand2(vec2(t.space_6, t.space_3)), t.radius_sm, fill);
        }
    };
    let title_pos = pos2(left, y - galley.size().y / 2.0);
    back(Rect::from_min_size(title_pos, galley.size()));
    p.galley(title_pos, galley, ink[0]);
    if right - count_width >= left {
        back(Align2::RIGHT_CENTER.anchor_size(pos2(right, y), count_galley.size()));
        p.galley(pos2(right - count_width, y - count_galley.size().y / 2.0), count_galley, ink[1]);
    }
}

/// Dock a card at the right edge of the canvas and keep its body scrollable.
/// Reserve at most two fifths of the workspace width and leave room below the
/// card for a floating launcher. Return whether Close was clicked.
pub fn right_card(ui: &mut Ui, id: &'static str, title: &str, bottom_clearance: f32, add: impl FnOnce(&mut Ui)) -> bool {
    docked_card(ui, Panel::right(id), title, bottom_clearance, true, add)
}

/// Dock a persistent card at the left edge of the canvas, with the same frame and width limit
/// as [`right_card`]. It has no Close button; the caller determines when it is visible.
pub fn left_card(ui: &mut Ui, id: &'static str, title: &str, add: impl FnOnce(&mut Ui)) {
    docked_card(ui, Panel::left(id), title, 0.0, false, add);
}

/// The docked card both sides share: a title and optional Close button over a scrolling body.
/// The card sits in a fixed-width, non-resizable side panel (at most 260 points or two fifths of
/// the available width) whose frame is filled with the workspace backdrop, so the strip around
/// the card matches the surround outside a schematic sheet rather than the sheet itself.
/// `bottom_clearance`, capped at two fifths of the height, keeps the card above overlays.
/// Return whether the button was clicked; persistent cards always return false.
fn docked_card(ui: &mut Ui, panel: Panel, title: &str, bottom_clearance: f32, closable: bool, add: impl FnOnce(&mut Ui)) -> bool {
    let t = Tokens::get();
    let width = (ui.available_width() * 0.4).min(260.0);
    let clearance = bottom_clearance.min(ui.available_height() * 0.4);
    let margin = Margin {
        right: if bottom_clearance > 0.0 { t.space_12 } else { t.space_8 } as i8,
        bottom: (t.space_8 + clearance) as i8,
        ..Margin::same(t.space_8 as i8)
    };
    panel
        .exact_size(width)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(t.backdrop).inner_margin(margin))
        .show(ui, |ui| card(ui.ctx(), t.space_8).show(ui, |ui| card_contents(ui, title, f32::INFINITY, closable, add)).inner)
        .inner
}

/// Float a card over the top-left corner of `area`, normally the canvas, without taking any of
/// its space: the canvas keeps its full size and draws underneath. As in PCBcraft Next, the card
/// sits 12 points in from the corner, is at most 260 points or two fifths of the area wide, and
/// its header is the title with a chevron that collapses the card to that header. Open, it
/// sizes to its rows and scrolls once it would pass the area's bottom edge. It sits above the
/// canvas and below popups, so it takes its own clicks and wheel input. Returns the card's
/// rectangle and whether the header was clicked, which should toggle `collapsed`. Inherits
/// the host's enabled state, including when a project dialog lives in another native window.
pub fn named_floating_card(
    ui: &Ui,
    id: egui::Id,
    title: &str,
    area: Rect,
    collapsed: bool,
    header: &str,
    add: impl FnOnce(&mut Ui),
) -> (Rect, bool, bool) {
    let width = (area.width() * 0.4).min(260.0);
    floating_card_body(ui, id, title, area, collapsed, false, width, Some(header), None, add)
}

/// Render a floating card with an explicit host identity, allowing independent native windows.
pub fn floating_card_with_id(ui: &Ui, id: egui::Id, title: &str, area: Rect, collapsed: bool, add: impl FnOnce(&mut Ui)) -> (Rect, bool) {
    floating_card_aligned(ui, id, title, area, collapsed, false, add)
}

/// Minimum area height needed for a floating card's header, frame and edge clearance.
pub(crate) fn floating_card_min_height() -> f32 {
    card_header_height() + 2.0 * FLOATING_GAP
}

/// Minimum area height for a docked card's header and frame. Floating style adds the floating
/// edge clearance to [`card_header_height`]; Compact uses its own tighter inset, no stroke and
/// no edge gap, so a Compact header fits in 34 points.
pub(crate) fn panel_min_height(compact: bool) -> f32 {
    if compact { FLOATING_HEADER + COMPACT_MARGIN.sum().y } else { card_header_height() + 2.0 * FLOATING_GAP }
}

/// Anchor a workspace card to either canvas edge, retaining shared dimensions and collapse behavior.
/// Short areas omit the body, or the entire card when its header cannot fit, without changing
/// the caller's collapse preference. The body scrolls within the available height. Floating
/// style insets the card 12 points from the corner; Compact joins it to the area's edges.
#[allow(clippy::too_many_arguments)]
pub fn floating_card_aligned(
    ui: &Ui,
    id: egui::Id,
    title: &str,
    area: Rect,
    collapsed: bool,
    right: bool,
    add: impl FnOnce(&mut Ui),
) -> (Rect, bool) {
    let width = (area.width() * 0.4).min(260.0);
    floating_card_width(ui, id, title, area, collapsed, right, width, add)
}

/// Anchor a card with an explicit preferred width while keeping its complete frame inside the
/// host. Uses the same collapse, scroll and pointer ownership behavior as other workspace cards.
#[allow(clippy::too_many_arguments)]
pub fn floating_card_width(
    ui: &Ui,
    id: egui::Id,
    title: &str,
    area: Rect,
    collapsed: bool,
    right: bool,
    width: f32,
    add: impl FnOnce(&mut Ui),
) -> (Rect, bool) {
    let (rect, toggle, _) = floating_card_body(ui, id, title, area, collapsed, right, width, None, None, add);
    (rect, toggle)
}

/// Anchor a sized workspace card with a named collapse/expand action in either orientation.
#[allow(clippy::too_many_arguments)]
pub fn named_floating_card_width(
    ui: &Ui,
    id: egui::Id,
    title: &str,
    area: Rect,
    collapsed: bool,
    right: bool,
    width: f32,
    header: &str,
    add: impl FnOnce(&mut Ui),
) -> (Rect, bool, bool) {
    floating_card_body(ui, id, title, area, collapsed, right, width, Some(header), None, add)
}

/// Right-anchored card with a separate options trigger beside the fold control.
pub(crate) fn floating_card_menu(
    ui: &Ui,
    id: egui::Id,
    title: &str,
    area: Rect,
    collapsed: bool,
    mut menu: impl FnMut(&mut Ui),
    add: impl FnOnce(&mut Ui),
) -> (Rect, bool) {
    let width = (area.width() * 0.4).min(260.);
    let (rect, toggle, _) = floating_card_body(ui, id, title, area, collapsed, true, width, None, Some(&mut menu), add);
    (rect, toggle)
}

/// Share the layout and collapse response between ordinary and named floating cards.
#[allow(clippy::too_many_arguments)]
fn floating_card_body(
    ui: &Ui,
    id: egui::Id,
    title: &str,
    area: Rect,
    collapsed: bool,
    right: bool,
    width: f32,
    header: Option<&str>,
    menu: Option<&mut dyn FnMut(&mut Ui)>,
    add: impl FnOnce(&mut Ui),
) -> (Rect, bool, bool) {
    let t = Tokens::get();
    let compact = PanelStyle::compact(ui.ctx());
    let gap = edge_gap(ui.ctx());
    let width = width.min((area.width() - 2.0 * gap).max(1.0));
    if area.height() < panel_min_height(compact) {
        return (Rect::NOTHING, false, false);
    }
    let height = area.height() - 2.0 * gap;
    // These cards are always anchored to an edge, so they follow the published Panel style.
    let frame = panel_frame(ui.ctx(), false);
    let margins = frame.total_margin().sum();
    let body_height = (height - margins.y - FLOATING_HEADER - t.space_8).max(0.0);
    let shown = egui::Area::new(id)
        .enabled(ui.is_enabled())
        .order(egui::Order::Middle)
        .fixed_pos(pos2(if right { area.right() - width - gap } else { area.left() + gap }, area.top() + gap))
        .constrain(false)
        .show(ui.ctx(), |ui| {
            // An area otherwise offers only last frame's size, so rows just unfolded would
            // scroll inside the old card instead of growing it.
            ui.set_max_height(height);
            let card = frame.show(ui, |ui| {
                ui.set_width(width - margins.x);
                ui.spacing_mut().item_spacing.y = t.space_2;
                let (id, mut rect) = ui.allocate_space(vec2(ui.available_width(), FLOATING_HEADER));
                let close = if header.is_some() {
                    let button = Rect::from_min_max(pos2((rect.right() - FLOATING_HEADER).max(rect.left()), rect.top()), rect.max);
                    rect.max.x = button.left();
                    panel_close(ui, title, button)
                } else {
                    false
                };
                if let Some(menu) = menu {
                    let button = Rect::from_min_max(pos2((rect.right() - FLOATING_HEADER).max(rect.left()), rect.top()), rect.max);
                    rect.max.x = button.left();
                    let label = format!("{title} options");
                    let more = solidcraft_ui_kit::quiet_icon_button_at(ui, button, "dots", &label).on_hover_text(&label);
                    crate::automation::publish(ui, &more, format!("button:{label}"));
                    egui::Popup::menu(&more).frame(crate::menu::frame()).align(egui::RectAlign::BOTTOM_END).show(menu);
                }
                let response = card_header(ui, id, rect, title, collapsed);
                if let Some(header) = header {
                    crate::automation::publish(ui, &response, header);
                }
                if !collapsed && body_height > 0.0 {
                    ui.separator();
                    show_beside_scrollbar(
                        ui,
                        ScrollArea::vertical().max_height(body_height).min_scrolled_height(0.0).auto_shrink([false, true]),
                        add,
                    );
                }
                (response.clicked(), close)
            });
            if compact {
                paint_dividers(ui.painter(), card.response.rect, Dividers::edge_card(card.response.rect, area, right));
            }
            card.inner
        });
    (shown.response.rect, shown.inner.0, shown.inner.1)
}

/// A separate target keeps dismissal independent of folding and dragging the title.
fn panel_close(ui: &mut Ui, title: &str, rect: Rect) -> bool {
    let label = format!("Close {title}");
    let response = solidcraft_ui_kit::icon_button_at(ui, rect, "close", &label).on_hover_text(label);
    crate::automation::publish(ui, &response, format!("panel:{title}:close"));
    response.clicked()
}

/// The shared six-dot grip marks the title region that can move a floating or docked card.
pub(super) fn drag_grip(ui: &mut Ui, header: Rect) {
    let bounds = Rect::from_center_size(header.left_center() + vec2(7.0, 0.0), vec2(10.0, 18.0));
    let mut grip = ui.new_child(egui::UiBuilder::new().id_salt("panel_grip").max_rect(bounds));
    grip.set_clip_rect(ui.clip_rect().intersect(header));
    solidcraft_ui_kit::panel_grip(&mut grip);
}

/// A floating card's header: its title on the left and a chevron on the right, one button that
/// collapses or expands the card and is labelled for that.
fn card_header(ui: &mut Ui, id: egui::Id, rect: Rect, title: &str, collapsed: bool) -> Response {
    let t = Tokens::get();
    let response = panel_header_control(ui, id, rect, title, false);
    let action = if collapsed { "Expand" } else { "Collapse" };
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("{action} {title}")));
    ui.ctx().accesskit_node_builder(response.id, |node| node.set_expanded(!collapsed));
    let icon = Rect::from_center_size(rect.right_center() - vec2(10.0, 0.0), vec2(12.0, 12.0));
    if collapsed {
        solidcraft_ui_kit::icons::paint_ink(ui.painter(), icon, "chevron", t.text_dim);
    } else {
        solidcraft_ui_kit::icons::paint_ink_flipped(ui.painter(), icon, "chevron", t.text_dim);
    }
    response.on_hover_text(format!("{action} {title}"))
}

/// Plain panel titles have no hover fill or tooltip of their own. The caller supplies one
/// action tooltip when needed; keyboard focus remains visible without adding a selection fill.
/// Movable cards reuse the compact catalog's grip spacing and shared focus/grip primitives.
pub(super) fn panel_header_control(ui: &mut Ui, id: egui::Id, rect: Rect, title: &str, drag: bool) -> Response {
    let sense = if !ui.is_enabled() {
        Sense::hover()
    } else if drag {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), title));
    let t = Tokens::get();
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    if response.has_focus() {
        painter.add(solidcraft_ui_kit::native_button_focus(ui, &response, rect.shrink(t.space_2)));
    }
    if drag {
        drag_grip(ui, rect);
    }
    let left = (rect.left() + if drag { 18.0 } else { t.space_4 }).min(rect.right());
    let right = if drag { rect.right() } else { (rect.right() - t.space_24).max(left) };
    let label = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
    let font = if drag { fonts::interface_heading(ui, t.font_body) } else { FontId::proportional(t.font_label) };
    painter.with_clip_rect(painter.clip_rect().intersect(label)).text(
        label.left_center(),
        Align2::LEFT_CENTER,
        title,
        font,
        if ui.is_enabled() { t.text } else { t.text_dim },
    );
    response.on_hover_cursor(if drag { egui::CursorIcon::Grab } else { egui::CursorIcon::PointingHand })
}

/// A card's header, with its title and optional named Close button, over a body that scrolls
/// beyond `max_body_height`. Returns whether Close was clicked; persistent cards return false.
fn card_contents(ui: &mut Ui, title: &str, max_body_height: f32, closable: bool, add: impl FnOnce(&mut Ui)) -> bool {
    let t = Tokens::get();
    ui.set_width(ui.available_width());
    let header_size = vec2(ui.available_width(), t.control_height);
    let close = ui
        .allocate_ui_with_layout(header_size, Layout::right_to_left(Align::Center), |ui| {
            // Named after the card, so a screen reader can tell several cards apart.
            let close = closable && {
                let close = crate::controls::small_button(ui, "Close");
                close.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Close {title}")));
                close.clicked()
            };
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(RichText::new(title).font(FontId::proportional(t.font_label))).truncate()).on_hover_text(title);
            });
            close
        })
        .inner;
    ui.separator();
    show_beside_scrollbar(ui, ScrollArea::vertical().max_height(max_body_height).auto_shrink([false, true]), add);
    close
}

/// Shared bordered surface for the ribbon, workspace tile and inspector. It follows the published
/// Panel style: a rounded shadowed card when Floating, the toolkit's square joined card when
/// Compact. Compact drops the toolkit's all-round stroke and negative outer margin; the caller
/// paints single dividers where the surface meets the canvas or its neighbour.
fn card(ctx: &egui::Context, inset: f32) -> Frame {
    let frame = solidcraft_ui_kit::Container::new(ctx, solidcraft_ui_kit::Surface::Chrome)
        .frame(ctx, Tokens::get().panel, solidcraft_ui_kit::frame::Side::Left)
        .inner_margin(Margin::same(inset as i8));
    if PanelStyle::compact(ctx) { frame.stroke(Stroke::NONE).outer_margin(0) } else { frame }
}

/// Draw a workspace's icon, `size` points square, in the theme's icon colour roles. Planned
/// workspaces (`available` false) keep their colours at about a third of their strength, as
/// PCBcraft Next fades them. Layout and Library use registered toolkit masters. The other
/// workspace glyphs use the same 64-unit coordinate system.
pub(crate) fn paint_workspace_glyph(p: &egui::Painter, icon: WorkspaceIcon, center: Pos2, size: f32, t: Tokens, available: bool) {
    let fade = |color: Color32| if available { color } else { color.gamma_multiply(0.35) };
    let [ink, face_1, face_2, face_3, active_1, active_2, active_3] =
        [t.icon_ink, t.icon_face_1, t.icon_face_2, t.icon_face_3, t.icon_active_1, t.icon_active_2, t.icon_active_3].map(fade);
    let scale = size / 64.0;
    let at = |x: f32, y: f32| center + vec2(x - 32.0, y - 32.0) * scale;
    let rect = |x1, y1, x2, y2| Rect::from_min_max(at(x1, y1), at(x2, y2));
    let stroke = |width: f32, color| Stroke::new(width * scale, color);
    let line = |points: &[(f32, f32)], stroke: Stroke| p.add(Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
    match icon {
        WorkspaceIcon::Library | WorkspaceIcon::Layout => {
            let name = if matches!(icon, WorkspaceIcon::Layout) { "ws_electronics" } else { "library" };
            solidcraft_ui_kit::icons::paint_icon(p, Rect::from_center_size(center, vec2(size, size)), name, if available { 1.0 } else { 0.35 });
        }
        WorkspaceIcon::Schematic => {
            let outline = stroke(2.55, ink);
            let accent = stroke(3.0, active_2);
            p.rect(rect(10.0, 6.0, 54.0, 58.0), 2, face_1, outline, egui::StrokeKind::Middle);
            p.rect(rect(17.0, 14.0, 36.0, 30.0), 0, face_2, outline, egui::StrokeKind::Middle);
            p.rect(rect(33.0, 46.0, 48.0, 53.0), 1, active_1, stroke(2.2, ink), egui::StrokeKind::Middle);
            line(&[(17.0, 38.0), (36.0, 38.0)], accent);
            line(&[(17.0, 35.0), (17.0, 41.0)], accent);
            line(&[(36.0, 35.0), (36.0, 41.0)], accent);
            line(&[(44.0, 14.0), (44.0, 30.0)], accent);
        }
        WorkspaceIcon::Factory => paint_factory(p, center, size, ink, active_2),
        WorkspaceIcon::Render => {
            // Shaded faces stacked toward the light, inside the sphere's outline.
            p.circle_filled(at(28.0, 38.0), 21.0 * scale, face_3);
            p.circle_filled(at(25.5, 35.0), 17.5 * scale, face_2);
            p.circle_filled(at(22.5, 31.5), 12.0 * scale, face_1);
            p.circle_filled(at(19.0, 27.0), 4.0 * scale, active_2);
            p.circle_stroke(at(28.0, 38.0), 21.0 * scale, stroke(2.55, ink));
            let spark = [(50.0, 5.0), (52.8, 11.2), (59.0, 14.0), (52.8, 16.8), (50.0, 23.0), (47.2, 16.8), (41.0, 14.0), (47.2, 11.2)];
            for pair in spark.windows(2).chain(std::iter::once(&[spark[7], spark[0]][..])) {
                if let [(x1, y1), (x2, y2)] = pair {
                    p.add(Shape::convex_polygon(vec![at(50.0, 14.0), at(*x1, *y1), at(*x2, *y2)], active_3, Stroke::NONE));
                }
            }
        }
        WorkspaceIcon::Simulate => {
            line(&[(9.0, 9.0), (9.0, 55.0), (57.0, 55.0)], stroke(3.0, face_3));
            // Two cubic arcs through the axis line, then a short rise.
            let cubic = |a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)| {
                (0..=12).map(move |k| {
                    let u = k as f32 / 12.0;
                    let v = 1.0 - u;
                    let mix = |a: f32, b: f32, c: f32, d: f32| v * v * v * a + 3.0 * v * v * u * b + 3.0 * v * u * u * c + u * u * u * d;
                    (mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1))
                })
            };
            let mut wave: Vec<(f32, f32)> = cubic((12.0, 34.0), (18.0, 6.0), (24.0, 6.0), (30.0, 34.0)).collect();
            wave.extend(cubic((30.0, 34.0), (36.0, 62.0), (42.0, 62.0), (48.0, 34.0)).skip(1));
            wave.push((54.0, 16.0));
            line(&wave, stroke(4.0, active_3));
        }
    }
}

/// Draw a ribbon glyph in the theme's icon palette, faded when the action is unavailable.
/// Generic commands draw the pinned shared master through the toolkit's renderer; EDA commands
/// with a registered SVG master use the embedded loader with PCBcraft's icon roles. The other
/// glyphs keep their native painter: line art in `icon_line`, accents in `icon_active_3`.
pub(crate) fn paint_icon(p: &egui::Painter, icon: ToolIcon, center: Pos2, size: f32, t: Tokens, enabled: bool) {
    let opacity = if enabled { 1.0 } else { crate::ribbon_icons::DISABLED_OPACITY };
    if let Some(name) = crate::ribbon_icons::shared_master(icon) {
        solidcraft_ui_kit::icons::paint_icon(p, Rect::from_center_size(center, vec2(size, size)), name, opacity);
        return;
    }
    if crate::ribbon_icons::paint(p, icon, center, size, t, enabled) {
        return;
    }
    let fade = |color: Color32| color.gamma_multiply(opacity);
    let (ink, accent) = (fade(t.icon_line), fade(t.icon_active_3));
    let at = |x: f32, y: f32| center + vec2(x - 32.0, y - 32.0) * (size / 64.0);
    let stroke = |width: f32, color| Stroke::new(width * size / 64.0, color);
    let line = |points: &[(f32, f32)], stroke: Stroke| p.add(Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
    match icon {
        ToolIcon::LibraryFolder(action) => {
            solidcraft_ui_kit::icons::paint_icon(p, Rect::from_center_size(center, vec2(size, size)), "folder", opacity);
            let center = at(47.0, 47.0);
            let radius = size * 0.16;
            p.circle_filled(center, radius * 1.3, t.panel);
            let mark = Stroke::new(size * 0.065, accent);
            p.line_segment([center - vec2(radius, 0.0), center + vec2(radius, 0.0)], mark);
            match action {
                LibraryFolderAction::Add => {
                    p.line_segment([center - vec2(0.0, radius), center + vec2(0.0, radius)], mark);
                }
                LibraryFolderAction::Relocate => {
                    p.line_segment([center + vec2(radius * 0.3, -radius * 0.7), center + vec2(radius, 0.0)], mark);
                    p.line_segment([center + vec2(radius * 0.3, radius * 0.7), center + vec2(radius, 0.0)], mark);
                }
                LibraryFolderAction::Remove => {}
            }
        }
        ToolIcon::LibraryRefresh => {
            let points: Vec<_> = (0..=24)
                .map(|i| {
                    let angle = (45.0 + i as f32 * 270.0 / 24.0).to_radians();
                    at(32.0 + 21.0 * angle.cos(), 32.0 + 21.0 * angle.sin())
                })
                .collect();
            p.add(Shape::line(points, stroke(4.25, ink)));
            line(&[(39.0, 14.0), (47.0, 17.0), (48.0, 8.0)], stroke(4.25, ink));
        }
        ToolIcon::NoConnect => {
            line(&[(10., 32.), (42., 32.)], stroke(4., ink));
            line(&[(30., 20.), (54., 44.)], stroke(4., ink));
            line(&[(30., 44.), (54., 20.)], stroke(4., ink));
        }
        ToolIcon::Ground => {
            line(&[(32., 10.), (32., 29.)], stroke(3., ink));
            for (y, width) in [(29., 18.), (39., 12.), (49., 6.)] {
                line(&[(32. - width, y), (32. + width, y)], stroke(3., ink));
            }
        }
        ToolIcon::Pin => {
            line(&[(12.0, 32.0), (46.0, 32.0)], stroke(4.0, ink));
            p.circle_stroke(at(12.0, 32.0), 5.0 * size / 64.0, stroke(3.0, accent));
            line(&[(46.0, 18.0), (46.0, 46.0)], stroke(4.0, accent));
        }
        ToolIcon::Pad => {
            p.rect_filled(Rect::from_min_max(at(15.0, 10.0), at(49.0, 54.0)), size / 10.0, accent);
            p.circle(at(32.0, 32.0), 7.0 * size / 64.0, t.panel, stroke(3.0, ink));
        }
        ToolIcon::Sheet | ToolIcon::HierarchicalLabel | ToolIcon::Symbol | ToolIcon::Wire => {}
        // Schematic and EDA glyphs that `ribbon_icons::paint` draws above in the theme palette.
        ToolIcon::Subsheet
        | ToolIcon::Power
        | ToolIcon::Text
        | ToolIcon::Bus
        | ToolIcon::NetLabel
        | ToolIcon::Move
        | ToolIcon::Rotate
        | ToolIcon::Mirror
        | ToolIcon::MirrorVertical
        | ToolIcon::Rules
        | ToolIcon::Erc
        | ToolIcon::Annotate
        | ToolIcon::Bom
        | ToolIcon::Sync => {}
        // The toolkit paints these registered masters above.
        ToolIcon::Shared(_)
        | ToolIcon::Track
        | ToolIcon::Via
        | ToolIcon::Select
        | ToolIcon::Line
        | ToolIcon::Rectangle
        | ToolIcon::Circle
        | ToolIcon::Chamfer
        | ToolIcon::Fillet
        | ToolIcon::Delete
        | ToolIcon::Fit
        | ToolIcon::ZoomIn
        | ToolIcon::ZoomOut
        | ToolIcon::ZoomSelection
        | ToolIcon::Grid
        | ToolIcon::Settings
        | ToolIcon::Browser
        | ToolIcon::EditorWindow
        | ToolIcon::Measure
        | ToolIcon::Align
        | ToolIcon::Outputs => {}
        ToolIcon::Slice => {
            line(&[(8.0, 32.0), (56.0, 32.0)], stroke(4.0, ink));
            line(&[(32.0, 10.0), (32.0, 24.0)], stroke(4.0, accent));
            line(&[(32.0, 40.0), (32.0, 54.0)], stroke(4.0, accent));
            p.circle_filled(at(32.0, 32.0), 5.0 * size / 64.0, accent);
        }
        ToolIcon::Break => {
            line(&[(8.0, 32.0), (24.0, 32.0)], stroke(4.0, ink));
            line(&[(40.0, 32.0), (56.0, 32.0)], stroke(4.0, ink));
            line(&[(36.0, 12.0), (27.0, 27.0), (37.0, 37.0), (28.0, 52.0)], stroke(3.5, accent));
        }
        ToolIcon::Heal => {
            line(&[(8.0, 44.0), (24.0, 44.0), (24.0, 20.0), (56.0, 20.0)], stroke(4.0, ink));
            line(&[(35.0, 42.0), (43.0, 50.0), (58.0, 32.0)], stroke(4.0, accent));
        }
        ToolIcon::Nets => {
            for y in [17.0, 32.0, 47.0] {
                p.circle_filled(at(13.0, y), 4.0 * size / 64.0, accent);
                line(&[(25.0, y), (54.0, y)], stroke(4.0, ink));
            }
        }
        ToolIcon::SplitView => {
            line(&[(8.0, 12.0), (56.0, 12.0), (56.0, 52.0), (8.0, 52.0), (8.0, 12.0)], stroke(4.0, ink));
            line(&[(32.0, 12.0), (32.0, 52.0)], stroke(4.0, accent));
        }
        ToolIcon::Footprint => {
            line(&[(18.0, 18.0), (46.0, 18.0), (46.0, 46.0), (18.0, 46.0), (18.0, 18.0)], stroke(4.0, ink));
            for offset in [24.0, 32.0, 40.0] {
                line(&[(8.0, offset), (16.0, offset)], stroke(3.5, accent));
                line(&[(48.0, offset), (56.0, offset)], stroke(3.5, accent));
                line(&[(offset, 8.0), (offset, 16.0)], stroke(3.5, accent));
                line(&[(offset, 48.0), (offset, 56.0)], stroke(3.5, accent));
            }
        }
        ToolIcon::Zone => {
            line(&[(10.0, 14.0), (44.0, 14.0), (54.0, 26.0), (54.0, 52.0), (10.0, 52.0), (10.0, 14.0)], stroke(4.0, ink));
            for x in [18.0, 28.0, 38.0] {
                line(&[(x, 46.0), (x + 12.0, 22.0)], stroke(3.0, accent));
            }
        }
        ToolIcon::Pair => {
            line(&[(8.0, 42.0), (24.0, 42.0), (40.0, 26.0), (56.0, 26.0)], stroke(4.0, ink));
            line(&[(8.0, 52.0), (28.0, 52.0), (44.0, 36.0), (56.0, 36.0)], stroke(4.0, accent));
        }
        ToolIcon::TrackGroup => {
            for (lane, ink) in [(0.0, ink), (10.0, accent), (20.0, ink)] {
                line(
                    &[(8.0, 34.0 + lane), (20.0 + lane * 0.4, 34.0 + lane), (36.0 + lane * 0.4, 18.0 + lane), (56.0, 18.0 + lane)],
                    stroke(4.0, ink),
                );
            }
        }
        ToolIcon::Tune => {
            // Straight leads in ink and the meander between them in the accent, as Pair and
            // Track group mark their second track, centred on the glyph's middle.
            line(&[(6.0, 42.0), (14.0, 42.0)], stroke(4.0, ink));
            line(&[(50.0, 42.0), (58.0, 42.0)], stroke(4.0, ink));
            line(
                &[(14.0, 42.0), (14.0, 22.0), (23.0, 22.0), (23.0, 42.0), (32.0, 42.0), (32.0, 22.0), (41.0, 22.0), (41.0, 42.0), (50.0, 42.0)],
                stroke(4.0, accent),
            );
        }
        ToolIcon::Drc => {
            line(&[(10.0, 10.0), (54.0, 10.0), (54.0, 54.0), (10.0, 54.0), (10.0, 10.0)], stroke(4.0, ink));
            line(&[(20.0, 32.0), (29.0, 42.0), (46.0, 22.0)], stroke(5.0, accent));
        }
        ToolIcon::FlipView => {
            line(&[(32.0, 6.0), (32.0, 58.0)], stroke(3.0, ink));
            line(&[(26.0, 16.0), (8.0, 46.0), (26.0, 46.0), (26.0, 16.0)], stroke(4.0, ink));
            line(&[(38.0, 16.0), (56.0, 46.0), (38.0, 46.0), (38.0, 16.0)], stroke(4.0, accent));
        }
        ToolIcon::Factory => paint_factory(p, center, size, ink, accent),
        ToolIcon::Refill => {
            line(&[(10.0, 14.0), (44.0, 14.0), (54.0, 26.0), (54.0, 52.0), (10.0, 52.0), (10.0, 14.0)], stroke(4.0, ink));
            p.rect_filled(Rect::from_min_max(at(18.0, 22.0), at(46.0, 44.0)), (size / 32.0) as u8, accent);
        }
    }
}

/// Paint an original factory glyph with a sawtooth roof, chimney and rising smoke.
fn paint_factory(p: &egui::Painter, center: Pos2, size: f32, ink: Color32, accent: Color32) {
    let scale = size / 64.0;
    let at = |x: f32, y: f32| center + vec2(x - 32.0, y - 32.0) * scale;
    let line = |points: &[(f32, f32)], color| {
        p.add(Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), Stroke::new(3.0 * scale, color)));
    };
    line(
        &[
            (7.0, 56.0),
            (7.0, 36.0),
            (22.0, 27.0),
            (22.0, 36.0),
            (38.0, 27.0),
            (38.0, 36.0),
            (44.0, 36.0),
            (46.0, 19.0),
            (54.0, 19.0),
            (57.0, 36.0),
            (57.0, 56.0),
            (7.0, 56.0),
        ],
        ink,
    );
    for x in [14.0, 26.0, 38.0] {
        p.rect_filled(Rect::from_min_max(at(x, 42.0), at(x + 6.0, 48.0)), 1, accent);
    }
    line(&[(50.0, 13.0), (46.0, 10.0), (46.0, 7.0), (54.0, 4.0)], accent);
}

/// Show the retained license texts for the embedded toolbar artwork inside About.
pub fn ribbon_licenses(ui: &mut Ui) {
    ui.collapsing("Toolbar licenses", |ui| {
        ScrollArea::vertical().id_salt("ribbon_licenses").max_height(Tokens::get().control_height * 8.0).show(ui, |ui| {
            ui.label(crate::ribbon_icons::NOTICES);
        });
    });
}

#[cfg(test)]
mod ribbon_tests {
    use super::*;

    /// The selected ribbon tab stands out under PCBcraft's Dark and Light and every built-in theme,
    /// 1-bit included, where its fill is the ribbon's own white: its label is semibold where the
    /// others are regular, its ink reads on its fill, and selecting it does not change its width.
    #[test]
    fn selected_ribbon_tab_stands_out_under_every_built_in_theme() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let builtin = crate::theme::theme_files::builtin();
        assert!(builtin.iter().any(|theme| theme.id == "1-bit"), "1-bit is built in");
        let plain = [("Dark", true, None), ("Light", false, None)];
        let themes = plain.into_iter().chain(builtin.iter().map(|theme| (theme.id.as_str(), theme.base.is_dark(), Some(theme))));
        for (id, dark, theme) in themes {
            crate::theme::apply_theme(&ctx, dark, theme);
            let mut tabs = Vec::new();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for selected in [true, false] {
                            tabs.push(ribbon_tab(ui, "Layout", selected, true).rect);
                        }
                    });
                });
            });
            output.textures_delta.clear();
            assert_eq!(tabs[0].size(), tabs[1].size(), "{id}: selecting a tab keeps its width");
            let fill_of = |tab: Rect| {
                output.shapes.iter().find_map(|clipped| match &clipped.shape {
                    Shape::Rect(rect) if rect.rect == tab => Some(rect.fill),
                    _ => None,
                })
            };
            let label_of = |tab: Rect| {
                output.shapes.iter().find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if tab.contains(text.pos) => {
                        let format = &text.galley.job.sections[0].format;
                        Some((format.font_id.clone(), format.color))
                    }
                    _ => None,
                })
            };
            let (font, ink) = label_of(tabs[0]).expect("the selected tab has a label");
            let (idle_font, _) = label_of(tabs[1]).expect("the other tab has a label");
            let size = Tokens::get().font_body;
            assert_eq!(font, fonts::semibold(size), "{id}: the selected label is semibold");
            assert_eq!(idle_font, FontId::proportional(size), "{id}: other labels stay regular");
            let fill = fill_of(tabs[0]).expect("the selected tab has a fill");
            assert!(solidcraft_theme::contrast_ratio(ink, fill) >= 4.5, "{id}: selected label {ink:?} on {fill:?}");
        }
        crate::theme::apply(&ctx, false);
    }

    /// Extra window width must not expand the Board command group. Its tool pair and caption
    /// stay centered in their compact allocation beside the preceding command groups.
    #[test]
    fn two_button_group_stays_compact_with_extra_room() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let mut output =
            ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 200.))), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let tools: Vec<_> = ["Update PCB", "Setup"]
                            .into_iter()
                            .map(|label| RibbonTool {
                                icon: ToolIcon::Fit,
                                label,
                                description: label,
                                shortcut: "",
                                enabled: true,
                                active: false,
                                menu_check: None,
                            })
                            .collect();
                        let response = ui.scope(|ui| ribbon_group(ui, "Board", &tools)).response;
                        let first = solidcraft_ui_registry::rect_of("pcbcraft:ribbon:button_rect:Board:Update PCB")
                            .unwrap_or_else(|| panic!("{:?}", solidcraft_ui_registry::rects("pcbcraft:ribbon:")));
                        let second = solidcraft_ui_registry::rect_of("pcbcraft:ribbon:button_rect:Board:Setup").unwrap();
                        let caption = solidcraft_ui_registry::rect_of("pcbcraft:ribbon:section_target:Board").unwrap();
                        let buttons = first.union(second);
                        assert!(response.rect.width() <= buttons.width() + 20., "extra viewport space must not expand the group");
                        assert!((buttons.center().x - response.rect.center().x).abs() <= 1.0);
                        assert!((buttons.center().x - caption.center().x).abs() <= 1.0);
                        // The toolkit measures each button from its label, at one shared height.
                        assert_eq!(first.height(), second.height());
                    });
                });
            });
        output.textures_delta.clear();
    }

    /// The toolkit's fitting reserve belongs outside the visible group. A single button
    /// and its caption must be centered in the host allocation, even for a long caption.
    #[test]
    fn single_button_groups_are_centered_in_their_allocated_space() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (title, label) in [("PCB", "Update PCB"), ("Navigate", "Fit"), ("Selected definition", "Edit copy")] {
                        let tools = [RibbonTool {
                            icon: ToolIcon::Fit,
                            label,
                            description: label,
                            shortcut: "",
                            enabled: true,
                            active: false,
                            menu_check: None,
                        }];
                        let response = ui.scope(|ui| ribbon_group(ui, title, &tools)).response;
                        let button = solidcraft_ui_registry::rect_of(&format!("pcbcraft:ribbon:button_rect:{title}:{label}"))
                            .unwrap_or_else(|| panic!("{:?}", solidcraft_ui_registry::rects("pcbcraft:ribbon:")));
                        let caption = solidcraft_ui_registry::rect_of(&format!("pcbcraft:ribbon:section_target:{title}")).unwrap();
                        assert!((button.center().x - response.rect.center().x).abs() <= 1.0, "{title}: {button:?}, {:?}", response.rect);
                        assert!((button.center().x - caption.center().x).abs() <= 1.0, "{title}");
                    }
                });
            });
        });
        output.textures_delta.clear();
    }

    /// Panel style reaches the toolkit's own layout value, so edge-anchored and ribbon cards use
    /// the joined compact container (square, unshadowed) while canvas-floating cards keep theirs.
    #[test]
    fn panel_style_selects_the_toolkits_joined_container() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        assert_eq!(PanelStyle::current(&ctx), PanelStyle::Floating);
        let floating = (panel_frame(&ctx, false), card(&ctx, 4.0));
        assert!(floating.0.corner_radius.nw > 0 && floating.0.shadow.blur > 0, "a floating-style docked card is rounded and shadowed");
        assert!(floating.1.corner_radius.nw > 0, "a floating-style ribbon card is rounded");
        assert!((edge_gap(&ctx) - FLOATING_GAP).abs() < f32::EPSILON);

        PanelStyle::Compact.publish(&ctx);
        assert_eq!(LayoutMode::current(&ctx), LayoutMode::Docked, "the toolkit's containers must see the Compact style");
        assert_eq!(PanelStyle::current(&ctx), PanelStyle::Compact);
        for frame in [panel_frame(&ctx, false), card(&ctx, 4.0)] {
            assert_eq!(frame.corner_radius, egui::CornerRadius::ZERO, "compact cards join their edges");
            assert_eq!(frame.shadow.blur, 0, "compact cards drop the floating shadow");
            assert_eq!(frame.stroke, Stroke::NONE, "compact cards draw single dividers instead of an all-round outline");
            assert_eq!(frame.outer_margin, Margin::ZERO);
        }
        assert_eq!(panel_frame(&ctx, true), floating.0.clone(), "cards placed over the canvas stay floating");
        assert_eq!(edge_gap(&ctx), 0.0);

        PanelStyle::Floating.publish(&ctx);
        assert_eq!(panel_frame(&ctx, false), floating.0);
    }

    /// A Compact card's 34-point header (24-point title plus its 10-point inset) still shows in a
    /// 40-point area, where the Floating card, which needs its edge gaps, is omitted.
    #[test]
    fn compact_card_header_fits_a_short_area() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let area = Rect::from_min_size(pos2(0.0, 100.0), vec2(400.0, 40.0));
        for (style, shown) in [(PanelStyle::Compact, true), (PanelStyle::Floating, false)] {
            let mut rect = Rect::NOTHING;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                style.publish(ui.ctx());
                rect = floating_card_width(ui, egui::Id::unique("short card"), "Card", area, false, true, 200.0, |ui| {
                    ui.label("body");
                })
                .0;
            });
            output.textures_delta.clear();
            assert_eq!(rect.is_positive(), shown, "{style:?}: {rect:?}");
            if shown {
                assert!(rect.height() <= area.height() + 0.5 && rect.top() >= area.top(), "{style:?}: {rect:?}");
            }
        }
        assert!((panel_min_height(true) - 34.0).abs() < f32::EPSILON);
        assert!((panel_min_height(false) - (card_header_height() + 2.0 * FLOATING_GAP)).abs() < f32::EPSILON);
    }

    /// Named menu items keep their visible labels independent of their automation identities,
    /// so entries sharing a label with a built-in action or with each other publish distinct handles.
    #[test]
    fn named_menu_items_publish_distinct_handles_for_duplicate_labels() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let setup = RibbonTool {
            icon: ToolIcon::Outputs,
            label: "Output Setup",
            description: "Configure fabrication outputs",
            shortcut: "",
            enabled: true,
            active: false,
            menu_check: None,
        };
        let recipe = RibbonTool {
            icon: ToolIcon::Outputs,
            label: "Output Setup",
            description: "Generate output recipe Output Setup",
            shortcut: "",
            enabled: true,
            active: false,
            menu_check: None,
        };
        let draw = |events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0))),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    crate::automation::begin(ui.ctx(), true);
                    egui::CentralPanel::default().show(ui, |ui| {
                        ribbon_group_with_named_menu(ui, "Fabrication", &[setup], &[("recipe:first", recipe), ("recipe:second", recipe)]);
                    });
                },
            );
            output.textures_delta.clear();
        };
        draw(Vec::new());
        let trigger =
            crate::automation::targets(&ctx).into_iter().find(|target| target.name == "toolbar:Fabrication:menu").expect("menu trigger handle");
        let pos = trigger.rect.center();
        draw(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
        ]);
        draw(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
        ]);
        draw(Vec::new());
        let targets = crate::automation::targets(&ctx);
        for expected in ["toolbar:Fabrication:menu:Output Setup", "toolbar:Fabrication:menu:recipe:first", "toolbar:Fabrication:menu:recipe:second"] {
            let count = targets.iter().filter(|target| target.name == expected).count();
            assert_eq!(count, 1, "{expected} should publish exactly once: {targets:?}");
        }
    }
}

#[cfg(test)]
mod heading_tests {
    use super::*;

    /// Paint a canvas heading and return the filled rectangles and text bounds it produced.
    fn heading_shapes(backing: Option<Color32>) -> (Vec<(Rect, Color32)>, Vec<Rect>) {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 400.));
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let painter = ui.ctx().layer_painter(egui::LayerId::background());
            canvas_heading(&painter, screen, Rect::NOTHING, Rect::NOTHING, "Untitled › Main", "1 / 2", [Color32::WHITE; 2], backing);
        });
        output.textures_delta.clear();
        let (mut fills, mut texts) = (Vec::new(), Vec::new());
        for clipped in output.shapes {
            match clipped.shape {
                Shape::Rect(rect) => fills.push((rect.rect, rect.fill)),
                Shape::Text(text) => texts.push(text.visual_bounding_rect()),
                _ => {}
            }
        }
        (fills, texts)
    }

    /// With a backing colour the path and the count each sit on their own patch of it, so grid
    /// marks painted earlier cannot run through the text; without one, nothing is filled.
    #[test]
    fn heading_text_sits_on_its_backing() {
        let backing = Color32::from_rgb(12, 34, 56);
        let (fills, texts) = heading_shapes(Some(backing));
        assert_eq!(texts.len(), 2, "the path and the count");
        assert_eq!(fills.len(), 2);
        for text in &texts {
            assert!(fills.iter().any(|(rect, fill)| *fill == backing && rect.contains_rect(*text)), "{text:?} in {fills:?}");
        }
        let (fills, texts) = heading_shapes(None);
        assert_eq!((fills.len(), texts.len()), (0, 2));
    }

    /// Paint a heading on a canvas `slack` points wider than its title and count laid end to
    /// end, and return whether the title was cut short.
    fn title_is_elided(count: &str, slack: f32) -> bool {
        const TITLE: &str = "Untitled › Main";
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let t = Tokens::get();
        let mut texts = 0.0;
        let mut measure = ctx.run_ui(egui::RawInput::default(), |ui| {
            let width = |text: &str, size: f32| ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(size), Color32::WHITE).size().x;
            texts = width(TITLE, t.font_button + 1.0) + width(count, t.font_body);
        });
        measure.textures_delta.clear();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(texts + 2.0 * FLOATING_GAP + slack, 400.));
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let painter = ui.ctx().layer_painter(egui::LayerId::background());
            canvas_heading(&painter, screen, Rect::NOTHING, Rect::NOTHING, TITLE, count, [Color32::WHITE; 2], None);
        });
        output.textures_delta.clear();
        output.shapes.iter().any(|clipped| matches!(&clipped.shape, Shape::Text(text) if text.galley.elided))
    }

    /// The gap before the count is held only when there is a count: a heading without one gives
    /// its whole width to the title, and a heading with one still keeps the two apart.
    #[test]
    fn heading_without_a_count_gives_the_gap_to_the_title() {
        let slack = Tokens::get().space_24 / 2.0;
        assert!(!title_is_elided("", slack), "the title fits once no gap is held for an empty count");
        assert!(title_is_elided("1 / 2", slack), "the gap before a count stays");
    }
}

#[cfg(test)]
mod browser_row_tests {
    use super::*;

    /// A selected Browser row is marked by a tint or bar in a colour other than the card's, not
    /// by its label's weight alone, under Light, Dark and both 1-bit themes.
    #[test]
    fn selected_browser_rows_are_marked_in_every_theme() {
        let ctx = egui::Context::default();
        crate::theme::install_themes();
        crate::install(&ctx);
        for (theme, dark) in [(None, false), (None, true), (Some("1-bit"), false), (Some("1-bit-dark"), true)] {
            let file = theme.map(|id| crate::theme::theme_files::find(id, &[]).expect("built-in theme"));
            crate::theme::apply_theme(&ctx, file.map_or(dark, |file| file.base.is_dark()), file);
            let mut rows = [Rect::NOTHING; 2];
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                for (index, selected) in [false, true].into_iter().enumerate() {
                    let row = TreeRow { depth: 1, fold: None, icon: None, label: "Main", accessibility_label: None, tip: "", selected };
                    rows[index] = browser_row(ui, ui.make_persistent_id(("row", index)), &row, None).response.rect;
                }
            });
            output.textures_delta.clear();
            // Fills, bars and tints that differ from the card behind the row.
            let panel = solidcraft_theme::Tokens::get().panel;
            let marks = |row: Rect| {
                output
                    .shapes
                    .iter()
                    .filter(|shape| matches!(&shape.shape, Shape::Rect(rect) if row.contains_rect(rect.rect) && rect.fill != Color32::TRANSPARENT && rect.fill != panel))
                    .count()
            };
            assert_eq!(marks(rows[0]), 0, "{theme:?} dark={dark}: an unselected row is unmarked");
            assert!(marks(rows[1]) > 0, "{theme:?} dark={dark}: the selected row is shown only by its label");
        }
        crate::theme::apply(&ctx, true);
    }

    /// A named click aims at a handle's centre, so a folding row's handle must not reach over
    /// its disclosure: otherwise a deep row in a narrow Browser folds instead of activating.
    /// Clicking each handle's centre activates the row or folds it, never both.
    #[test]
    fn browser_row_handles_leave_the_disclosure_to_its_own_handle() {
        let ctx = egui::Context::default();
        crate::install(&ctx);
        let draw = |ctx: &egui::Context, events: Vec<egui::Event>| {
            crate::automation::begin(ctx, true);
            let mut result = (false, false);
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ui.set_max_width(120.0);
                let row = TreeRow { depth: 4, fold: Some(true), icon: None, label: "Pins", accessibility_label: None, tip: "", selected: false };
                let out = browser_row(ui, ui.make_persistent_id("row"), &row, Some("browser:sheet:pins".into()));
                result = (out.clicked, out.fold);
            })
            .textures_delta
            .clear();
            (crate::automation::targets(ctx), result)
        };
        draw(&ctx, Vec::new());
        let (targets, _) = draw(&ctx, Vec::new());
        let rect = |name: &str| targets.iter().find(|target| target.name == name).map(|target| target.rect).unwrap_or_else(|| panic!("no {name}"));
        let (row, fold) = (rect("browser:sheet:pins"), rect("browser:sheet:pins:fold"));
        assert!(!fold.contains(row.center()), "the row's click point {:?} lands on its disclosure {fold:?}", row.center());
        assert!(row.min.x >= fold.max.x, "the row handle {row:?} overlaps its disclosure {fold:?}");
        let click = |pos: Pos2| {
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            draw(&ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
            draw(&ctx, vec![button(false)]).1
        };
        assert_eq!(click(row.center()), (true, false), "a named row click must activate the row");
        assert_eq!(click(fold.center()), (false, true), "a named fold click must only fold");
    }

    /// Keyboard focus on a Browser row or its disclosure is drawn as an outline spanning the
    /// focused target, since the toolkit row paints no focus of its own; unfocused, it has none.
    #[test]
    fn focused_browser_rows_and_disclosures_show_an_outline() {
        for disclosure in [false, true] {
            let ctx = egui::Context::default();
            crate::install(&ctx);
            let draw = |ctx: &egui::Context| {
                let mut target = (egui::Id::NULL, Rect::NOTHING);
                let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let row = TreeRow { depth: 1, fold: Some(true), icon: None, label: "Main", accessibility_label: None, tip: "", selected: false };
                    let id = ui.make_persistent_id("row");
                    let response = browser_row(ui, id, &row, None).response;
                    target = if disclosure {
                        (id.with("fold"), ui.ctx().read_response(id.with("fold")).map_or(Rect::NOTHING, |fold| fold.rect))
                    } else {
                        (response.id, response.rect)
                    };
                });
                (output, target)
            };
            let outlined = |output: &egui::FullOutput, target: Rect| {
                output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, Shape::Rect(rect) if target.contains_rect(rect.rect) && rect.rect.width() >= target.width() - 4.0 && rect.stroke.width > 0.0 && rect.stroke.color != Color32::TRANSPARENT)
                })
            };
            // The second pass has the disclosure's rectangle from the first.
            draw(&ctx).0.textures_delta.clear();
            let (mut output, target) = draw(&ctx);
            output.textures_delta.clear();
            assert!(!outlined(&output, target.1), "disclosure={disclosure}: an unfocused target is outlined");
            ctx.memory_mut(|memory| memory.request_focus(target.0));
            draw(&ctx).0.textures_delta.clear();
            let (mut output, target) = draw(&ctx);
            output.textures_delta.clear();
            assert!(outlined(&output, target.1), "disclosure={disclosure}: focus has no outline in {:?}", target.1);
        }
    }
}
