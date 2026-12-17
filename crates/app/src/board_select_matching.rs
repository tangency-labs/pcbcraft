//! Select Matching: pick the objects that share chosen properties with one board object.
//!
//! The engine reads the board once when the dialog opens, so each change of the choices only
//! filters that list. What is selected follows the same layer visibility and selection filters as
//! Select all; matches left out by them are counted, not selected.

use crate::{Dialog, PcbApp, ViewInput, board_canvas, selection_filters::Filters};
use pcbcraft_chrome::{
    controls, shell,
    units::{self, Unit},
};
use pcbcraft_engine::board::{
    clipboard::BoardSelection,
    matching_objects::{Candidates, Kind, Offer, Property, Shown},
};

/// Shown when the view or project changed after the dialog opened.
const STALE: &str = "View or project changed. Cancel and choose Select matching again.";

/// Open choices bound to one originating view and revision.
pub(super) struct Edit {
    pub(super) source: ViewInput,
    unit: Unit,
    candidates: Candidates,
    chosen: Vec<Property>,
    /// The selection when the dialog opened, offered as a limit when it holds several objects.
    selection: Option<BoardSelection>,
    within_selection: bool,
    /// What the view lets a user select now.
    selectable: BoardSelection,
    /// The same with every selection filter on: whatever is not hidden.
    visible: BoardSelection,
}

impl std::fmt::Debug for Edit {
    /// Keep board snapshots out of routine view-state logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectMatching").field("source", &self.source).field("chosen", &self.chosen).finish_non_exhaustive()
    }
}

/// The matches of the current choices, split by what selection lets through.
#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    total: usize,
    items: BoardSelection,
    hidden: usize,
    /// Visible matches that a selection filter leaves out.
    filtered: usize,
}

impl Edit {
    /// Stable automation target prefix `select_matching:<view>`.
    fn scope(&self) -> String {
        format!("select_matching:{}", self.source.view().0)
    }

    /// The dialog's Cancel target reported by `editor.inspect`.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Match the chosen properties. Choices come from the subject, so the engine accepts them;
    /// with none chosen every object of the kind matches.
    fn found(&self) -> Found {
        let within = self.selection.as_ref().filter(|_| self.within_selection);
        let matches = self.candidates.matching(&self.chosen, within).unwrap_or_default().items;
        let items = common(&matches, &self.selectable);
        let visible = common(&matches, &self.visible).len();
        Found { total: matches.len(), hidden: matches.len() - visible, filtered: visible.saturating_sub(items.len()), items }
    }
}

/// The copper and footprints in both selections, the kinds that can match.
fn common(a: &BoardSelection, b: &BoardSelection) -> BoardSelection {
    BoardSelection {
        footprints: a.footprints.intersection(&b.footprints).cloned().collect(),
        tracks: a.tracks.intersection(&b.tracks).copied().collect(),
        vias: a.vias.intersection(&b.vias).copied().collect(),
        arcs: a.arcs.intersection(&b.arcs).copied().collect(),
        ..Default::default()
    }
}

/// The properties chosen when the dialog opens: the ones a size or part change is about.
fn first_choice(kind: Kind, offers: &[Offer]) -> Vec<Property> {
    let usual: &[Property] = match kind {
        Kind::Track => &[Property::Net, Property::Width],
        Kind::Via => &[Property::Diameter, Property::Drill],
        Kind::Footprint => &[Property::Footprint, Property::Value],
    };
    offers.iter().map(|offer| offer.property).filter(|property| usual.contains(property)).collect()
}

/// A property's row label with the subject's value.
fn offer_label(offer: &Offer, unit: Unit) -> String {
    let name = match offer.property {
        Property::Net => "Net",
        Property::NetClass => "Net class",
        Property::Layer => "Layer",
        Property::Width => "Width",
        Property::Diameter => "Diameter",
        Property::Drill => "Drill",
        Property::Footprint => "Footprint",
        Property::Value => "Value",
        Property::Side => "Side",
    };
    match &offer.value {
        Shown::Nm(nm) => format!("{name}: {}", units::label(*nm, unit)),
        Shown::Text(text) => format!("{name}: {text}"),
    }
}

/// `1 via`, `3 vias`.
fn counted(kind: Kind, count: usize) -> String {
    let noun = noun(kind);
    if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
}

/// What one object of `kind` is called in a count. Tracks include arcs.
const fn noun(kind: Kind) -> &'static str {
    match kind {
        Kind::Track => "track",
        Kind::Via => "via",
        Kind::Footprint => "footprint",
    }
}

/// The lines below the choices: how many match, and why some of them stay unselected.
fn result_lines(kind: Kind, kind_selectable: bool, found: &Found) -> Vec<String> {
    let mut lines = vec![format!("{} {}.", counted(kind, found.total), if found.total == 1 { "matches" } else { "match" })];
    if found.hidden > 0 {
        lines.push(format!("{} hidden, not selected.", found.hidden));
    }
    if found.filtered > 0 {
        let why = if kind_selectable { "locked" } else { "off in the selection filter" };
        lines.push(format!("{} {why}, not selected.", found.filtered));
    }
    lines
}

impl PcbApp {
    /// Open the choices for the object the context menu was opened on. A board the engine cannot
    /// read appears in the status bar instead.
    pub(super) fn begin_select_matching(&mut self) {
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        let view = &self.views.active;
        let Some(source) = view.control_input(&self.session) else { return };
        let Some((_, object)) = view.board.matching_menu.as_ref().filter(|(owner, _)| *owner == source) else { return };
        let Some(board) = view.board.target.and_then(|target| self.session.project()?.board_view(target)) else { return };
        let opened = board.require_no_teardrops().and_then(|()| Candidates::capture(board, object).map_err(|error| error.to_string()));
        match opened {
            Ok(candidates) => {
                let copper = &view.board.tracks.selected;
                let all = board_canvas::all_visible(board, &view.board, Filters::ALL, &self.board_appearance);
                let pick = |ids: &std::collections::BTreeSet<uuid::Uuid>| ids.intersection(copper).copied().collect();
                // Selected copper is one set of IDs in the view; split it by kind as the engine does.
                let selection = BoardSelection {
                    footprints: view.board.selection.clone(),
                    tracks: pick(&all.tracks),
                    vias: pick(&all.vias),
                    arcs: pick(&all.arcs),
                    ..Default::default()
                };
                let edit = Edit {
                    source,
                    unit: self.preferences.units,
                    chosen: first_choice(candidates.kind, &candidates.offers),
                    candidates,
                    selection: (selection.len() > 1).then_some(selection),
                    within_selection: false,
                    selectable: board_canvas::all_visible(board, &view.board, view.filters, &self.board_appearance),
                    visible: all,
                };
                self.message = None;
                self.dialog = Dialog::SelectMatching(Box::new(edit));
            }
            Err(error) => self.message = Some(error),
        }
    }

    /// Render the choices and replace the selection on Select. Cancel and closing keep it. Once
    /// the originating view or the project changes, only Cancel remains.
    pub(super) fn select_matching_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let view = self.views.view(edit.source.view());
        let current = view.is_some_and(|view| view.control_input(&self.session) == Some(edit.source));
        let filters = view.map_or(Filters::ALL, |view| view.filters);
        let kind = edit.candidates.kind;
        let kind_selectable = match kind {
            Kind::Track => filters.tracks,
            Kind::Via => filters.vias,
            Kind::Footprint => filters.footprints,
        };
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let mut found = Found::default();
        let closing = shell::dialog_width(ctx, "select_matching_dialog", "Select Matching", 380.0, |ui| {
            ui.label(format!("Select every {} with the same:", noun(kind)));
            for offer in &edit.candidates.offers {
                let property = offer.property;
                let mut on = edit.chosen.contains(&property);
                let handle = format!("{scope}:property:{}", property.as_str());
                if controls::named_checkbox(ui, &mut on, &offer_label(offer, edit.unit), handle).changed() {
                    edit.chosen.retain(|chosen| *chosen != property);
                    if on {
                        edit.chosen.push(property);
                    }
                }
            }
            if let Some(reason) = &edit.candidates.without_net {
                ui.weak(reason);
            }
            if edit.selection.is_some() {
                ui.add_space(6.0);
                controls::named_checkbox(ui, &mut edit.within_selection, "Only in the current selection", format!("{scope}:within_selection"));
            }
            ui.add_space(6.0);
            found = edit.found();
            for line in result_lines(kind, kind_selectable, &found) {
                ui.label(line);
            }
            if !current {
                ui.label(shell::error(STALE));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                submit = controls::named_button(ui, current && !found.items.is_empty(), "Select", format!("{scope}:ok")).clicked();
                cancel = controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });
        if cancel || closing {
            return;
        }
        if submit && current {
            self.views.active.board.filter_hint = None;
            self.select_board_items(found.items);
            self.repaint_editors(ctx);
            return;
        }
        self.dialog = Dialog::SelectMatching(edit);
    }
}
