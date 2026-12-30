//! One project navigator for schematic and board workspaces. Shared tree rows keep Sheets,
//! Boards and their object lists consistent. Navigation and lifecycle intents return to the
//! host; revision-checked engine commands own every authored sheet change.

use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use egui::{Rect, Ui};
use pcbcraft_chrome::{
    MenuItem,
    workspace::{self, ToolIcon, TreeIcon, TreeRow},
};
use pcbcraft_engine::sheets::page::{Orientation, Page, Paper};
use pcbcraft_engine::sheets::template::{self, TemplateRef};
use pcbcraft_engine::{
    Project, Session,
    schematic::{Point, Terminal},
};

use crate::editor_view::{DocumentTarget, ViewId};
use pcbcraft_engine::{SheetTarget, board::view::BoardTarget, selection::Selection};

/// Folding uses document addresses, so names and row positions are never identities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Node {
    Project,
    Sheets,
    Sheet(SheetTarget),
    Symbols(SheetTarget),
    Nets(SheetTarget),
    Boards,
    Board(BoardTarget),
    Footprints(BoardTarget),
    BoardNets(BoardTarget),
    Zones(BoardTarget),
    Layers(BoardTarget),
    Pins(SheetTarget, u64),
    Pads(BoardTarget, u64),
}

impl Node {
    /// Stable expansion key scoped to the owning sheet or board and its object IDs.
    fn key(self) -> String {
        match self {
            Self::Project => "project".into(),
            Self::Sheets => "sheets".into(),
            Self::Sheet(sheet) => format!("sheet:{}", sheet.id()),
            Self::Symbols(sheet) => format!("symbols:{}", sheet.id()),
            Self::Nets(sheet) => format!("nets:{}", sheet.id()),
            Self::Boards => "boards".into(),
            Self::Board(board) => format!("board:{}", board.board),
            Self::Zones(board) => format!("zones:{}", board.board),
            Self::BoardNets(board) => format!("board_nets:{}", board.board),
            Self::Layers(board) => format!("layers:{}", board.board),
            Self::Footprints(board) => format!("footprints:{}", board.board),
            Self::Pins(sheet, symbol) => format!("pins:{}:symbol-{symbol}", sheet.id()),
            Self::Pads(board, footprint) => format!("pads:{}:footprint-{footprint}", board.board),
        }
    }

    /// Keep project/documents and footprint lists open initially; schematic lists start folded.
    fn open_by_default(self, active: DocumentTarget) -> bool {
        match self {
            Self::Sheet(sheet) => active == DocumentTarget::Sheet(sheet),
            Self::Board(board) => active == DocumentTarget::Board(board),
            Self::Symbols(_) | Self::Nets(_) | Self::BoardNets(_) | Self::Zones(_) | Self::Layers(_) | Self::Pins(..) | Self::Pads(..) => false,
            _ => true,
        }
    }
}

/// Revision-bound presentation intent; the host applies it after rendering and modal checks.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    CloseProject,
    OpenDocument(DocumentTarget),
    Inspection {
        source: pcbcraft_engine::board::correspondence::Source,
        modifiers: egui::Modifiers,
    },
    /// Select a symbol or net wire on a sheet; `zoom` frames it instead of only centering it.
    Schematic {
        sheet: SheetTarget,
        pick: Pick,
        zoom: bool,
    },
    /// Select a footprint on a board; `zoom` frames it instead of only centering it.
    Footprint {
        board: BoardTarget,
        id: String,
        at: Point,
        zoom: bool,
    },
    /// Select the authored outline once, even when it spans several layers.
    Zone {
        board: BoardTarget,
        id: uuid::Uuid,
        zoom: bool,
    },
    /// Highlight a board net using the membership index from this project snapshot.
    HighlightNet {
        board: BoardTarget,
        membership: usize,
    },
    /// Make a layer active without changing its visibility.
    ActivateLayer {
        board: BoardTarget,
        id: String,
    },
    ManageSheet {
        command: &'static str,
        sheet: Option<SheetTarget>,
    },
    /// Choose a sheet's paper size and orientation from its context menu.
    SetPage {
        sheet: SheetTarget,
        paper: Paper,
        orientation: Orientation,
    },
    /// Choose a sheet's frame template, or `None` for a plain border, from its context menu.
    SetTemplate {
        sheet: SheetTarget,
        template: Option<TemplateRef>,
    },
    UpdatePcb,
    SaveBlock(SheetTarget),
    InsertBlock(SheetTarget),
    RenumberReferences,
}

impl Action {
    /// Document and object rows keep their explicit open actions.
    fn open_label(&self) -> Option<&'static str> {
        match self {
            Self::OpenDocument(DocumentTarget::Sheet(_)) => Some("Open in Schematic"),
            Self::OpenDocument(DocumentTarget::Board(_) | DocumentTarget::BoardWorkspace(_)) => Some("Open in PCB layout"),
            Self::Inspection { source: pcbcraft_engine::board::correspondence::Source::Terminal(_), .. } => Some("Show in Schematic"),
            Self::Inspection { .. } => Some("Show in PCB layout"),
            Self::Schematic { .. } => Some("Show in Schematic"),
            Self::Footprint { .. } | Self::Zone { .. } => Some("Show in PCB layout"),
            Self::HighlightNet { .. }
            | Self::ActivateLayer { .. }
            | Self::CloseProject
            | Self::ManageSheet { .. }
            | Self::SetPage { .. }
            | Self::SetTemplate { .. }
            | Self::UpdatePcb
            | Self::RenumberReferences
            | Self::SaveBlock(_)
            | Self::InsertBlock(_) => None,
        }
    }

    /// The persistent document to reveal before selecting an object, independent of its label.
    pub(super) fn target(&self) -> Option<DocumentTarget> {
        match self {
            Self::OpenDocument(target) => Some(*target),
            Self::Inspection { source: pcbcraft_engine::board::correspondence::Source::Terminal(target), .. } => {
                Some(DocumentTarget::Sheet(target.sheet))
            }
            Self::Inspection { source: pcbcraft_engine::board::correspondence::Source::Pad(target), .. } => Some(DocumentTarget::Board(target.board)),
            Self::Schematic { sheet, .. } => Some(DocumentTarget::Sheet(*sheet)),
            Self::Footprint { board, .. } | Self::Zone { board, .. } | Self::HighlightNet { board, .. } | Self::ActivateLayer { board, .. } => {
                Some(DocumentTarget::Board(*board))
            }
            Self::CloseProject
            | Self::ManageSheet { .. }
            | Self::SetPage { .. }
            | Self::SetTemplate { .. }
            | Self::UpdatePcb
            | Self::RenumberReferences
            | Self::SaveBlock(_)
            | Self::InsertBlock(_) => None,
        }
    }

    /// The same object pick framed by Zoom to Selection, or `None` for rows that select no
    /// symbol, net, footprint or zone.
    fn zoomed(&self) -> Option<Self> {
        let mut action = self.clone();
        match &mut action {
            Self::Schematic { zoom, .. } | Self::Footprint { zoom, .. } | Self::Zone { zoom, .. } => *zoom = true,
            _ => return None,
        }
        Some(action)
    }
}

/// What a click on a Browser row asks the canvas to show.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pick {
    /// Select this symbol, or this wire when `wire` is true.
    pub(crate) id: String,
    pub(crate) wire: bool,
    /// Center the view here.
    pub(crate) at: Point,
}

/// One item row, built once per project snapshot.
#[derive(Debug)]
struct Item {
    label: String,
    /// Hover text: a symbol's part name, a footprint definition or a net's pins.
    tip: String,
    /// The symbol or wire the row selects, with where it is. `None` for a row that can't be
    /// shown on the canvas, such as a net of free wires.
    target: Option<(String, Point)>,
}

/// Project and document lists, rebuilt when the immutable project snapshot changes.
#[derive(Debug)]
struct Lists {
    project: Arc<Project>,
    sheets: Vec<SheetItems>,
    boards: Vec<BoardItems>,
}

/// Cached object rows belong to exactly one persistent sheet address.
#[derive(Debug)]
struct SheetItems {
    target: SheetTarget,
    name: String,
    ancestors: Vec<SheetTarget>,
    page: Option<Page>,
    symbols: Vec<Item>,
    nets: Vec<Item>,
}

/// A resolved board's labels and object targets, cached with the immutable project snapshot.
#[derive(Debug)]
struct BoardItems {
    target: BoardTarget,
    name: String,
    footprints: Vec<Item>,
    nets: std::sync::OnceLock<Vec<(usize, String)>>,
    layers: std::sync::OnceLock<Vec<(String, String)>>,
    zones: std::sync::OnceLock<Vec<(uuid::Uuid, String, String)>>,
}

impl Lists {
    /// List symbols by reference in natural order (R2 before R10), independent of the value
    /// displayed beside it. Nets use the inspector's resolved names and fallback numbering;
    /// a net row selects a wire belonging to its endpoint group. Each board's footprints also use natural reference
    /// order, and each footprint row targets its stable ID and board position.
    fn read(project: Arc<Project>) -> Self {
        let mut sheets = Vec::new();
        for root in project.sheets().filter(|s| project.parent_sheet(s.target).is_none()) {
            append_sheet_tree(&project, root.target, &[], &mut sheets);
        }
        let boards = project
            .boards()
            .map(|board| {
                let mut footprints = board
                    .footprints()
                    .map(|footprint| {
                        let reference = footprint.reference.into_owned();
                        let item = Item {
                            label: if footprint.value.is_empty() { reference.clone() } else { format!("{reference}  {}", footprint.value) },
                            tip: footprint.definition.into_owned(),
                            target: Some((footprint.id, footprint.position)),
                        };
                        (reference, item)
                    })
                    .collect::<Vec<_>>();
                footprints.sort_by(|a, b| natural(&a.0, &b.0));
                BoardItems {
                    nets: Default::default(),
                    layers: Default::default(),
                    zones: Default::default(),
                    target: board.target,
                    name: board.name().to_owned(),
                    footprints: footprints.into_iter().map(|(_, item)| item).collect(),
                }
            })
            .collect();
        Self { project, sheets, boards }
    }
}

impl SheetItems {
    /// Build naturally ordered symbols and local net targets from an explicitly scoped snapshot.
    fn read(project: &Project) -> Self {
        let mut symbols: Vec<_> = project
            .symbols()
            .iter()
            .map(|symbol| {
                let reference = project.reference(symbol);
                let value = project.display_value(symbol);
                let reference = if reference.is_empty() { symbol.id() } else { reference };
                // Reference and value, two spaces apart, as PCBcraft Next lists them.
                let item = Item {
                    label: if value.is_empty() { reference.clone() } else { format!("{reference}  {value}") },
                    tip: symbol.definition.name.clone(),
                    target: Some((symbol.id(), symbol.position)),
                };
                (reference, item)
            })
            .collect();
        symbols.sort_by(|a, b| natural(&a.0, &b.0));
        let symbols = symbols.into_iter().map(|(_, item)| item).collect();

        let connectivity = project.connectivity();
        let mut wire_for_net: Vec<Option<(String, Point)>> = vec![None; connectivity.nets.len()];
        for wire in project.wires() {
            let Some(index) = wire.endpoints().into_iter().find_map(|end| connectivity.net_index_for_endpoint(end)) else { continue };
            if wire_for_net[index].is_none()
                && let Some(at) = project.endpoint_position(wire.endpoints()[0])
            {
                wire_for_net[index] = Some((wire.id(), at));
            }
        }
        let nets = connectivity
            .nets
            .iter()
            .zip(wire_for_net)
            .enumerate()
            .map(|(index, (pins, target))| Item {
                label: connectivity.net_name(index),
                tip: if pins.is_empty() {
                    if connectivity.net_names(index).is_empty() { "Free wire".into() } else { "No component pins".into() }
                } else {
                    format!("{} pins · {}", pins.len(), pin_labels(project, pins))
                },
                target,
            })
            .collect();
        Self { target: project.sheet_target(), name: project.sheet_name().to_owned(), ancestors: Vec::new(), page: project.page(), symbols, nets }
    }
}

/// Cache a bounded pre-order traversal, so sibling order remains the project's authored order.
fn append_sheet_tree(project: &Project, target: SheetTarget, ancestors: &[SheetTarget], out: &mut Vec<SheetItems>) {
    let Some(projection) = project.for_sheet(target) else {
        return;
    };
    let mut row = SheetItems::read(&projection);
    row.ancestors = ancestors.to_vec();
    out.push(row);
    let mut path = ancestors.to_vec();
    path.push(target);
    for child in project.sheets().filter(|s| project.parent_sheet(s.target) == Some(target)) {
        append_sheet_tree(project, child.target, &path, out);
    }
}

/// Name a net's pins as REFERENCE.PIN, as the Net Inspector does.
fn pin_labels(project: &Project, pins: &[Terminal]) -> String {
    pins.iter()
        .filter_map(|&pin| Some(format!("{}.{}", project.reference(project.terminal_symbol(pin)?), pin.number())))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Compare references so that runs of digits order by value: C1, C2, C10, R1.
fn natural(a: &str, b: &str) -> Ordering {
    let split = |text: &str| {
        let digits = text.len() - text.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (prefix, number) = text.split_at(text.len() - digits);
        (prefix.to_owned(), number.parse::<u64>().ok())
    };
    split(a).cmp(&split(b)).then_with(|| a.cmp(b))
}

#[derive(Debug)]
pub(crate) struct ProjectBrowser {
    pub(crate) open: bool,
    /// Rows folded or unfolded away from their default.
    toggled: HashMap<Node, bool>,
    lists: Option<Lists>,
    /// Whether the card is folded to its header.
    pub(super) collapsed: bool,
    rect: Rect,
    /// Folding rows the tree drew in its last pass, top to bottom, each with its state and
    /// depth. The live window commands read them, which the browser build does not have.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    shown: Vec<(Node, bool, usize)>,
    /// What the last pass drew `shown` for. The rows are those of nothing else.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    drawn: Option<Shows>,
}

/// What a tree's folding rows depend on besides the project and the folds: the view, its
/// document, and whether the Pins and the Pads filter add their rows.
pub(super) type Shows = (ViewId, DocumentTarget, bool, bool);

impl Default for ProjectBrowser {
    /// The Browser starts open, as KiCad's hierarchy navigator and PCBcraft Next's Browser do.
    fn default() -> Self {
        Self { open: true, toggled: HashMap::new(), lists: None, collapsed: false, rect: Rect::NOTHING, shown: Vec::new(), drawn: None }
    }
}

impl ProjectBrowser {
    /// Remember visibility and header collapse without cached project objects or selection.
    pub(super) fn saved_state(&self) -> [bool; 2] {
        [self.open, self.collapsed]
    }

    /// Restore layout with a fresh document cache.
    pub(super) fn from_state([open, collapsed]: [bool; 2]) -> Self {
        Self { open, collapsed, ..Self::default() }
    }

    /// Record `node` as expanded or folded. The record overrides the row's default state until
    /// the project's root sheet changes.
    fn fold(&mut self, node: Node, open: bool) {
        self.toggled.insert(node, open);
    }

    /// The address and state of each folding row the tree drew in its last pass, top to bottom.
    /// An address is the row's `ui.handles` name after `browser:<view>:`. A card that is closed
    /// or folded to its header draws no tree and keeps the rows of its last one. There are none
    /// when that pass drew something else than the window shows now as `shows` of `project`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn rows(&self, shows: Shows, project: &Arc<Project>) -> impl ExactSizeIterator<Item = (String, bool)> + '_ {
        let shown = if self.current(shows, project) { self.shown.as_slice() } else { &[] };
        shown.iter().map(|&(node, open, _)| (node.key(), open))
    }

    /// Whether the last pass drew its rows for `shows` of `project`. A change of view, document,
    /// Pins or Pads filter, or project since then makes them the rows of an earlier tree.
    #[cfg(not(target_arch = "wasm32"))]
    fn current(&self, shows: Shows, project: &Arc<Project>) -> bool {
        self.drawn == Some(shows) && self.lists.as_ref().is_some_and(|lists| Arc::ptr_eq(&lists.project, project))
    }

    /// Expand or fold the drawn row at `address`, as its disclosure arrow does. Return false
    /// and change nothing when the last drawn tree has no folding row with that address, or
    /// drew something else than the window shows now as `shows` of `project`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_row(&mut self, shows: Shows, project: &Arc<Project>, address: &str, open: bool) -> bool {
        if !self.current(shows, project) {
            return false;
        }
        let Some(node) = self.shown.iter().map(|row| row.0).find(|node| node.key() == address) else {
            return false;
        };
        self.settle(node, open);
        self.fold(node, open);
        true
    }

    /// Give the drawn row of `node` its new state ahead of the next draw. A fold takes the rows
    /// below the row out of the drawn rows at once, so a live command that arrives before that
    /// draw neither lists nor changes a hidden row. An expanded row gets the rows below it at
    /// the next draw.
    fn settle(&mut self, node: Node, open: bool) {
        let Some(index) = self.shown.iter().position(|row| row.0 == node) else {
            return;
        };
        let mut rows = self.shown.iter_mut().skip(index);
        let Some(row) = rows.next() else {
            return;
        };
        row.1 = open;
        let depth = row.2;
        if !open {
            let below = rows.take_while(|row| row.2 > depth).count();
            self.shown.drain(index + 1..index + 1 + below);
        }
    }

    /// The actual visible card, including its collapsed header, or no rectangle while hidden.
    pub(crate) fn rect(&self) -> Rect {
        if self.open { self.rect } else { Rect::NOTHING }
    }

    /// Float the common project tree over the schematic canvas without changing its geometry.
    /// Board hosts use the same contents in their bounded Browser area above Layers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show(
        &mut self,
        ui: &Ui,
        panel: &mut workspace::panels::Panel,
        canvas: Rect,
        dock: Rect,
        session: &Session,
        view: ViewId,
        active: DocumentTarget,
        selected: &Selection,
        footprints: &BTreeSet<String>,
        filters: crate::selection_filters::Filters,
        inspection: &[pcbcraft_engine::board::correspondence::Source],
        hidden: &BTreeSet<String>,
        can_close_project: bool,
        block_actions: (bool, bool),
    ) -> Option<Action> {
        self.rect = Rect::NOTHING;
        if !self.open {
            return None;
        }
        let snapshot = session.snapshot()?;
        let mut action = None;
        let (card, toggle, close) = panel.show_browser(ui, egui::Id::unique("project_browser"), view.0, canvas, dock, self.collapsed, |ui| {
            action = self.tree(
                ui,
                snapshot,
                view,
                active,
                selected,
                footprints,
                filters,
                inspection,
                hidden,
                None,
                can_close_project,
                block_actions,
                true,
            );
        });
        if close {
            self.open = false;
        }
        if toggle {
            self.collapsed = !self.collapsed;
        }
        self.rect = card;
        action
    }

    /// The focused workspace determines which documents the Browser can navigate.
    /// Both trees retain their fold state across workspace changes.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tree(
        &mut self,
        ui: &mut Ui,
        snapshot: Arc<Project>,
        view: ViewId,
        active: DocumentTarget,
        selected: &Selection,
        footprints: &BTreeSet<String>,
        filters: crate::selection_filters::Filters,
        inspection: &[pcbcraft_engine::board::correspondence::Source],
        hidden: &BTreeSet<String>,
        mut zones: Option<&mut crate::board_drawing::State>,
        can_close_project: bool,
        block_actions: (bool, bool),
        can_renumber: bool,
    ) -> Option<Action> {
        let mut shown = std::mem::take(&mut self.shown);
        shown.clear();
        self.drawn = Some((view, active, filters.pins, filters.pads));
        if !self.lists.as_ref().is_some_and(|lists| Arc::ptr_eq(&lists.project, &snapshot)) {
            if self.lists.as_ref().is_some_and(|lists| lists.project.sheet_target() != snapshot.sheet_target()) {
                self.toggled.clear();
            }
            self.lists = Some(Lists::read(snapshot));
        }
        let lists = self.lists.as_ref()?;
        let mut tree = Tree {
            ancestors: lists.sheets.iter().find(|s| active == DocumentTarget::Sheet(s.target)).map_or(&[][..], |s| s.ancestors.as_slice()),
            toggled: &self.toggled,
            view,
            active,
            sheets: &lists.sheets,
            sheet_count: lists.sheets.len(),
            can_close_project,
            can_save_block: block_actions.0,
            can_insert_block: block_actions.1,
            can_renumber,
            folded: None,
            reset: None,
            picked: None,
            shown,
        };
        if tree.branch(ui, Node::Project, 0, TreeIcon::Folder, &lists.project.name, false, None) {
            if matches!(active, DocumentTarget::Sheet(_)) && tree.branch(ui, Node::Sheets, 1, TreeIcon::Folder, "Sheets", false, None) {
                for items in &lists.sheets {
                    if items.ancestors.iter().any(|parent| !tree.open(Node::Sheet(*parent))) {
                        continue;
                    }
                    let depth = items.ancestors.len();
                    let sheet = items.target;
                    if !tree.branch(
                        ui,
                        Node::Sheet(sheet),
                        2 + depth,
                        TreeIcon::Sheet,
                        &items.name,
                        active == DocumentTarget::Sheet(sheet),
                        Some(Action::OpenDocument(DocumentTarget::Sheet(sheet))),
                    ) {
                        continue;
                    }
                    for (node, icon, title, items, current) in [
                        (Node::Symbols(sheet), ToolIcon::Symbol, "Symbols", &items.symbols, &selected.symbols),
                        (Node::Nets(sheet), ToolIcon::Wire, "Nets", &items.nets, &selected.wires),
                    ] {
                        if !tree.branch(ui, node, 3 + depth, TreeIcon::Tool(icon), title, false, None) {
                            continue;
                        }
                        if items.is_empty() {
                            empty_row(ui, 4 + depth, if matches!(node, Node::Symbols(_)) { "No symbols placed" } else { "No connected nets" });
                        }
                        for (index, item) in items.iter().enumerate() {
                            let id = item.target.as_ref().map(|(id, _)| id.as_str());
                            let row = TreeRow {
                                depth: 4 + depth,
                                fold: None,
                                icon: Some(TreeIcon::Tool(icon)),
                                label: &item.label,
                                accessibility_label: None,
                                tip: &item.tip,
                                selected: active == DocumentTarget::Sheet(sheet) && id.is_some_and(|id| current.contains(id)),
                            };
                            let widget = id.map_or_else(|| ui.make_persistent_id((node, index)), |id| ui.make_persistent_id((node, id)));
                            if let Some((id, at)) = &item.target {
                                let kind = if matches!(node, Node::Nets(_)) { "net" } else { "symbol" };
                                tree.item(
                                    ui,
                                    widget,
                                    &row,
                                    format!("{kind}:{}:{id}", sheet.id()),
                                    Action::Schematic {
                                        sheet,
                                        pick: Pick { id: id.clone(), wire: matches!(node, Node::Nets(_)), at: *at },
                                        zoom: false,
                                    },
                                );

                                if filters.pins
                                    && matches!(node, Node::Symbols(_))
                                    && let Some(number) = id.strip_prefix("symbol-").and_then(|id| id.parse::<u64>().ok())
                                    && tree.branch(ui, Node::Pins(sheet, number), 5 + depth, TreeIcon::Folder, "Pins", false, None)
                                    && let Some(project) = lists.project.for_sheet(sheet)
                                    && let Some(symbol) = project.symbols().iter().find(|symbol| symbol.id() == *id)
                                {
                                    for terminal in symbol.terminals() {
                                        let source = pcbcraft_engine::board::correspondence::Source::Terminal(
                                            pcbcraft_engine::board::correspondence::TerminalTarget { sheet, terminal },
                                        );
                                        let label = format!("Pin {}.{}", project.reference(symbol), terminal.number());
                                        let row = TreeRow {
                                            depth: 6 + depth,
                                            fold: None,
                                            icon: None,
                                            label: &label,
                                            accessibility_label: Some(&label),
                                            tip: "",
                                            selected: inspection.contains(&source),
                                        };
                                        let number = terminal.number();
                                        tree.item(
                                            ui,
                                            ui.make_persistent_id((node, id, number)),
                                            &row,
                                            format!("pin:{}:{id}:{number}", sheet.id()),
                                            Action::Inspection { source, modifiers: ui.input(|input| input.modifiers) },
                                        );
                                    }
                                }
                            } else {
                                workspace::browser_row(ui, widget, &row, None);
                            }
                        }
                    }
                }
            }
            if !matches!(active, DocumentTarget::Sheet(_)) && tree.branch(ui, Node::Boards, 1, TreeIcon::Folder, "Boards", false, None) {
                for board in &lists.boards {
                    if !tree.branch(
                        ui,
                        Node::Board(board.target),
                        2,
                        TreeIcon::Board,
                        &board.name,
                        active == DocumentTarget::Board(board.target),
                        Some(Action::OpenDocument(DocumentTarget::Board(board.target))),
                    ) {
                        continue;
                    }
                    if let Some(view) = lists.project.board_view(board.target) {
                        tree.board_navigation(ui, board, view);
                        if let Some(state) = zones.as_deref_mut() {
                            tree.zone_rows(ui, board, view, state);
                        }
                    }
                    let node = Node::Footprints(board.target);
                    if !tree.branch(ui, node, 3, TreeIcon::Board, "Footprints", false, None) {
                        continue;
                    }
                    if board.footprints.is_empty() {
                        empty_row(ui, 4, "No footprints placed");
                    }
                    for item in &board.footprints {
                        let Some((id, at)) = &item.target else {
                            continue;
                        };
                        let access = format!("Footprint {}", item.label);
                        let row = TreeRow {
                            depth: 4,
                            fold: None,
                            icon: Some(TreeIcon::Board),
                            label: &item.label,
                            accessibility_label: Some(&access),
                            tip: &item.tip,
                            selected: active == DocumentTarget::Board(board.target) && footprints.contains(id),
                        };
                        tree.item(
                            ui,
                            ui.make_persistent_id((node, id)),
                            &row,
                            format!("footprint:{}:{id}", board.target.board),
                            Action::Footprint { board: board.target, id: id.clone(), at: *at, zoom: false },
                        );
                        if filters.pads
                            && let Some(number) = id.strip_prefix("footprint-").and_then(|id| id.parse::<u64>().ok())
                            && tree.branch(ui, Node::Pads(board.target, number), 5, TreeIcon::Folder, "Pads", false, None)
                            && let Some(view) = lists.project.board_view(board.target)
                            && let Some(footprint) = view.footprints().find(|footprint| footprint.id == *id)
                        {
                            for pad in footprint.pads {
                                if !crate::board_canvas::pad_visible(&pad, view, hidden) {
                                    continue;
                                }
                                let number = &pad.number;
                                let Some(pad) = pcbcraft_engine::board::Pad::parse(id, number) else { continue };
                                let source = pcbcraft_engine::board::correspondence::Source::Pad(pcbcraft_engine::board::correspondence::PadTarget {
                                    board: board.target,
                                    pad: pad.on_board(board.target.board),
                                });
                                let label = format!("Pad {}.{}", footprint.reference, pad.inspect()["pad"].as_str().unwrap_or_default());
                                let row = TreeRow {
                                    depth: 6,
                                    fold: None,
                                    icon: None,
                                    label: &label,
                                    accessibility_label: Some(&label),
                                    tip: "",
                                    selected: inspection.contains(&source),
                                };
                                tree.item(
                                    ui,
                                    ui.make_persistent_id((node, id, number)),
                                    &row,
                                    format!("pad:{}:{id}:{number}", board.target.board),
                                    Action::Inspection { source, modifiers: ui.input(|input| input.modifiers) },
                                );
                            }
                        }
                    }
                }
            }
        }
        let Tree { picked, folded, reset, shown, .. } = tree;
        self.shown = shown;
        if let Some((node, open)) = folded {
            self.settle(node, open);
            self.fold(node, open);
        }
        if let Some(node) = reset {
            // The row returns to a default only the next draw works out: no rows until then.
            if self.toggled.remove(&node).is_some() {
                self.drawn = None;
            }
        }
        picked
    }
}

/// Only transient fold and click intents are collected while snapshot data is borrowed.
struct Tree<'a> {
    view: ViewId,
    toggled: &'a HashMap<Node, bool>,
    ancestors: &'a [SheetTarget],
    active: DocumentTarget,
    sheets: &'a [SheetItems],
    sheet_count: usize,
    can_close_project: bool,
    can_save_block: bool,
    can_insert_block: bool,
    can_renumber: bool,
    folded: Option<(Node, bool)>,
    reset: Option<Node>,
    picked: Option<Action>,
    /// Every folding row drawn in this pass, top to bottom, with its state and depth.
    shown: Vec<(Node, bool, usize)>,
}

impl Tree<'_> {
    /// A Paper submenu listing every size and both orientations, with the sheet's current
    /// choices checked. Picking a row asks the host to run `sheet.set_page`.
    fn paper_menu(&mut self, ui: &mut Ui, menu: &str, sheet: SheetTarget, page: Page) {
        MenuItem::new("Paper").named(&format!("{menu}:paper")).submenu(ui, |ui| {
            for paper in Paper::ALL {
                if MenuItem::new(paper.label()).named(&format!("{menu}:paper:{}", paper.as_str())).choice(page.paper() == paper).show(ui) {
                    self.picked = Some(Action::SetPage { sheet, paper, orientation: page.orientation() });
                }
            }
            pcbcraft_chrome::menu::separator(ui);
            for orientation in Orientation::ALL {
                if MenuItem::new(orientation.label())
                    .named(&format!("{menu}:paper:{}", orientation.as_str()))
                    .choice(page.orientation() == orientation)
                    .show(ui)
                {
                    self.picked = Some(Action::SetPage { sheet, paper: page.paper(), orientation });
                }
            }
        });
    }

    /// A Frame submenu offering a plain border and every bundled template, with the sheet's
    /// current choice checked. Picking a row asks the host to run `sheet.set_template`.
    fn frame_menu(&mut self, ui: &mut Ui, menu: &str, sheet: SheetTarget, page: Page) {
        MenuItem::new("Frame").named(&format!("{menu}:frame")).submenu(ui, |ui| {
            if MenuItem::new("None").named(&format!("{menu}:frame:none")).choice(page.template().is_none()).show(ui) {
                self.picked = Some(Action::SetTemplate { sheet, template: None });
            }
            for frame in template::bundled() {
                let current = page.template().is_some_and(|current| std::ptr::eq(current, frame));
                let reference = frame.reference();
                if MenuItem::new(frame.title())
                    .named(&format!("{menu}:frame:{}:{}:{}", reference.library, reference.name, reference.revision))
                    .choice(current)
                    .show(ui)
                {
                    self.picked = Some(Action::SetTemplate { sheet, template: Some(reference) });
                }
            }
        });
    }

    /// Cache names only when expanded. Membership indices belong to this project snapshot.
    fn board_navigation(&mut self, ui: &mut Ui, items: &BoardItems, view: pcbcraft_engine::board::view::BoardView<'_>) {
        let board = items.target;
        if self.branch(ui, Node::BoardNets(board), 3, TreeIcon::Tool(ToolIcon::Wire), "Nets", false, None) {
            let nets = items.nets.get_or_init(|| {
                let members: BTreeSet<_> = view.footprints().flat_map(|fp| fp.pads.into_iter().filter_map(|pad| pad.net_membership)).collect();
                let mut nets: Vec<_> = members.into_iter().filter_map(|member| Some((member, view.net_membership_name(member)?))).collect();
                nets.sort_by(|a, b| natural(&a.1, &b.1));
                nets
            });
            if nets.is_empty() {
                empty_row(ui, 4, "No connected nets");
            }
            for (membership, name) in nets {
                self.board_row(
                    ui,
                    format!("board_net:{}:{membership}", board.board),
                    name,
                    "Highlight net",
                    Action::HighlightNet { board, membership: *membership },
                );
            }
        }
        if self.branch(ui, Node::Layers(board), 3, TreeIcon::Folder, "Board layers", false, None) {
            let layers = items.layers.get_or_init(|| {
                let layers = crate::board_panels::ordered_layers(view);
                layers.iter().map(|layer| (layer.id.to_string(), crate::board_panels::layer_name(layer, &layers).to_owned())).collect()
            });
            for (id, name) in layers {
                self.board_row(ui, format!("layer:{}:{id}", board.board), name, "Set active layer", Action::ActivateLayer { board, id: id.clone() });
            }
        }
    }

    /// Cache authored zone labels with the project snapshot. Selection and hover belong
    /// to the active pane, while fill availability can change without a new snapshot.
    fn zone_rows(
        &mut self,
        ui: &mut Ui,
        items: &BoardItems,
        view: pcbcraft_engine::board::view::BoardView<'_>,
        state: &mut crate::board_drawing::State,
    ) {
        // An empty folder would push down Footprints and reduce the dock space left for Layers.
        if view.zones().is_empty() {
            return;
        }
        let board = items.target;
        let node = Node::Zones(board);
        if !self.branch(ui, node, 3, TreeIcon::Folder, "Zones", false, None) {
            return;
        }
        let rows = items.zones.get_or_init(|| {
            let names: HashMap<_, _> = view
                .inspect_zone_nets()
                .ok()
                .into_iter()
                .flat_map(|rows| crate::board_net_choice::net_choices(&rows))
                .filter_map(|choice| Some((choice.id?, choice.label)))
                .collect();
            let layers = crate::board_panels::ordered_layers(view);
            let mut rows = Vec::new();
            let mut duplicates = HashMap::new();
            for (index, zone) in view.zones().iter().enumerate() {
                let name = names.get(&zone.net).cloned().unwrap_or_else(|| crate::board_appearance::unnamed_net(zone.net));
                let sides = layers
                    .iter()
                    .filter(|layer| zone.on_layer(layer.id))
                    .map(|layer| crate::board_panels::layer_name(layer, &layers))
                    .collect::<Vec<_>>()
                    .join(", ");
                let label = format!("{name} · {sides}");
                let count = duplicates.entry(label.clone()).or_insert(0);
                *count += 1;
                let label = if *count == 1 { label } else { format!("{label} ({count})") };
                let tip = format!("Zone {} · {label} · Priority {}", index + 1, zone.options.priority);
                rows.push((zone.id, label, tip));
            }
            rows
        });
        let active = self.active == DocumentTarget::Board(board);
        let selected = state.selection();
        let fill = view.filled_zones();
        let filled: BTreeSet<_> = fill
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .into_iter()
            .flat_map(|fill| &fill.zones)
            .filter(|z| !z.islands.is_empty())
            .map(|z| z.id)
            .collect();
        for (id, label, tip) in rows {
            let status = match &fill {
                _ if !view.zone_fill_enabled() => "Unfilled",
                Some(Ok(_)) if filled.contains(id) => "Filled",
                Some(Ok(_)) => "No filled copper",
                Some(Err(_)) => "Fill unavailable",
                None => "Fill pending",
            };
            let row = TreeRow {
                depth: 4,
                fold: None,
                icon: Some(TreeIcon::Tool(ToolIcon::Zone)),
                label,
                accessibility_label: Some(tip),
                tip: &format!("{tip} · {status}"),
                selected: active && selected.contains(id),
            };
            let hovered = self.item(
                ui,
                ui.make_persistent_id((node, id)),
                &row,
                format!("zone:{}:{id}", board.board),
                Action::Zone { board, id: *id, zoom: false },
            );
            if active && hovered {
                state.browser_hover = Some(*id);
            }
        }
    }

    /// These rows change view state without opening a context menu or selecting geometry.
    fn board_row(&mut self, ui: &mut Ui, key: String, label: &str, tip: &str, action: Action) {
        let access = format!("{tip} {label}");
        let row = TreeRow { depth: 4, fold: None, icon: None, label, accessibility_label: Some(&access), tip, selected: false };
        let handle = format!("browser:{}:{key}", self.view.0);
        if workspace::browser_row(ui, ui.make_persistent_id(&handle), &row, Some(handle)).clicked {
            self.picked = Some(action);
        }
    }

    /// A single click may navigate sheets or boards within the current workspace, never across it.
    fn same_workspace(&self, action: &Action) -> bool {
        matches!(
            (self.active, action.target()),
            (DocumentTarget::Sheet(_), Some(DocumentTarget::Sheet(_))) | (DocumentTarget::Board(_), Some(DocumentTarget::Board(_)))
        )
    }

    /// Document and object rows share the same explicit open action.
    fn open_menu(&mut self, ui: &mut Ui, menu: &str, action: &Action) -> bool {
        let Some(label) = action.open_label() else {
            return false;
        };
        let clicked = MenuItem::new(label).named(&format!("{menu}:open")).show(ui);
        if clicked {
            self.picked = Some(action.clone());
        }
        clicked
    }

    /// Select objects on ordinary clicks only in their workspace; explicit opens retain the
    /// existing revision-checked navigation, selection and centering path. In their workspace,
    /// a double click or the context menu's Zoom to Selection selects and frames the object.
    /// Return hover independently of selection so a preview never changes editing targets.
    fn item(&mut self, ui: &mut Ui, id: egui::Id, row: &TreeRow<'_>, key: String, action: Action) -> bool {
        let handle = format!("browser:{}:{key}", self.view.0);
        let response = workspace::browser_row(ui, id, row, Some(handle.clone()));
        let zoomed = action.zoomed().filter(|_| self.same_workspace(&action));
        pcbcraft_chrome::menu::context(&response.response, |ui| {
            let menu = format!("{handle}:menu");
            self.open_menu(ui, &menu, &action);
            if let Some(zoomed) = &zoomed
                && MenuItem::new("Zoom to Selection").tool_icon(ToolIcon::ZoomSelection).named(&format!("{menu}:zoom_to_selection")).show(ui)
            {
                self.picked = Some(zoomed.clone());
            }
        });
        if let Some(zoomed) = zoomed.filter(|_| response.response.double_clicked()) {
            self.picked = Some(zoomed);
        } else if response.clicked && self.same_workspace(&action) {
            self.picked = Some(action);
        }
        response.response.hovered()
    }

    /// Explicit folds win; otherwise unfold the path to the active child document.
    fn open(&self, node: Node) -> bool {
        self.toggled
            .get(&node)
            .copied()
            .unwrap_or_else(|| node.open_by_default(self.active) || matches!(node,Node::Sheet(sheet) if self.ancestors.contains(&sheet)))
    }

    /// Body clicks navigate within the current workspace or fold other branches. Context menus
    /// explicitly cross workspaces; sheet lifecycle actions retain their bounds.
    #[allow(clippy::too_many_arguments)]
    fn branch(&mut self, ui: &mut Ui, node: Node, depth: usize, icon: TreeIcon, label: &str, selected: bool, pick: Option<Action>) -> bool {
        let open = self.open(node);
        self.shown.push((node, open, depth));
        let access = matches!(node, Node::Board(_)).then(|| format!("Board {label}"));
        let row = TreeRow { depth, fold: Some(open), icon: Some(icon), label, accessibility_label: access.as_deref(), tip: "", selected };
        let handle = format!("browser:{}:{}", self.view.0, node.key());
        let response = workspace::browser_row(ui, ui.make_persistent_id(("project_browser", node)), &row, Some(handle.clone()));
        if pick.is_some() || matches!(node, Node::Project | Node::Sheets | Node::Sheet(_)) {
            pcbcraft_chrome::menu::context(&response.response, |ui| {
                let menu = format!("{handle}:menu");
                if node == Node::Project
                    && MenuItem::new("Close Project").named(&format!("{menu}:close_project")).enabled(self.can_close_project).show(ui)
                {
                    self.picked = Some(Action::CloseProject);
                }
                if let Some(pick) = &pick
                    && self.open_menu(ui, &menu, pick)
                {
                    self.reset = Some(node);
                }
                if matches!(node, Node::Sheet(_) | Node::Board(_))
                    && MenuItem::new("Update PCB from schematic…").tool_icon(ToolIcon::Sync).named(&format!("{menu}:update_pcb")).show(ui)
                {
                    self.picked = Some(Action::UpdatePcb);
                }
                if matches!(node, Node::Board(_))
                    && MenuItem::new("Renumber by position…")
                        .tool_icon(ToolIcon::Annotate)
                        .named(&format!("{menu}:renumber_references"))
                        .enabled(self.can_renumber)
                        .show(ui)
                {
                    self.picked = Some(Action::RenumberReferences);
                }
                if matches!(node, Node::Sheets | Node::Sheet(_))
                    && MenuItem::new("New Sheet…")
                        .tool_icon(ToolIcon::Sheet)
                        .named(&format!("{menu}:new_sheet"))
                        .enabled(self.sheet_count < pcbcraft_engine::sheets::MAX_SHEETS)
                        .show(ui)
                {
                    self.picked = Some(Action::ManageSheet { command: pcbcraft_engine::sheets::CREATE_SHEET, sheet: None });
                }
                if let Node::Sheet(sheet) = node {
                    if MenuItem::new("Rename Sheet…").named(&format!("{menu}:rename_sheet")).show(ui) {
                        self.picked = Some(Action::ManageSheet { command: pcbcraft_engine::sheets::RENAME_SHEET, sheet: Some(sheet) });
                    }
                    if MenuItem::new("Save Sheet as Block…").named(&format!("{menu}:save_block")).enabled(self.can_save_block).show(ui) {
                        self.picked = Some(Action::SaveBlock(sheet));
                    }
                    if MenuItem::new("Delete Sheet…")
                        .named(&format!("{menu}:delete_sheet"))
                        .tool_icon(ToolIcon::Delete)
                        .danger()
                        .enabled(self.sheet_count > 1)
                        .show(ui)
                    {
                        self.picked = Some(Action::ManageSheet { command: pcbcraft_engine::sheets::DELETE_SHEET, sheet: Some(sheet) });
                    }
                    pcbcraft_chrome::menu::separator(ui);
                    if MenuItem::new("Insert Block…").named(&format!("{menu}:insert_block")).enabled(self.can_insert_block).show(ui) {
                        self.picked = Some(Action::InsertBlock(sheet));
                    }
                    if let Some(page) = self.sheets.iter().find(|row| row.target == sheet).and_then(|row| row.page) {
                        self.paper_menu(ui, &menu, sheet, page);
                        self.frame_menu(ui, &menu, sheet, page);
                    }
                }
            });
        }
        if response.fold {
            self.folded = Some((node, !open));
        }
        if response.clicked {
            if let Some(pick) = pick.filter(|pick| self.same_workspace(pick)) {
                self.reset = Some(node);
                self.picked = Some(pick);
            } else {
                self.folded = Some((node, !open));
            }
        }
        open
    }
}

/// Empty lists use the shared row metrics, aligned with their future item labels.
fn empty_row(ui: &mut Ui, depth: usize, label: &str) {
    workspace::browser_row(
        ui,
        ui.make_persistent_id(("browser_empty", label, depth)),
        &TreeRow { depth, fold: None, icon: None, label, accessibility_label: None, tip: "", selected: false },
        None,
    );
}

#[cfg(test)]
mod tests {
    mod navigation;
    use std::cmp::Ordering;

    use egui_kittest::{Harness, kittest::Queryable};
    use pcbcraft_engine::{CONNECT_PINS, PLACE_RESISTOR, SET_SYMBOL_FIELDS};
    use serde_json::json;

    use super::{Lists, natural};
    use crate::{PcbApp, tests::click};

    #[test]
    fn references_sort_by_number() {
        let mut references = vec!["R10", "C1", "R2", "R1", "LED"];
        references.sort_by(|a, b| natural(a, b));
        assert_eq!(references, ["C1", "LED", "R1", "R2", "R10"]);
        assert_eq!(natural("R01", "R1"), Ordering::Less);
    }

    /// Real Browser lists order by reference whether the displayed value has a suffix or
    /// ends in digits. Sorting never reorders the project or changes row targets.
    #[test]
    fn symbol_lists_sort_references_independently_of_values() {
        let mut app = wired_app();
        for value in ["1k", "1000"] {
            for (symbol, reference) in [("symbol-2", "R10"), ("symbol-3", "R2")] {
                app.session
                    .execute(
                        SET_SYMBOL_FIELDS,
                        &json!({"symbol":symbol,"reference":reference,"value":value,"expected_revision":app.session.revision()}),
                    )
                    .unwrap();
            }
            let before = app.session.inspect();
            let lists = Lists::read(app.session.snapshot().unwrap());
            let expected = [format!("R2  {value}"), format!("R10  {value}")];
            assert_eq!(lists.sheets[0].symbols.iter().map(|item| &item.label).collect::<Vec<_>>(), expected.iter().collect::<Vec<_>>());
            assert_eq!(lists.sheets[0].symbols[0].target.as_ref().unwrap().0, "symbol-3");
            assert_eq!(lists.sheets[0].symbols[1].target.as_ref().unwrap().0, "symbol-2");
            assert_eq!(app.session.inspect(), before);
        }
    }

    /// Two connected resistors, R1 at the origin and R2 to its right.
    fn wired_app() -> PcbApp {
        let mut app = PcbApp::default();
        app.session.execute("project.new", &json!({"name": "Divider"})).unwrap();
        for (x, revision) in [(0, 1), (20_000_000, 2)] {
            app.session.execute(PLACE_RESISTOR, &json!({"x_nm": x, "y_nm": 0, "expected_revision": revision})).unwrap();
        }
        app.session
            .execute(
                CONNECT_PINS,
                &json!({"from": {"symbol": "symbol-2", "terminal": "2"}, "to": {"symbol": "symbol-3", "terminal": "1"}, "expected_revision": 3}),
            )
            .unwrap();
        app
    }

    /// The tree opens on the project's sheet; Symbols and Nets unfold to sheet-local lists, and
    /// picking a row selects that item without editing the project.
    #[test]
    fn browser_lists_and_selects_sheet_items_without_editing() {
        let mut harness = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app| app.frame(ui), wired_app());
        harness.run();
        harness.get_by_label("Collapse Divider");
        harness.get_by_label("Main");
        assert!(harness.query_by_label("R1  R").is_none(), "item lists start folded");

        click(&mut harness, "Expand Symbols");
        click(&mut harness, "R2  R");
        assert_eq!(harness.state().views.active.schematic.selection.single_symbol(), Some("symbol-3"));
        assert_eq!(harness.state().views.active.schematic.selection.single_wire(), None);

        click(&mut harness, "Expand Nets");
        click(&mut harness, "Net-0001");
        assert_eq!(harness.state().views.active.schematic.selection.single_symbol(), None);
        assert_eq!(harness.state().views.active.schematic.selection.single_wire(), Some("wire-4"));
        assert_eq!(harness.state().session.revision(), 4);

        click(&mut harness, "Collapse Symbols");
        assert!(harness.query_by_label("R2  R").is_none());
        harness.get_by_label("Net-0001");
    }

    /// The Browser floats over the canvas: showing or hiding it leaves the canvas's size alone,
    /// and Fit keeps the drawing clear of the card.
    #[test]
    fn browser_floats_over_the_canvas_without_resizing_it() {
        let mut harness = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app| app.frame(ui), wired_app());
        harness.run();
        let canvas = harness.get_by_label("Schematic canvas").rect();
        let card = harness.get_by_label("Collapse Browser").rect();
        assert!(canvas.contains_rect(card), "card {card:?} floats inside canvas {canvas:?}");

        click(&mut harness, "Fit schematic");
        let app = harness.state();
        let project = app.session.project().unwrap();
        let covered = app.browser.rect().right() - canvas.left();
        assert!(covered > 0.0);
        for symbol in project.symbols() {
            let at = app.views.active.camera.screen(symbol.position, canvas);
            assert!(at.x > canvas.left() + covered, "{} at {at:?} is under the Browser", symbol.id());
        }

        click(&mut harness, "View");
        click(&mut harness, "Toggle Browser");
        assert_eq!(harness.get_by_label("Schematic canvas").rect(), canvas);
        assert_eq!(harness.state().browser.rect(), egui::Rect::NOTHING);
    }

    /// Clicking a sheet name never folds it; only its arrow does. The header folds the card,
    /// and View › Browser hides it and brings it back.
    #[test]
    fn browser_folds_by_arrow_and_reopens_from_the_view_tab() {
        let mut harness = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app| app.frame(ui), wired_app());
        harness.run();
        click(&mut harness, "Main");
        harness.get_by_label("Symbols");
        click(&mut harness, "Collapse Main");
        assert!(harness.query_by_label("Symbols").is_none());

        click(&mut harness, "Collapse Browser");
        assert!(harness.query_by_label("Main").is_none());
        click(&mut harness, "Expand Browser");
        harness.get_by_label("Main");
        click(&mut harness, "View");
        click(&mut harness, "Toggle Browser");
        assert!(harness.query_by_label("Expand Browser").is_none() && harness.query_by_label("Collapse Browser").is_none());
        click(&mut harness, "Toggle Browser");
        harness.get_by_label("Main");
        assert_eq!(harness.state().session.revision(), 4);
    }

    /// Clicking a branch gives it keyboard focus. It folds with Left and unfolds with Right, without editing the project.
    #[test]
    fn focused_browser_rows_fold_with_the_arrow_keys() {
        let mut harness = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app| app.frame(ui), wired_app());
        harness.run();
        harness.get_by_label("Symbols");
        let row = harness.get_by_role_and_label(egui::accesskit::Role::Button, "Main");
        row.click();
        harness.run();
        harness.key_press(egui::Key::ArrowLeft);
        harness.run();
        assert!(harness.query_by_label("Symbols").is_none());
        harness.key_press(egui::Key::ArrowRight);
        harness.run();
        harness.get_by_label("Symbols");
        assert_eq!(harness.state().session.revision(), 4);
    }
}
