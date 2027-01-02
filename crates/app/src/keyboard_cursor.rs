//! The arrow keys move the canvas cursor, like a mouse that travels by whole grid steps. The
//! pointer egui sees goes to the new place, so hovering, placement previews and every canvas key
//! follow it without knowing about the keyboard. The system pointer cannot be moved on every
//! platform, so it stays where it is, hidden over the canvas, until the mouse moves again.
use crate::{PcbApp, schematic_canvas::Camera};
use egui::{Event, Pos2, RawInput, Rect, Ui, Vec2, ViewportId, vec2};
use pcbcraft_engine::schematic::Point;

/// Mouse travel in points that still counts as a mouse at rest, so a nudged desk does not take
/// the cursor back.
const REST: f32 = 3.;
/// Space kept between the cursor and the edge of the uncovered canvas; the view pans to keep it.
const MARGIN: f32 = 24.;

/// Where the keyboard put the cursor, until the mouse moves or its canvas is no longer shown.
#[derive(Debug, Default)]
pub(super) struct State(Option<Held>);

#[derive(Clone, Copy, Debug)]
struct Held {
    viewport: ViewportId,
    /// Where the keyboard put the cursor, in the viewport's points.
    at: Pos2,
    /// Where the mouse was left.
    mouse: Pos2,
    /// Whether egui has been told about `at`.
    sent: bool,
    /// Whether the canvas was shown since the last input of this viewport.
    shown: bool,
}

impl State {
    /// Put the cursor at `at` from the next frame on. `pointer` is where egui has it now, which is
    /// the mouse unless the keyboard already holds the cursor.
    fn hold(&mut self, viewport: ViewportId, pointer: Pos2, at: Pos2) {
        let mouse = self.0.filter(|held| held.viewport == viewport).map_or(pointer, |held| held.mouse);
        self.0 = Some(Held { viewport, at, mouse, sent: false, shown: true });
    }

    /// The cursor place the keyboard holds in `viewport`, ahead of egui until the next frame.
    fn at(&self, viewport: ViewportId) -> Option<Pos2> {
        self.0.filter(|held| held.viewport == viewport).map(|held| held.at)
    }

    /// Adjust one frame's raw input before egui reads it: report a cursor moved by the keyboard,
    /// and let mouse buttons act at it, since the system still gives the mouse's own place. Real
    /// mouse travel, or the mouse leaving the window, ends it, and so does a frame that did not
    /// show the canvas; the pointer then goes back to the mouse. Other viewports are left alone.
    pub(super) fn deliver(&mut self, input: &mut RawInput) {
        let Some(mut held) = self.0.filter(|held| held.viewport == input.viewport_id) else { return };
        if !held.shown {
            self.0 = None;
            input.events.insert(0, Event::PointerMoved(held.mouse));
            return;
        }
        let mut active = true;
        input.events.retain_mut(|event| match event {
            Event::PointerMoved(at) if active && at.distance(held.mouse) <= REST => false,
            Event::PointerMoved(_) | Event::PointerGone => {
                active = false;
                true
            }
            Event::PointerButton { pos, .. } if active => {
                *pos = held.at;
                true
            }
            _ => true,
        });
        if !held.sent {
            input.events.insert(0, Event::PointerMoved(held.at));
        }
        (held.sent, held.shown) = (true, false);
        self.0 = active.then_some(held);
    }
}

/// How far to pan so that `at` lies inside `area`, and no further than that.
fn pan_to_show(at: Pos2, area: Rect) -> Vec2 {
    let inner = area.shrink2(vec2(MARGIN.min(area.width() / 4.), MARGIN.min(area.height() / 4.)));
    inner.clamp(at) - at
}

/// Where `steps` from the grid point under `pointer` lie on the canvas `rect`, after panning
/// `camera` if that place is outside the part no card covers.
fn travel(camera: &mut Camera, rect: Rect, pointer: Pos2, steps: impl IntoIterator<Item = Point>) -> Pos2 {
    let target = steps.into_iter().fold(camera.snap(pointer, rect), crate::schematic_canvas::nudged);
    let pan = pan_to_show(camera.screen(target, rect), camera.uncovered_in(rect).unwrap_or(rect));
    if pan != Vec2::ZERO {
        camera.pan_by(pan);
    }
    camera.screen(target, rect)
}

impl PcbApp {
    /// Move the cursor over the active schematic canvas, drawn in `rect`, by `steps` from the grid
    /// point under it. It takes effect in the next frame, which this requests.
    pub(super) fn move_keyboard_cursor(&mut self, ui: &Ui, rect: Rect, steps: Vec<Point>) {
        let viewport = ui.ctx().viewport_id();
        let Some(pointer) = ui.input(|input| input.pointer.hover_pos()).filter(|_| !steps.is_empty()) else { return };
        let from = self.keyboard_cursor.at(viewport).unwrap_or(pointer);
        let at = travel(&mut self.views.active.camera, rect, from, steps);
        self.keyboard_cursor.hold(viewport, pointer, at);
        ui.ctx().request_repaint();
    }

    /// Keep the keyboard's cursor for another frame and, over the canvas in `rect`, draw it in
    /// place of the system pointer. A tool that draws its own cursor there keeps it. Call it after
    /// the active schematic canvas.
    pub(super) fn show_keyboard_cursor(&mut self, ui: &Ui, rect: Rect) {
        let viewport = ui.ctx().viewport_id();
        let Some(held) = self.keyboard_cursor.0.as_mut().filter(|held| held.viewport == viewport) else { return };
        held.shown = true;
        if held.sent && ui.rect_contains_pointer(rect) && ui.ctx().output(|output| output.cursor_icon) != egui::CursorIcon::None {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
            pcbcraft_chrome::cursor::keyboard(&ui.painter_at(rect), held.at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, PointerButton, pos2};

    fn input(events: Vec<Event>) -> RawInput {
        RawInput { events, ..Default::default() }
    }

    fn press(pos: Pos2) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }
    }

    /// The moved cursor is reported once, clicks land on it while the mouse rests, and mouse
    /// travel takes over for the events after it.
    #[test]
    fn the_cursor_stays_until_the_mouse_moves() {
        let (mouse, at, away) = (pos2(50., 50.), pos2(80., 90.), pos2(60., 50.));
        let mut state = State::default();
        state.hold(ViewportId::ROOT, mouse, at);
        let mut first = input(vec![Event::PointerMoved(mouse + vec2(1., 1.)), press(mouse)]);
        state.deliver(&mut first);
        assert_eq!(first.events, [Event::PointerMoved(at), press(at)]);
        if let Some(held) = &mut state.0 {
            held.shown = true;
        }
        let mut second = input(vec![press(mouse), Event::PointerMoved(away), press(away)]);
        state.deliver(&mut second);
        assert_eq!(second.events, [press(at), Event::PointerMoved(away), press(away)]);
        assert!(state.at(ViewportId::ROOT).is_none());
    }

    /// Without its canvas the cursor goes back to the mouse, and another window's input is not touched.
    #[test]
    fn a_hidden_canvas_gives_the_cursor_back() {
        let mut state = State::default();
        state.hold(ViewportId::ROOT, pos2(50., 50.), pos2(80., 90.));
        let mut other = RawInput { viewport_id: ViewportId::from_hash_of("other"), events: vec![press(pos2(1., 1.))], ..Default::default() };
        state.deliver(&mut other);
        assert_eq!(other.events, [press(pos2(1., 1.))]);
        state.deliver(&mut input(Vec::new()));
        let mut hidden = input(Vec::new());
        state.deliver(&mut hidden);
        assert_eq!(hidden.events, [Event::PointerMoved(pos2(50., 50.))]);
        assert!(state.at(ViewportId::ROOT).is_none());
    }

    /// A cursor that would leave the canvas pans the view just far enough.
    #[test]
    fn the_view_pans_only_at_the_edge() {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(400., 300.));
        assert_eq!(pan_to_show(pos2(200., 150.), area), Vec2::ZERO);
        assert_eq!(pan_to_show(pos2(410., 150.), area), vec2(-34., 0.));
    }
}
