//! The Net Inspector in PCB Layout: the board's persistent nets, each with a per-view ratsnest
//! eye toggle. Hiding a net's airwires is presentation only; DRC, copper and connectivity stay.

use super::NetInspector;
use crate::{
    ViewId,
    board_appearance::Connectivity,
    editor_view::{RatsnestChange, RatsnestClassChange, RatsnestClasses, RatsnestNets},
};
use egui::{Rect, Ui};
use pcbcraft_chrome::{automation, properties, shell, workspace};
use pcbcraft_engine::board::{ratsnest::Ratsnest, view::BoardView};
use std::sync::Arc;
use uuid::Uuid;

/// One board net row, resolved from a copper presentation built with persistent net IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::net_inspector) struct BoardNet {
    pub(in crate::net_inspector) id: Uuid,
    /// Accepted membership in this snapshot, used only to highlight the net.
    membership: usize,
    pub(in crate::net_inspector) name: String,
    pads: usize,
    airwires: usize,
}

/// What the board Net Inspector asks its owner to do once the card is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoardAction {
    /// Highlight the net with this accepted membership, as Backtick over its copper does.
    Highlight(usize),
    /// Change the view's per-net ratsnest filter.
    Ratsnest(RatsnestChange),
    /// Change the view's per-net-class ratsnest visibility filter.
    RatsnestClass(RatsnestClassChange),
    /// Open the colour picker for one net class's ratsnest airwires in this view.
    RatsnestClassColor(Uuid),
}

/// Rows cached against the presentation and ratsnest they were built from, so an unchanged
/// board reuses them between frames.
#[derive(Debug, Default)]
pub(in crate::net_inspector) struct BoardRows {
    connectivity: Option<Arc<Connectivity>>,
    ratsnest: Option<Arc<Ratsnest>>,
    pub(in crate::net_inspector) rows: Vec<BoardNet>,
}

impl BoardRows {
    /// Rebuild the rows when the presentation or the ratsnest is a different snapshot.
    fn refresh(&mut self, board: BoardView<'_>, connectivity: &Arc<Connectivity>, ratsnest: Option<&Arc<Ratsnest>>) {
        let same_connectivity = self.connectivity.as_ref().is_some_and(|cached| Arc::ptr_eq(cached, connectivity));
        let same_ratsnest = match (&self.ratsnest, ratsnest) {
            (Some(cached), Some(current)) => Arc::ptr_eq(cached, current),
            (None, None) => true,
            _ => false,
        };
        if !same_connectivity || !same_ratsnest {
            self.rows = rows(board, connectivity, ratsnest.map(|ratsnest| &**ratsnest));
            self.connectivity = Some(connectivity.clone());
            self.ratsnest = ratsnest.cloned();
        }
    }
}

/// List every persistent net with pads on the board, ordered by name and then ID so duplicate
/// names stay apart. Airwire counts resolve each airwire through the same persistent IDs the
/// canvas filter uses. A net whose accepted name is unavailable gets a label from its ID.
fn rows(board: BoardView<'_>, connectivity: &Connectivity, ratsnest: Option<&Ratsnest>) -> Vec<BoardNet> {
    let mut airwires = std::collections::BTreeMap::<Uuid, usize>::new();
    for line in ratsnest.map(|ratsnest| ratsnest.lines.as_slice()).unwrap_or_default() {
        if let Some(net) = connectivity.airwire_net(line) {
            *airwires.entry(net).or_default() += 1;
        }
    }
    let mut rows: Vec<_> = connectivity
        .board_nets()
        .into_iter()
        .map(|(id, (membership, pads))| BoardNet {
            id,
            membership,
            name: board.net_membership_name(membership).unwrap_or_else(|| crate::board_appearance::unnamed_net(id)),
            pads,
            airwires: airwires.get(&id).copied().unwrap_or_default(),
        })
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    rows
}

/// Pluralize a count of things for row tooltips.
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl NetInspector {
    /// Draw the board form of the inspector in the Properties slot of a PCB view. Rows publish
    /// `net_inspector:VIEW:net:NET` and, once the board has accepted connectivity, an eye toggle
    /// `net_inspector:VIEW:ratsnest:NET`; `net_inspector:VIEW:ratsnest:all` appears while the
    /// view's filter is not in its default state, including a show-only filter that now draws
    /// every listed net. Returns the chosen action; the caller applies it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show_board(
        &mut self,
        ui: &Ui,
        view: ViewId,
        board: BoardView<'_>,
        connectivity: &Arc<Connectivity>,
        ratsnest: Option<&Arc<Ratsnest>>,
        filter: &RatsnestNets,
        classes: &RatsnestClasses,
        panel: &mut workspace::panels::Panel,
        canvas: Rect,
        dock: Rect,
    ) -> Option<BoardAction> {
        if !self.open {
            self.rect = Rect::NOTHING;
            return None;
        }
        self.board.refresh(board, connectivity, ratsnest);
        let accepted = ratsnest.is_some();
        let rows = &self.board.rows;
        let mut class_defs: Vec<_> = board.net_classes().definitions.iter().collect();
        class_defs.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let query = &mut self.query;
        let width = workspace::panels::card_width(canvas, true);
        let mut action = None;
        let (rect, collapse, close) =
            panel.show_resizable(ui, ui.scope_id().with("net_inspector"), "Net Inspector", canvas, dock, self.collapsed, width, |ui| {
                properties::inspector_body(ui);
                pcbcraft_chrome::controls::search(ui, ui.make_persistent_id("net_search"), query, "Search nets", "Search nets");
                super::bound_query(query);
                let needle = query.trim().to_lowercase();
                if !class_defs.is_empty() {
                    pcbcraft_chrome::library_sources::heading(ui, "Net classes", class_defs.len());
                    let default_ratsnest = pcbcraft_chrome::canvas_scheme::active().ratsnest;
                    for def in class_defs.iter().filter(|def| needle.is_empty() || def.name.to_lowercase().contains(&needle)) {
                        ui.push_id(("ratsnest_class", def.id), |ui| {
                            ui.horizontal(|ui| {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let visible = !classes.hides_class(def.id);
                                    if accepted {
                                        let eye = pcbcraft_chrome::board::ratsnest_class_visibility(ui, &def.name, visible);
                                        automation::publish(ui, &eye, format!("net_inspector:{}:ratsnest_class:{}", view.0, def.id));
                                        if eye.clicked() {
                                            let change = if visible { RatsnestClassChange::Hide(def.id) } else { RatsnestClassChange::Show(def.id) };
                                            action = Some(BoardAction::RatsnestClass(change));
                                        }
                                    }
                                    let custom = classes.class_color(def.id);
                                    let swatch_tip = if custom.is_some() {
                                        format!("Change ratsnest airwire color for class {}", def.name)
                                    } else {
                                        format!("Set ratsnest airwire color for class {} (currently default)", def.name)
                                    };
                                    let swatch = pcbcraft_chrome::controls::swatch_button(
                                        ui,
                                        true,
                                        &format!("Ratsnest color for class {}", def.name),
                                        custom.unwrap_or(default_ratsnest),
                                    )
                                    .on_hover_text(&swatch_tip);
                                    automation::publish(ui, &swatch, format!("net_inspector:{}:ratsnest_class_color:{}", view.0, def.id));
                                    if swatch.clicked() {
                                        action = Some(BoardAction::RatsnestClassColor(def.id));
                                    }
                                    let label_tip = if accepted && !visible {
                                        format!("Class {} · ratsnest hidden in this view", def.name)
                                    } else {
                                        format!("Class {}", def.name)
                                    };
                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        ui.add(
                                            egui::Label::new(if visible { egui::RichText::new(&def.name) } else { shell::dim(&def.name) }).truncate(),
                                        )
                                        .on_hover_text(label_tip);
                                    });
                                });
                            });
                        });
                    }
                }
                pcbcraft_chrome::library_sources::heading(ui, "Board nets", rows.len());
                if rows.is_empty() {
                    ui.label(shell::dim("No nets with pads on this board"));
                }
                let mut class_hidden = classes.net_filter(board);
                if accepted && (!filter.is_default() || classes.has_hidden_filter()) {
                    let hidden = rows.iter().filter(|row| filter.hides(Some(row.id)) || class_hidden(Some(row.id))).count();
                    ui.horizontal_wrapped(|ui| {
                        let summary = format!("Ratsnest hidden for {hidden} of {}", count(rows.len(), "net", "nets"));
                        ui.label(shell::dim(summary));
                        let all = pcbcraft_chrome::controls::small_button(ui, "Show all ratsnest");
                        automation::publish(ui, &all, format!("net_inspector:{}:ratsnest:all", view.0));
                        if all.clicked() {
                            action = Some(BoardAction::Ratsnest(RatsnestChange::All));
                        }
                    });
                }
                for row in rows.iter().filter(|row| needle.is_empty() || row.name.to_lowercase().contains(&needle)) {
                    ui.push_id(row.id, |ui| {
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let blocked = class_hidden(Some(row.id));
                                let visible = !blocked && !filter.hides(Some(row.id));
                                if accepted {
                                    let eye = ui
                                        .add_enabled_ui(!blocked, |ui| pcbcraft_chrome::board::ratsnest_net_visibility(ui, &row.name, visible))
                                        .inner
                                        .on_disabled_hover_text("Hidden by the net class filter. Change Net classes or choose Show all ratsnest.");
                                    automation::publish(ui, &eye, format!("net_inspector:{}:ratsnest:{}", view.0, row.id));
                                    if !blocked && eye.clicked() {
                                        let change = if visible { RatsnestChange::Hide(row.id) } else { RatsnestChange::Show(row.id) };
                                        action = Some(BoardAction::Ratsnest(change));
                                    }
                                }
                                let mut tip =
                                    format!("Highlight net · {} · {}", count(row.pads, "pad", "pads"), count(row.airwires, "airwire", "airwires"));
                                if accepted && blocked {
                                    tip.push_str(" · ratsnest hidden by the net class filter");
                                } else if accepted && !visible {
                                    tip.push_str(" · ratsnest hidden in this view");
                                }
                                let accessible = format!("Net {}", row.name);
                                let response = workspace::tree_row(
                                    ui,
                                    ui.scope_id().with("net"),
                                    &workspace::TreeRow {
                                        depth: 0,
                                        fold: None,
                                        icon: None,
                                        label: &row.name,
                                        accessibility_label: Some(&accessible),
                                        tip: &tip,
                                        selected: false,
                                    },
                                );
                                automation::publish(ui, &response.response, format!("net_inspector:{}:net:{}", view.0, row.id));
                                if response.clicked {
                                    action = Some(BoardAction::Highlight(row.membership));
                                }
                            });
                        });
                    });
                }
            });
        self.rect = rect;
        if close {
            self.open = false;
        }
        if collapse {
            self.collapsed = !self.collapsed;
        }
        action
    }
}
