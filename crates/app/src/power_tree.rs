//! Read-only Power Tree card: the engine's deterministic power tree beside the schematic.
//!
//! Reads directly from the immutable project snapshot via [`Project::power_tree`] without
//! editing authored state, revision or undo history. Folds, selection and placement belong to
//! the window and are never saved.

use crate::PcbApp;
use egui::{Rect, Ui, vec2};
use pcbcraft_chrome::{
    controls, shell,
    supply_tree::{self, Kind},
    workspace::panels::{Panel, PanelState, Position},
};
use pcbcraft_engine::{
    Project,
    erc::power_tree::{
        ConverterBranch, NodeComponent, PowerTree, PowerTreeNode, ReferenceReason, SupplyRangeInfo, TerminalPin, VoltageInfo, VoltageRefInfo,
        VoltageStatus, VoltageWarning,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Size of the card when it first opens, reduced to the free canvas when that is smaller.
const SIZE: [f32; 2] = [560., 520.];

/// Cached power tree and deterministic JSON for one immutable project snapshot and revision.
struct CachedTree {
    project: Arc<Project>,
    revision: u64,
    result: Result<BuiltTree, String>,
}

struct BuiltTree {
    tree: PowerTree,
    json: String,
    /// The hierarchy in drawing order.
    rows: Vec<TreeRow>,
    /// Keep the same column spacing across branches, even when one is folded.
    depth: usize,
    /// Converters without a connected input, which no rail leads to.
    unfed: Vec<TreeRow>,
    /// Parts over their voltage rating that have no row in the tree, such as capacitors.
    others: Vec<TreeRow>,
}

impl BuiltTree {
    /// Lay the tree out once per revision; drawing only walks the finished rows.
    fn new(tree: PowerTree) -> Result<Self, String> {
        let json = serde_json::to_string_pretty(&tree).map_err(|error| error.to_string())?;
        let warnings: BTreeMap<&str, &VoltageWarning> = tree.voltage_warnings.iter().map(|warning| (warning.component.as_str(), warning)).collect();
        let mut rows = Vec::new();
        for root in &tree.roots {
            push_rail(&mut rows, root, root.rail.clone(), Vec::new(), &warnings);
        }
        let mut unfed = Vec::new();
        for converter in tree.converters.iter().filter(|converter| converter.input_rails.is_empty()) {
            let detail = format!("({}) — no connected input", converter.value);
            let path = format!("unfed/{}", converter.component);
            unfed.push(TreeRow::part(Kind::Converter, path, Vec::new(), &converter.component, &converter.reference, detail, &warnings));
        }
        let shown: BTreeSet<&str> = rows.iter().chain(&unfed).filter_map(|row| row.component.as_deref()).collect();
        let others = tree
            .voltage_warnings
            .iter()
            .filter(|warning| !shown.contains(warning.component.as_str()))
            .map(|warning| {
                let path = format!("other/{}", warning.component);
                TreeRow::part(Kind::Note, path, Vec::new(), &warning.component, &warning.reference, String::new(), &warnings)
            })
            .collect();
        let depth = rows.iter().map(|row| row.lines.len()).max().unwrap_or(0);
        Ok(Self { json, rows, depth, unfed, others, tree })
    }
}

/// One drawn row. `path` names it by the rails and parts above it, so folds and the selection
/// survive edits elsewhere in the tree.
struct TreeRow {
    path: String,
    /// Whether each level above continues below this row; see [`supply_tree::Row::lines`].
    lines: Vec<bool>,
    kind: Kind,
    parent: bool,
    name: String,
    detail: String,
    warning: Option<String>,
    label: String,
    tip: String,
    /// The component to find on the schematic; `None` for a rail.
    component: Option<String>,
}

impl TreeRow {
    /// A part's row, with the part's voltage rating warning if it has one.
    fn part(
        kind: Kind,
        path: String,
        lines: Vec<bool>,
        component: &str,
        reference: &str,
        detail: String,
        warnings: &BTreeMap<&str, &VoltageWarning>,
    ) -> Self {
        let role = match kind {
            Kind::Source => "Source",
            Kind::PowerSymbol => "Power symbol",
            Kind::Converter => "Converter",
            Kind::Load => "Load",
            Kind::Rail | Kind::Note => "Part",
        };
        let mut label = format!("{role} {reference}");
        if !detail.is_empty() {
            label = format!("{label} {detail}");
        }
        let mut tip = label.clone();
        let warning = warnings.get(component).map(|warning| {
            let short = short_warning(warning);
            label = format!("{label} — {short}");
            tip = format!("{tip}\n{}", warning.message);
            short
        });
        tip.push_str("\nClick to find it on the schematic");
        Self { path, lines, kind, parent: false, name: reference.to_owned(), detail, warning, label, tip, component: Some(component.to_owned()) }
    }
}

/// The existing rating finding in a few words. The row's tooltip has the full message.
fn short_warning(warning: &VoltageWarning) -> String {
    if warning.severity == "error" {
        format!("Over {} V rating: {} V applied", warning.rating_volts, warning.applied_volts)
    } else {
        format!("Over {} V limit: {} V applied", warning.limit_volts, warning.applied_volts)
    }
}

/// Add a rail and everything beneath it. Loads come before converters, so the parts a rail
/// feeds directly stay next to it however deep its converters go. The engine bounds the depth.
fn push_rail(rows: &mut Vec<TreeRow>, node: &PowerTreeNode, path: String, lines: Vec<bool>, warnings: &BTreeMap<&str, &VoltageWarning>) {
    let mut left = node.sources.len() + node.power_symbols.len() + node.loads.len() + node.converters.len();
    let detail = format_rail_detail(node);
    let label = format!("Rail {} {detail}", node.name);
    rows.push(TreeRow {
        path: path.clone(),
        lines: lines.clone(),
        kind: Kind::Rail,
        parent: left > 0,
        name: node.name.clone(),
        detail,
        warning: None,
        tip: label.clone(),
        label,
        component: None,
    });
    let mut below = || {
        left -= 1;
        let mut below = lines.clone();
        below.push(left > 0);
        below
    };
    let part = |kind, component: &NodeComponent, lines| {
        let detail = format_component_detail(&component.value, component.do_not_populate, &component.terminals);
        TreeRow::part(kind, format!("{path}/{}", component.component), lines, &component.component, &component.reference, detail, warnings)
    };
    for source in &node.sources {
        rows.push(part(Kind::Source, source, below()));
    }
    for symbol in &node.power_symbols {
        let detail = format!("({}) [pin {}]", symbol.value, symbol.terminal);
        let path = format!("{path}/{}:{}", symbol.component, symbol.terminal);
        rows.push(TreeRow::part(Kind::PowerSymbol, path, below(), &symbol.component, &symbol.reference, detail, warnings));
    }
    for load in &node.loads {
        rows.push(part(Kind::Load, load, below()));
    }
    for converter in &node.converters {
        let path = format!("{path}/{}", converter.component);
        let lines = below();
        let detail = format_converter_detail(converter);
        let mut row = TreeRow::part(Kind::Converter, path.clone(), lines.clone(), &converter.component, &converter.reference, detail, warnings);
        row.parent = !converter.outputs.is_empty();
        rows.push(row);
        for (index, output) in converter.outputs.iter().enumerate() {
            let mut lines = lines.clone();
            lines.push(index + 1 < converter.outputs.len());
            push_rail(rows, output, format!("{path}/{}", output.rail), lines, warnings);
        }
    }
}

impl std::fmt::Debug for CachedTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedTree").field("revision", &self.revision).finish()
    }
}

/// One window's Power Tree card. Closing it keeps its placement and folds for the next opening.
#[derive(Debug)]
pub(super) struct View {
    pub(super) open: bool,
    pub(super) rect: Rect,
    collapsed: bool,
    panel: Panel,
    cached: Option<CachedTree>,
    /// Paths of folded rows.
    folded: BTreeSet<String>,
    /// Path of the row last used to find a part.
    selected: Option<String>,
    copied: bool,
    #[cfg(test)]
    pub(super) builds: usize,
}

impl Default for View {
    fn default() -> Self {
        Self {
            open: false,
            rect: Rect::NOTHING,
            collapsed: false,
            panel: Panel::new(Position::Floating),
            cached: None,
            folded: BTreeSet::new(),
            selected: None,
            copied: false,
            #[cfg(test)]
            builds: 0,
        }
    }
}

/// What the user asked for in one frame of the card's body.
#[derive(Default)]
struct Request {
    fold: Option<String>,
    /// Row path and component.
    find: Option<(String, String)>,
    copy: bool,
}

impl View {
    /// Return the cached deterministic JSON if the tree built cleanly.
    #[cfg(test)]
    pub(super) fn cached_json(&self) -> Option<&str> {
        self.cached.as_ref()?.result.as_ref().ok().map(|built| built.json.as_str())
    }

    pub(super) fn is_docked(&self) -> bool {
        self.panel.position() != Position::Floating
    }

    /// Put a card that is being dragged or resized back where it was.
    pub(super) fn cancel_drag(&mut self) -> bool {
        self.panel.cancel_drag()
    }

    /// Rebuild the tree only when the project snapshot or its revision changed.
    fn refresh(&mut self, project: Option<Arc<Project>>, revision: u64) {
        let Some(project) = project else {
            self.cached = None;
            self.copied = false;
            return;
        };
        if self.cached.as_ref().is_some_and(|cached| Arc::ptr_eq(&cached.project, &project) && cached.revision == revision) {
            return;
        }
        if self.cached.as_ref().is_some_and(|cached| cached.project.id() != project.id()) {
            self.folded.clear();
            self.selected = None;
        }
        let result = project.power_tree(revision).and_then(BuiltTree::new);
        self.cached = Some(CachedTree { project, revision, result });
        self.copied = false;
        #[cfg(test)]
        {
            self.builds += 1;
        }
    }

    /// Draw the card over `canvas` and return the component the user asked to find. `free` is the
    /// part of the canvas no other card covers: the card first opens there, and docks inside it.
    fn show(&mut self, ui: &Ui, project: Option<Arc<Project>>, revision: u64, canvas: Rect, free: Rect) -> Option<String> {
        if !self.open {
            self.rect = Rect::NOTHING;
            return None;
        }
        self.refresh(project, revision);
        let placed = self.panel.saved_state();
        if placed.position == Position::Floating && placed.at.is_none() {
            let at = free.min - canvas.min;
            let size = vec2(SIZE[0], SIZE[1]).min(free.size());
            self.panel = Panel::from_state(PanelState { at: Some([at.x, at.y]), size: Some([size.x, size.y]), ..placed });
        }
        let Self { panel, cached, folded, selected, copied, .. } = self;
        let mut request = Request::default();
        let id = ui.scope_id().with("power_tree");
        let (rect, collapse, close) = panel.show_resizable(ui, id, "Power Tree", canvas, free, self.collapsed, SIZE[0], |ui| {
            match cached.as_ref().map(|cached| &cached.result) {
                Some(Ok(built)) => body(ui, built, folded, selected.as_deref(), *copied, &mut request),
                Some(Err(error)) => {
                    ui.label(format!("Power tree unavailable: {error}"));
                }
                None => {
                    ui.label(shell::dim("No project open"));
                }
            }
        });
        self.rect = rect;
        if collapse {
            self.collapsed = !self.collapsed;
        }
        if close {
            self.open = false;
        }
        if request.copy
            && let Some(Ok(built)) = self.cached.as_ref().map(|cached| &cached.result)
        {
            ui.ctx().copy_text(built.json.clone());
            self.copied = true;
        }
        if let Some(path) = request.fold
            && !self.folded.remove(&path)
        {
            self.folded.insert(path);
        }
        request.find.map(|(path, component)| {
            self.selected = Some(path);
            component
        })
    }
}

/// The card's content: the counts, the legend, the tree, and what is outside the tree.
fn body(ui: &mut Ui, built: &BuiltTree, folded: &BTreeSet<String>, selected: Option<&str>, copied: bool, request: &mut Request) {
    let tree = &built.tree;
    let s = &tree.summary;
    ui.label(format!(
        "Rails: {} · Converters: {} · Loads: {} · Sources: {} · Reference nets: {} · Unresolved: {}",
        s.rails, s.converters, s.loads, s.sources, s.reference_nets, s.unresolved
    ));
    ui.horizontal(|ui| {
        request.copy = controls::named_button(ui, true, "Copy JSON", "power_tree:copy_json").clicked();
        ui.label(shell::dim(if copied { "Copied deterministic JSON.".to_owned() } else { format!("Revision {}", tree.revision) }));
    });
    if !built.rows.is_empty() || !built.unfed.is_empty() {
        supply_tree::legend(ui);
        ui.add_space(4.);
        rows(ui, &built.rows, built.depth, folded, selected, request);
        rows(ui, &built.unfed, 0, folded, selected, request);
    } else if tree.reference_nets.is_empty() && tree.unresolved.is_empty() {
        ui.label(shell::dim("No declared power rails, reference nets or power pins in this schematic."));
    }
    if !built.others.is_empty() {
        heading(ui, "Other parts over their voltage rating");
        rows(ui, &built.others, 0, folded, selected, request);
    }
    if s.voltage_warnings > tree.voltage_warnings.len() {
        ui.label(shell::dim(format!("{} more parts over their voltage rating are not listed.", s.voltage_warnings - tree.voltage_warnings.len())));
    }
    if !tree.reference_nets.is_empty() {
        heading(ui, "Reference nets");
        for reference in &tree.reference_nets {
            let reason = match reference.reason {
                ReferenceReason::ZeroVoltageRule => "0 V DC vs earth rule",
                ReferenceReason::VoltageReferenceTarget => "voltage reference target",
                ReferenceReason::Both => "0 V DC vs earth rule & reference target",
            };
            ui.label(format!("{} — {reason}", reference.name));
        }
    }
    if !tree.unresolved.is_empty() {
        heading(ui, "Missing or unresolved evidence");
        for item in &tree.unresolved {
            ui.label(&item.detail);
        }
    }
}

/// A section title with space above it.
fn heading(ui: &mut Ui, title: &str) {
    ui.add_space(6.);
    ui.label(egui::RichText::new(title).strong());
}

/// Draw the rows that no folded row hides. A rail folds when clicked, a part is found.
fn rows(ui: &mut Ui, rows: &[TreeRow], tree_depth: usize, folded: &BTreeSet<String>, selected: Option<&str>, request: &mut Request) {
    ui.scope(|ui| {
        // The connecting lines of neighbouring rows meet only without a gap.
        ui.spacing_mut().item_spacing.y = 0.;
        let mut hidden_below = None;
        for row in rows {
            let depth = row.lines.len();
            if hidden_below.is_some_and(|level| depth > level) {
                continue;
            }
            let open = !folded.contains(&row.path);
            hidden_below = (row.parent && !open).then_some(depth);
            let drawn = supply_tree::Row {
                lines: &row.lines,
                tree_depth,
                fold: row.parent.then_some(open),
                kind: row.kind,
                name: &row.name,
                detail: &row.detail,
                warning: row.warning.as_deref(),
                accessibility_label: &row.label,
                tip: &row.tip,
                selected: selected == Some(row.path.as_str()),
            };
            let id = ui.make_persistent_id(("power_tree_row", &row.path));
            let response = supply_tree::row(ui, id, &drawn, &format!("power_tree:row:{}", row.path));
            if response.fold || (response.clicked && row.component.is_none() && row.parent) {
                request.fold = Some(row.path.clone());
            } else if response.clicked
                && let Some(component) = &row.component
            {
                request.find = Some((row.path.clone(), component.clone()));
            }
        }
    });
}

impl PcbApp {
    /// Open the read-only Power Tree card for the current project without modifying state.
    pub(super) fn open_power_tree(&mut self) {
        if self.session.project().is_none() {
            return;
        }
        self.power_tree.open = true;
        self.power_tree.collapsed = false;
    }

    /// Draw the open Power Tree card and find the part picked in it on the schematic. The card,
    /// its folds and its scroll position stay as they are. Returns the area the card covers.
    pub(super) fn power_tree_card(&mut self, ui: &Ui, area: Rect, covered: &[Rect]) -> Rect {
        let free = if self.power_tree.open && self.power_tree.is_docked() {
            pcbcraft_chrome::workspace::catalog::uncovered_where(area, covered, |r| r.width() >= 240. && r.height() >= 180.)
        } else {
            crate::workspace_panels::verification_space(area, covered)
        }
        .unwrap_or(area);
        let picked = self.power_tree.show(ui, self.session.snapshot(), self.session.revision(), area, free);
        if let Some(component) = picked
            && !self.home
            && !self.project_action_pending()
            && matches!(self.dialog, crate::Dialog::None)
        {
            self.views.reveal_component(&component, &self.session);
            self.repaint_editors(ui.ctx());
        }
        self.power_tree.rect
    }
}

/// A rail's declared voltage and its tags, as `(24 V DC vs GND) [undriven]`.
fn format_rail_detail(node: &PowerTreeNode) -> String {
    let voltage = match (&node.voltage, node.voltage_status) {
        (Some(info), _) => format_voltage(info),
        (None, VoltageStatus::ConflictingClasses) => "unresolved voltage declarations".into(),
        (None, _) => "voltage missing".into(),
    };
    let mut tags = Vec::new();
    if !node.driven {
        tags.push("undriven");
    }
    if node.cycle {
        tags.push("cycle");
    }
    if node.shared_reference {
        tags.push("shared");
    }
    if tags.is_empty() { format!("({voltage})") } else { format!("({voltage}) [{}]", tags.join(", ")) }
}

fn format_voltage(info: &VoltageInfo) -> String {
    let basis = if info.basis == "dc" { "DC" } else { "peak AC" };
    let reference = match &info.reference {
        VoltageRefInfo::Earth => "earth".to_owned(),
        VoltageRefInfo::Net { name: Some(name), .. } => name.clone(),
        VoltageRefInfo::Net { net, name: None } => net.to_string(),
    };
    let review = if info.review == "current" { "" } else { ", needs review" };
    format!("{} {} {basis} vs {reference}{review}", info.magnitude.value, info.magnitude.unit)
}

/// A part's value, population and supply pins, as `(BUCK_5V) — pin 1: 6 V..36 V`.
fn format_component_detail(value: &str, do_not_populate: bool, pins: &[TerminalPin]) -> String {
    let dnp = if do_not_populate { " [DNP]" } else { "" };
    format!("({value}){dnp}{}", format_pins(pins))
}

/// A converter's part detail with its cycle and shared-input tags.
fn format_converter_detail(converter: &ConverterBranch) -> String {
    let detail = format_component_detail(&converter.value, converter.do_not_populate, &converter.input_terminals);
    let mut tags = Vec::new();
    if converter.cycle {
        tags.push("cycle");
    }
    if converter.shared_reference {
        tags.push("shared converter");
    }
    if tags.is_empty() { detail } else { format!("{detail} [{}]", tags.join(", ")) }
}

fn format_pins(pins: &[TerminalPin]) -> String {
    let mut parts = Vec::new();
    for pin in pins {
        if let Some(range) = &pin.supply_range {
            parts.push(format!("pin {}: {}", pin.terminal, format_supply_range(range)));
        } else {
            parts.push(format!("pin {}", pin.terminal));
        }
    }
    if parts.is_empty() { String::new() } else { format!(" — {}", parts.join(", ")) }
}

fn format_supply_range(range: &SupplyRangeInfo) -> String {
    match (&range.supply_min, &range.supply_max) {
        (Some(min), Some(max)) => format!("{} {}..{} {}", min.value, min.unit, max.value, max.unit),
        (Some(min), None) => format!(">= {} {}", min.value, min.unit),
        (None, Some(max)) => format!("<= {} {}", max.value, max.unit),
        (None, None) => String::new(),
    }
}
