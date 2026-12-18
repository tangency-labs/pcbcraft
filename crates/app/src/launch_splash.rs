//! The animated logo the desktop launcher shows over the window as PCBCraft starts. It plays the
//! board stack once, holds the finished logo briefly and fades into Home. A project named on the
//! command line keeps it looping until that project's open finishes. Any click or key press
//! skips it. The painting itself is [`pcbcraft_chrome::loading_mark`].

use pcbcraft_chrome::loading_mark;

/// Seconds the finished logo holds before fading, when nothing is still loading.
const HOLD_SECONDS: f64 = 0.25;
/// Seconds the splash takes to fade into the window behind it.
const FADE_SECONDS: f64 = 0.3;

/// When the splash started and, once it is leaving, when its fade began. Times are egui's
/// input clock in seconds. `skip` holds a click or key press that [`LaunchSplash::take_input`]
/// saw this frame until [`LaunchSplash::show`] acts on it.
#[derive(Debug, Default)]
pub(crate) struct LaunchSplash {
    started: Option<f64>,
    leaving: Option<f64>,
    skip: bool,
}

impl LaunchSplash {
    /// Advance to `now` and return the animation time and opacity to draw, or `None` once the
    /// fade has finished. The first call starts the clock. The splash begins to leave when the
    /// person skips it, or once the stack is complete, the logo has held, and `loading` is
    /// false; after that neither input brings it back.
    fn advance(&mut self, now: f64, loading: bool, skip: bool) -> Option<(f32, f32)> {
        let started = *self.started.get_or_insert(now);
        let elapsed = now - started;
        let finished = elapsed >= f64::from(loading_mark::COMPLETE_SECONDS) + HOLD_SECONDS;
        if self.leaving.is_none() && (skip || (finished && !loading)) {
            self.leaving = Some(now);
        }
        let opacity = self.leaving.map_or(1.0, |at| 1.0 - (now - at) / FADE_SECONDS);
        (opacity > 0.0).then_some((elapsed as f32, opacity as f32))
    }

    /// Take the frame's keyboard input before the window behind sees it, and note whether a
    /// click or key press asks to skip. Call it at the start of every frame the splash shows,
    /// before any shortcut dispatch: a shortcut pressed now only skips the splash, instead of
    /// opening something unseen behind it. Text, clipboard and IME events go too, so nothing
    /// types into a field under the splash. Once the splash has gone, input reaches the window
    /// as usual.
    pub(crate) fn take_input(&mut self, ctx: &egui::Context) {
        let skip = ctx.input_mut(|input| {
            let pressed = input.pointer.any_pressed() || input.events.iter().any(|event| matches!(event, egui::Event::Key { pressed: true, .. }));
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Ime(_)
                )
            });
            pressed
        });
        self.skip |= skip;
    }

    /// Draw the splash over the whole root window above its other layers, and return whether it
    /// is still showing. While it shows it takes the window's pointer input, so a click meant to
    /// skip it never reaches Home behind it; keyboard input is [`Self::take_input`]'s. `loading`
    /// keeps it up while startup work runs.
    pub(crate) fn show(&mut self, ctx: &egui::Context, loading: bool) -> bool {
        let skip = std::mem::take(&mut self.skip);
        let Some((seconds, opacity)) = self.advance(ctx.input(|input| input.time), loading, skip) else { return false };
        let screen = ctx.content_rect();
        let backdrop = ctx.global_style().visuals.panel_fill;
        // egui keeps a new Area invisible for its first frame, so the splash paints on its own
        // layer, which shows from the very first frame; the Area only takes the pointer input
        // and names the splash for assistive technology.
        let paint_layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("pcbcraft_launch_splash_paint"));
        let painter = ctx.layer_painter(paint_layer).with_clip_rect(screen);
        painter.rect_filled(screen, 0.0, backdrop.gamma_multiply(opacity));
        // The mark fades out in the first half of the fade, so its boards never show through
        // each other over the window behind.
        let mark = (2.0 * opacity - 1.0).max(0.0);
        // Sized by width: the lockup is about a third taller than it is wide.
        let width = (screen.width().min(screen.height()) * 0.3).clamp(96.0, 220.0);
        let mark_rect = egui::Rect::from_center_size(screen.center(), egui::vec2(width, width * 1.35));
        let ink = pcbcraft_chrome::theme::Tokens::get().text;
        loading_mark::paint(&painter, mark_rect, seconds, backdrop, ink, mark);
        let input_layer = egui::Area::new(egui::Id::unique("pcbcraft_launch_splash"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (_, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Loading PCBCraft"));
            })
            .response
            .layer_id;
        ctx.move_to_top(paint_layer);
        ctx.move_to_top(input_layer);
        ctx.request_repaint();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DONE: f64 = loading_mark::COMPLETE_SECONDS as f64 + HOLD_SECONDS;

    /// With nothing loading, the stack plays once, holds, then fades away.
    #[test]
    fn it_plays_once_then_fades() {
        let mut splash = LaunchSplash::default();
        assert_eq!(splash.advance(10.0, false, false), Some((0.0, 1.0)));
        assert_eq!(splash.advance(10.0 + DONE - 0.01, false, false).map(|(_, opacity)| opacity), Some(1.0));
        assert_eq!(splash.advance(10.0 + DONE, false, false).map(|(_, opacity)| opacity), Some(1.0), "the fade starts here");
        let fading = splash.advance(10.0 + DONE + FADE_SECONDS / 2.0, false, false).unwrap().1;
        assert!(fading > 0.0 && fading < 1.0, "{fading}");
        assert_eq!(splash.advance(10.0 + DONE + FADE_SECONDS, false, false), None);
    }

    /// A startup project still opening keeps the splash looping past the first stack.
    #[test]
    fn it_waits_for_startup_loading() {
        let mut splash = LaunchSplash::default();
        splash.advance(0.0, true, false);
        assert_eq!(splash.advance(DONE + 5.0, true, false), Some((DONE as f32 + 5.0, 1.0)));
        assert!(splash.advance(DONE + 5.0 + FADE_SECONDS, false, false).is_some(), "the fade starts when loading ends");
        assert!(splash.advance(DONE + 5.0 + 2.0 * FADE_SECONDS + 0.01, false, false).is_none());
    }

    /// A click or key press starts the fade at once, even mid-stack and while loading.
    #[test]
    fn a_skip_fades_at_once() {
        let mut splash = LaunchSplash::default();
        splash.advance(0.0, true, false);
        assert!(splash.advance(0.5, true, true).is_some());
        assert!(splash.advance(0.5 + FADE_SECONDS + 0.01, true, false).is_none());
    }
}
