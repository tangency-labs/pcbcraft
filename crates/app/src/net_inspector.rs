//! Inspect the engine's resolved nets using the same card and tree primitives as Properties/Browser.
use egui::{Rect, Ui};
use pcbcraft_chrome::{properties, shell, workspace};
use pcbcraft_engine::{
    Project, SheetTarget,
    nets::{SheetOverview, SheetOverviewBasis, Via},
    schematic::{Terminal, WireEndpoint},
};
use std::{collections::BTreeSet, sync::Arc};

mod board;
pub(crate) use board::BoardAction;
#[cfg(not(target_arch = "wasm32"))]
mod folds;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use folds::{Row, Section};

#[derive(Debug)]
pub(super) struct NetInspector {
    pub open: bool,
    pub(super) rect: Rect,
    /// Whether the card is folded to its header.
    pub(super) collapsed: bool,
    query: String,
    folded: BTreeSet<usize>,
    project: Option<Arc<Project>>,
    snapshot: Option<Snapshot>,
    /// Cross-sheet nets folded by the user, by net name, kept while the project changes.
    folded_sheets: BTreeSet<String>,
    /// Snapshot the inter-sheet overview was last checked against.
    overview_project: Option<Arc<Project>>,
    /// What the shown overview was derived from; anchors are resolved again only when it changes.
    overview_basis: Option<SheetOverviewBasis>,
    overview: Option<Result<SheetOverview, String>>,
    /// Board rows for the PCB Layout form, cached per presentation snapshot.
    board: board::BoardRows,
}
impl Default for NetInspector {
    /// Match the Properties card's initial state without reserving a sidebar in the workspace.
    fn default() -> Self {
        Self {
            open: false,
            rect: Rect::NOTHING,
            collapsed: false,
            query: String::new(),
            folded: BTreeSet::new(),
            project: None,
            snapshot: None,
            folded_sheets: BTreeSet::new(),
            overview_project: None,
            overview_basis: None,
            overview: None,
            board: board::BoardRows::default(),
        }
    }
}
#[derive(Debug)]
struct Net {
    name: String,
    aliases: Vec<String>,
    pins: Vec<String>,
    endpoint: Option<WireEndpoint>,
}
impl Net {
    /// Whether a search for `query`, already trimmed and in lower case, lists this net: every
    /// net for an empty search, else a net whose name or one of whose pins contains the text.
    fn matches(&self, query: &str) -> bool {
        query.is_empty() || self.name.to_lowercase().contains(query) || self.pins.iter().any(|pin| pin.to_lowercase().contains(query))
    }
}
/// Whether a search for `query`, already trimmed and in lower case, lists this cross-sheet net:
/// every net for an empty search, else a net whose name or one of whose sheet names contains
/// the text.
fn crosses(net: &pcbcraft_engine::nets::CrossSheetNet, query: &str) -> bool {
    query.is_empty() || net.name.to_lowercase().contains(query) || net.sheets.iter().any(|sheet| sheet.name.to_lowercase().contains(query))
}
#[derive(Debug)]
struct Snapshot {
    nets: Vec<Net>,
    unconnected: Vec<String>,
}
impl Snapshot {
    /// Resolve displayed references from the same typed endpoints used by command inspection.
    fn read(project: &Project) -> Self {
        let pins = |pins: &[Terminal]| {
            pins.iter()
                .filter_map(|&pin| {
                    Some(format!(
                        "{}.{}",
                        project.terminal_symbol(pin)?.display_reference(&project.reference(project.terminal_symbol(pin)?)),
                        pin.number()
                    ))
                })
                .collect::<Vec<_>>()
        };
        let graph = project.connectivity();
        Self {
            nets: graph
                .nets
                .iter()
                .enumerate()
                .map(|(i, net)| Net {
                    name: graph.net_name(i),
                    aliases: graph.net_names(i).to_vec(),
                    pins: pins(net),
                    endpoint: graph.endpoints(i).next(),
                })
                .collect(),
            unconnected: pins(&graph.unconnected),
        }
    }
}
/// Tree rows use the Browser's actual metrics, disclosure control and typography.
fn row(ui: &mut Ui, key: impl std::hash::Hash + std::fmt::Debug, label: &str, depth: usize, open: Option<bool>, tip: &str) -> bool {
    let accessible = open.is_some().then(|| format!("Net {label}"));
    tree_row(ui, key, label, accessible.as_deref(), depth, open, tip, false)
}

/// One Browser-style tree row; returns whether it was clicked or its disclosure toggled.
#[allow(clippy::too_many_arguments)]
fn tree_row(
    ui: &mut Ui,
    key: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    accessibility_label: Option<&str>,
    depth: usize,
    open: Option<bool>,
    tip: &str,
    selected: bool,
) -> bool {
    let response = workspace::tree_row(
        ui,
        ui.scope_id().with(key),
        &workspace::TreeRow { depth, fold: open, icon: None, label, accessibility_label, tip, selected },
    );
    response.fold || response.clicked
}

/// Sheet row tooltip: full sheet name, all cross-sheet connection types, and part-pin count.
fn sheet_tip(page: usize, name: &str, via: &[Via], terminals: usize) -> String {
    let pins = match terminals {
        0 => "No part pins on this sheet".into(),
        1 => "1 part pin on this sheet".into(),
        count => format!("{count} part pins on this sheet"),
    };
    format!("{} · {pins}", sheet_line(page, name, via))
}

/// Sheet row text: page number, sheet name and how the net arrives there.
fn sheet_line(page: usize, name: &str, via: &[Via]) -> String {
    if via.is_empty() {
        format!("{page} · {name}")
    } else {
        format!("{page} · {name} — {}", via.iter().map(|via| via.label()).collect::<Vec<_>>().join(", "))
    }
}
/// The longest search text the Net Inspector keeps, in UTF-8 bytes: the limit
/// `window.set_net_inspector_query` accepts.
const MAX_QUERY_BYTES: usize = 512;

/// Cut search text typed or pasted into the card's field to `MAX_QUERY_BYTES` at a whole
/// character, so the text `inspect_editor` reports for each window stays small and the command
/// accepts it back as it is.
fn bound_query(query: &mut String) {
    if query.len() > MAX_QUERY_BYTES {
        query.truncate(query.floor_char_boundary(MAX_QUERY_BYTES));
    }
}

impl NetInspector {
    /// The search text both forms of the card show, kept while the card is closed or folded.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn query(&self) -> &str {
        &self.query
    }

    /// Replace the search text as typing in the card's search field does. Rows folded by hand
    /// stay recorded: a search opens the nets it matches, and an empty text shows them folded
    /// again. Keyboard focus, the highlighted net and the project are never touched.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn set_query(&mut self, query: &str) {
        query.clone_into(&mut self.query);
    }
}

impl NetInspector {
    /// Read the inter-sheet overview of a changed snapshot. Edits that keep every connection,
    /// such as moves, leave the basis equal and skip resolving net anchors again.
    fn refresh_overview(&mut self, project: &Project) {
        match project.sheet_overview_basis() {
            Ok(basis) => {
                if self.overview_basis.as_ref() != Some(&basis) || self.overview.is_none() {
                    self.overview = Some(basis.overview(project, None));
                    self.overview_basis = Some(basis);
                }
            }
            Err(error) => {
                self.overview = Some(Err(error));
                self.overview_basis = None;
            }
        }
    }

    /// Hold the nets of `project`, the sheet the card shows, or none without one. Connected
    /// nets are read again, and their folds dropped, when the connections changed; the
    /// inter-sheet overview is checked again when the sheets, parts or names changed. The draw
    /// and the live row commands both read here, so a command never answers from the nets of
    /// an earlier project or revision.
    fn read(&mut self, project: Option<Arc<Project>>) {
        let Some(project) = project else {
            self.project = None;
            self.snapshot = None;
            self.overview_project = None;
            self.overview_basis = None;
            self.overview = None;
            return;
        };
        if !self.overview_project.as_ref().is_some_and(|p| p.same_sheet_overview(&project)) {
            self.refresh_overview(&project);
            self.overview_project = Some(project.clone());
        }
        if !self.project.as_ref().is_some_and(|p| p.same_connectivity(&project)) {
            self.snapshot = Some(Snapshot::read(&project));
            self.project = Some(project);
            self.folded.clear();
        }
    }

    /// Float a stable Craft card inside its pane, sharing the Properties inspector
    /// footprint without resizing the canvas or changing document history. Returns the net a
    /// row click asks to highlight: an endpoint and the sheet it is drawn on, which is the
    /// active sheet for a connected net and the clicked sheet for a sheet under Across sheets.
    pub(super) fn show(
        &mut self,
        ui: &Ui,
        project: Option<Arc<Project>>,
        panel: &mut workspace::panels::Panel,
        canvas: Rect,
        dock: Rect,
    ) -> Option<(SheetTarget, WireEndpoint)> {
        if !self.open {
            self.rect = Rect::NOTHING;
            return None;
        }
        let active_target = project.as_ref().map(|project| project.sheet_target());
        let active = active_target.map(SheetTarget::id);
        self.read(project);
        let width = workspace::panels::card_width(canvas, true);
        let mut picked = None;
        let (rect, collapse, close) =
            panel.show_resizable(ui, ui.scope_id().with("net_inspector"), "Net Inspector", canvas, dock, self.collapsed, width, |ui| {
                properties::inspector_body(ui);
                pcbcraft_chrome::controls::search(
                    ui,
                    ui.make_persistent_id("net_search"),
                    &mut self.query,
                    "Search nets or pins",
                    "Search nets or pins",
                );
                bound_query(&mut self.query);
                let Some(snapshot) = &self.snapshot else {
                    ui.label(shell::dim("No project open"));
                    return;
                };
                let query = self.query.trim().to_lowercase();
                pcbcraft_chrome::library_sources::heading(ui, "Connected nets", snapshot.nets.len());
                if snapshot.nets.is_empty() {
                    ui.label(shell::dim("No connected nets"));
                }
                for (index, net) in snapshot.nets.iter().enumerate().filter(|(_, net)| net.matches(&query)) {
                    let expanded = !self.folded.contains(&index) || !query.is_empty();
                    let tip = if net.aliases.len() > 1 {
                        format!("{} pins; electrical names: {}", net.pins.len(), net.aliases.join(", "))
                    } else {
                        format!("{} pins", net.pins.len())
                    };
                    let accessible = (!net.pins.is_empty()).then(|| format!("Net {}", net.name));
                    let response = workspace::tree_row(
                        ui,
                        ui.scope_id().with(("net", index)),
                        &workspace::TreeRow {
                            depth: 0,
                            fold: (!net.pins.is_empty()).then_some(expanded),
                            icon: None,
                            label: &net.name,
                            accessibility_label: accessible.as_deref(),
                            tip: &format!("Highlight net · {tip}"),
                            selected: false,
                        },
                    );
                    if response.fold && !self.folded.remove(&index) {
                        self.folded.insert(index);
                    }
                    if response.clicked {
                        picked = active_target.zip(net.endpoint);
                    }
                    if expanded {
                        for pin in &net.pins {
                            row(ui, ("net_pin", index, pin), pin, 1, None, "");
                        }
                    }
                }
                match &self.overview {
                    Some(Err(error)) => {
                        pcbcraft_chrome::library_sources::heading(ui, "Across sheets", 0);
                        ui.label(shell::dim(format!("Can't list nets across sheets: {error}")));
                    }
                    Some(Ok(overview)) => {
                        pcbcraft_chrome::library_sources::heading(ui, "Across sheets", overview.nets.len());
                        if overview.nets.is_empty() {
                            ui.label(shell::dim("No nets cross sheets"));
                        }
                        for (index, net) in overview.nets.iter().enumerate().filter(|(_, net)| crosses(net, &query)) {
                            let expanded = !self.folded_sheets.contains(&net.name) || !query.is_empty();
                            let accessible = format!("Cross-sheet net {}", net.name);
                            let tip = if net.names.len() > 1 {
                                format!("{} sheets; electrical names: {}", net.sheets.len(), net.names.join(", "))
                            } else {
                                format!("{} sheets", net.sheets.len())
                            };
                            if tree_row(ui, ("sheet_net", index), &net.name, Some(&accessible), 0, Some(expanded), &tip, false)
                                && !self.folded_sheets.remove(&net.name)
                            {
                                self.folded_sheets.insert(net.name.clone());
                            }
                            if expanded {
                                for sheet in &net.sheets {
                                    let line = sheet_line(sheet.page, &sheet.name, &sheet.via);
                                    let tip = sheet_tip(sheet.page, &sheet.name, &sheet.via, sheet.terminals);
                                    if tree_row(ui, ("sheet_net_page", index, sheet.sheet), &line, None, 1, None, &tip, active == Some(sheet.sheet)) {
                                        let target =
                                            self.project.as_ref().and_then(|project| project.sheets().find(|info| info.target.id() == sheet.sheet));
                                        picked = target.map(|info| info.target).zip(sheet.navigation_anchor);
                                    }
                                }
                            }
                        }
                    }
                    None => {}
                }
                properties::section(ui, "Unconnected pins");
                if snapshot.unconnected.is_empty() {
                    ui.label(shell::dim("No unconnected pins"));
                }
                for pin in snapshot.unconnected.iter().filter(|pin| query.is_empty() || pin.to_lowercase().contains(&query)) {
                    row(ui, ("unconnected", pin), pin, 0, None, "");
                }
            });
        self.rect = rect;
        if close {
            self.open = false;
        }
        if collapse {
            self.collapsed = !self.collapsed;
        }
        picked
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use pcbcraft_engine::{CONNECT_PINS, PLACE_RESISTOR};
    use serde_json::json;

    use crate::{
        PcbApp,
        tests::{click, toggle_net_inspector},
    };

    /// A three-sheet project with a CAN_H global label on pages 1 and 3 only.
    fn three_sheets() -> PcbApp {
        use pcbcraft_engine::{net_labels, sheets};
        let mut app = PcbApp::default();
        app.session.execute("project.new", &json!({"name": "bus"})).unwrap();
        for name in ["Bus", "Radio"] {
            let revision = app.session.revision();
            app.session.execute(sheets::CREATE_SHEET, &json!({"name": name, "expected_revision": revision})).unwrap();
        }
        let pages = app.session.project().unwrap().page_order();
        for sheet in [pages[0], pages[2]] {
            let revision = app.session.revision();
            app.session.execute(PLACE_RESISTOR, &json!({"sheet": sheet.id(), "x_nm": 0, "y_nm": 0, "expected_revision": revision})).unwrap();
            let projection = app.session.project().unwrap().for_sheet(sheet).unwrap();
            let at = projection.terminal_position(projection.symbols()[0].terminals()[0]).unwrap();
            let revision = app.session.revision();
            let label =
                json!({"sheet": sheet.id(), "name": "CAN_H", "style": "global", "x_nm": at.x_nm, "y_nm": at.y_nm, "expected_revision": revision});
            app.session.execute(net_labels::ADD, &label).unwrap();
        }
        app
    }

    /// The Across sheets section lists CAN_H on pages 1 and 3, marks the active sheet, filters by
    /// sheet name, folds by mouse and keyboard, and never edits the project.
    #[test]
    fn net_inspector_lists_nets_across_sheets() {
        use egui::accesskit::Toggled;
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app| app.frame(ui), three_sheets());
        harness.run();
        let revision = harness.state().session.revision();
        toggle_net_inspector(&mut harness);
        harness.get_by_label("Cross-sheet net CAN_H");
        let main = "1 · Main — global label";
        let radio = "3 · Radio — global label";
        assert_eq!(harness.get_by_label(main).accesskit_node().toggled(), Some(Toggled::True));
        assert_eq!(harness.get_by_label(radio).accesskit_node().toggled(), Some(Toggled::False));
        assert!(harness.query_by_label_contains("2 · Bus").is_none());

        click(&mut harness, "Cross-sheet net CAN_H");
        assert!(harness.query_by_label(radio).is_none());
        harness.get_by_label("Cross-sheet net CAN_H").focus();
        harness.run();
        assert!(harness.get_by_label("Cross-sheet net CAN_H").is_focused());
        harness.key_press(egui::Key::Enter);
        harness.run();
        harness.get_by_label(radio);

        click(&mut harness, "Search nets or pins");
        harness.get_by_label("Search nets or pins").type_text("radio");
        harness.run();
        harness.get_by_label("Cross-sheet net CAN_H");
        harness.get_by_label(radio);
        harness.get_by_label("Search nets or pins").type_text("x");
        harness.run();
        assert!(harness.query_by_label("Cross-sheet net CAN_H").is_none());
        assert_eq!(harness.state().session.revision(), revision);
    }

    /// One sheet has nothing to cross; undoing the label that joined two sheets empties the list.
    #[test]
    fn net_inspector_across_sheets_empty_and_after_undo() {
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app| app.frame(ui), three_sheets());
        harness.run();
        toggle_net_inspector(&mut harness);
        harness.get_by_label("Cross-sheet net CAN_H");
        click(&mut harness, "Undo");
        harness.get_by_label("No nets cross sheets");
        assert!(harness.query_by_label("Cross-sheet net CAN_H").is_none());
        click(&mut harness, "Redo");
        harness.get_by_label("Cross-sheet net CAN_H");
    }

    /// Sheet row tooltips include the full sheet name, all connection types, and the part-pin count.
    #[test]
    fn sheet_row_tooltips_count_part_pins() {
        use pcbcraft_engine::nets::Via;
        assert_eq!(super::sheet_tip(1, "Main", &[], 0), "1 · Main · No part pins on this sheet");
        assert_eq!(
            super::sheet_tip(2, "Radio Front End and RF Interface", &[Via::GlobalLabel, Via::HierarchicalLabel], 1),
            "2 · Radio Front End and RF Interface — global label, hierarchical label · 1 part pin on this sheet"
        );
        assert_eq!(super::sheet_tip(3, "Power", &[Via::SheetPin], 2), "3 · Power — sheet pin · 2 part pins on this sheet");
    }

    /// Hovering a truncated long sheet row in the Net Inspector shows the full sheet name,
    /// all cross-sheet connection types, and the part-pin count in its tooltip.
    #[test]
    fn net_inspector_long_sheet_name_tooltip_shows_full_name_via_and_pins() {
        use pcbcraft_engine::{
            DRAW_WIRE, hierarchy, net_labels,
            schematic::{Point, WireEndpoint},
        };
        let mut app = PcbApp::default();
        app.session.execute("project.new", &json!({"name": "radio"})).unwrap();
        let parent = app.session.project().unwrap().sheet_target();
        let long_name = "Radio Front End and RF Interface";
        let rev = app.session.revision();
        app.session.execute(hierarchy::CREATE_CHILD, &json!({"name": long_name, "x_nm": 0, "y_nm": 0, "expected_revision": rev})).unwrap();
        let child = app.session.project().unwrap().sheets().nth(1).unwrap().target;
        let rev = app.session.revision();
        app.session
            .execute(
                hierarchy::ADD_LABEL,
                &json!({"sheet": child.id(), "name": "SIGNAL", "direction": "input", "x_nm": 0, "y_nm": 0, "expected_revision": rev}),
            )
            .unwrap();
        let label_id = app.session.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
        for sheet in [parent, child] {
            let rev = app.session.revision();
            app.session.execute(PLACE_RESISTOR, &json!({"sheet": sheet.id(), "x_nm": 10_000_000, "y_nm": 0, "expected_revision": rev})).unwrap();
            let projection = app.session.project().unwrap().for_sheet(sheet).unwrap();
            let terminal = projection.symbols()[0].terminals()[0];
            let endpoint = if sheet == parent { WireEndpoint::SheetPin(label_id) } else { WireEndpoint::Label(label_id) };
            let from = projection.terminal_position(terminal).unwrap();
            let to = projection.endpoint_position(endpoint).unwrap();
            let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![Point { x_nm: from.x_nm, y_nm: to.y_nm }] } else { vec![] };
            let rev = app.session.revision();
            app.session
                .execute(
                    DRAW_WIRE,
                    &json!({"sheet": sheet.id(), "from": terminal.inspect(), "to": endpoint.inspect(), "bends": bends, "auto_heal": false, "expected_revision": rev}),
                )
                .unwrap();
            let rev = app.session.revision();
            app.session
                .execute(
                    net_labels::ADD,
                    &json!({"sheet": sheet.id(), "name": "RF_BUS", "style": "global", "x_nm": from.x_nm, "y_nm": from.y_nm, "expected_revision": rev}),
                )
                .unwrap();
        }

        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 900.0)).build_ui_state(|ui, app| app.frame(ui), app);
        harness.run();
        toggle_net_inspector(&mut harness);
        harness.ctx.global_style_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let row_label = format!("2 · {long_name} — global label, hierarchical label");
        harness.get_by_label(row_label.as_str()).scroll_to_me();
        harness.run();
        let row = harness.get_by_label(row_label.as_str()).rect();
        assert!(
            harness.state().net_inspector.rect.contains(row.center()),
            "row {row:?} should be inside Net Inspector {:?}",
            harness.state().net_inspector.rect
        );
        harness.hover_at(row.center());
        harness.run_steps(3);
        let expected_tip = format!("{row_label} · 1 part pin on this sheet");
        assert!(
            harness.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == expected_tip)),
            "expected tooltip {expected_tip:?}"
        );
    }

    /// The three-sheet project with the Net Inspector open on page 1.
    fn across_sheets_open() -> Harness<'static, PcbApp> {
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app| app.frame(ui), three_sheets());
        harness.run();
        toggle_net_inspector(&mut harness);
        harness
    }

    /// Visual state `filled`: CAN_H expanded with pages 1 and 3, page 1 highlighted.
    #[test]
    fn across_sheets_shot_filled() {
        let harness = across_sheets_open();
        harness.get_by_label("Cross-sheet net CAN_H");
        harness.get_by_label("1 · Main — global label");
        harness.get_by_label("3 · Radio — global label");
    }

    /// Visual state `empty`: a one-sheet project has no nets that cross sheets.
    #[test]
    fn across_sheets_shot_empty() {
        let mut app = PcbApp::default();
        app.session.execute("project.new", &json!({"name": "single"})).unwrap();
        app.session.execute(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": 1})).unwrap();
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app| app.frame(ui), app);
        harness.run();
        toggle_net_inspector(&mut harness);
        harness.get_by_label("No nets cross sheets");
        assert!(harness.query_by_label_contains("Cross-sheet net").is_none());
    }

    /// Visual state `search`: a sheet name in the search box keeps the net and its sheets.
    #[test]
    fn across_sheets_shot_search() {
        let mut harness = across_sheets_open();
        click(&mut harness, "Search nets or pins");
        harness.get_by_label("Search nets or pins").type_text("radio");
        harness.run();
        harness.get_by_label("Cross-sheet net CAN_H");
        harness.get_by_label("3 · Radio — global label");
    }

    /// Visual state `folded`: CAN_H collapsed to its heading row.
    #[test]
    fn across_sheets_shot_folded() {
        let mut harness = across_sheets_open();
        click(&mut harness, "Cross-sheet net CAN_H");
        harness.get_by_label("Cross-sheet net CAN_H");
        assert!(harness.query_by_label("1 · Main — global label").is_none());
    }

    /// Visual state `keyboard-focus`: keyboard focus on the CAN_H row.
    #[test]
    fn across_sheets_shot_keyboard_focus() {
        let mut harness = across_sheets_open();
        harness.get_by_label("Cross-sheet net CAN_H").focus();
        harness.run();
        assert!(harness.get_by_label("Cross-sheet net CAN_H").is_focused());
        harness.get_by_label("3 · Radio — global label");
    }

    /// Visual state `error`: the overview could not be read, so the section says why and
    /// keeps the rest of the inspector.
    #[test]
    fn across_sheets_shot_error() {
        let mut harness = across_sheets_open();
        harness.state_mut().net_inspector.overview = Some(Err("Missing net anchor while building the sheet overview.".into()));
        harness.run();
        harness.get_by_label("Can't list nets across sheets: Missing net anchor while building the sheet overview.");
        assert!(harness.query_by_label("Cross-sheet net CAN_H").is_none());
        harness.get_by_label("Unconnected pins");
    }

    /// The ribbon toggle leaves the project alone while app bar history updates the displayed nets.
    #[test]
    fn net_inspector_tracks_wiring_and_history_without_editing_the_project() {
        let mut app = PcbApp::default();
        app.session.execute("project.new", &json!({"name": "wiring"})).unwrap();
        for (x, revision) in [(0, 1), (20_000_000, 2)] {
            app.session.execute(PLACE_RESISTOR, &json!({"x_nm": x, "y_nm": 0, "expected_revision": revision})).unwrap();
        }
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app| app.frame(ui), app);
        harness.run();
        let canvas = harness.get_by_label("Schematic canvas").rect();
        toggle_net_inspector(&mut harness);
        assert_eq!(harness.get_by_label("Schematic canvas").rect(), canvas);
        harness.get_by_label("No connected nets");
        for pin in ["R1.1", "R1.2", "R2.1", "R2.2"] {
            harness.get_by_label(pin);
        }
        assert_eq!(harness.state().session.revision(), 3);

        harness
            .state_mut()
            .session
            .execute(
                CONNECT_PINS,
                &json!({"from": {"symbol": "symbol-2", "terminal": "2"}, "to": {"symbol": "symbol-3", "terminal": "1"}, "expected_revision": 3}),
            )
            .unwrap();
        harness.run();
        harness.get_by_label("Net Net-0001");
        harness.get_by_label("R1.2");
        harness.get_by_label("R2.1");
        harness.get_by_label("R1.1");
        harness.get_by_label("R2.2");

        click(&mut harness, "Undo");
        harness.get_by_label("No connected nets");
        for pin in ["R1.1", "R1.2", "R2.1", "R2.2"] {
            harness.get_by_label(pin);
        }
        click(&mut harness, "Redo");
        harness.get_by_label("R1.2");
        harness.get_by_label("R2.1");

        let revision = harness.state().session.revision();
        click(&mut harness, "Search nets or pins");
        harness.get_by_label("Search nets or pins").type_text("R1.2");
        harness.run();
        harness.get_by_label("Net Net-0001");
        harness.get_by_label("R1.2");
        assert!(harness.query_by_label("R1.1").is_none());
        assert_eq!(harness.state().session.revision(), revision);
        click(&mut harness, "Collapse Net Inspector");
        assert!(harness.query_by_label("R1.2").is_none());
        click(&mut harness, "Expand Net Inspector");
        harness.get_by_label("R1.2");
        toggle_net_inspector(&mut harness);
        assert!(harness.query_by_label("R1.2").is_none());
        assert_eq!(harness.state().session.revision(), 6);
    }

    /// A root with three plain child-sheet boxes; SDA global labels on the first and last child.
    fn root_with_three_children() -> PcbApp {
        use pcbcraft_engine::{hierarchy, net_labels};
        let mut app = PcbApp::default();
        app.session.execute("project.new", &json!({"name": "children"})).unwrap();
        let root = app.session.project().unwrap().sheet_target();
        for (index, name) in ["Sensor", "Logic", "Radio"].into_iter().enumerate() {
            let revision = app.session.revision();
            let params = json!({"sheet": root.id(), "name": name, "x_nm": index as i64 * 50_800_000, "y_nm": 0, "expected_revision": revision});
            app.session.execute(hierarchy::CREATE_CHILD, &params).unwrap();
        }
        for name in ["Sensor", "Radio"] {
            let sheet = app.session.project().unwrap().sheets().find(|sheet| sheet.name == name).unwrap().target;
            let revision = app.session.revision();
            app.session.execute(PLACE_RESISTOR, &json!({"sheet": sheet.id(), "x_nm": 0, "y_nm": 0, "expected_revision": revision})).unwrap();
            let projection = app.session.project().unwrap().for_sheet(sheet).unwrap();
            let at = projection.terminal_position(projection.symbols()[0].terminals()[0]).unwrap();
            let revision = app.session.revision();
            let label =
                json!({"sheet": sheet.id(), "name": "SDA", "style": "global", "x_nm": at.x_nm, "y_nm": at.y_nm, "expected_revision": revision});
            app.session.execute(net_labels::ADD, &label).unwrap();
        }
        app
    }

    /// From the root, clicking a child sheet under a cross-sheet net shows that child in the
    /// same pane with the net highlighted there, and edits nothing.
    #[test]
    fn across_sheets_row_reveals_the_net_on_that_child() {
        use crate::editor_view::DocumentTarget;
        let mut harness = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app| app.frame(ui), root_with_three_children());
        harness.run();
        let root = harness.state().session.project().unwrap().sheet_target();
        let radio = harness.state().session.project().unwrap().sheets().find(|sheet| sheet.name == "Radio").unwrap().target;
        assert_eq!(harness.state().views.active.target(), Some(DocumentTarget::Sheet(root)));
        let revision = harness.state().session.revision();
        toggle_net_inspector(&mut harness);
        harness.get_by_label("Cross-sheet net SDA");
        click(&mut harness, "4 · Radio — global label");
        harness.run();
        let app = harness.state();
        assert_eq!(app.views.active.target(), Some(DocumentTarget::Sheet(radio)));
        assert_eq!(app.views.net_probe_for(app.views.active.id(), &app.session).map(|probe| probe.name.as_str()), Some("SDA"));
        assert_eq!(app.session.revision(), revision);
        harness.get_by_label_contains("Net SDA highlighted");
    }
}
