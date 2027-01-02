//! Arrow nudges on the schematic canvas. A move or drag in progress travels one grid step per
//! press, as if the pointer had moved; an idle selection moves through `schematic.move_items`,
//! the command a group move commits, with one undo step per held key (#2135, after the board's
//! nudges in `board_nudge`).
use crate::{PcbApp, editor_view::ViewInput, keymap, schematic_canvas::Tool};
use egui::{Event, Key, Modifiers, Rect, Ui};
use pcbcraft_engine::{
    MOVE_ITEMS,
    board::movement::NudgeBurst,
    schematic::{GRID_NM, Point},
    selection::Selection,
};
use serde_json::json;

/// Only successive repeat events for the captured arrow, view input and selection join the
/// original undo step.
#[derive(Debug, Default)]
pub(crate) struct State {
    held: Option<(Key, ViewInput, Selection)>,
    history: Option<NudgeBurst>,
}

/// The travel of one arrow press on a schematic: one grid step, or ten with Shift. Alt is
/// refused, unlike on a board, because a tenth of the grid would take pins off it; Command
/// arrows and mixed chords are refused as `board_nudge::arrow_delta` refuses them.
pub(crate) fn arrow_step(key: Key, modifiers: Modifiers, grid_nm: i64) -> Option<Point> {
    if modifiers.alt {
        return None;
    }
    crate::board_nudge::arrow_delta(key, modifiers, grid_nm, false)
}

/// Whether this frame carries any arrow key event, pressed or released.
fn has_arrows(ui: &Ui) -> bool {
    ui.input(|i| {
        i.events.iter().any(|event| matches!(event, Event::Key { key: Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown, .. }))
    })
}

/// Take this frame's arrow presses, repeats included, as steps in the order they were pressed.
fn take_steps(ui: &Ui, grid_nm: i64) -> Vec<Point> {
    ui.input_mut(|input| {
        let mut steps = Vec::new();
        input.events.retain(|event| match *event {
            Event::Key { key, modifiers, pressed: true, .. } => match arrow_step(key, modifiers, grid_nm) {
                Some(step) => {
                    steps.push(step);
                    false
                }
                None => true,
            },
            _ => true,
        });
        steps
    })
}

impl PcbApp {
    /// Whether an item may be picked up later in this frame: no tool holds one yet, and Move was
    /// requested or a Move or Grab key still waits for the canvas. Arrows of this frame then
    /// belong to that pickup, not to the idle selection.
    pub(super) fn schematic_pickup_pending(&self, ui: &Ui) -> bool {
        let schematic = &self.views.active.schematic;
        matches!(schematic.tool, None | Some(Tool::Wire { start: None, .. }))
            && (schematic.move_requested
                || ui.input(|input| [keymap::SCHEMATIC_MOVE, keymap::SCHEMATIC_GRAB].iter().any(|id| self.keymap.matches(id, input))))
    }

    /// Apply arrow presses on the active schematic canvas, drawn in `rect`, while it has the pointer and no widget
    /// wants keyboard input. A move or drag in progress (see `Tool::nudge`) takes every press,
    /// repeats included, and keeps the travel until a click places it or Escape cancels it.
    /// Without a tool, the selection moves through `schematic.move_items` with its contacts kept,
    /// as Grab keeps them; a refusal shows its reason (offering the net-join review M offers)
    /// and ends the burst. Successive repeats of the held key extend one undo step. With an empty
    /// selection, another tool such as a placement, or a paste or duplicate preview, the arrows move the
    /// cursor itself (see `keyboard_cursor`), unless a mouse button is down. A selected wire segment
    /// leaves the arrows alone. Releases always pass through.
    pub(super) fn schematic_nudge(&mut self, ui: &Ui, rect: Rect, input_enabled: bool) {
        let eligible = input_enabled
            && ui.rect_contains_pointer(rect)
            && !ui.ctx().egui_wants_keyboard_input()
            && self.views.active.schematic.text_edit.is_none()
            && !ui.input(|i| i.events.iter().any(|e| matches!(e, Event::WindowFocused(false))));
        if !eligible {
            self.views.active.schematic.nudge = State::default();
            return;
        }
        // Frames without arrow keys cost one scan of the event list.
        if !has_arrows(ui) {
            return;
        }
        let grid = self.views.active.camera.snap_nm();
        if let Some(tool) = self.views.active.schematic.tool.as_mut() {
            self.views.active.schematic.nudge = State::default();
            // A zero step changes nothing; it asks whether this tool moves existing items.
            if tool.nudge(crate::schematic_canvas::NO_NUDGE) {
                for step in take_steps(ui, grid) {
                    tool.nudge(step);
                }
                return;
            }
        }
        let schematic = &self.views.active.schematic;
        let selected = !schematic.selection.is_empty() || schematic.selected_hierarchy.is_some() || schematic.selected_leg.is_some();
        if schematic.tool.is_none() && !schematic.clipboard.active() && selected {
            self.idle_schematic_nudge(ui, grid);
        } else if !ui.input(|i| i.pointer.any_down()) {
            self.move_keyboard_cursor(ui, rect, take_steps(ui, grid));
        }
    }

    /// Nudge the idle selection for this frame's arrow events, as `schematic_nudge` describes.
    /// A press while a mouse button is down, or with a selection the category filters only
    /// partly allow, does nothing, as M declines then. A clicked sheet symbol, hierarchical label or
    /// sheet pin moves as it does in a group: a sheet takes its pins along, and a pin slides along
    /// the outline of its sheet, by whole drawing units also when the snap spacing is finer. Whatever
    /// is selected with such a pin takes the same steps.
    fn idle_schematic_nudge(&mut self, ui: &Ui, grid: i64) {
        let view = &self.views.active;
        let items = if view.schematic.selected_leg.is_some() || ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
            None
        } else {
            let clicked = view.schematic.selected_hierarchy.map(|(kind, id)| kind.selection(id));
            Some(clicked.unwrap_or_else(|| view.schematic.selection.clone())).filter(|items| !items.is_empty())
        };
        let snapshot = view.snapshot(&self.session);
        // A pin without its sheet takes whole drawing units only, so everything selected with it does
        // too; otherwise each press would move the pin and the rest by different distances.
        let slides = items.as_ref().zip(snapshot.as_deref()).is_some_and(|(items, project)| !items.loose_sheet_pins(project).is_empty());
        let grid = if slides { grid.max(1).saturating_add(GRID_NM - 1) / GRID_NM * GRID_NM } else { grid };
        let allowed = items.filter(|items| {
            let mut kept = items.clone();
            view.filters.retain(&mut kept, snapshot.as_deref());
            kept == *items
        });
        let (Some(selection), Some(mut source)) = (allowed, view.input(&self.session)) else {
            self.views.active.schematic.nudge = State::default();
            return;
        };
        let mut state = std::mem::take(&mut self.views.active.schematic.nudge);
        let events = ui.input_mut(|input| {
            let mut events = Vec::new();
            input.events.retain(|event| {
                let Event::Key { key, modifiers, pressed, repeat, .. } = *event else { return true };
                match arrow_step(key, modifiers, grid) {
                    Some(step) => {
                        events.push((key, pressed, repeat, step));
                        !pressed
                    }
                    None => {
                        if !pressed {
                            events.push((key, false, false, crate::schematic_canvas::NO_NUDGE));
                        }
                        true
                    }
                }
            });
            events
        });
        let mut moved = false;
        for (key, pressed, repeat, step) in events {
            if !pressed {
                if state.held.as_ref().is_some_and(|(held, _, _)| *held == key) {
                    state = State::default();
                }
                continue;
            }
            if repeat {
                if state.held.as_ref().is_none_or(|(held, captured, selected)| *held != key || *captured != source || *selected != selection) {
                    continue;
                }
            } else {
                state = State::default();
            }
            let params = json!({
                "items": selection, "dx_nm": step.x_nm, "dy_nm": step.y_nm, "disconnect": false, "expected_revision": source.revision,
            });
            let refused = self.run_project_command(MOVE_ITEMS, &params, Some(&mut state.history));
            moved = true;
            // A refusal keeps its message, and a move that would join nets offers the same
            // review M does; either way the burst ends, so a held key cannot retry it.
            if let Some(error) = refused {
                self.review_net_joins(MOVE_ITEMS, &params, &error);
                state = State::default();
                break;
            }
            let Some(current) = self.views.active.input(&self.session) else { break };
            source = current;
            state.held = Some((key, source, selection.clone()));
        }
        self.views.active.schematic.nudge = state;
        if moved {
            self.repaint_editors(ui.ctx());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One grid step per press and ten with Shift; Alt and Command chords belong to others.
    #[test]
    fn arrow_steps_are_whole_grid_steps() {
        let grid = 1_270_000;
        let shift = Modifiers { shift: true, ..Modifiers::NONE };
        assert_eq!(arrow_step(Key::ArrowRight, Modifiers::NONE, grid), Some(Point { x_nm: grid, y_nm: 0 }));
        assert_eq!(arrow_step(Key::ArrowUp, Modifiers::NONE, grid), Some(Point { x_nm: 0, y_nm: -grid }));
        assert_eq!(arrow_step(Key::ArrowDown, shift, grid), Some(Point { x_nm: 0, y_nm: 10 * grid }));
        assert_eq!(arrow_step(Key::ArrowLeft, Modifiers { alt: true, ..Modifiers::NONE }, grid), None);
        assert_eq!(arrow_step(Key::ArrowLeft, Modifiers::MAC_CMD, grid), None);
        assert_eq!(arrow_step(Key::A, Modifiers::NONE, grid), None);
    }
}
