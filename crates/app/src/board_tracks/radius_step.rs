//! Changing a routing tool's corner radius in steps of round numbers (#1501), from two keys or the
//! wheel with Alt held. The steps follow the radius: fine for small ones, coarser for large ones.
//! The gap of a track group steps the same way, from its own keys or the wheel with Alt and Shift.

use egui::{Event, MouseWheelUnit, Painter, Pos2, Response};
use pcbcraft_chrome::units::{self, NM_PER_MIL, NM_PER_MM, Unit};
use pcbcraft_engine::{board::round_corners::MAX_RADIUS_NM, schematic::MAX_CENTER_NM};

/// Most steps one frame's input may take, so a fast wheel or a replayed burst stays bounded.
const MAX_STEPS: i32 = 50;
/// Scroll distance of one step for a touchpad, which reports points instead of wheel notches.
const POINTS_PER_STEP: f32 = 40.;
/// How long a change made with a key or the wheel stays at the pointer, in seconds.
const NOTE_S: f64 = 1.2;

/// The corner radius of a routing tool. It follows no rule, so a board or rule change keeps it.
#[derive(Clone, Debug, Default)]
pub(crate) struct CornerRadius {
    /// Zero keeps sharp corners.
    pub(super) nm: i64,
    /// Steps queued by the shortcuts or the menu, up as positive.
    pub(crate) steps: i32,
    /// The part of a step that a touchpad has scrolled so far with Alt held.
    scroll: f32,
}

impl CornerRadius {
    /// Drop steps that were queued or begun but not applied.
    pub(super) fn forget_steps(&mut self) {
        (self.steps, self.scroll) = (0, 0.);
    }

    /// Consume radius gestures while a dry run owns the clicked course.
    pub(super) fn discard_input(&mut self, response: &Response) {
        if response.contains_pointer() {
            response.ctx.input_mut(|i| take_wheel(&mut i.events, &mut self.scroll, false));
        }
        self.forget_steps();
    }

    /// Apply this frame's steps for a track of `width_nm`: those queued, and the wheel turned over
    /// the canvas with Alt held, which is taken from the input so it does not zoom too. The steps
    /// are round numbers in `unit` (see [`stepped`]). Returns what to show when the radius stepped.
    pub(super) fn step(&mut self, response: &Response, width_nm: i64, unit: Unit) -> Option<String> {
        let queued = std::mem::take(&mut self.steps);
        let wheel =
            if response.contains_pointer() { response.ctx.input_mut(|input| take_wheel(&mut input.events, &mut self.scroll, false)) } else { 0 };
        let steps = queued.saturating_add(wheel);
        if steps == 0 {
            return None;
        }
        self.nm = stepped(self.nm, steps, width_nm, unit);
        Some(if self.nm == 0 { "Sharp corners".into() } else { format!("Radius {}", units::label(self.nm, unit)) })
    }

    /// Choose a radius; zero gives sharp corners. Refused, unchanged, below zero or above the
    /// commands' limit.
    pub(crate) fn select(&mut self, value: i64) -> Result<(), String> {
        if !(0..=MAX_RADIUS_NM).contains(&value) {
            return Err(format!("Corner radius must be between 0 and {MAX_RADIUS_NM} nm."));
        }
        self.nm = value;
        Ok(())
    }

    /// The `corner_radius_nm` of a request, when corners are rounded.
    pub(crate) fn requested(&self) -> Option<i64> {
        (self.nm > 0).then_some(self.nm)
    }
}

/// Steps of a track group's gap that are queued or begun. The gap itself stays with the tool, as it
/// follows the rules of the picked nets until one is chosen.
#[derive(Clone, Debug, Default)]
pub(crate) struct GapSteps {
    /// Steps queued by the shortcuts or the menu, up as positive.
    pub(crate) steps: i32,
    /// The part of a step that a touchpad has scrolled so far with Alt and Shift held.
    scroll: f32,
}

impl GapSteps {
    /// Drop steps that were queued or begun but not applied.
    pub(super) fn forget(&mut self) {
        *self = Self::default();
    }

    /// Take this frame's steps: those queued, and the wheel turned over the canvas with Alt and
    /// Shift held, which is taken from the input so it does not zoom too.
    pub(super) fn take(&mut self, response: &Response) -> i32 {
        let queued = std::mem::take(&mut self.steps);
        let wheel =
            if response.contains_pointer() { response.ctx.input_mut(|input| take_wheel(&mut input.events, &mut self.scroll, true)) } else { 0 };
        queued.saturating_add(wheel)
    }
}

/// `gap_nm` moved by `steps` round numbers in `unit`, up when positive. Steps down stop at
/// `smallest_nm`, or stay where they are when a smaller gap was typed.
pub(super) fn stepped_gap(gap_nm: i64, steps: i32, smallest_nm: i64, unit: Unit) -> i64 {
    let floor = smallest_nm.min(gap_nm);
    (0..steps.clamp(-MAX_STEPS, MAX_STEPS).abs())
        .fold(gap_nm, |gap, _| if steps < 0 { below(gap, unit).max(floor) } else { above(gap, unit, MAX_CENTER_NM) })
}

/// Paint `label` beside the pointer, clear of the crosshair and inside the canvas.
pub(super) fn label_at(painter: &Painter, pointer: Pos2, label: &str) {
    let size = pcbcraft_chrome::board::dimension_label_size(painter, label);
    pcbcraft_chrome::board::dimension_label(painter, label_centre(pointer, size, painter.clip_rect()), label);
}

/// Show `reason` beside the pointer as [`label_at`] does, in the refusal colour, for a click
/// there that would do nothing. A long reason wraps at the chip's refusal width, so the whole
/// block stays inside the canvas.
pub(super) fn refusal_at(painter: &Painter, pointer: Pos2, reason: &str) {
    let size = pcbcraft_chrome::board::refusal_label_size(painter, reason);
    pcbcraft_chrome::board::refusal_label(painter, label_centre(pointer, size, painter.clip_rect()), reason);
}

/// The centre of a label of `size` below and to the right of `pointer`, or on the other side where
/// `canvas` ends before it does.
fn label_centre(pointer: Pos2, size: egui::Vec2, canvas: egui::Rect) -> Pos2 {
    let beside = |at: f32, size: f32, (first, last): (f32, f32)| {
        let offset = 16. + size / 2.;
        let centre = if at + offset + size / 2. > last { at - offset } else { at + offset };
        centre.min(last - size / 2.).max(first + size / 2.)
    };
    egui::pos2(beside(pointer.x, size.x, (canvas.left(), canvas.right())), beside(pointer.y, size.y, (canvas.top(), canvas.bottom())))
}

/// What a key or the wheel just changed, shown beside the pointer for a moment, and when it goes.
#[derive(Clone, Debug, Default)]
pub(super) struct Note(Option<(String, f64)>);

impl Note {
    /// Show `label` from now on.
    pub(super) fn show(&mut self, label: impl Into<String>, ctx: &egui::Context) {
        self.0 = Some((label.into(), ctx.input(|input| input.time) + NOTE_S));
    }

    /// Paint the note at the pointer while it lasts.
    pub(super) fn paint(&self, painter: &Painter, pointer: Pos2) {
        let Some((label, until)) = &self.0 else { return };
        let left = until - painter.ctx().input(|input| input.time);
        if left > 0. {
            label_at(painter, pointer, label);
            painter.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
        }
    }
}

/// The step between round radii just above `radius_nm` in `unit`.
fn step_above(radius_nm: i64, unit: Unit) -> i64 {
    let (scale, steps): (i64, &[(i64, i64)]) = match unit {
        // Hundredths of a millimetre.
        Unit::Mm => (NM_PER_MM / 100, &[(50, 5), (200, 10), (500, 25), (1_000, 50), (5_000, 100), (i64::MAX, 500)]),
        Unit::Mil => (NM_PER_MIL, &[(20, 2), (100, 5), (200, 10), (400, 25), (2_000, 50), (i64::MAX, 250)]),
    };
    steps.iter().find(|(below, _)| radius_nm / scale < *below).map_or(scale, |(_, step)| step * scale)
}

/// The next round size above `radius_nm` in `unit`, at most `largest_nm`.
fn above(radius_nm: i64, unit: Unit, largest_nm: i64) -> i64 {
    let step = step_above(radius_nm, unit);
    ((radius_nm / step + 1) * step).min(largest_nm)
}

/// The next round radius below `radius_nm` in `unit`, or zero.
fn below(radius_nm: i64, unit: Unit) -> i64 {
    if radius_nm <= 0 {
        return 0;
    }
    let step = step_above(radius_nm - 1, unit);
    (radius_nm - 1) / step * step
}

/// `radius_nm` moved by `steps` round numbers in `unit`, up when positive. A step below the
/// smallest radius a track of `width_nm` can turn with, half its width, gives sharp corners
/// (zero), and a step up from sharp corners gives the smallest round radius that fits the width.
pub(super) fn stepped(radius_nm: i64, steps: i32, width_nm: i64, unit: Unit) -> i64 {
    let smallest = (width_nm + 1) / 2;
    let mut radius = radius_nm;
    for _ in 0..steps.clamp(-MAX_STEPS, MAX_STEPS).abs() {
        if steps < 0 {
            radius = below(radius, unit);
            if radius < smallest {
                return 0;
            }
        } else {
            radius = above(radius.max(smallest - 1), unit, MAX_RADIUS_NM);
        }
    }
    radius
}

/// Take the wheel events turned with Alt held, with Shift too when `shift` and no other modifier,
/// out of `events`, so they do not zoom as well. Some systems turn the wheel sideways with Shift. Returns the whole steps turned, up as positive; `rest` carries the part of a
/// step that a touchpad has scrolled so far.
pub(super) fn take_wheel(events: &mut Vec<Event>, rest: &mut f32, shift: bool) -> i32 {
    events.retain(|event| {
        let Event::MouseWheel { unit, delta, modifiers, .. } = event else { return true };
        if !modifiers.alt || modifiers.ctrl || modifiers.command || modifiers.shift != shift {
            return true;
        }
        let delta = if shift && delta.y == 0. { delta.x } else { delta.y };
        let turned = match unit {
            MouseWheelUnit::Line | MouseWheelUnit::Page => delta,
            MouseWheelUnit::Point => delta / POINTS_PER_STEP,
        };
        if turned.is_finite() {
            *rest += turned.clamp(-MAX_STEPS as f32, MAX_STEPS as f32);
        }
        false
    });
    let whole = rest.trunc();
    *rest -= whole;
    whole as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, MouseWheelSource, TouchPhase, vec2};

    /// Steps land on round numbers, grow with the radius and go back the way they came.
    #[test]
    fn steps_follow_the_radius_in_round_numbers() {
        let mut radius = 0;
        let mut seen = Vec::new();
        for _ in 0..40 {
            radius = stepped(radius, 1, 250_000, Unit::Mm);
            seen.push(radius);
        }
        assert_eq!(seen[..9], [150_000, 200_000, 250_000, 300_000, 350_000, 400_000, 450_000, 500_000, 600_000]);
        assert!(seen.contains(&2_000_000) && seen.contains(&2_250_000) && seen.contains(&5_500_000), "{seen:?}");
        for expected in seen.iter().rev().skip(1) {
            radius = stepped(radius, -1, 250_000, Unit::Mm);
            assert_eq!(radius, *expected);
        }
        assert_eq!(stepped(radius, -1, 250_000, Unit::Mm), 0, "below half the width the corner is sharp");
        assert_eq!(stepped(0, -3, 250_000, Unit::Mm), 0);
        assert_eq!(stepped(330_000, 1, 250_000, Unit::Mm), 350_000);
        assert_eq!(stepped(330_000, -1, 250_000, Unit::Mm), 300_000);
        assert_eq!(stepped(0, 1, 254_000, Unit::Mil), 6 * NM_PER_MIL);
        assert_eq!(stepped(20 * NM_PER_MIL, 2, 254_000, Unit::Mil), 30 * NM_PER_MIL);
        assert_eq!(stepped(MAX_RADIUS_NM, 5, 250_000, Unit::Mm), MAX_RADIUS_NM);
    }

    /// A gap steps through round numbers, stops at the clearance, and keeps a smaller one that was typed.
    #[test]
    fn a_gap_steps_down_to_the_clearance() {
        assert_eq!(stepped_gap(127_000, 1, 127_000, Unit::Mm), 150_000);
        assert_eq!(stepped_gap(150_000, 7, 127_000, Unit::Mm), 500_000);
        assert_eq!(stepped_gap(150_000, -1, 127_000, Unit::Mm), 127_000);
        assert_eq!(stepped_gap(500_000, -50, 127_000, Unit::Mm), 127_000);
        assert_eq!(stepped_gap(90_000, -1, 127_000, Unit::Mm), 90_000);
        assert_eq!(stepped_gap(90_000, 1, 127_000, Unit::Mm), 100_000);
        assert_eq!(stepped_gap(101 * NM_PER_MM, 1, 127_000, Unit::Mm), 105 * NM_PER_MM, "a gap may be larger than any corner radius");
        assert_eq!(stepped_gap(MAX_CENTER_NM, 1, 127_000, Unit::Mm), MAX_CENTER_NM);
        assert_eq!(stepped_gap(5 * NM_PER_MIL, 1, 5 * NM_PER_MIL, Unit::Mil), 6 * NM_PER_MIL);
    }

    /// A label moves to the other side of the pointer at the right and bottom edges, and one too wide
    /// for either side starts at the left edge.
    #[test]
    fn pointer_labels_stay_inside_the_canvas() {
        let canvas = egui::Rect::from_min_size(egui::pos2(100., 100.), vec2(400., 300.));
        let size = vec2(80., 20.);
        assert_eq!(label_centre(egui::pos2(200., 200.), size, canvas), egui::pos2(256., 226.));
        assert_eq!(label_centre(egui::pos2(480., 390.), size, canvas), egui::pos2(424., 364.));
        assert_eq!(label_centre(egui::pos2(300., 200.), vec2(380., 20.), canvas).x, 290.);
    }

    /// Only Alt and the wheel change the radius; a touchpad's small motions add up to a step.
    #[test]
    fn only_the_wheel_with_alt_is_taken() {
        let wheel = |unit, y, modifiers, source| Event::MouseWheel { source, unit, delta: vec2(0., y), phase: TouchPhase::Move, modifiers };
        let mut events = vec![
            wheel(MouseWheelUnit::Line, 1., Modifiers::NONE, MouseWheelSource::Unknown),
            wheel(MouseWheelUnit::Line, 2., Modifiers::ALT, MouseWheelSource::Unknown),
            wheel(MouseWheelUnit::Line, 1., Modifiers::ALT | Modifiers::SHIFT, MouseWheelSource::Unknown),
        ];
        let mut rest = 0.;
        assert_eq!(take_wheel(&mut events, &mut rest, false), 2);
        assert_eq!(events.len(), 2);
        let mut gap = 0.;
        assert_eq!(take_wheel(&mut events, &mut gap, true), 1, "Shift turns the gap instead");
        assert_eq!(events.len(), 1);
        let mut turned = 0;
        for _ in 0..8 {
            turned += take_wheel(&mut vec![wheel(MouseWheelUnit::Point, -10., Modifiers::ALT, MouseWheelSource::Unknown)], &mut rest, false);
        }
        assert_eq!(turned, -2);
    }

    /// `take_wheel` does not look at the device tag, so a trackpad-sourced Alt scroll is taken
    /// out of `events` the same as a wheel's, and so never reaches the camera as a pan.
    #[test]
    fn a_trackpad_tagged_alt_scroll_is_taken_too() {
        let wheel = |unit, y, modifiers, source| Event::MouseWheel { source, unit, delta: vec2(0., y), phase: TouchPhase::Move, modifiers };
        let mut events = vec![wheel(MouseWheelUnit::Point, 40., Modifiers::ALT, MouseWheelSource::Trackpad)];
        let mut rest = 0.;
        assert_eq!(take_wheel(&mut events, &mut rest, false), 1);
        assert!(events.is_empty());
    }
}
