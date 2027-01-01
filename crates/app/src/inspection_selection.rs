//! View-owned terminal/land inspection, separate from every authored edit selection.
use crate::{
    PcbApp,
    editor_view::{DocumentTarget, EditorView, ViewId, Workspace},
};
use egui::{Modifiers, Painter, Rect, Stroke};
use pcbcraft_engine::{
    Session,
    board::{
        Pad,
        correspondence::{PadTarget, Source, Status, TerminalTarget},
        view::{BoardView, PadView},
    },
    schematic::Terminal,
};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value, json};

/// Bound inspection state independently of project object counts.
pub(super) const MAX_TARGETS: usize = 256;

/// Parse bounded distinct canonical addresses without inferring owners from geometry or names.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn parse(value: &Value) -> Result<Vec<Source>, String> {
    let values = value.as_array().filter(|values| values.len() <= MAX_TARGETS).ok_or("Inspection requires at most 256 targets")?;
    let mut targets = Vec::new();
    for value in values {
        let target = Source::parse(value)?;
        if targets.contains(&target) {
            return Err("Duplicate inspection target".into());
        }
        targets.push(target);
    }
    Ok(targets)
}

/// Resolve the exact pad from the addressed board's actual placements, including unmapped lands.
pub(super) fn pad(board: BoardView<'_>, target: Pad) -> Option<PadView> {
    let address = target.inspect();
    let footprint = address["footprint"].as_str()?;
    let number = address["pad"].as_str()?;
    board.footprint(footprint)?.pads.into_iter().find(|pad| pad.number == number)
}

/// Filters, physical layer visibility and qualified ownership all apply to local inspection.
pub(super) fn valid(view: &EditorView, session: &Session, source: Source) -> bool {
    let filter = match source {
        Source::Terminal(_) => view.filters.pins,
        Source::Pad(_) => view.filters.pads,
    };
    filter && shown(view, session, source)
}

/// Whether the view displays the target: its sheet and terminal, or its board and a visible
/// copper layer of the land. Selection filters only govern picking, so they are not checked.
pub(super) fn shown(view: &EditorView, session: &Session, source: Source) -> bool {
    !shown_among(view, session, [source]).is_empty()
}

/// The targets of `shown`, in order. Each footprint is projected once however many of its
/// lands are asked for, so a one-to-many mapping costs one projection per footprint.
pub(super) fn shown_among(view: &EditorView, session: &Session, sources: impl IntoIterator<Item = Source>) -> Vec<Source> {
    if view.auxiliary() {
        return Vec::new();
    }
    let mut footprints = std::collections::BTreeMap::new();
    sources
        .into_iter()
        .filter(|source| match *source {
            Source::Terminal(target) => {
                view.workspace == Workspace::Schematic
                    && view.target() == Some(DocumentTarget::Sheet(target.sheet))
                    && session
                        .project()
                        .and_then(|project| project.for_sheet(target.sheet))
                        .is_some_and(|sheet| sheet.terminal_position(target.terminal).is_some())
            }
            Source::Pad(target) => {
                view.workspace == Workspace::Board
                    && view.target() == Some(DocumentTarget::Board(target.board))
                    && session.project().and_then(|project| project.board_view(target.board)).is_some_and(|board| {
                        let address = target.pad.inspect();
                        let (Some(id), Some(number)) = (address["footprint"].as_str(), address["pad"].as_str()) else { return false };
                        footprints
                            .entry(id.to_owned())
                            .or_insert_with(|| board.footprint(id))
                            .as_ref()
                            .and_then(|footprint| footprint.pads.iter().find(|pad| pad.number == number))
                            .is_some_and(|pad| crate::board_canvas::pad_visible(pad, board, &view.board.hidden_layers))
                    })
            }
        })
        .collect()
}

/// Iterate visible pad hits in paint order. Test the projected footprint bounds first, with
/// enough margin for center-only markers on mixed footprints. Physical copper uses its contour.
pub(super) fn pads_at(
    board: BoardView<'_>,
    footprints: &[pcbcraft_engine::board::view::FootprintView<'_>],
    bounds: &[Rect],
    camera: &crate::canvas_camera::Camera,
    rect: Rect,
    pointer: egui::Pos2,
    (hidden, colors): (&std::collections::BTreeSet<String>, &crate::board_appearance::FootprintColors),
) -> impl Iterator<Item = Pad> {
    let point = camera.unsnapped(pointer, rect);
    footprints.iter().zip(bounds).rev().filter(move |(_, bounds)| bounds.expand(2.).contains(pointer)).flat_map(move |(footprint, _)| {
        footprint.pads.iter().rev().filter_map(move |pad| {
            let hit = if pad.copper.is_some() {
                crate::board_canvas::visible_pad_land(pad, colors).is_some_and(|(land, _)| land.contains_point(point))
            } else {
                crate::board_canvas::pad_visible(pad, board, hidden) && camera.screen(pad.center, rect).distance(pointer) <= 6.
            };
            if hit { Pad::parse(&footprint.id, &pad.number).map(|pad| pad.on_board(board.target.board)) } else { None }
        })
    })
}

/// Paint selected pin endpoints only; owner symbols and counterpart views acquire no authority.
/// Exact `counterparts` of another view's inspection get the same ring in the amber highlight
/// ink that marks counterpart symbols; this view's own selection is painted over them.
pub(super) fn paint_pins(
    painter: &Painter,
    camera: &crate::canvas_camera::Camera,
    rect: Rect,
    project: &pcbcraft_engine::Project,
    targets: &[Source],
    counterparts: &[Source],
) {
    let tokens = pcbcraft_chrome::Tokens::drawing();
    for (sources, ink) in [(counterparts, tokens.schematic_highlight), (targets, tokens.accent)] {
        for source in sources {
            if let Source::Terminal(target) = source
                && target.sheet == project.sheet_target()
                && let Some(at) = project.terminal_position(target.terminal)
            {
                ring(painter, camera.screen(at, rect), ink);
            }
        }
    }
}

/// Group inspected lands by exact footprint/pad identity for the existing copper painter.
/// Other boards never affect this board's presentation, and no owner becomes selected.
pub(super) fn pad_numbers<'a>(
    board: pcbcraft_engine::board::view::BoardTarget,
    targets: impl IntoIterator<Item = &'a Source>,
) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let mut selected = std::collections::BTreeMap::<String, std::collections::BTreeSet<String>>::new();
    for source in targets {
        if let Source::Pad(target) = source
            && target.board == board
        {
            let address = target.pad.inspect();
            if let (Some(footprint), Some(pad)) = (address["footprint"].as_str(), address["pad"].as_str()) {
                selected.entry(footprint.to_owned()).or_default().insert(pad.to_owned());
            }
        }
    }
    selected
}

/// Original electronics inspection geometry, in the selection or counterpart ink.
fn ring(painter: &Painter, center: egui::Pos2, ink: egui::Color32) {
    painter.circle_stroke(center, 7., Stroke::new(2., ink));
}

impl PcbApp {
    /// Atomically validate replacement/add/toggle inspection through the same path for every
    /// client. Replacement clears edit selections; additive inspection never creates owners.
    pub(super) fn select_inspection(&mut self, id: ViewId, targets: Vec<Source>, mode: &str) -> Result<(), String> {
        self.views.sync(&self.session);
        let view = self.views.view(id).ok_or("The addressed view closed")?;
        if targets.iter().any(|target| !valid(view, &self.session, *target)) {
            return Err("Inspection target is unavailable, hidden, filtered or belongs to another view document".into());
        }
        let mut next = if mode == "replace" { Vec::new() } else { view.inspection.clone() };
        for target in targets {
            if let Some(index) = next.iter().position(|old| *old == target) {
                if mode == "toggle" {
                    next.remove(index);
                }
            } else {
                next.push(target);
            }
        }
        if next.len() > MAX_TARGETS {
            return Err("Inspection selection exceeds 256 targets".into());
        }
        if !matches!(mode, "replace" | "add" | "toggle") {
            return Err("Unknown inspection selection mode".into());
        }
        let previous = self.views.active.id();
        self.views.bind(id);
        self.views.active.cancel_gesture();
        if mode == "replace" {
            match self.views.active.workspace {
                Workspace::Schematic => self.select(Default::default()),
                Workspace::Board => self.select_board_items(Default::default()),
            }
        } else if self.views.active.workspace == Workspace::Schematic {
            self.clear_active_placement_notice();
        }
        self.views.active.inspection = next;
        self.views.bind(previous);
        self.views.inspection_changed(id, &self.session, self.preferences.selection_follow);
        Ok(())
    }

    /// Inspection-only selections never turn hovered owner shortcuts into edit authority.
    /// Explicit drawing tools and modified navigation shortcuts remain available, and so do the
    /// keys of a selected bus or bus entry kept beside an additive inspection.
    pub(super) fn consume_inspection_edit_keys(&self, ctx: &egui::Context) {
        let view = &self.views.active;
        let only = !view.inspection.is_empty()
            && match view.workspace {
                Workspace::Schematic => view.schematic.tool.is_none() && view.schematic.selection.is_empty(),
                Workspace::Board => {
                    !crate::board_clipboard::busy(&view.board)
                        && view.board.selection.is_empty()
                        && view.board.reference.selected.is_none()
                        && view.board.tracks.selected.is_empty()
                        && view.board.drawing.selection().is_empty()
                        && view.board.zones.selection().is_empty()
                }
            };
        if only {
            let actions: &[&str] = match view.workspace {
                Workspace::Board => {
                    &[crate::keymap::BOARD_MOVE, crate::keymap::BOARD_ROTATE_CCW, crate::keymap::BOARD_ROTATE_CW, crate::keymap::BOARD_FLIP]
                }
                Workspace::Schematic => &[
                    crate::keymap::SCHEMATIC_MOVE,
                    crate::keymap::SCHEMATIC_GRAB,
                    crate::keymap::SCHEMATIC_ROTATE,
                    crate::keymap::SCHEMATIC_ROTATE_CW,
                    crate::keymap::SCHEMATIC_EDIT,
                    crate::keymap::SCHEMATIC_MIRROR_X,
                    crate::keymap::SCHEMATIC_MIRROR_Y,
                ],
            };
            // Block ordinary deletion, not a drawing or application shortcut on the same key.
            // The action loop below still suppresses remapped owner edits.
            let bound = crate::keymap::active_in(match view.workspace {
                Workspace::Board => crate::keymap::Scope::Board,
                Workspace::Schematic => crate::keymap::Scope::Schematic,
            });
            ctx.input_mut(|input| {
                for key in [egui::Key::Delete, egui::Key::Backspace] {
                    self.keymap.consume_unbound_key(input, key, &bound);
                }
                for action in actions {
                    while self.keymap.consume_in_input(input, action) {}
                }
            });
        }
    }

    /// GUI modifier routing uses the same explicit semantic addresses as the live command.
    pub(super) fn inspect_pin(&mut self, terminal: Terminal, modifiers: Modifiers) {
        let Some(DocumentTarget::Sheet(sheet)) = self.views.active.target() else { return };
        self.pick_browser_inspection(Source::Terminal(TerminalTarget { sheet, terminal }), modifiers);
    }

    /// Qualify a canvas land by the active physical board before semantic selection.
    pub(super) fn inspect_pad(&mut self, pad: Pad, modifiers: Modifiers) {
        let Some(board) = self.views.active.board.target else { return };
        self.pick_browser_inspection(Source::Pad(PadTarget { board, pad }), modifiers);
    }

    /// Report validation errors without leaving a partial edit or inspection selection.
    pub(super) fn pick_browser_inspection(&mut self, source: Source, modifiers: Modifiers) {
        let mode = if modifiers.ctrl || modifiers.command {
            "toggle"
        } else if modifiers.shift {
            "add"
        } else {
            "replace"
        };
        if let Err(error) = self.select_inspection(self.views.active.id(), vec![source], mode) {
            self.message = Some(error);
        }
    }
}

/// Contextual inspection labels never expose editable owner properties.
pub(super) fn labels(session: &Session, targets: &[Source]) -> Vec<String> {
    targets
        .iter()
        .filter_map(|source| match source {
            Source::Terminal(target) => {
                let project = session.project()?.for_sheet(target.sheet)?;
                let symbol = project.terminal_symbol(target.terminal)?;
                Some(format!("Pin {}.{}", project.reference(symbol), target.terminal.number()))
            }
            Source::Pad(target) => {
                let board = session.project()?.board_view(target.board)?;
                let address = target.pad.inspect();
                let footprint = board.footprint(address["footprint"].as_str()?)?;
                Some(format!("Pad {}.{}", footprint.reference, address["pad"].as_str()?))
            }
        })
        .collect()
}

/// Name each inspected pin or pad whose exact counterparts are unavailable, with the resolver's
/// state (for example `unassigned` or `unplaced package`), for the status bar. Resolved
/// targets are painted in the other views instead, so they add nothing here.
pub(super) fn counterpart_status(session: &Session, targets: &[Source]) -> Option<String> {
    let unavailable: Vec<_> = targets
        .iter()
        .filter_map(|source| {
            let status = session.resolve_counterparts(*source, session.revision()).status;
            if status == Status::Resolved {
                return None;
            }
            let state = serde_json::to_value(status).ok()?.as_str()?.replace('_', " ");
            Some(format!("{} counterpart: {state}", labels(session, &[*source]).pop()?))
        })
        .collect();
    (!unavailable.is_empty()).then(|| unavailable.join(" · "))
}

/// Inspect runtime targets through the published qualified correspondence vocabulary.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn inspect(targets: &[Source]) -> Value {
    json!(targets.iter().map(|source| source.inspect()).collect::<Vec<_>>())
}
