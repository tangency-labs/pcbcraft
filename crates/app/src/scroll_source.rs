//! How this launch tells a two-finger trackpad scroll from a mouse wheel when the platform
//! leaves scroll events untagged.

use egui::{Event, MouseWheelSource, MouseWheelUnit, TouchPhase};

/// The evidence this launch's display backend gives for an untagged scroll event. macOS tags
/// every event itself, so the choice only matters elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackpadDetection {
    /// A trackpad cannot be told from a wheel: X11, where every scroll arrives in line units, and
    /// the browser, where a wheel reports pixels too.
    Unavailable,
    /// Precise scroll units alone mean a trackpad: Windows, where only a device the system
    /// reports as a touchpad sends them.
    ByUnit,
    /// Precise units mean a trackpad only inside a gesture that opened with a start phase:
    /// Wayland, where a high-resolution wheel also sends precise units between two notches but
    /// never opens a gesture.
    ByGesture,
}

impl TrackpadDetection {
    /// Whether a trackpad scroll can be recognized at all, which gates the trackpad wording in
    /// Preferences.
    pub(crate) fn available(self) -> bool {
        self != Self::Unavailable
    }
}

impl Default for TrackpadDetection {
    /// Every native build starts by unit and the browser build starts unavailable; the desktop
    /// launcher narrows this once it knows the display backend.
    fn default() -> Self {
        if crate::preferences::scroll_guess_precise() { Self::ByUnit } else { Self::Unavailable }
    }
}

/// Whether a finger scroll gesture is open, carried from one frame to the next.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FingerScroll {
    open: bool,
}

impl FingerScroll {
    /// Under [`TrackpadDetection::ByGesture`], tag as a wheel every untagged precise scroll that
    /// arrives outside a finger gesture, so `canvas_camera` zooms with it instead of taking its
    /// precise units for a trackpad. A gesture opens at a start phase and closes at its end or
    /// cancel phase, which is still part of it. An untagged line or page scroll is a whole wheel
    /// notch, so it also closes a gesture whose end never arrived. Events that carry a tag, and
    /// every event under another detection, are left as they are.
    pub(crate) fn tag_wheel_scrolls(&mut self, detection: TrackpadDetection, events: &mut [Event]) {
        if detection != TrackpadDetection::ByGesture {
            return;
        }
        for event in events {
            let Event::MouseWheel { source, unit, phase, .. } = event else { continue };
            if *source != MouseWheelSource::Unknown {
                continue;
            }
            if *unit != MouseWheelUnit::Point {
                self.open = false;
                continue;
            }
            if *phase == TouchPhase::Start {
                self.open = true;
            }
            if !self.open {
                *source = MouseWheelSource::Wheel;
            }
            if matches!(phase, TouchPhase::End | TouchPhase::Cancel) {
                self.open = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, vec2};

    fn scroll(unit: MouseWheelUnit, phase: TouchPhase, source: MouseWheelSource) -> Event {
        Event::MouseWheel { source, unit, delta: vec2(0.0, 12.0), modifiers: Modifiers::NONE, phase }
    }

    fn precise(phase: TouchPhase) -> Event {
        scroll(MouseWheelUnit::Point, phase, MouseWheelSource::Unknown)
    }

    fn sources(events: &[Event]) -> Vec<MouseWheelSource> {
        events.iter().filter_map(|event| if let Event::MouseWheel { source, .. } = event { Some(*source) } else { None }).collect()
    }

    use MouseWheelSource::{Trackpad, Unknown, Wheel};

    /// A finger gesture keeps every frame from its start to its end untagged, across frames, so
    /// the camera still takes it for a trackpad.
    #[test]
    fn a_finger_gesture_stays_untagged_from_start_to_end() {
        let mut state = FingerScroll::default();
        let mut first = [precise(TouchPhase::Start), precise(TouchPhase::Move)];
        state.tag_wheel_scrolls(TrackpadDetection::ByGesture, &mut first);
        let mut second = [precise(TouchPhase::Move), precise(TouchPhase::End)];
        state.tag_wheel_scrolls(TrackpadDetection::ByGesture, &mut second);
        assert_eq!(sources(&first), [Unknown, Unknown]);
        assert_eq!(sources(&second), [Unknown, Unknown]);
    }

    /// A high-resolution wheel's precise frames between two notches never open a gesture, so
    /// they are tagged as a wheel, before a finger gesture and again after it has ended.
    #[test]
    fn precise_frames_outside_a_gesture_are_tagged_as_a_wheel() {
        let mut state = FingerScroll::default();
        let mut events =
            [precise(TouchPhase::Move), precise(TouchPhase::Start), precise(TouchPhase::End), precise(TouchPhase::Move), precise(TouchPhase::End)];
        state.tag_wheel_scrolls(TrackpadDetection::ByGesture, &mut events);
        assert_eq!(sources(&events), [Wheel, Unknown, Unknown, Wheel, Wheel]);
    }

    /// A gesture whose end never arrived is closed by the next whole wheel notch or by a cancel,
    /// so the wheel does not inherit it.
    #[test]
    fn a_wheel_notch_or_a_cancel_closes_a_stale_gesture() {
        for closer in [scroll(MouseWheelUnit::Line, TouchPhase::Move, Unknown), precise(TouchPhase::Cancel)] {
            let mut state = FingerScroll::default();
            let mut events = [precise(TouchPhase::Start), closer, precise(TouchPhase::Move)];
            state.tag_wheel_scrolls(TrackpadDetection::ByGesture, &mut events);
            assert_eq!(sources(&events), [Unknown, Unknown, Wheel]);
        }
    }

    /// Events the platform or automation already tagged keep their tag and do not open, close
    /// or join a gesture.
    #[test]
    fn tagged_events_are_left_alone() {
        let mut state = FingerScroll::default();
        let mut events = [
            scroll(MouseWheelUnit::Point, TouchPhase::Start, Trackpad),
            precise(TouchPhase::Move),
            precise(TouchPhase::Start),
            scroll(MouseWheelUnit::Line, TouchPhase::Move, Wheel),
            precise(TouchPhase::Move),
        ];
        state.tag_wheel_scrolls(TrackpadDetection::ByGesture, &mut events);
        assert_eq!(sources(&events), [Trackpad, Wheel, Unknown, Wheel, Unknown]);
    }

    /// Only gesture detection tags anything: by unit, a precise frame outside a gesture stays
    /// untagged, which is how a Windows touchpad scroll arrives.
    #[test]
    fn other_detections_tag_nothing() {
        for detection in [TrackpadDetection::ByUnit, TrackpadDetection::Unavailable] {
            let mut state = FingerScroll::default();
            let mut events = [precise(TouchPhase::Move)];
            state.tag_wheel_scrolls(detection, &mut events);
            assert_eq!(sources(&events), [Unknown]);
        }
    }
}
