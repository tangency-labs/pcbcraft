//! PCBcraft Next's grouped ribbon adapted to the upstream command and view owners.
//! Presentation tables are qualified in ATTRIBUTION.md; no prototype engine is imported.

use crate::{Dialog, PcbApp, Selection, SymbolAction, Tool, Workspace, editor_windows, keymap};
use pcbcraft_chrome::menu::CheckKind;
use pcbcraft_chrome::workspace::{self, RibbonTool, ToolIcon as Icon};
use pcbcraft_engine::schematic::QuarterTurn;
use serde_json::json;

/// Stable saved slots retain View=1 and the former Manage slot for Sheets.
pub(super) const TAB_ORDER: [usize; 5] = [0, 4, 2, 3, 1];
/// Legacy saved Route tabs now restore Layout, where the routing tools live.
#[cfg(not(target_arch = "wasm32"))]
pub(super) const LEGACY_ROUTE_TAB: usize = 5;
/// Drawing has its own slot without reusing the former Route slot.
pub(super) const DRAW_TAB: usize = 7;
/// Fabrication retains its existing saved slot.
pub(super) const MANUFACTURE_TAB: usize = 6;
/// PCB shares Analyze, Libraries and View with schematic hosts.
pub(super) const BOARD_TAB_ORDER: [usize; 6] = [0, DRAW_TAB, 2, MANUFACTURE_TAB, 3, 1];

/// Names shared by live control inspection and its explicit tab-selection command.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn tab_name(slot: usize) -> &'static str {
    match slot {
        1 => "view",
        2 => "analyze",
        3 => "libraries",
        4 => "sheets",
        LEGACY_ROUTE_TAB => "layout",
        DRAW_TAB => "draw",
        MANUFACTURE_TAB => "manufacture",
        _ => "capture",
    }
}

/// Unknown names are rejected by command validation; Layout and Capture share slot zero,
/// and the legacy Manage name remains an alias for Sheets.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn tab_slot(name: &str) -> usize {
    match name {
        "view" => 1,
        "analyze" => 2,
        "libraries" => 3,
        "sheets" | "manage" => 4,
        "route" => 0,
        "draw" => DRAW_TAB,
        "manufacture" => MANUFACTURE_TAB,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Copy,
    Cut,
    Paste,
    PasteOptions,
    Duplicate,
    SaveBlock,
    InsertBlock,
    Symbol,
    Ground,
    HierarchicalLabel,
    Text,
    Line,
    Rectangle,
    NewSheet,
    MoveToNewSheet,
    MergeIntoParentSheet,
    Subsheet,
    Wire,
    NoConnect,
    Bus,
    BusEntry,
    Label,
    Move,
    Rotate,
    RotateClockwise,
    MirrorHorizontal,
    MirrorVertical,
    Rules,
    Erc,
    PowerTree,
    Annotate,
    Bom,
    Components,
    Sync,
    Delete,
    Slice,
    Heal,
    CleanUp,
    ReplaceText,
    LabelPins,
    AutoHeal,
    OpenLibraryItem,
    ResumeLibraryEditors,
    EditDefinitionCopy,
    Sources,
    Updates,
    Variants,
    Arrange(Arrange),
}

/// Align and distribute choices for the selected symbols, named as the PCB Modify menu names
/// its footprint alignments. Each runs `schematic.align_symbols` or
/// `schematic.distribute_symbols` on the symbol origins; other selected items are left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Arrange {
    Left,
    Right,
    Top,
    Bottom,
    CenterX,
    CenterY,
    DistributeX,
    DistributeY,
}

impl Arrange {
    /// Every choice in Modify menu order, which the canvas context menu's Align submenu repeats.
    pub(super) const ALL: [Self; 8] =
        [Self::Left, Self::Right, Self::Top, Self::Bottom, Self::CenterX, Self::CenterY, Self::DistributeX, Self::DistributeY];

    /// The row label in the Modify menu and the canvas Align submenu. Live UI targets end in it.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Left => "Align to Left",
            Self::Right => "Align to Right",
            Self::Top => "Align to Top",
            Self::Bottom => "Align to Bottom",
            Self::CenterX => "Align to Vertical Center",
            Self::CenterY => "Align to Horizontal Center",
            Self::DistributeX => "Distribute Horizontally",
            Self::DistributeY => "Distribute Vertically",
        }
    }

    /// The ribbon hint describing what the choice does to the selected symbols.
    const fn hint(self) -> &'static str {
        match self {
            Self::Left => "Align selected symbols to the leftmost one",
            Self::Right => "Align selected symbols to the rightmost one",
            Self::Top => "Align selected symbols to the topmost one",
            Self::Bottom => "Align selected symbols to the bottommost one",
            Self::CenterX => "Align selected symbols on a vertical center line",
            Self::CenterY => "Align selected symbols on a horizontal center line",
            Self::DistributeX => "Space selected symbols evenly from left to right",
            Self::DistributeY => "Space selected symbols evenly from top to bottom",
        }
    }

    /// Whether `symbols` selected symbols are enough for this choice. The Modify menu and the
    /// canvas Align submenu also require the schematic to have no active tool.
    pub(super) const fn available(self, symbols: usize) -> bool {
        symbols >= self.minimum()
    }

    /// Whether the choice spaces symbols rather than lining them up.
    const fn distributes(self) -> bool {
        matches!(self, Self::DistributeX | Self::DistributeY)
    }

    /// The fewest selected symbols the choice can change: three to distribute over the current
    /// extent, two to align.
    const fn minimum(self) -> usize {
        if self.distributes() { 3 } else { 2 }
    }

    /// The shared command and its parameters for `symbols`, without the expected revision.
    /// Edges are the smallest or largest origin coordinate; centers snap to `grid_nm`, the
    /// view's active schematic grid; a distribution keeps the outer symbols and spreads the
    /// rest evenly on that grid.
    pub(super) fn request(self, symbols: &std::collections::BTreeSet<String>, grid_nm: i64) -> (&'static str, serde_json::Value) {
        let (axis, anchor) = match self {
            Self::Left => ("x", "min"),
            Self::Right => ("x", "max"),
            Self::Top => ("y", "min"),
            Self::Bottom => ("y", "max"),
            Self::CenterX => ("x", "center"),
            Self::CenterY => ("y", "center"),
            Self::DistributeX => ("x", "min"),
            Self::DistributeY => ("y", "min"),
        };
        if self.distributes() {
            (pcbcraft_engine::schematic::align::DISTRIBUTE_SYMBOLS, json!({"symbols":symbols,"axis":axis,"grid_nm":grid_nm}))
        } else {
            (pcbcraft_engine::schematic::align::ALIGN_SYMBOLS, json!({"symbols":symbols,"axis":axis,"anchor":anchor,"grid_nm":grid_nm}))
        }
    }
}

/// A single metadata table drives both promoted controls and caption-menu actions.
#[derive(Clone, Copy)]
struct ToolSpec {
    action: Action,
    label: &'static str,
    icon: Icon,
    hint: &'static str,
    key: Option<&'static str>,
    hint_with_key: bool,
}
struct Group {
    title: &'static str,
    tools: &'static [ToolSpec],
    extras: &'static [ToolSpec],
}

const fn tool(action: Action, label: &'static str, icon: Icon, hint: &'static str, key: Option<&'static str>) -> ToolSpec {
    ToolSpec { action, label, icon, hint, key, hint_with_key: false }
}

/// A Modify menu row for an align or distribute choice, with the label, glyph and hint the
/// schematic canvas context menu's Align submenu also shows.
const fn arrange_tool(arrange: Arrange) -> ToolSpec {
    tool(Action::Arrange(arrange), arrange.label(), Icon::Align, arrange.hint(), None)
}

const fn tool_hint_key(action: Action, label: &'static str, icon: Icon, hint: &'static str, key: &'static str) -> ToolSpec {
    ToolSpec { action, label, icon, hint, key: Some(key), hint_with_key: true }
}

const SHEETS: &[ToolSpec] = &[
    tool(Action::NewSheet, "New sheet", Icon::Sheet, "Create an independent sheet", None),
    tool_hint_key(Action::Subsheet, "Subsheet", Icon::Subsheet, "Place hierarchical sheet", keymap::SCHEMATIC_ADD_SHEET),
    tool_hint_key(
        Action::HierarchicalLabel,
        "Hierarchical label",
        Icon::HierarchicalLabel,
        "Place hierarchical label",
        keymap::SCHEMATIC_ADD_HIERARCHICAL_LABEL,
    ),
];
const CAPTURE: &[Group] = &[
    Group {
        title: "Place",
        tools: &[
            tool_hint_key(Action::Symbol, "Symbol", Icon::Symbol, "Add symbol", keymap::SCHEMATIC_ADD_SYMBOL),
            tool(Action::Ground, "Ground", Icon::Ground, "Place ground", None),
            tool_hint_key(Action::Text, "Text", Icon::Text, "Place text", keymap::SCHEMATIC_ADD_TEXT),
            tool(Action::Line, "Line", Icon::Line, "Draw graphic lines with no electrical meaning", None),
            tool(Action::Rectangle, "Rectangle", Icon::Rectangle, "Draw graphic rectangles with no electrical meaning", None),
        ],
        extras: &[],
    },
    Group {
        title: "Connect",
        tools: &[
            tool_hint_key(Action::Wire, "Wire", Icon::Wire, "Draw wire", keymap::SCHEMATIC_DRAW_WIRE),
            tool_hint_key(Action::NoConnect, "No connect", Icon::NoConnect, "Mark unused pins or wire ends", keymap::SCHEMATIC_NO_CONNECT),
            tool_hint_key(Action::Bus, "Bus", Icon::Bus, "Draw bus", keymap::SCHEMATIC_DRAW_BUS),
            tool(Action::BusEntry, "Bus entry", Icon::Bus, "Place bus entries; Rotate turns them, Mirror X and Y reflect them", None),
            tool(Action::Label, "Net label", Icon::NetLabel, "", Some(keymap::SCHEMATIC_ADD_LOCAL_LABEL)),
        ],
        extras: &[],
    },
    Group {
        title: "Clipboard",
        tools: &[
            tool(Action::Copy, "Copy", Icon::Sheet, "Copy selected items", Some(keymap::EDIT_COPY)),
            tool(Action::Paste, "Paste", Icon::Sheet, "Paste from system clipboard", Some(keymap::EDIT_PASTE)),
        ],
        extras: &[
            tool(Action::Cut, "Cut", Icon::Sheet, "Cut selected items", Some(keymap::EDIT_CUT)),
            tool(Action::PasteOptions, "Paste Options…", Icon::Sheet, "Choose paste options", Some(keymap::EDIT_PASTE_OPTIONS)),
            tool(Action::SaveBlock, "Save as Block…", Icon::Sheet, "Save selection as a reusable block (.pcblock)", None),
            tool(Action::InsertBlock, "Insert Block…", Icon::Sheet, "Insert a reusable block (.pcblock) into this sheet", None),
            tool(Action::Duplicate, "Duplicate", Icon::Sheet, "Duplicate selected items", Some(keymap::EDIT_DUPLICATE)),
        ],
    },
    Group {
        title: "Modify",
        tools: &[
            tool_hint_key(Action::Move, "Move", Icon::Move, "Move selected object", keymap::SCHEMATIC_MOVE),
            tool(Action::Rotate, "Rotate", Icon::Rotate, "Rotate selected object", Some(keymap::SCHEMATIC_ROTATE)),
            tool_hint_key(Action::MirrorHorizontal, "Mirror X", Icon::Mirror, "Mirror selected symbol left to right", keymap::SCHEMATIC_MIRROR_X),
            tool_hint_key(
                Action::MirrorVertical,
                "Mirror Y",
                Icon::MirrorVertical,
                "Mirror selected symbol top to bottom",
                keymap::SCHEMATIC_MIRROR_Y,
            ),
        ],
        extras: &[
            tool(Action::RotateClockwise, "Rotate Clockwise", Icon::Rotate, "Rotate selected object clockwise", Some(keymap::SCHEMATIC_ROTATE_CW)),
            tool(Action::Delete, "Delete", Icon::Delete, "Delete selected items", Some(keymap::EDIT_DELETE)),
            tool(Action::Slice, "Slice", Icon::Slice, "Slice selected wire", None),
            tool(Action::Heal, "Heal", Icon::Heal, "Heal selected wires", None),
            tool(Action::Components, "Edit Component Fields", Icon::Bom, "Review and edit component fields in a table", None),
            tool(Action::LabelPins, "Label Pins…", Icon::NetLabel, "Add a wire and a label to the pins of the selected symbol", None),
            tool(Action::CleanUp, "Clean Up Wires…", Icon::Heal, "Review and redraw selected wires around symbols and labels", None),
            tool(
                Action::ReplaceText,
                "Find and Replace…",
                Icon::Text,
                "Replace text in labels, notes and fields, on one sheet or all of them",
                Some(keymap::SCHEMATIC_FIND_REPLACE),
            ),
            arrange_tool(Arrange::Left),
            arrange_tool(Arrange::Right),
            arrange_tool(Arrange::Top),
            arrange_tool(Arrange::Bottom),
            arrange_tool(Arrange::CenterX),
            arrange_tool(Arrange::CenterY),
            arrange_tool(Arrange::DistributeX),
            arrange_tool(Arrange::DistributeY),
            tool(Action::AutoHeal, "Auto-heal wires", Icon::Heal, "Auto-heal wires", None),
        ],
    },
    Group { title: "PCB", tools: &[tool(Action::Sync, "Update PCB", Icon::Sync, "Update PCB from schematic", None)], extras: &[] },
];
const ANALYZE: &[Group] = &[
    Group {
        title: "Electrical",
        tools: &[
            tool(Action::Erc, "ERC", Icon::Erc, "Run electrical rules check", None),
            tool(Action::PowerTree, "Power Tree", Icon::Power, "Inspect the schematic power tree", None),
            tool(Action::Rules, "Rules", Icon::Rules, "Edit net classes, assignments and board defaults.", None),
            tool(Action::Annotate, "Annotate", Icon::Annotate, "Annotate schematic references", None),
        ],
        extras: &[],
    },
    Group {
        title: "Reports",
        tools: &[
            tool(Action::Bom, "BOM", Icon::Bom, crate::assembly_export::BOM_DESCRIPTION, None),
            tool(Action::Variants, "Variants", Icon::Bom, crate::assembly_variants::VARIANTS_DESCRIPTION, None),
        ],
        extras: &[],
    },
];
const LIBRARIES: &[Group] = &[
    Group {
        title: "Editors",
        tools: &[
            tool(Action::OpenLibraryItem, "Open", Icon::Browser, "Open a saved library item", None),
            tool(Action::ResumeLibraryEditors, "Resume", Icon::EditorWindow, "Return to open library editors", None),
        ],
        extras: &[],
    },
    Group {
        title: "Selected definition",
        tools: &[tool(Action::EditDefinitionCopy, "Edit copy", Icon::Symbol, "Edit the selected definition as an independent copy", None)],
        extras: &[],
    },
    Group {
        title: "Library sources",
        tools: &[
            tool(Action::Sources, "Sources", Icon::Browser, "Manage native library sources", None),
            tool(Action::Updates, "Updates", Icon::Sync, "Review newer library revisions of placed parts", None),
        ],
        extras: &[],
    },
];
const SHEET_EXTRAS: &[ToolSpec] = &[
    tool(Action::MoveToNewSheet, "Move to New Sheet…", Icon::Sheet, "Move the selected symbols and net labels to a new child sheet", None),
    tool(Action::MergeIntoParentSheet, "Merge into Parent Sheet…", Icon::Sheet, "Merge the active child sheet back into its parent sheet", None),
];
const SHEET_GROUPS: &[Group] = &[Group { title: "Sheets", tools: SHEETS, extras: SHEET_EXTRAS }];

impl Action {
    /// Planned controls stay visible but disabled until they are implemented.
    fn implemented(self) -> bool {
        matches!(
            self,
            Self::NoConnect
                | Self::Erc
                | Self::PowerTree
                | Self::Components
                | Self::Bom
                | Self::Variants
                | Self::Rules
                | Self::Ground
                | Self::Label
                | Self::Text
                | Self::Line
                | Self::Rectangle
                | Self::Symbol
                | Self::Sources
                | Self::Updates
                | Self::OpenLibraryItem
                | Self::ResumeLibraryEditors
                | Self::EditDefinitionCopy
                | Self::HierarchicalLabel
                | Self::NewSheet
                | Self::MoveToNewSheet
                | Self::MergeIntoParentSheet
                | Self::Subsheet
                | Self::Wire
                | Self::Bus
                | Self::BusEntry
                | Self::Move
                | Self::Rotate
                | Self::RotateClockwise
                | Self::MirrorHorizontal
                | Self::MirrorVertical
                | Self::Delete
                | Self::Slice
                | Self::Heal
                | Self::CleanUp
                | Self::ReplaceText
                | Self::LabelPins
                | Self::AutoHeal
                | Self::Sync
                | Self::Annotate
                | Self::Copy
                | Self::Cut
                | Self::Paste
                | Self::PasteOptions
                | Self::Duplicate
                | Self::SaveBlock
                | Self::InsertBlock
                | Self::Arrange(_)
        )
    }

    /// Availability uses the same current view/session state as the existing command handlers.
    fn enabled(self, app: &PcbApp) -> bool {
        if !self.implemented() {
            return false;
        }
        let project = app.session.project().is_some();
        let schematic = app.views.active.workspace == Workspace::Schematic && !app.views.active.unavailable();
        match self {
            Self::Copy | Self::Cut | Self::Duplicate => {
                // A sheet pin alone gives the clipboard nothing (see `schematic_clipboard_objects`).
                let hierarchy = app.views.active.schematic.selected_hierarchy.is_some_and(|(kind, _)| kind != crate::hierarchy::Kind::SheetPin);
                project && schematic && (!app.views.active.schematic.selection.is_empty() || hierarchy)
            }
            Self::Paste | Self::PasteOptions => project && schematic,
            Self::SaveBlock => schematic && app.can_save_block_selection(),
            Self::InsertBlock => schematic && app.block_menu_availability().1,
            Self::Sources => true,
            Self::Bom => app.bom_export_enabled(),
            Self::Variants => app.variants_enabled(),
            Self::Updates => project,
            Self::Rules => project && app.views.active.input(&app.session).is_some(),
            Self::Sync => project && app.views.active.input(&app.session).is_some(),
            Self::OpenLibraryItem => !app.library_editors.busy(),
            Self::ResumeLibraryEditors => app.library_editors.has_documents(),
            Self::EditDefinitionCopy => {
                project
                    && !app.views.active.unavailable()
                    && match app.views.active.workspace {
                        Workspace::Schematic => app.views.active.schematic.selection.single_symbol().is_some(),
                        Workspace::Board => {
                            app.views.active.snapshot(&app.session).is_some_and(|project| app.selected_footprint_definition(&project).is_ok())
                        }
                    }
            }
            Self::NewSheet => app.session.available(pcbcraft_engine::sheets::CREATE_SHEET),
            Self::MoveToNewSheet => {
                schematic
                    && app.views.active.schematic.tool.is_none()
                    && (!app.views.active.schematic.selection.symbols.is_empty() || !app.views.active.schematic.selection.net_labels.is_empty())
            }
            Self::MergeIntoParentSheet => {
                schematic
                    && app.views.active.schematic.tool.is_none()
                    && app.views.active.snapshot(&app.session).is_some_and(|project| project.parent_sheet(project.sheet_target()).is_some())
            }
            Self::Move | Self::Rotate | Self::RotateClockwise => {
                schematic
                    && app.views.active.schematic.tool.is_none()
                    && (app.views.active.schematic.selection.single_symbol().is_some()
                        || app.views.active.schematic.selection.single_net_label().is_some()
                        || app.views.active.schematic.selection.single_text().is_some()
                        || (self == Self::Move && app.views.active.schematic.selection.single_graphic().is_some())
                        || (self == Self::Move && app.views.active.schematic.selected_hierarchy.is_some())
                        || (self == Self::Move && app.views.active.schematic.selection.single_sheet().is_some())
                        || (self == Self::Move && app.views.active.schematic.selection.single_hierarchical_label().is_some())
                        || (self == Self::Move && app.views.active.schematic.selection.single_sheet_pin().is_some())
                        // A lone hierarchical label turns, whether picked by a plain click or
                        // selected alone by a box or a modified click.
                        || (self != Self::Move
                            && matches!(app.views.active.schematic.hierarchy_target(), Some((crate::hierarchy::Kind::Label, _))))
                        // A group moves as M moves it; it turns unless it holds a sheet symbol,
                        // which has no turned form.
                        || (app.views.active.schematic.selection.len() > 1
                            && (self == Self::Move || app.views.active.schematic.selection.sheets.is_empty()))
                        || match app.views.active.schematic.selected_bus() {
                            Some(crate::bus::Item::Bus(_)) => self == Self::Move,
                            Some(crate::bus::Item::Entry(_)) => true,
                            None => false,
                        })
            }
            Self::MirrorHorizontal | Self::MirrorVertical => {
                schematic
                    && app.views.active.schematic.tool.is_none()
                    && (app.views.active.schematic.selection.single_symbol().is_some()
                        || app.views.active.schematic.selection.single_text().is_some()
                        || app.views.active.schematic.selection.single_graphic().is_some()
                        // Sheet symbols have no mirrored form; hierarchical labels and sheet pins
                        // mirror with the group.
                        || (app.views.active.schematic.selection.len() > 1 && app.views.active.schematic.selection.sheets.is_empty())
                        || matches!(app.views.active.schematic.selected_bus(), Some(crate::bus::Item::Entry(_)))
                        // A lone hierarchical label or sheet pin mirrors on its own.
                        || app
                            .views
                            .active
                            .schematic
                            .hierarchy_target()
                            .is_some_and(|(kind, _)| matches!(kind, crate::hierarchy::Kind::Label | crate::hierarchy::Kind::SheetPin)))
            }
            Self::Delete => {
                schematic
                    && (!app.views.active.schematic.selection.is_empty()
                        || app.views.active.schematic.selected_hierarchy.is_some()
                        || app.views.active.schematic.selection.single_net_label().is_some())
            }
            Self::Arrange(arrange) => {
                schematic && app.views.active.schematic.tool.is_none() && arrange.available(app.views.active.schematic.selection.symbols.len())
            }
            Self::Slice => schematic && app.views.active.schematic.selected_leg.as_ref().is_some_and(|leg| leg.split.is_some()),
            Self::ReplaceText => schematic && app.session.project().is_some() && app.views.active.schematic.tool.is_none(),
            Self::LabelPins => {
                schematic && app.views.active.schematic.tool.is_none() && app.views.active.schematic.selection.single_symbol().is_some()
            }
            Self::CleanUp => {
                schematic
                    && app.views.active.schematic.tool.is_none()
                    && crate::wire_cleanup::selects_only_wires(&app.views.active.schematic.selection)
            }
            Self::Heal => {
                schematic
                    && !app.views.active.schematic.selection.wires.is_empty()
                    && app.views.active.schematic.selection.symbols.is_empty()
                    && app.views.active.schematic.selection.net_labels.is_empty()
            }
            _ => project && schematic,
        }
    }

    /// Tool/toggle ink is local presentation state and never changes authored data.
    fn active(self, app: &PcbApp) -> bool {
        match self {
            Self::Symbol => matches!(app.views.active.schematic.tool, Some(Tool::PlaceSymbol { .. })),
            Self::Ground => matches!(&app.views.active.schematic.tool, Some(Tool::PlaceSymbol { definition, .. })
                if definition.library == "power" && definition.id == "gnd"),
            Self::HierarchicalLabel => matches!(app.views.active.schematic.tool, Some(Tool::Hierarchy { kind: crate::hierarchy::Kind::Label, .. })),
            Self::Subsheet => matches!(app.views.active.schematic.tool, Some(Tool::Hierarchy { kind: crate::hierarchy::Kind::Sheet, .. })),
            Self::Wire => matches!(app.views.active.schematic.tool, Some(Tool::Wire { .. })),
            Self::Bus => matches!(app.views.active.schematic.tool, Some(Tool::Bus { .. })),
            Self::BusEntry => matches!(app.views.active.schematic.tool, Some(Tool::BusEntry { .. })),
            Self::NoConnect => matches!(app.views.active.schematic.tool, Some(Tool::NoConnect { .. })),
            Self::Text => matches!(app.views.active.schematic.tool, Some(Tool::Text { .. })),
            Self::Line | Self::Rectangle => matches!(&app.views.active.schematic.tool,
                Some(Tool::Graphic { draft: crate::sheet_graphics::Draft::Draw { kind, .. }, .. })
                    if (*kind == crate::sheet_graphics::Kind::Line) == (self == Self::Line)),
            Self::AutoHeal => app.preferences.auto_heal_wires,
            _ => false,
        }
    }
}

impl PcbApp {
    /// Render the ported group definitions with the upstream chrome and command authority.
    /// Every group keeps its buttons in the same order at every width; the fitted ribbon row
    /// moves trailing buttons into the group's menu when there is no room for them.
    pub(super) fn ported_ribbon_tab(&mut self, ui: &mut egui::Ui, slot: usize) {
        let groups = match slot {
            2 => ANALYZE,
            3 => LIBRARIES,
            4 => SHEET_GROUPS,
            _ => CAPTURE,
        };
        let simulation = self.views.active.is_simulation();
        let available = |tool: &&ToolSpec| {
            !simulation
                || matches!(
                    tool.action,
                    Action::Symbol
                        | Action::Ground
                        | Action::Text
                        | Action::Wire
                        | Action::Label
                        | Action::Copy
                        | Action::Cut
                        | Action::Paste
                        | Action::Duplicate
                        | Action::Move
                        | Action::Rotate
                        | Action::RotateClockwise
                        | Action::MirrorHorizontal
                        | Action::MirrorVertical
                        | Action::Delete
                )
        };
        let groups = groups.iter().filter_map(|group| {
            let promoted: Vec<_> = group.tools.iter().filter(available).collect();
            let extra: Vec<_> = group.extras.iter().filter(available).collect();
            (!promoted.is_empty() || !extra.is_empty()).then_some((group.title, promoted, extra))
        });
        for (index, (title, promoted, extra)) in groups.enumerate() {
            if index > 0 {
                workspace::ribbon_separator(ui);
            }
            let format_spec = |t: &ToolSpec| -> (String, String) {
                let shortcut = match t.key {
                    Some(keymap::EDIT_DELETE) => "Del".to_owned(),
                    Some(id) => self.keymap.display_or_empty(id),
                    None => String::new(),
                };
                let description = if t.action == Action::Label {
                    let local = if shortcut.is_empty() { String::new() } else { format!(" ({shortcut})") };
                    if let Some(global) = self.keymap.display_for(keymap::SCHEMATIC_ADD_GLOBAL_LABEL) {
                        format!("Place local label{local}; set Scope to Global or Bus, or press {global} for Global")
                    } else {
                        format!("Place local label{local}; set Scope to Global or Bus")
                    }
                } else if t.hint_with_key && !shortcut.is_empty() {
                    format!("{} ({shortcut})", t.hint)
                } else {
                    t.hint.to_owned()
                };
                (description, shortcut)
            };
            let promoted_strings: Vec<_> = promoted.iter().copied().map(format_spec).collect();
            let extra_strings: Vec<_> = extra.iter().copied().map(format_spec).collect();
            let tools: Vec<_> = promoted
                .iter()
                .zip(&promoted_strings)
                .map(|(t, (description, shortcut))| RibbonTool {
                    icon: t.icon,
                    label: t.label,
                    description: description.as_str(),
                    shortcut: shortcut.as_str(),
                    enabled: t.action.enabled(self),
                    active: t.action.active(self),
                    menu_check: (t.action == Action::AutoHeal).then_some(CheckKind::Toggle),
                })
                .collect();
            let menu: Vec<_> = extra
                .iter()
                .zip(&extra_strings)
                .map(|(t, (description, shortcut))| RibbonTool {
                    icon: t.icon,
                    label: t.label,
                    description: description.as_str(),
                    shortcut: shortcut.as_str(),
                    enabled: t.action.enabled(self),
                    active: t.action.active(self),
                    menu_check: (t.action == Action::AutoHeal).then_some(CheckKind::Toggle),
                })
                .collect();
            if let Some(picked) = workspace::ribbon_group_with_menu(ui, title, &tools, &menu)
                && let Some(tool) = promoted.into_iter().chain(extra).nth(picked)
            {
                self.ribbon_action(ui.ctx(), tool.action);
            }
        }
    }

    /// Align or distribute the active view's selected symbols on that view's snap grid as one
    /// revision-checked edit. The Modify menu and the schematic canvas context menu share this
    /// path; a refusal (too few symbols, a stale revision) is reported in `message` and leaves
    /// the project unchanged.
    pub(super) fn arrange_symbols(&mut self, arrange: Arrange) {
        let (command, mut params) = arrange.request(&self.views.active.schematic.selection.symbols, self.views.active.camera.snap_nm());
        params["expected_revision"] = json!(self.session.revision());
        self.run(command, &params);
    }

    /// Ported toolbar actions dispatch through the existing revision-checked engine/view paths.
    fn ribbon_action(&mut self, ctx: &egui::Context, action: Action) {
        if !action.enabled(self) {
            return;
        }
        match action {
            Action::Copy | Action::Cut => self.copy_schematic_clipboard(ctx, action == Action::Cut),
            Action::Paste | Action::PasteOptions => self.request_clipboard(ctx, action == Action::PasteOptions),
            Action::Duplicate => self.duplicate_schematic_clipboard(),
            Action::SaveBlock => self.begin_save_block_active(ctx),
            Action::InsertBlock => self.begin_insert_block_active(ctx, None),
            Action::Sources => self.open_library_workspace(ctx),
            Action::Updates => self.open_library_updates(ctx),
            Action::Rules => self.begin_rules(),
            Action::Sync => self.message = self.begin_board_update(self.views.active.id()).err(),
            Action::Annotate => self.message = self.begin_annotation(self.views.active.id()).err(),
            Action::OpenLibraryItem => self.message = self.open_library_picker(ctx).err(),
            Action::ResumeLibraryEditors => self.resume_library_workspace(ctx),
            Action::EditDefinitionCopy => {
                let kind = match self.views.active.workspace {
                    Workspace::Schematic => pcbcraft_engine::authoring::Kind::Symbol,
                    Workspace::Board => pcbcraft_engine::authoring::Kind::Footprint,
                };
                self.message = self.fork_library_selection(kind).err();
            }
            Action::Symbol => self.parts.focus_search(),
            Action::Ground => self.begin_ground(ctx),
            Action::Label => self.begin_net_label(pcbcraft_engine::net_labels::Style::Local),
            Action::Text => self.begin_text(),
            Action::Line => self.begin_graphic(crate::sheet_graphics::Kind::Line),
            Action::Rectangle => self.begin_graphic(crate::sheet_graphics::Kind::Rectangle),
            Action::HierarchicalLabel => self.begin_hierarchy(crate::hierarchy::Kind::Label),
            Action::Subsheet => self.begin_hierarchy(crate::hierarchy::Kind::Sheet),
            Action::MoveToNewSheet => self.begin_split_sheet(),
            Action::MergeIntoParentSheet => self.begin_merge_sheet(),
            Action::NewSheet => {
                self.begin_sheet_edit(self.views.active.id(), pcbcraft_engine::sheets::CREATE_SHEET, None);
                if matches!(self.dialog, Dialog::Sheet(_)) {
                    ctx.send_viewport_cmd_to(editor_windows::viewport(self.views.main), egui::ViewportCommand::Focus);
                }
            }
            Action::Wire => self.begin_wire(),
            Action::Bus => self.begin_bus(),
            Action::BusEntry => self.begin_bus_entry(),
            Action::NoConnect => self.begin_no_connect(),
            Action::Erc => self.run_erc(),
            Action::PowerTree => self.open_power_tree(),
            Action::Components => self.open_component_table(),
            Action::Bom => self.open_bom(),
            Action::Variants => self.open_variants(),
            Action::Move | Action::Rotate | Action::RotateClockwise => {
                let turn = if action == Action::RotateClockwise { QuarterTurn::Clockwise } else { QuarterTurn::Counterclockwise };
                // A multi-item selection moves or turns as one group, as M and R do on the canvas.
                if self.views.active.schematic.selection.len() > 1 {
                    if action == Action::Move {
                        self.begin_group_move();
                    } else {
                        self.rotate_selected(turn);
                    }
                } else if action != Action::Move
                    && let Some(crate::bus::Item::Entry(id)) = self.views.active.schematic.selected_bus()
                {
                    self.turn_bus_entry(id, |direction| turn.bus(direction));
                } else if let Some((kind, id)) = self
                    .views
                    .active
                    .schematic
                    .selected_hierarchy
                    // Rotate also takes a label selected alone by a box or a modified click.
                    .or_else(|| self.views.active.schematic.lone_hierarchy_selection().filter(|_| action != Action::Move))
                    && (action == Action::Move || kind == crate::hierarchy::Kind::Label)
                {
                    if let Some(source) = self.views.active.input(&self.session) {
                        let act = if action == Action::Move { crate::hierarchy::Action::Move } else { crate::hierarchy::Action::Rotate(turn) };
                        self.hierarchy_action(source, kind, id, act);
                    }
                } else if let Some(label) = self
                    .views
                    .active
                    .snapshot(&self.session)
                    .and_then(|p| p.net_labels().iter().find(|l| Some(l.id) == self.views.active.schematic.selection.single_net_label()).cloned())
                {
                    if let Some(source) = self.views.active.input(&self.session) {
                        self.net_label_action(
                            source,
                            label,
                            if action == Action::Move { crate::net_labels::Action::Move } else { crate::net_labels::Action::Rotate(turn) },
                        );
                    }
                } else if let Some(text) = self
                    .views
                    .active
                    .snapshot(&self.session)
                    .and_then(|p| p.texts().iter().find(|t| Some(t.id) == self.views.active.schematic.selection.single_text()).cloned())
                {
                    if let Some(source) = self.views.active.input(&self.session) {
                        self.text_action(
                            source,
                            text,
                            if action == Action::Move { crate::sheet_text::Action::Move } else { crate::sheet_text::Action::Rotate(turn) },
                        );
                    }
                } else if action == Action::Move
                    && let Some(graphic) = self
                        .views
                        .active
                        .snapshot(&self.session)
                        .and_then(|p| p.graphics().iter().find(|g| Some(g.id) == self.views.active.schematic.selection.single_graphic()).cloned())
                {
                    if let Some(source) = self.views.active.input(&self.session) {
                        self.graphic_action(source, graphic, crate::sheet_graphics::Action::Move);
                    }
                } else if action == Action::Move
                    && let Some((kind, id)) = self.views.active.schematic.lone_hierarchy_selection()
                {
                    if let Some(source) = self.views.active.input(&self.session) {
                        // As M does: a sheet or label moves as a selection that leaves attached
                        // wires in place; a sheet pin keeps its wires.
                        let origin = self.views.active.snapshot(&self.session).and_then(|p| match kind {
                            crate::hierarchy::Kind::Sheet => p.sheet_symbols().iter().find(|block| block.id == id).map(|block| block.at),
                            crate::hierarchy::Kind::Label => p.hierarchical_labels().iter().find(|label| label.id == id).map(|label| label.at),
                            crate::hierarchy::Kind::SheetPin => None,
                        });
                        if let Some(origin) = origin {
                            let items = self.views.active.schematic.selection.clone();
                            self.view_click(source, crate::schematic_canvas::Click::MoveItems { items, origin, pickup: true, disconnect: true });
                        } else {
                            self.hierarchy_action(source, kind, id, crate::hierarchy::Action::Move);
                        }
                    }
                } else if action == Action::Move
                    && let Some(item) = self.views.active.schematic.selected_bus()
                {
                    self.pick_up_bus_item(item);
                } else {
                    self.edit_selected(if action == Action::Move { SymbolAction::DisconnectMove } else { SymbolAction::Rotate(turn) });
                }
            }
            Action::MirrorHorizontal | Action::MirrorVertical => {
                let axis = if action == Action::MirrorHorizontal {
                    pcbcraft_engine::schematic::MirrorAxis::Horizontal
                } else {
                    pcbcraft_engine::schematic::MirrorAxis::Vertical
                };
                // A multi-item selection mirrors as one group, as X and Y do on the canvas.
                if self.views.active.schematic.selection.len() > 1 {
                    self.mirror_selected(axis);
                } else if let Some(crate::bus::Item::Entry(id)) = self.views.active.schematic.selected_bus() {
                    self.turn_bus_entry(id, move |direction| direction.mirrored(axis));
                } else if let Some((kind, id)) = self.views.active.schematic.hierarchy_target()
                    && kind != crate::hierarchy::Kind::Sheet
                {
                    if let Some(source) = self.views.active.input(&self.session) {
                        self.hierarchy_action(source, kind, id, crate::hierarchy::Action::Mirror(axis));
                    }
                } else {
                    self.mirror_selected(axis);
                }
            }
            Action::Delete => {
                if let Some(label) = self
                    .views
                    .active
                    .snapshot(&self.session)
                    .and_then(|p| p.net_labels().iter().find(|l| Some(l.id) == self.views.active.schematic.selection.single_net_label()).cloned())
                {
                    if let Some(source) = self.views.active.input(&self.session) {
                        self.net_label_action(source, label, crate::net_labels::Action::Delete);
                    }
                } else if let Some((kind, id)) = self.views.active.schematic.selected_hierarchy {
                    if let Some(source) = self.views.active.input(&self.session) {
                        self.hierarchy_action(source, kind, id, crate::hierarchy::Action::Delete);
                    }
                } else if let Some(item) = self.views.active.schematic.selected_bus() {
                    self.delete_bus_item(item);
                } else {
                    self.delete_selection();
                }
            }
            Action::Slice => {
                if let Some(leg) = self.views.active.schematic.selected_leg.clone() {
                    self.edit_wire(crate::schematic_canvas::WireAction::Slice, &leg);
                }
            }
            Action::Heal => {
                self.run(
                    pcbcraft_engine::HEAL_WIRES,
                    &json!({"items":self.views.active.schematic.selection,"expected_revision":self.session.revision()}),
                );
                if self.message.is_none() {
                    self.select(Selection::default());
                }
            }
            Action::CleanUp => self.begin_wire_cleanup(),
            Action::ReplaceText => self.begin_replace_text(),
            Action::LabelPins => self.begin_label_pins(),
            Action::Arrange(arrange) => self.arrange_symbols(arrange),
            Action::AutoHeal => self.preferences.auto_heal_wires = !self.preferences.auto_heal_wires,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser help names the ribbon path that replaces Ctrl+Alt+F there.
    #[test]
    fn browser_find_and_replace_help_names_the_capture_modify_menu() {
        let modify = CAPTURE.iter().find(|group| group.title == "Modify").expect("Capture has a Modify group");
        let tool = modify.tools.iter().chain(modify.extras).find(|tool| tool.action == Action::ReplaceText).expect("Modify offers Find and Replace");
        let path = format!("{} → {} → {}", crate::RIBBON_TABS[0], modify.title, tool.label);
        assert!(crate::preferences::BROWSER_SHORTCUT_HELP.contains(&path), "{path}");
    }

    /// Mirror X and Mirror Y show distinct glyphs, so the top-to-bottom mirror is recognizable.
    #[test]
    fn mirror_axes_use_distinct_icons() {
        let icon = |action: Action| {
            CAPTURE
                .iter()
                .flat_map(|group| group.tools.iter().chain(group.extras))
                .find(|tool| tool.action == action)
                .map(|tool| tool.icon)
                .unwrap_or_else(|| panic!("Capture offers {action:?}"))
        };
        assert_eq!(icon(Action::MirrorHorizontal), Icon::Mirror);
        assert_eq!(icon(Action::MirrorVertical), Icon::MirrorVertical);
    }

    /// Editing and project actions have one tab owner, even when planned controls are disabled.
    #[test]
    fn actions_are_not_repeated_across_tabs() {
        let mut owners = Vec::new();
        for (tab, groups) in [("Capture", CAPTURE), ("Analyze", ANALYZE), ("Libraries", LIBRARIES), ("Sheets", SHEET_GROUPS)] {
            for tool in groups.iter().flat_map(|group| group.tools.iter().chain(group.extras)) {
                assert!(!owners.iter().any(|(action, _)| *action == tool.action), "{:?} repeated on {tab}: {owners:?}", tool.action);
                owners.push((tool.action, tab));
            }
        }
    }
}
