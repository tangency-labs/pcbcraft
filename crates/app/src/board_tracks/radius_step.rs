//! Changing a routing tool's corner radius in steps of round numbers (#1501), from two keys or the
//! wheel with Alt held. The steps follow the radius: fine for small ones, coarser for large ones.

use egui::{Event, MouseWheelUnit};
use pcbcraft_chrome::units::{NM_PER_MIL, NM_PER_MM, Unit};
use pcbcraft_engine::board::round_corners::MAX_RADIUS_NM;

/// Most steps one frame's input may take, so a fast wheel or a replayed burst stays bounded.
const MAX_STEPS: i32 = 50;
/// Scroll distance of one step for a touchpad, which reports points instead of wheel notches.
const POINTS_PER_STEP: f32 = 40.;

/// The step between round radii just above `radius_nm` in `unit`.
fn step_above(radius_nm: i64, unit: Unit) -> i64 {
    let (scale, steps): (i64, &[(i64, i64)]) = match unit {
        // Hundredths of a millimetre.
        Unit::Mm => (NM_PER_MM / 100, &[(50, 5), (200, 10), (500, 25), (1_000, 50), (5_000, 100), (i64::MAX, 500)]),
        Unit::Mil => (NM_PER_MIL, &[(20, 2), (100, 5), (200, 10), (400, 25), (2_000, 50), (i64::MAX, 250)]),
    };
    steps.iter().find(|(below, _)| radius_nm / scale < *below).map_or(scale, |(_, step)| step * scale)
}

/// The next round radius above `radius_nm` in `unit`, at most the command's limit.
fn above(radius_nm: i64, unit: Unit) -> i64 {
    let step = step_above(radius_nm, unit);
    ((radius_nm / step + 1) * step).min(MAX_RADIUS_NM)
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
            radius = above(radius.max(smallest - 1), unit);
        }
    }
    radius
}

/// Take the wheel events turned with Alt held, and no other modifier, out of `events`, so they do
/// not zoom as well. Returns the whole steps turned, up as positive; `rest` carries the part of a
/// step that a touchpad has scrolled so far.
pub(super) fn take_wheel(events: &mut Vec<Event>, rest: &mut f32) -> i32 {
    events.retain(|event| {
        let Event::MouseWheel { unit, delta, modifiers, .. } = event else { return true };
        if !modifiers.alt || modifiers.ctrl || modifiers.command || modifiers.shift {
            return true;
        }
        let turned = match unit {
            MouseWheelUnit::Line | MouseWheelUnit::Page => delta.y,
            MouseWheelUnit::Point => delta.y / POINTS_PER_STEP,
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

    /// Only Alt and the wheel change the radius; a touchpad's small motions add up to a step.
    #[test]
    fn only_the_wheel_with_alt_is_taken() {
        let wheel = |unit, y, modifiers| Event::MouseWheel {
            source: MouseWheelSource::Unknown,
            unit,
            delta: vec2(0., y),
            phase: TouchPhase::Move,
            modifiers,
        };
        let mut events = vec![
            wheel(MouseWheelUnit::Line, 1., Modifiers::NONE),
            wheel(MouseWheelUnit::Line, 2., Modifiers::ALT),
            wheel(MouseWheelUnit::Line, 1., Modifiers::ALT | Modifiers::SHIFT),
        ];
        let mut rest = 0.;
        assert_eq!(take_wheel(&mut events, &mut rest), 2);
        assert_eq!(events.len(), 2);
        let mut turned = 0;
        for _ in 0..8 {
            turned += take_wheel(&mut vec![wheel(MouseWheelUnit::Point, -10., Modifiers::ALT)], &mut rest);
        }
        assert_eq!(turned, -2);
    }
}
