//! How this launch tells a two-finger trackpad scroll from a mouse wheel when the platform
//! leaves scroll events untagged.

use std::collections::HashMap;

use egui::{Event, MouseWheelSource, MouseWheelUnit, RawInput, TouchPhase, ViewportId};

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

/// Tags wheel scrolls in every window's input, each window following its own finger gesture.
///
/// Detached editors are immediate child viewports whose input never passes eframe's raw input
/// hook, so the tagging runs as an egui plugin, whose input hook sees every viewport's pass.
#[derive(Default)]
struct ScrollTagger {
    detection: TrackpadDetection,
    gestures: HashMap<ViewportId, FingerScroll>,
}

impl egui::Plugin for ScrollTagger {
    fn debug_name(&self) -> &'static str {
        "pcbcraft_scroll_tagger"
    }

    /// Tag this pass's scrolls with its own viewport's gesture, and forget the gestures of
    /// windows that have closed.
    fn input_hook(&mut self, _ctx: &egui::Context, input: &mut RawInput) {
        if self.detection != TrackpadDetection::ByGesture {
            return;
        }
        self.gestures.retain(|viewport, _| *viewport == input.viewport_id || input.viewports.contains_key(viewport));
        self.gestures.entry(input.viewport_id).or_default().tag_wheel_scrolls(self.detection, &mut input.events);
    }
}

/// Make every later pass of `ctx`, in any window, tag its wheel scrolls under `detection`.
/// Calling it again only updates the detection, so gestures in progress are kept.
pub(crate) fn tag_wheel_scrolls(ctx: &egui::Context, detection: TrackpadDetection) {
    ctx.add_plugin(ScrollTagger::default());
    ctx.with_plugin(|tagger: &mut ScrollTagger| tagger.detection = detection);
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

    /// Each window follows its own gesture: a gesture open in one window does not make a
    /// high-resolution wheel frame in a detached window pass for a trackpad, and the first
    /// window's gesture is still open on its next pass.
    #[test]
    fn each_window_follows_its_own_gesture() {
        use egui::Plugin as _;
        let ctx = egui::Context::default();
        let detached = ViewportId::from_hash_of("detached");
        let mut tagger = ScrollTagger { detection: TrackpadDetection::ByGesture, ..Default::default() };
        let mut pass = |viewport, events: Vec<Event>| {
            let mut input = RawInput { viewport_id: viewport, events, ..Default::default() };
            input.viewports.insert(ViewportId::ROOT, Default::default());
            input.viewports.insert(detached, Default::default());
            tagger.input_hook(&ctx, &mut input);
            sources(&input.events)
        };
        assert_eq!(pass(ViewportId::ROOT, vec![precise(TouchPhase::Start)]), [Unknown]);
        assert_eq!(pass(detached, vec![precise(TouchPhase::Move)]), [Wheel]);
        assert_eq!(pass(ViewportId::ROOT, vec![precise(TouchPhase::Move)]), [Unknown]);
    }

    /// Without gesture detection the plugin leaves every window's input alone.
    #[test]
    fn the_plugin_tags_nothing_by_unit() {
        use egui::Plugin as _;
        let mut tagger = ScrollTagger { detection: TrackpadDetection::ByUnit, ..Default::default() };
        let mut input = RawInput { events: vec![precise(TouchPhase::Move)], ..Default::default() };
        tagger.input_hook(&egui::Context::default(), &mut input);
        assert_eq!(sources(&input.events), [Unknown]);
    }
}
