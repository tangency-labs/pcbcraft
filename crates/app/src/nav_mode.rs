//! Toggleable pointer-motion view-navigation modes (Pan, Orbit, Zoom).
//!
//! Ported from SolidCraft PR `#17749` (`crates/ui-egui/src/navigation.rs` and
//! `crates/engine/src/cmd/view_navigation.rs`; see `ATTRIBUTION.md`). When active on a view,
//! plain pointer motion (with no button or modifier held) pans, orbits (3D only), or zooms
//! that view across canvas chrome, ribbons, cards, and navigation bars without mutating the
//! project or undo history.

use egui::{CursorIcon, Pos2, Vec2};

use crate::keymap;

/// Exponential zoom sensitivity per vertical pointer point, matching SolidCraft's Zoom Mode
/// and PCBCraft's middle-drag zoom (`canvas_camera::MIDDLE_DRAG_ZOOM_PER_POINT`).
pub const ZOOM_SENSITIVITY: f32 = 0.01;

/// Maximum per-frame pointer delta accepted by navigation modes (points), guarding against
/// synthetic jumps or window warps.
pub const MAX_DELTA: f32 = 1e4;

/// Active pointer-motion view-navigation mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavMode {
    Pan,
    Orbit,
    Zoom,
}

impl NavMode {
    /// Cursor shown while this mode actively owns plain pointer motion.
    pub fn cursor_icon(self) -> CursorIcon {
        match self {
            Self::Pan => CursorIcon::Move,
            Self::Orbit => CursorIcon::Grab,
            Self::Zoom => CursorIcon::ResizeVertical,
        }
    }
}

/// Ordered catalog of toggleable navigation command IDs and their modes.
pub const TOGGLE_MODES: [(&str, NavMode); 3] =
    [(keymap::VIEW_PAN_MODE, NavMode::Pan), (keymap::VIEW_ORBIT_MODE, NavMode::Orbit), (keymap::VIEW_ZOOM_MODE, NavMode::Zoom)];

/// Map a command ID to its [`NavMode`] (ASCII case-insensitive).
pub fn toggle_mode(command: &str) -> Option<NavMode> {
    TOGGLE_MODES.iter().find(|(id, _)| id.eq_ignore_ascii_case(command)).map(|(_, mode)| *mode)
}

/// Per-view state for toggleable pointer-motion navigation.
///
/// Transient UI state only: never serialized into projects, saved arrangements, or undo history.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NavToggleState {
    /// Currently toggled navigation mode for this view, if any.
    pub active: Option<NavMode>,
    /// Starting pointer position captured when entering or switching modes (used by
    /// `ZoomAround::Pointer` in both 2D and 3D views).
    pub anchor: Option<Pos2>,
    /// Last pointer position owned by this mode; cleared whenever ownership is lost so
    /// releasing buttons, closing popups, or re-entering the window never causes a jump.
    pub last_pos: Option<Pos2>,
    /// Viewport frame in which `step_motion` actively owned pointer motion, so the host
    /// epilogue can keep the mode cursor above hovered buttons in ribbons, cards, and nav bars.
    cursor_frame: Option<(egui::ViewportId, u64)>,
}

impl NavToggleState {
    /// Exit any active navigation mode and discard anchor/tracking state.
    pub fn clear(&mut self) {
        self.active = None;
        self.anchor = None;
        self.last_pos = None;
        self.cursor_frame = None;
    }

    /// Clear only the last-owned pointer position so the next owned frame re-anchors cleanly.
    pub fn reset_last_pos(&mut self) {
        self.last_pos = None;
    }

    /// Apply a toggle or explicit on/off command (`on == None` toggles; `Some(true)` activates;
    /// `Some(false)` exits only if `mode` is currently active).
    pub fn apply_command(&mut self, mode: NavMode, on: Option<bool>, anchor: Option<Pos2>) {
        let want = on.unwrap_or(self.active != Some(mode));
        if want {
            if self.active != Some(mode) {
                self.active = Some(mode);
                self.anchor = anchor.filter(|p| p.is_finite());
                self.last_pos = None;
                self.cursor_frame = None;
            } else if let Some(pos) = anchor.filter(|p| p.is_finite()) {
                self.anchor = Some(pos);
            }
        } else if self.active == Some(mode) {
            self.clear();
        }
    }

    /// Advance pointer-motion tracking for one frame.
    ///
    /// Returns `Some((mode, delta))` and sets the mode cursor when the mode actively owns plain
    /// pointer motion. On 2D canvases (`allow_orbit == false`), [`NavMode::Orbit`] is a no-op
    /// (returns `None` and does not change the cursor). Any button press/hold/release, open
    /// popup, focus loss, disabled canvas, or missing/non-finite hover yields ownership and
    /// resets `last_pos` so resuming never jumps.
    pub fn step_motion(&mut self, ctx: &egui::Context, enabled: bool, hover: Option<Pos2>, allow_orbit: bool) -> Option<(NavMode, Vec2)> {
        let mode = self.active?;
        if mode == NavMode::Orbit && !allow_orbit {
            self.last_pos = None;
            self.cursor_frame = None;
            return None;
        }
        let owns = enabled
            && ctx.input(|input| input.focused && !input.pointer.any_down() && !input.pointer.any_pressed() && !input.pointer.any_released())
            && !egui::Popup::is_any_open(ctx);
        let Some(pos) = hover.filter(|p| owns && p.is_finite()) else {
            self.last_pos = None;
            self.cursor_frame = None;
            return None;
        };
        if self.anchor.is_none() {
            self.anchor = Some(pos);
        }
        let delta = match self.last_pos.replace(pos) {
            Some(last) => {
                let d = pos - last;
                if d.is_finite() && d.x.abs() <= MAX_DELTA && d.y.abs() <= MAX_DELTA { d } else { Vec2::ZERO }
            }
            None => Vec2::ZERO,
        };
        self.cursor_frame = Some((ctx.viewport_id(), ctx.cumulative_frame_nr()));
        ctx.set_cursor_icon(mode.cursor_icon());
        Some((mode, delta))
    }

    /// Cursor icon to reinforce at the end of the current viewport frame if this state owned
    /// plain pointer motion during the frame.
    pub(crate) fn active_cursor(&self, ctx: &egui::Context) -> Option<CursorIcon> {
        let mode = self.active?;
        let frame = (ctx.viewport_id(), ctx.cumulative_frame_nr());
        (self.cursor_frame == Some(frame)).then(|| mode.cursor_icon())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, pos2, vec2};

    fn run_step(
        ctx: &egui::Context,
        input: RawInput,
        state: &mut NavToggleState,
        enabled: bool,
        allow_orbit: bool,
    ) -> (Option<(NavMode, Vec2)>, CursorIcon) {
        let mut result = None;
        let mut output = ctx.run_ui(input, |ui| {
            let hover = ui.ctx().input(|i| i.pointer.hover_pos());
            result = state.step_motion(ui.ctx(), enabled, hover, allow_orbit);
        });
        output.textures_delta.clear();
        (result, output.platform_output.cursor_icon)
    }

    fn input_with(events: Vec<Event>) -> RawInput {
        RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), focused: true, events, ..Default::default() }
    }

    #[test]
    fn nav_mode_card_blocks_only_the_covered_part_of_a_stationary_bar() {
        let ctx = egui::Context::default();
        let mut app = crate::PcbApp::default();
        let bar = egui::Rect::from_min_size(pos2(300.0, 540.0), vec2(200.0, 40.0));
        let card = egui::Rect::from_min_max(pos2(400.0, 200.0), pos2(650.0, 590.0));
        app.note_navigation_bar(bar);
        let host = app.views.hosts.get_mut(&app.views.host).unwrap();
        host.workspace_cards.push(card);

        let exposed = pos2(350.0, 560.0);
        let covered = pos2(450.0, 560.0);
        assert!(app.pointer_can_start_nav_mode(&ctx, exposed));
        assert!(!app.pointer_can_start_nav_mode(&ctx, covered));
    }

    #[test]
    fn toggle_mode_is_ascii_case_insensitive() {
        assert_eq!(toggle_mode("view.pan_mode"), Some(NavMode::Pan));
        assert_eq!(toggle_mode("VIEW.PAN_MODE"), Some(NavMode::Pan));
        assert_eq!(toggle_mode("View.Orbit_Mode"), Some(NavMode::Orbit));
        assert_eq!(toggle_mode("view.ZOOM_mode"), Some(NavMode::Zoom));
        assert_eq!(toggle_mode("view.fit"), None);
        assert_eq!(toggle_mode(""), None);
    }

    #[test]
    fn apply_command_toggles_sets_switches_and_only_clears_matching_mode() {
        let mut state = NavToggleState::default();
        state.apply_command(NavMode::Pan, None, Some(pos2(10.0, 20.0)));
        assert_eq!(state.active, Some(NavMode::Pan));
        assert_eq!(state.anchor, Some(pos2(10.0, 20.0)));

        // Turning off a different mode leaves the active mode untouched.
        state.apply_command(NavMode::Orbit, Some(false), None);
        assert_eq!(state.active, Some(NavMode::Pan));

        // Switching to Zoom updates the anchor and resets last_pos.
        state.last_pos = Some(pos2(15.0, 25.0));
        state.apply_command(NavMode::Zoom, Some(true), Some(pos2(50.0, 60.0)));
        assert_eq!(state.active, Some(NavMode::Zoom));
        assert_eq!(state.anchor, Some(pos2(50.0, 60.0)));
        assert_eq!(state.last_pos, None);

        // Explicit on:true on already-active mode keeps it active without dropping last_pos.
        state.last_pos = Some(pos2(55.0, 65.0));
        state.apply_command(NavMode::Zoom, Some(true), None);
        assert_eq!(state.active, Some(NavMode::Zoom));
        assert_eq!(state.last_pos, Some(pos2(55.0, 65.0)));

        // Omitted `on` toggles active mode off and clears anchor/last_pos.
        state.apply_command(NavMode::Zoom, None, None);
        assert_eq!(state.active, None);
        assert_eq!(state.anchor, None);
        assert_eq!(state.last_pos, None);
    }

    #[test]
    fn cursors_match_each_mode() {
        assert_eq!(NavMode::Pan.cursor_icon(), CursorIcon::Move);
        assert_eq!(NavMode::Orbit.cursor_icon(), CursorIcon::Grab);
        assert_eq!(NavMode::Zoom.cursor_icon(), CursorIcon::ResizeVertical);
    }

    #[test]
    fn orbit_is_a_noop_on_2d_and_active_on_3d() {
        let ctx = egui::Context::default();
        let mut state = NavToggleState::default();
        state.apply_command(NavMode::Orbit, Some(true), None);

        // 2D (allow_orbit = false): no motion, no cursor override.
        let (res1, cur1) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(100.0, 100.0))]), &mut state, true, false);
        assert_eq!(res1, None);
        assert_eq!(cur1, CursorIcon::Default);
        let (res2, cur2) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(130.0, 110.0))]), &mut state, true, false);
        assert_eq!(res2, None);
        assert_eq!(cur2, CursorIcon::Default);

        // 3D (allow_orbit = true): anchors first frame with zero delta, then emits delta + Grab.
        let (res3, cur3) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(130.0, 110.0))]), &mut state, true, true);
        assert_eq!(res3, Some((NavMode::Orbit, Vec2::ZERO)));
        assert_eq!(cur3, CursorIcon::Grab);
        let (res4, cur4) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(150.0, 95.0))]), &mut state, true, true);
        assert_eq!(res4, Some((NavMode::Orbit, vec2(20.0, -15.0))));
        assert_eq!(cur4, CursorIcon::Grab);
    }

    #[test]
    fn ownership_loss_resets_last_pos_so_resuming_never_jumps() {
        let ctx = egui::Context::default();
        let mut state = NavToggleState::default();
        state.apply_command(NavMode::Pan, Some(true), None);

        // Anchor at (100, 100) then move to (120, 110).
        let (r, c) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(100.0, 100.0))]), &mut state, true, false);
        assert_eq!(r, Some((NavMode::Pan, Vec2::ZERO)));
        assert_eq!(c, CursorIcon::Move);
        let (r, _) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(120.0, 110.0))]), &mut state, true, false);
        assert_eq!(r, Some((NavMode::Pan, vec2(20.0, 10.0))));

        // Primary button press yields ownership and clears last_pos.
        let (r, c) = run_step(
            &ctx,
            input_with(vec![Event::PointerButton {
                pos: pos2(120.0, 110.0),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]),
            &mut state,
            true,
            false,
        );
        assert_eq!(r, None);
        assert_eq!(c, CursorIcon::Default);
        assert_eq!(state.last_pos, None);

        // Drag far away and release.
        let (r, _) = run_step(
            &ctx,
            input_with(vec![
                Event::PointerMoved(pos2(400.0, 350.0)),
                Event::PointerButton { pos: pos2(400.0, 350.0), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
            ]),
            &mut state,
            true,
            false,
        );
        assert_eq!(r, None);
        assert_eq!(state.last_pos, None);

        // Plain motion after release re-anchors with zero jump, then tracks normally.
        let (r, c) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(405.0, 355.0))]), &mut state, true, false);
        assert_eq!(r, Some((NavMode::Pan, Vec2::ZERO)));
        assert_eq!(c, CursorIcon::Move);
        let (r, _) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(415.0, 350.0))]), &mut state, true, false);
        assert_eq!(r, Some((NavMode::Pan, vec2(10.0, -5.0))));

        // PointerGone clears last_pos; re-entry never jumps.
        let (r, _) = run_step(&ctx, input_with(vec![Event::PointerGone]), &mut state, true, false);
        assert_eq!(r, None);
        assert_eq!(state.last_pos, None);
        let (r, _) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(50.0, 50.0))]), &mut state, true, false);
        assert_eq!(r, Some((NavMode::Pan, Vec2::ZERO)));

        // Unfocused window yields ownership and clears last_pos.
        let mut unfocused = input_with(vec![Event::PointerMoved(pos2(90.0, 90.0))]);
        unfocused.focused = false;
        let (r, _) = run_step(&ctx, unfocused, &mut state, true, false);
        assert_eq!(r, None);
        assert_eq!(state.last_pos, None);
    }

    #[test]
    fn non_finite_and_huge_deltas_are_guarded() {
        let ctx = egui::Context::default();
        let mut state = NavToggleState::default();
        state.apply_command(NavMode::Zoom, Some(true), None);

        let (r, c) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(100.0, 100.0))]), &mut state, true, false);
        assert_eq!(r, Some((NavMode::Zoom, Vec2::ZERO)));
        assert_eq!(c, CursorIcon::ResizeVertical);

        // Synthetic jump > 1e4 points is clamped to ZERO without dropping mode ownership.
        let (r, c) = run_step(&ctx, input_with(vec![Event::PointerMoved(pos2(100.0, 100.0 + MAX_DELTA + 5.0))]), &mut state, true, false);
        assert_eq!(r, Some((NavMode::Zoom, Vec2::ZERO)));
        assert_eq!(c, CursorIcon::ResizeVertical);

        // Direct non-finite hover clears last_pos and returns None.
        let _ = ctx.run_ui(input_with(vec![]), |ui| {
            let r = state.step_motion(ui.ctx(), true, Some(pos2(f32::NAN, 10.0)), false);
            assert_eq!(r, None);
            assert_eq!(state.last_pos, None);
        });
    }
}
