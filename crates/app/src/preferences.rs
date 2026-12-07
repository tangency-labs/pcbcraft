//! The person's settings and the Preferences window. They persist through eframe's storage: a
//! file on the desktop, local storage in the browser. Changes apply as they are made; Cancel
//! puts back what was there when the window opened or at the last Apply.

use egui::Ui;
use pcbcraft_chrome::{
    grid,
    i18n::{self, LanguageChoice},
    menu::MenuIcon,
    settings::{self, Footer, Page, WindowState},
    units::Unit,
    workspace::PanelStyle,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeChoice {
    /// Follow the desktop or browser.
    System,
    /// The family's default look.
    #[default]
    Dark,
    Light,
}

/// The interface scale presets, in percent, as in SolidCraft. The slider moves in 5% steps.
const SCALE_PRESETS: [u16; 6] = [75, 100, 110, 125, 150, 200];
const SCALE_RANGE: std::ops::RangeInclusive<u16> = 75..=200;
const ZOOM_SPEED_RANGE: std::ops::RangeInclusive<u16> = 50..=200;

/// What the scroll wheel does on the canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrollAction {
    #[default]
    Zoom,
    /// Scrolling pans; hold Ctrl (⌘ on macOS) to zoom. Suits trackpads.
    Pan,
}

/// The point that stays still while zooming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZoomAround {
    #[default]
    Pointer,
    Center,
}

/// Canvas navigation. The defaults keep the wheel zooming around the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Navigation {
    pub scroll: ScrollAction,
    pub reverse_zoom: bool,
    /// Wheel zoom speed in percent, in 10% steps.
    pub zoom_speed_percent: u16,
    pub zoom_around: ZoomAround,
    /// Dragging with the middle button zooms up and down instead of panning. Off keeps the
    /// KiCad-style middle-button pan; the wheel, pinch and Fit always stay available.
    pub middle_drag_zoom: bool,
    /// Right-button drag pans the canvas instead of starting a selection box. A right-click
    /// without a drag still opens the canvas menu and cancels an active tool.
    pub right_drag_pan: bool,
}

impl Default for Navigation {
    fn default() -> Self {
        Self {
            scroll: ScrollAction::Zoom,
            reverse_zoom: false,
            zoom_speed_percent: 100,
            zoom_around: ZoomAround::Pointer,
            middle_drag_zoom: false,
            right_drag_pan: false,
        }
    }
}

impl Navigation {
    /// The wheel zoom speed as a multiplier.
    pub fn zoom_speed(self) -> f32 {
        f32::from(self.zoom_speed_percent) / 100.0
    }
}

/// Which views may pan to reveal a selection. The serialized names retain compatibility with
/// the original two-view settings; secondary now means every view except the primary role.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SelectionFollow {
    #[default]
    Off,
    Both,
    SecondaryFollowsPrimary,
    PrimaryFollowsSecondary,
}

/// How paper is distinguished from the surrounding editing canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaperBackground {
    Shaded,
    Custom,
    #[default]
    #[serde(other)]
    Uniform,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelPlacement {
    #[default]
    WindowEdges,
    FocusedPane,
}

/// Customizable click modifier used during interactive PCB routing.
/// Bare `Ctrl` (grid-snap bypass) and bare `Shift` (place-next-section) are intentionally
/// excluded so routing modifiers never collide with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteClickModifier {
    /// Option (macOS) / Alt (Linux, Windows).
    Alt,
    /// Option+Shift (macOS) / Alt+Shift (Linux, Windows).
    AltShift,
    /// Command (⌘), macOS only. On Linux and Windows egui reports no separate Command/Super
    /// modifier (`command` mirrors Ctrl and `mac_cmd` stays false), so this choice can never
    /// match there; the pickers offer it only on macOS. It still deserializes everywhere so a
    /// preferences file synced from a Mac loads unchanged.
    #[serde(alias = "super", alias = "meta")]
    Command,
    /// Ctrl+Alt.
    CtrlAlt,
    /// Ctrl+Shift.
    CtrlShift,
}

impl RouteClickModifier {
    pub const ALL: [Self; 5] = [Self::Alt, Self::AltShift, Self::Command, Self::CtrlAlt, Self::CtrlShift];

    /// Whether this modifier can be pressed on the platform (`mac` = macOS). Only `Command`
    /// is platform-bound: off macOS egui never reports it apart from Ctrl.
    pub fn available(self, mac: bool) -> bool {
        mac || self != Self::Command
    }

    /// The modifiers a picker offers on the platform, in display order.
    pub fn offered(mac: bool) -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().filter(move |option| option.available(mac))
    }

    /// Whether `modifiers` matches this click modifier unambiguously.
    pub fn matches(self, m: egui::Modifiers) -> bool {
        let cmd_only = m.mac_cmd || (m.command && !m.ctrl);
        match self {
            Self::Alt => m.alt && !m.shift && !m.ctrl && !cmd_only,
            Self::AltShift => m.alt && m.shift && !m.ctrl && !cmd_only,
            Self::Command => cmd_only && !m.alt && !m.shift && !m.ctrl,
            Self::CtrlAlt => m.ctrl && m.alt && !m.shift && !cmd_only,
            Self::CtrlShift => m.ctrl && m.shift && !m.alt && !cmd_only,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Alt => "alt",
            Self::AltShift => "alt_shift",
            Self::Command => "command",
            Self::CtrlAlt => "ctrl_alt",
            Self::CtrlShift => "ctrl_shift",
        }
    }

    pub fn label(self, mac: bool) -> &'static str {
        match (self, mac) {
            (Self::Alt, true) => "Option",
            (Self::Alt, false) => "Alt",
            (Self::AltShift, true) => "Option+Shift",
            (Self::AltShift, false) => "Alt+Shift",
            (Self::Command, true) => "⌘ (Cmd)",
            (Self::Command, false) => "⌘ (Cmd, macOS only)",
            (Self::CtrlAlt, true) => "Ctrl+Option",
            (Self::CtrlAlt, false) => "Ctrl+Alt",
            (Self::CtrlShift, _) => "Ctrl+Shift",
        }
    }

    pub fn click_label(self, mac: bool) -> String {
        format!("{} + Left Click", self.label(mac))
    }
}

/// Letter key for customizable editor shortcuts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShortcutKey {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    #[default]
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
}

impl ShortcutKey {
    pub const ALL: [Self; 26] = [
        Self::A,
        Self::B,
        Self::C,
        Self::D,
        Self::E,
        Self::F,
        Self::G,
        Self::H,
        Self::I,
        Self::J,
        Self::K,
        Self::L,
        Self::M,
        Self::N,
        Self::O,
        Self::P,
        Self::Q,
        Self::R,
        Self::S,
        Self::T,
        Self::U,
        Self::V,
        Self::W,
        Self::X,
        Self::Y,
        Self::Z,
    ];

    pub fn egui_key(self) -> egui::Key {
        match self {
            Self::A => egui::Key::A,
            Self::B => egui::Key::B,
            Self::C => egui::Key::C,
            Self::D => egui::Key::D,
            Self::E => egui::Key::E,
            Self::F => egui::Key::F,
            Self::G => egui::Key::G,
            Self::H => egui::Key::H,
            Self::I => egui::Key::I,
            Self::J => egui::Key::J,
            Self::K => egui::Key::K,
            Self::L => egui::Key::L,
            Self::M => egui::Key::M,
            Self::N => egui::Key::N,
            Self::O => egui::Key::O,
            Self::P => egui::Key::P,
            Self::Q => egui::Key::Q,
            Self::R => egui::Key::R,
            Self::S => egui::Key::S,
            Self::T => egui::Key::T,
            Self::U => egui::Key::U,
            Self::V => egui::Key::V,
            Self::W => egui::Key::W,
            Self::X => egui::Key::X,
            Self::Y => egui::Key::Y,
            Self::Z => egui::Key::Z,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D => "D",
            Self::E => "E",
            Self::F => "F",
            Self::G => "G",
            Self::H => "H",
            Self::I => "I",
            Self::J => "J",
            Self::K => "K",
            Self::L => "L",
            Self::M => "M",
            Self::N => "N",
            Self::O => "O",
            Self::P => "P",
            Self::Q => "Q",
            Self::R => "R",
            Self::S => "S",
            Self::T => "T",
            Self::U => "U",
            Self::V => "V",
            Self::W => "W",
            Self::X => "X",
            Self::Y => "Y",
            Self::Z => "Z",
        }
    }
}

/// Customizable keyboard shortcut persisted with personal preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomShortcut {
    pub ctrl_or_cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: ShortcutKey,
}

impl Default for CustomShortcut {
    fn default() -> Self {
        Self { ctrl_or_cmd: false, shift: false, alt: true, key: ShortcutKey::L }
    }
}

impl CustomShortcut {
    pub fn modifiers(self) -> egui::Modifiers {
        let mut m = egui::Modifiers::NONE;
        if self.ctrl_or_cmd {
            m |= egui::Modifiers::COMMAND;
        }
        if self.shift {
            m |= egui::Modifiers::SHIFT;
        }
        if self.alt {
            m |= egui::Modifiers::ALT;
        }
        m
    }

    pub fn egui_shortcut(self) -> egui::KeyboardShortcut {
        egui::KeyboardShortcut::new(self.modifiers(), self.key.egui_key())
    }

    pub fn format(self, ctx: &egui::Context) -> String {
        ctx.format_shortcut(&self.egui_shortcut())
    }

    /// Warn when a custom binding overlaps a built-in PCB Layout or global shortcut.
    pub fn conflict_warning(self) -> Option<&'static str> {
        match (self.ctrl_or_cmd, self.shift, self.alt, self.key) {
            (false, true, false, ShortcutKey::D) => Some("Conflicts with Shift+D (toggle automatic loop removal)."),
            (
                true,
                false,
                false,
                ShortcutKey::Z | ShortcutKey::Y | ShortcutKey::S | ShortcutKey::O | ShortcutKey::N | ShortcutKey::A | ShortcutKey::Q,
            ) => Some("Conflicts with a built-in Command/Ctrl shortcut."),
            (
                false,
                false,
                false,
                ShortcutKey::X | ShortcutKey::D | ShortcutKey::M | ShortcutKey::R | ShortcutKey::F | ShortcutKey::U | ShortcutKey::V,
            ) => Some("Conflicts with a built-in PCB Layout key."),
            _ => None,
        }
    }
}

/// Interactive PCB routing preferences persisted via `eframe::Storage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingPreferences {
    /// Clicking a same-net pad, via, track endpoint, or mid-segment track body snaps and finishes immediately.
    pub auto_finish_on_contact: bool,
    /// Modifier held with Left Click to place all previewed sections onto a same-net contact and keep routing.
    pub continue_past_contact_modifier: RouteClickModifier,
    /// Automatically remove redundant same-net loops when finishing a route (Altium default: ON).
    pub auto_remove_loops: bool,
    /// Remove loops when holding `remove_loops_modifier` on a route-finishing click (OFF by default).
    pub modifier_loop_removal: bool,
    /// Modifier key held during placement to trigger loop removal when automatic loop removal is off.
    pub remove_loops_modifier: RouteClickModifier,
    /// Enable the post-placement "Remove loops from last route" shortcut (OFF by default).
    pub post_placement_loop_removal: bool,
    /// Customizable shortcut for "Remove loops from last route" (Settings → Shortcuts).
    pub post_placement_shortcut: CustomShortcut,
    /// Remove redundant internal vias inside a removed loop span (ON by default).
    pub remove_loops_with_vias: bool,
}

impl Default for RoutingPreferences {
    fn default() -> Self {
        Self {
            auto_finish_on_contact: true,
            continue_past_contact_modifier: RouteClickModifier::Alt,
            auto_remove_loops: true,
            modifier_loop_removal: false,
            remove_loops_modifier: RouteClickModifier::AltShift,
            post_placement_loop_removal: false,
            post_placement_shortcut: CustomShortcut::default(),
            remove_loops_with_vias: true,
        }
    }
}

impl RoutingPreferences {
    /// Whether any of the three loop-removal mechanisms is enabled.
    pub fn any_loop_removal_enabled(self) -> bool {
        self.auto_remove_loops || self.modifier_loop_removal || self.post_placement_loop_removal
    }

    /// Return a warning if the placement loop-removal modifier collides with the continue-past-contact modifier.
    pub fn modifier_collision(self) -> Option<&'static str> {
        (self.remove_loops_modifier == self.continue_past_contact_modifier)
            .then_some("Collides with the Continue past contact modifier; choose a distinct modifier.")
    }

    /// Update the continue-past-contact modifier only when it does not collide with `remove_loops_modifier`.
    pub fn set_continue_past_contact_modifier(&mut self, value: RouteClickModifier) -> bool {
        if value == self.remove_loops_modifier {
            return false;
        }
        self.continue_past_contact_modifier = value;
        true
    }

    /// Update the modifier-during-placement key only when it does not collide with `continue_past_contact_modifier`.
    pub fn set_remove_loops_modifier(&mut self, value: RouteClickModifier) -> bool {
        if value == self.continue_past_contact_modifier {
            return false;
        }
        self.remove_loops_modifier = value;
        true
    }

    fn sanitize(&mut self) {
        if self.remove_loops_modifier == self.continue_past_contact_modifier {
            self.remove_loops_modifier = if self.continue_past_contact_modifier == RouteClickModifier::AltShift {
                RouteClickModifier::Alt
            } else {
                RouteClickModifier::AltShift
            };
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub theme: ThemeChoice,
    /// Interface language preference (`system`, `en`, or `he`).
    pub language: LanguageChoice,
    pub scale_percent: u16,
    pub navigation: Navigation,
    /// How strongly visible canvas grids show, in percent; 0 hides them. Shared across views
    /// and windows, this changes drawing only, never snapping, cameras or project history.
    pub grid_opacity_percent: u8,
    /// Schematic grid visibility is independent of PCB grid visibility and snapping.
    pub schematic_grid_visible: bool,
    /// Whether the schematic grid continues on the canvas outside the sheet's paper. On by
    /// default, so parts can still be arranged on a grid off the paper; off leaves a clean
    /// surround. Drawing only: snapping is the same either way.
    pub schematic_grid_outside_paper: bool,
    /// Paper appearance is personal presentation, never project data or a placement boundary.
    pub schematic_paper_background: PaperBackground,
    /// Opaque custom paper colours are remembered separately for each theme; None follows
    /// the theme's shaded-paper colour. They remain saved while another background mode is used.
    pub schematic_paper_color_light: Option<[u8; 3]>,
    pub schematic_paper_color_dark: Option<[u8; 3]>,
    /// Canvas overrides also follow their active theme until a colour is explicitly chosen.
    pub schematic_canvas_color_light: Option<[u8; 3]>,
    pub schematic_canvas_color_dark: Option<[u8; 3]>,
    /// PCB grid visibility preserves the selected dot or line style when hidden.
    pub board_grid_visible: bool,
    /// Display style for every PCB view. Off is the default, including for older saved settings.
    /// Schematic views retain their dot grid; snap spacing stays independent in each view.
    pub board_grid_style: grid::Style,
    /// The schematic snap spacing last chosen in any schematic view, in nanometres. Every
    /// schematic view starts from it when the app starts; after that each view keeps its own
    /// spacing through focus changes, splitting and reopening files. It is never saved in the
    /// project and is independent of [`Self::board_grid_nm`].
    pub schematic_grid_nm: i64,
    /// The PCB snap spacing last chosen in any board view, in nanometres. Board views start from
    /// it when the app starts and keep their own spacing afterward, independently of the
    /// schematic preference. It is presentation only and never saved in the project.
    pub board_grid_nm: i64,
    /// Whether schematic views snap to their grid, last chosen in any schematic view. Like
    /// [`Self::schematic_grid_nm`] it seeds every schematic view at startup, after which each
    /// view keeps its own setting. Off places at the pointer's exact position.
    pub schematic_grid_snap: bool,
    /// Whether PCB views snap to their grid, remembered separately from the schematic choice.
    pub board_grid_snap: bool,
    /// Clean up touched wire routes after editing. Explicit Heal is available in either mode.
    /// This is a user preference, never part of a project or its undo history.
    pub auto_heal_wires: bool,
    /// Interactive PCB routing preferences (contact finishing, loop removal, and post-placement shortcut).
    pub routing: RoutingPreferences,
    /// Automatic counterpart navigation; highlighting remains enabled when this is Off.
    pub selection_follow: SelectionFollow,
    /// The unit lengths and coordinates are shown in, and that numbers typed without a unit are
    /// read in. It changes only what is shown, never stored geometry or the project.
    pub units: Unit,
    /// How the workspace shell is framed: Floating keeps the ribbon, workspace tile and
    /// edge-anchored cards as separate cards with gaps and shadows, while Compact joins them to
    /// the window edge and each other. Cards placed over the canvas always float, and each view
    /// retains its own dock side and floating positions.
    pub panel_style: PanelStyle,
    pub panel_placement: PanelPlacement,
    /// Minutes between recovery snapshots of unsaved work, one of
    /// [`INTERVAL_MINUTES`]. They go to the recovery recorder, not the ordinary project save.
    /// 0, the default, attaches no recorder and records nothing; a long synchronous GUI edit
    /// requests an early snapshot only when an interval is set (live/Assistant, direct session
    /// and asynchronous edits are not timed by that hook).
    pub autosave_minutes: u8,
    /// Minutes between automatic saves of a project that already has a folder or `.pc` file,
    /// through the ordinary save; one of [`INTERVAL_MINUTES`]. 0, the default, never saves on
    /// its own.
    pub save_to_project_minutes: u8,
    /// Check for stable releases at startup and periodically in official desktop packages.
    #[cfg(not(target_arch = "wasm32"))]
    pub check_updates_automatically: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            language: LanguageChoice::default(),
            scale_percent: 100,
            navigation: Navigation::default(),
            grid_opacity_percent: grid::OPACITY_DEFAULT,
            schematic_grid_visible: true,
            schematic_grid_outside_paper: true,
            schematic_paper_background: PaperBackground::Uniform,
            schematic_paper_color_light: None,
            schematic_paper_color_dark: None,
            schematic_canvas_color_light: None,
            schematic_canvas_color_dark: None,
            board_grid_visible: true,
            board_grid_style: grid::Style::Off,
            schematic_grid_nm: grid::SCHEMATIC_SPACING_DEFAULT_NM,
            board_grid_nm: grid::BOARD_SPACING_DEFAULT_NM,
            schematic_grid_snap: true,
            board_grid_snap: true,
            auto_heal_wires: true,
            routing: RoutingPreferences::default(),
            selection_follow: SelectionFollow::default(),
            units: Unit::default(),
            panel_style: PanelStyle::default(),
            panel_placement: PanelPlacement::default(),
            autosave_minutes: DEFAULT_SNAPSHOT_MINUTES,
            save_to_project_minutes: 0,
            #[cfg(not(target_arch = "wasm32"))]
            check_updates_automatically: true,
        }
    }
}

/// The intervals, in minutes, a person may choose for timed snapshots or saves. 0 is Off.
pub(crate) const INTERVAL_MINUTES: [u8; 4] = [0, 1, 5, 10];
/// Recovery snapshots are Off by default until PCBCraft can offer the recorded work back after a
/// crash; until then an entry would only take up space.
const DEFAULT_SNAPSHOT_MINUTES: u8 = 0;

/// Whether `minutes` is one of the intervals Preferences offers for snapshots and saves.
pub(crate) fn valid_interval(minutes: u8) -> bool {
    INTERVAL_MINUTES.contains(&minutes)
}

impl Preferences {
    /// Effective drawing opacity for a workspace, preserving the chosen opacity while hidden.
    pub(crate) fn grid_opacity(self, board: bool) -> u8 {
        let visible = if board { self.board_grid_visible } else { self.schematic_grid_visible };
        if visible { self.grid_opacity_percent } else { 0 }
    }

    /// Grid opacity and style for the symbol and footprint editors: dots at the shared Grid
    /// opacity, so 0% hides them as it hides the other grids. The schematic and PCB grid
    /// switches stay with their workspaces; the PCB grid starts hidden, which would otherwise
    /// leave the footprint editor without a visible grid. Painting only; snapping is unaffected.
    pub(crate) fn definition_grid(self) -> (u8, grid::Style) {
        (self.grid_opacity_percent, grid::Style::Dots)
    }

    /// Resolve paper/canvas colours and effective grid visibility for a schematic view.
    /// These inputs affect painting only, never snapping or project geometry.
    pub(crate) fn schematic_display(self) -> crate::schematic_canvas::Display {
        crate::schematic_canvas::Display {
            opacity: self.grid_opacity(false),
            outside_paper: self.schematic_grid_outside_paper,
            appearance: self.paper(),
        }
    }

    /// Resolve canvas and paper colours from the current palette, including System theme changes.
    /// Missing overrides follow the theme. Uniform mode uses the canvas for the whole drawing area.
    pub(crate) fn paper(self) -> pcbcraft_chrome::paper::Appearance {
        let t = pcbcraft_chrome::Tokens::get();
        let dark = pcbcraft_chrome::theme::is_dark();
        let color = |rgb: Option<[u8; 3]>| rgb.map(|[r, g, b]| egui::Color32::from_rgb(r, g, b));
        let canvas = color(if dark { self.schematic_canvas_color_dark } else { self.schematic_canvas_color_light }).unwrap_or(t.canvas);
        let paper = match self.schematic_paper_background {
            PaperBackground::Uniform => None,
            PaperBackground::Shaded => Some(t.schematic_paper),
            PaperBackground::Custom => {
                Some(color(if dark { self.schematic_paper_color_dark } else { self.schematic_paper_color_light }).unwrap_or(t.schematic_paper))
            }
        };
        pcbcraft_chrome::paper::Appearance { canvas, paper }
    }

    /// Whether the workspace currently draws a grid, including legacy opacity-zero and PCB-Off settings.
    pub(crate) fn grid_visible(self, board: bool) -> bool {
        self.grid_opacity(board) > 0 && (!board || self.board_grid_style != grid::Style::Off)
    }

    /// Show or hide one workspace without altering snapping. Showing a legacy opacity-zero grid
    /// restores default opacity while keeping the other workspace hidden; PCB Off starts as dots.
    pub(crate) fn set_grid_visible(&mut self, board: bool, visible: bool) {
        if visible && self.grid_opacity_percent == 0 {
            self.schematic_grid_visible = false;
            self.board_grid_visible = false;
            self.grid_opacity_percent = grid::OPACITY_DEFAULT;
        }
        if board {
            self.board_grid_visible = visible;
            if visible && self.board_grid_style == grid::Style::Off {
                self.board_grid_style = grid::Style::Dots;
            }
        } else {
            self.schematic_grid_visible = visible;
        }
    }

    /// Read saved settings. Anything unreadable falls back to the defaults rather than stopping the
    /// app from starting, a scale or zoom speed off its range or step goes back to 100%, and a
    /// grid opacity above 100%, a grid spacing outside its range or a snapshot or save interval
    /// that Preferences does not offer goes back to the default.
    pub fn parse(text: &str) -> Self {
        let mut preferences: Self = serde_json::from_str(text).unwrap_or_else(|e| {
            log::warn!("preferences: ignoring what was saved: {e}");
            Self::default()
        });
        if !SCALE_RANGE.contains(&preferences.scale_percent) || !preferences.scale_percent.is_multiple_of(5) {
            preferences.scale_percent = 100;
        }
        let speed = preferences.navigation.zoom_speed_percent;
        if !ZOOM_SPEED_RANGE.contains(&speed) || !speed.is_multiple_of(10) {
            preferences.navigation.zoom_speed_percent = 100;
        }
        if !grid::OPACITY_RANGE.contains(&preferences.grid_opacity_percent) {
            preferences.grid_opacity_percent = grid::OPACITY_DEFAULT;
        }
        if !grid::SPACING_RANGE_NM.contains(&preferences.schematic_grid_nm) {
            preferences.schematic_grid_nm = grid::SCHEMATIC_SPACING_DEFAULT_NM;
        }
        if !grid::SPACING_RANGE_NM.contains(&preferences.board_grid_nm) {
            preferences.board_grid_nm = grid::BOARD_SPACING_DEFAULT_NM;
        }
        let defaults = Self::default();
        if !valid_interval(preferences.autosave_minutes) {
            preferences.autosave_minutes = defaults.autosave_minutes;
        }
        if !valid_interval(preferences.save_to_project_minutes) {
            preferences.save_to_project_minutes = defaults.save_to_project_minutes;
        }
        preferences.routing.sanitize();
        preferences
    }

    pub fn to_text(self) -> String {
        serde_json::to_string(&self).unwrap_or_default()
    }

    /// Whether to use the dark palette. With no answer from the system, dark, like SolidCraft.
    pub fn is_dark(self, system: Option<egui::Theme>) -> bool {
        match self.theme {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::System => system != Some(egui::Theme::Light),
        }
    }

    pub fn zoom(self) -> f32 {
        f32::from(self.scale_percent) / 100.0
    }
}

/// The open Preferences window: its page and search, and the settings Cancel goes back to.
#[derive(Clone, Debug)]
pub(crate) struct PreferencesWindow {
    state: WindowState,
    /// What Cancel restores: the settings when the window opened, or at the last Apply.
    kept: Preferences,
    /// Saving values are inert until Apply or OK; a close can replace this dialog.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) saving: Option<(u8, u8)>,
    /// The slider's displayed value while a pointer gesture still owns it.
    pending_scale: Option<u16>,
    libraries: Option<crate::placement_filters::Editor>,
    pub(crate) return_to_catalog: bool,
}

/// What the window asks the app to do after a frame.
#[derive(Debug)]
pub(crate) enum Outcome {
    Open,
    Closed,
    /// The AI page asked to add an agent. The window waits while that dialog is open.
    #[cfg(not(target_arch = "wasm32"))]
    AddAgent(Box<crate::assistant::AgentForm>),
}

const APPEARANCE: usize = 0;
const NAVIGATION: usize = 1;
const VIEWS: usize = 2;
const SCHEMATIC: usize = 3;
const PCB_EDITOR: usize = 4;
const LIBRARIES: usize = 5;
const SHORTCUTS: usize = 6;
/// Recovery snapshots and timed saves to the project folder. Desktop only: the browser keeps
/// no recovery store and saves by download.
#[cfg(not(target_arch = "wasm32"))]
const SAVING: usize = 7;
/// The AI page follows Shortcuts and Saving, as SolidCraft's Assistant page does. Desktop only.
#[cfg(not(target_arch = "wasm32"))]
const AI: usize = 8;
#[cfg(not(target_arch = "wasm32"))]
const UPDATES: usize = 9;

/// The settings a page draws, and the shortcut list the read-only Shortcuts page shows.
pub(crate) struct PageData<'a> {
    pub preferences: &'a mut Preferences,
    libraries: &'a mut crate::placement_filters::Editor,
    pub shortcuts: &'a [(&'static str, &'static str, String)],
    pending_scale: &'a mut Option<u16>,
    #[cfg(not(target_arch = "wasm32"))]
    saving: &'a mut Option<(u8, u8)>,
    /// The Assistant draws the AI page and may ask to add an agent from it.
    #[cfg(not(target_arch = "wasm32"))]
    pub assistant: &'a mut crate::assistant::Assistant,
    #[cfg(not(target_arch = "wasm32"))]
    pub request: Option<crate::assistant::SettingsRequest>,
}

impl PreferencesWindow {
    /// Open on Appearance, remembering the current settings for Cancel.
    pub(crate) fn new(preferences: Preferences) -> Self {
        Self {
            state: WindowState::default(),
            kept: preferences,
            #[cfg(not(target_arch = "wasm32"))]
            saving: None,
            pending_scale: None,
            libraries: None,
            return_to_catalog: false,
        }
    }

    /// Open placement discovery settings while retaining the originating catalog's browsing state.
    pub(crate) fn at_libraries(preferences: Preferences) -> Self {
        Self { state: WindowState { page: LIBRARIES, query: String::new() }, return_to_catalog: true, ..Self::new(preferences) }
    }
    /// Open on Views from the View ribbon, with the same Apply and Cancel behavior.
    pub(crate) fn at_views(preferences: Preferences) -> Self {
        Self { state: WindowState { page: VIEWS, query: String::new() }, ..Self::new(preferences) }
    }

    /// Open on PCB Editor / Routing preferences.
    #[cfg(test)]
    pub(crate) fn at_pcb_editor(preferences: Preferences) -> Self {
        Self { state: WindowState { page: PCB_EDITOR, query: String::new() }, ..Self::new(preferences) }
    }

    /// Open on the Shortcuts page, for Help › Keyboard Shortcuts.
    pub(crate) fn at_shortcuts(preferences: Preferences) -> Self {
        Self { state: WindowState { page: SHORTCUTS, query: String::new() }, ..Self::new(preferences) }
    }

    /// Open on the AI page, for the Assistant's own Settings button.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn at_ai(preferences: Preferences) -> Self {
        Self { state: WindowState { page: AI, query: String::new() }, ..Self::new(preferences) }
    }

    /// Draw the window. OK keeps the changes; Cancel, Esc and × restore the kept settings;
    /// Apply keeps them and stays open; Restore page defaults resets the open page only.
    /// `shortcuts` lists (section, action, keys) for the Shortcuts page. The AI page saves its
    /// own settings as they change, so Cancel doesn't undo them, and asking to add an agent
    /// returns [`Outcome::AddAgent`] with this window left as it was.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        preferences: &mut Preferences,
        shortcuts: &[(&'static str, &'static str, String)],
        library_preferences: &mut crate::placement_filters::Settings,
        catalog: &pcbcraft_engine::library::sources::Catalog,
        #[cfg(not(target_arch = "wasm32"))] assistant: &mut crate::assistant::Assistant,
    ) -> Outcome {
        let libraries = self.libraries.get_or_insert_with(|| crate::placement_filters::Editor::new(library_preferences.clone(), catalog));
        #[cfg_attr(target_arch = "wasm32", expect(unused_mut))]
        let mut pages: Vec<Page<PageData<'_>>> = vec![
            Page { icon: MenuIcon::Appearance, label: "Appearance", draw: appearance },
            Page { icon: MenuIcon::Navigation, label: "Navigation", draw: navigation },
            Page { icon: MenuIcon::Settings, label: "Views", draw: views },
            Page { icon: MenuIcon::Settings, label: "Schematic", draw: schematic },
            Page { icon: MenuIcon::Settings, label: "PCB Editor", draw: pcb_editor },
            Page { icon: MenuIcon::Settings, label: "Libraries", draw: library_page },
            Page { icon: MenuIcon::Keyboard, label: "Shortcuts", draw: shortcuts_page },
        ];
        #[cfg(not(target_arch = "wasm32"))]
        pages.push(Page { icon: MenuIcon::Settings, label: "Saving", draw: saving });
        #[cfg(not(target_arch = "wasm32"))]
        pages.push(Page { icon: MenuIcon::Assistant, label: "AI", draw: ai_page });
        #[cfg(not(target_arch = "wasm32"))]
        if crate::desktop_update::PACKAGED {
            pages.push(Page { icon: MenuIcon::Download, label: "Updates", draw: updates });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let native_page_defaults = matches!(self.state.page, SAVING | UPDATES);
        #[cfg(target_arch = "wasm32")]
        let native_page_defaults = false;
        // Search results span pages, so there is no single page whose defaults to restore.
        let shortcuts_customized = self.state.page == SHORTCUTS && preferences.routing.post_placement_shortcut != CustomShortcut::default();
        let defaults_enabled = (matches!(self.state.page, APPEARANCE | NAVIGATION | VIEWS | SCHEMATIC | PCB_EDITOR | LIBRARIES)
            || shortcuts_customized
            || native_page_defaults)
            && !settings::searching(&self.state.query);
        #[cfg(not(target_arch = "wasm32"))]
        let saving_dirty = self.saving.is_some_and(|draft| draft != (preferences.autosave_minutes, preferences.save_to_project_minutes));
        #[cfg(target_arch = "wasm32")]
        let saving_dirty = false;
        let footer = Footer { apply_enabled: *preferences != self.kept || libraries.dirty() || saving_dirty, defaults_enabled };
        let mut data = PageData {
            preferences,
            libraries,
            shortcuts,
            pending_scale: &mut self.pending_scale,
            #[cfg(not(target_arch = "wasm32"))]
            saving: &mut self.saving,
            #[cfg(not(target_arch = "wasm32"))]
            assistant,
            #[cfg(not(target_arch = "wasm32"))]
            request: None,
        };
        let action = settings::paged_window(ctx, "preferences_window", "Preferences", &mut self.state, &pages, &mut data, footer);
        // Discard an interrupted drag even when search or a page switch hid the slider.
        if action != settings::Action::None || !ctx.input(|input| input.focused && input.pointer.primary_down()) {
            *data.pending_scale = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(crate::assistant::SettingsRequest::Add(form)) = data.request.take()
            && action == settings::Action::None
        {
            return Outcome::AddAgent(form);
        }
        if matches!(action, settings::Action::Apply | settings::Action::Ok) {
            match data.libraries.value() {
                Ok(value) => {
                    *library_preferences = value.clone();
                    data.libraries.applied(value);
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some((snapshots, project)) = data.saving.take() {
                        data.preferences.autosave_minutes = snapshots;
                        data.preferences.save_to_project_minutes = project;
                    }
                }
                Err(error) => {
                    data.libraries.error = Some(error);
                    return Outcome::Open;
                }
            }
        }
        match action {
            settings::Action::None => Outcome::Open,
            settings::Action::Ok => Outcome::Closed,
            settings::Action::Apply => {
                self.kept = *data.preferences;
                Outcome::Open
            }
            settings::Action::Cancel => {
                // Explicit live preference changes must survive Cancel, too.
                *data.preferences = Preferences {
                    autosave_minutes: data.preferences.autosave_minutes,
                    save_to_project_minutes: data.preferences.save_to_project_minutes,
                    ..self.kept
                };
                Outcome::Closed
            }
            settings::Action::Defaults => {
                if self.state.page == LIBRARIES {
                    data.libraries.defaults();
                }
                #[cfg(not(target_arch = "wasm32"))]
                if self.state.page == SAVING {
                    let mut defaults = *data.preferences;
                    restore_page_defaults(&mut defaults, SAVING);
                    *data.saving = Some((defaults.autosave_minutes, defaults.save_to_project_minutes));
                    return Outcome::Open;
                }
                restore_page_defaults(data.preferences, self.state.page);
                Outcome::Open
            }
        }
    }
}

/// Reset the settings on one page and leave the others as they are.
fn restore_page_defaults(preferences: &mut Preferences, page: usize) {
    let defaults = Preferences::default();
    match page {
        APPEARANCE => {
            preferences.theme = defaults.theme;
            preferences.language = defaults.language;
            preferences.scale_percent = defaults.scale_percent;
            preferences.grid_opacity_percent = defaults.grid_opacity_percent;
            preferences.schematic_grid_visible = defaults.schematic_grid_visible;
            preferences.schematic_grid_outside_paper = defaults.schematic_grid_outside_paper;
            preferences.schematic_paper_background = defaults.schematic_paper_background;
            preferences.schematic_paper_color_light = defaults.schematic_paper_color_light;
            preferences.schematic_paper_color_dark = defaults.schematic_paper_color_dark;
            preferences.schematic_canvas_color_light = defaults.schematic_canvas_color_light;
            preferences.schematic_canvas_color_dark = defaults.schematic_canvas_color_dark;
            preferences.board_grid_visible = defaults.board_grid_visible;
            preferences.board_grid_style = defaults.board_grid_style;
            preferences.units = defaults.units;
            preferences.panel_style = defaults.panel_style;
            preferences.panel_placement = defaults.panel_placement;
        }
        NAVIGATION => preferences.navigation = defaults.navigation,
        VIEWS => preferences.selection_follow = defaults.selection_follow,
        SCHEMATIC => preferences.auto_heal_wires = defaults.auto_heal_wires,
        PCB_EDITOR => {
            let shortcut = preferences.routing.post_placement_shortcut;
            preferences.routing = defaults.routing;
            preferences.routing.post_placement_shortcut = shortcut;
        }
        SHORTCUTS => preferences.routing.post_placement_shortcut = defaults.routing.post_placement_shortcut,
        #[cfg(not(target_arch = "wasm32"))]
        SAVING => {
            preferences.autosave_minutes = defaults.autosave_minutes;
            preferences.save_to_project_minutes = defaults.save_to_project_minutes;
        }
        #[cfg(not(target_arch = "wasm32"))]
        UPDATES => preferences.check_updates_automatically = defaults.check_updates_automatically,
        _ => {}
    }
}

/// Draw the desktop update preference. Help can always start a manual check.
#[cfg(not(target_arch = "wasm32"))]
fn updates(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::section(ui, "Updates", |ui| {
        settings::row(ui, "Check for updates automatically", |ui| {
            settings::checkbox(ui, "Enabled", "Check for updates automatically", &mut data.preferences.check_updates_automatically);
        });
    });
}

/// The interval choices for a snapshot or save setting, Off first.
#[cfg(not(target_arch = "wasm32"))]
const INTERVAL_CHOICES: [(u8, &str); 4] = [(0, "Off"), (1, "1 min"), (5, "5 min"), (10, "10 min")];

/// Recovery snapshots of unsaved work, and the opt-in timed save to the project folder.
#[cfg(not(target_arch = "wasm32"))]
fn saving(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::heading(ui, "Saving", "How PCBCraft keeps unsaved work safe.");
    let effective = (data.preferences.autosave_minutes, data.preferences.save_to_project_minutes);
    let mut draft = data.saving.unwrap_or(effective);
    settings::section(ui, "Recovery", |ui| {
        settings::row_with_keywords(ui, "Recovery snapshots", &["autosave", "crash", "recover", "backup", "interval"], |ui| {
            settings::segmented(ui, &mut draft.0, &INTERVAL_CHOICES);
        });
        settings::hint(
            ui,
            "Keeps a copy of unsaved work in a recovery folder outside the project, renewed at this interval and right after a slow change. Off keeps nothing. Copies left by earlier sessions are removed after 14 days. Restoring a copy after a crash is not available yet.",
        );
    });
    settings::section(ui, "Project", |ui| {
        settings::row_with_keywords(ui, "Save to project", &["autosave", "automatic", "save", "interval"], |ui| {
            settings::segmented(ui, &mut draft.1, &INTERVAL_CHOICES);
        });
        settings::hint(
            ui,
            "Saves a project that already has a folder or .pc file after it has been changed, the same way Save does. Older project formats wait for an explicit Save first to upgrade, and a project changed by another program is not overwritten.",
        );
    });
    *data.saving = (draft != effective).then_some(draft);
}

/// Automatic wire cleanup shares the Modify menu's saved preference. Disabling it preserves
/// authored detours and loops; explicit Heal remains available without changing this setting.
fn schematic(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::section(ui, "Wiring", |ui| {
        settings::row_with_keywords(ui, "Auto-heal wires", &["smart routing", "cleanup", "detours", "loops", "overlaps"], |ui| {
            settings::checkbox(ui, "Enabled", "Auto-heal wires", &mut data.preferences.auto_heal_wires);
        });
        settings::hint(
            ui,
            "Simplifies overlapping routes, detours and loops while drawing or moving. Turn off to preserve their shape; use Heal for manual cleanup.",
        );
    });
}

/// Combo box for one routing click modifier. Offers only the modifiers the platform can press
/// (`RouteClickModifier::offered`); the one the other picker uses is shown disabled. A current
/// value the platform cannot press (a macOS-only choice loaded from a synced preferences file)
/// stays listed, disabled, with a warning so it is never silently non-functional.
#[allow(clippy::too_many_arguments)]
fn route_modifier_picker(
    ui: &mut Ui,
    id_salt: &str,
    name: &str,
    current: RouteClickModifier,
    forbidden: RouteClickModifier,
    forbidden_note: &str,
    mac: bool,
) -> RouteClickModifier {
    let mut chosen = current;
    let combo = egui::ComboBox::from_id_salt(id_salt).selected_text(current.click_label(mac)).show_ui(ui, |ui| {
        for option in RouteClickModifier::ALL {
            let available = option.available(mac);
            if !available && option != current {
                continue;
            }
            let collides = option == forbidden;
            let text = if collides { format!("{} ({forbidden_note})", option.click_label(mac)) } else { option.click_label(mac) };
            ui.add_enabled_ui(available && !collides, |ui| {
                ui.selectable_value(&mut chosen, option, text);
            });
        }
    });
    combo.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name));
    if !current.available(mac) {
        ui.label(pcbcraft_chrome::shell::error("Only available on macOS; choose another modifier on this platform."));
    }
    chosen
}

/// Interactive PCB routing preferences: contact finishing, continue-past-contact modifier, and
/// three independent loop-removal controls that remain editable regardless of each other's state.
fn pcb_editor(ui: &mut Ui, data: &mut PageData<'_>) {
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    let routing = &mut data.preferences.routing;
    settings::heading(ui, "PCB Editor", "Interactive routing contact behavior and loop removal.");
    settings::section(ui, "Routing", |ui| {
        settings::row_with_keywords(
            ui,
            "Automatically finish on contact",
            &["routing", "contact", "finish", "snap", "mid-segment", "pad", "via"],
            |ui| {
                let response = settings::checkbox(ui, "Enabled", "Automatically finish on contact", &mut routing.auto_finish_on_contact);
                pcbcraft_chrome::automation::publish(ui, &response, "preferences:routing:auto_finish_on_contact");
            },
        );
        settings::hint(
            ui,
            "When on, clicking a same-net pad, via, track endpoint, or mid-segment track body snaps onto it and finishes the route immediately. When off, clicking drops vertices there and keeps routing until double-click, Enter, or Finish.",
        );
        settings::row_with_keywords(
            ui,
            "Continue past contact modifier",
            &["routing", "continue", "contact", "modifier", "alt", "option", "click"],
            |ui| {
                let current = routing.continue_past_contact_modifier;
                let chosen = route_modifier_picker(
                    ui,
                    "preferences_routing_continue_modifier",
                    "Continue past contact modifier",
                    current,
                    routing.remove_loops_modifier,
                    "used by loop removal",
                    mac,
                );
                if chosen != current {
                    routing.set_continue_past_contact_modifier(chosen);
                }
            },
        );
        settings::hint(
            ui,
            "Hold this modifier with Left Click to place all previewed sections onto a same-net contact and keep routing without ending early. Ctrl (grid snap off) and Shift (place next section) are reserved.",
        );
    });
    settings::section(ui, "Loop removal", |ui| {
        settings::row_with_keywords(ui, "Automatic loop removal", &["routing", "loop", "loops", "remove", "shift+d", "altium"], |ui| {
            let response = settings::checkbox(ui, "Enabled", "Automatic loop removal", &mut routing.auto_remove_loops);
            pcbcraft_chrome::automation::publish(ui, &response, "preferences:routing:auto_remove_loops");
        });
        settings::hint(
            ui,
            "Removes the redundant old span when a route reconnects to the same net. Press Shift+D while routing to toggle on the fly; loops closed while off remain intact.",
        );
        settings::row_with_keywords(
            ui,
            "Remove loops when holding modifier during placement",
            &["routing", "loop", "loops", "modifier", "placement", "click"],
            |ui| {
                let response =
                    settings::checkbox(ui, "Enabled", "Remove loops when holding modifier during placement", &mut routing.modifier_loop_removal);
                pcbcraft_chrome::automation::publish(ui, &response, "preferences:routing:modifier_loop_removal");
            },
        );
        settings::row_with_keywords(
            ui,
            "Loop-removal placement modifier",
            &["routing", "loop", "modifier", "placement", "cmd", "alt", "shift"],
            |ui| {
                let current = routing.remove_loops_modifier;
                let chosen = route_modifier_picker(
                    ui,
                    "preferences_routing_loop_modifier",
                    "Loop-removal placement modifier",
                    current,
                    routing.continue_past_contact_modifier,
                    "used by continue past contact",
                    mac,
                );
                if chosen != current {
                    routing.set_remove_loops_modifier(chosen);
                }
            },
        );
        if let Some(warning) = routing.modifier_collision() {
            ui.label(pcbcraft_chrome::shell::error(warning));
        }
        settings::hint(
            ui,
            "Whenever automatic loop removal is off (globally, via Shift+D, or by per-net override), holding this modifier on a route-finishing click removes redundant loops. Ctrl (grid snap off), Shift (place next section), and the Continue past contact modifier are reserved.",
        );
        settings::row_with_keywords(
            ui,
            "Post-placement \"Remove loops from last route\" shortcut",
            &["routing", "loop", "loops", "post-placement", "shortcut", "last route"],
            |ui| {
                ui.horizontal(|ui| {
                    let response = settings::checkbox(
                        ui,
                        "Enabled",
                        "Post-placement \"Remove loops from last route\" shortcut",
                        &mut routing.post_placement_loop_removal,
                    );
                    pcbcraft_chrome::automation::publish(ui, &response, "preferences:routing:post_placement_loop_removal");
                    settings::key_chip(ui, &routing.post_placement_shortcut.format(ui.ctx()));
                });
            },
        );
        settings::hint(
            ui,
            "Remembers the last route placed without loop removal until the next board edit or undo, so the shortcut removes its redundant loop as one separate undo step. Customize the key in Preferences → Shortcuts.",
        );
        let vias_enabled = routing.any_loop_removal_enabled();
        settings::row_with_keywords(ui, "Remove loops with vias", &["routing", "loop", "loops", "vias", "remove_vias"], |ui| {
            ui.add_enabled_ui(vias_enabled, |ui| {
                let response = settings::checkbox(ui, "Enabled", "Remove loops with vias", &mut routing.remove_loops_with_vias);
                pcbcraft_chrome::automation::publish(ui, &response, "preferences:routing:remove_loops_with_vias");
            });
        });
        settings::hint(
            ui,
            "Also removes redundant internal vias along a replaced loop span. Active whenever any loop-removal option above is enabled.",
        );
    });
}

/// Edit one opaque colour override. An untouched picker or reset keeps the value absent so
/// subsequent theme changes still use the theme palette.
fn paper_color(ui: &mut Ui, name: &str, saved: &mut Option<[u8; 3]>, theme_color: egui::Color32) {
    let [r, g, b, _] = theme_color.to_array();
    let mut rgb = saved.unwrap_or([r, g, b]);
    if settings::color(ui, name, &mut rgb).changed() {
        *saved = Some(rgb);
    }
    if ui.add_enabled(saved.is_some(), settings::action_button("Use theme", false)).clicked() {
        *saved = None;
    }
}

/// Theme, scale, panel style, grid display, schematic paper/canvas colours and units.
/// The PCB style reflects effective visibility; choosing dots or lines restores a hidden grid.
fn appearance(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::heading(ui, "Appearance", "How PCBCraft looks. Cancel restores your previous settings.");
    let preferences = &mut *data.preferences;
    settings::section(ui, "Theme", |ui| {
        settings::row(ui, "Theme", |ui| {
            settings::segmented(
                ui,
                &mut preferences.theme,
                &[(ThemeChoice::System, "System"), (ThemeChoice::Dark, "Dark"), (ThemeChoice::Light, "Light")],
            );
        });
        settings::hint(ui, "System follows your desktop or browser.");
    });
    settings::section(ui, "Schematic canvas", |ui| {
        settings::row_with_keywords(ui, "Paper background", &["sheet", "shade", "uniform", "color", "colour"], |ui| {
            settings::segmented(
                ui,
                &mut preferences.schematic_paper_background,
                &[(PaperBackground::Uniform, "Uniform"), (PaperBackground::Shaded, "Shaded"), (PaperBackground::Custom, "Custom")],
            );
        });
        let t = pcbcraft_chrome::Tokens::get();
        let dark = pcbcraft_chrome::theme::is_dark();
        settings::row_with_keywords(ui, "Canvas color", &["background", "schematic", "theme", "colour"], |ui| {
            let saved = if dark { &mut preferences.schematic_canvas_color_dark } else { &mut preferences.schematic_canvas_color_light };
            paper_color(ui, "Canvas color", saved, t.canvas);
        });
        settings::row_with_keywords(ui, "Sheet color", &["paper", "background", "custom", "colour"], |ui| {
            ui.add_enabled_ui(preferences.schematic_paper_background == PaperBackground::Custom, |ui| {
                let saved = if dark { &mut preferences.schematic_paper_color_dark } else { &mut preferences.schematic_paper_color_light };
                paper_color(ui, "Sheet color", saved, t.schematic_paper);
            });
        });
        settings::row_with_keywords(ui, "Show grid outside paper", &["schematic", "sheet", "page", "surround", "off-paper"], |ui| {
            settings::checkbox(ui, "Enabled", "Show grid outside paper", &mut preferences.schematic_grid_outside_paper);
        });
    });
    settings::section(ui, "Scale", |ui| {
        settings::row(ui, "Interface scale", |ui| {
            interface_scale(ui, &mut preferences.scale_percent, data.pending_scale);
        });
        settings::row(ui, "Scale presets", |ui| {
            for preset in SCALE_PRESETS {
                if ui.selectable_label(preferences.scale_percent == preset, format!("{preset}%")).clicked() {
                    preferences.scale_percent = preset;
                    *data.pending_scale = None;
                }
            }
        });
    });
    settings::section(ui, "Panels", |ui| {
        settings::row_with_keywords(ui, "Panel style", &["floating", "compact", "docked", "cards", "panels"], |ui| {
            settings::segmented(ui, &mut preferences.panel_style, &[(PanelStyle::Floating, "Floating"), (PanelStyle::Compact, "Compact")]);
        });
        settings::hint(
            ui,
            "Floating separates the ribbon and panels into cards. Compact joins them to the window edge and each other. Cards over the canvas stay floating.",
        );
        settings::row_with_keywords(ui, "Panel placement", &["split", "pane", "window", "edges", "3d"], |ui| {
            settings::segmented(
                ui,
                &mut preferences.panel_placement,
                &[(PanelPlacement::WindowEdges, "Window edges"), (PanelPlacement::FocusedPane, "Focused pane")],
            );
        });
    });
    settings::section(ui, "Canvas", |ui| {
        settings::row_with_keywords(ui, "PCB grid", &["board", "layout", "grid", "dots", "lines", "hide"], |ui| {
            let mut style = if preferences.grid_visible(true) { preferences.board_grid_style } else { grid::Style::Off };
            if settings::segmented(ui, &mut style, &[(grid::Style::Off, "Off"), (grid::Style::Dots, "Dots"), (grid::Style::Lines, "Lines")]) {
                if style != grid::Style::Off {
                    preferences.board_grid_style = style;
                }
                preferences.set_grid_visible(true, style != grid::Style::Off);
            }
        });
        settings::row_with_keywords(ui, "Grid opacity", &["transparency", "fade", "dots"], |ui| {
            grid::opacity_control(ui, &mut preferences.grid_opacity_percent);
        });
        settings::hint(ui, "Only the grid fades. Snapping still follows the grid at 0%.");
        settings::row_with_keywords(ui, "Units", &["mil", "mm", "millimetres", "millimeters", "metric", "imperial", "inch"], |ui| {
            settings::segmented(ui, &mut preferences.units, &[(Unit::Mil, "mil"), (Unit::Mm, "mm")]);
        });
        settings::hint(ui, "Coordinates and the grid show in this unit, and numbers typed without one use it. Stored geometry never changes.");
    });
    settings::section(ui, "Language", |ui| {
        let options = i18n::language_options(preferences.language);
        let refs: Vec<(LanguageChoice, &str)> = options.iter().map(|(choice, label)| (*choice, label.as_str())).collect();
        settings::row_with_keywords(ui, "Language", &["language", "locale", "hebrew", "rtl", "עברית"], |ui| {
            settings::choice(ui, "Language", &mut preferences.language, &refs);
        });
        settings::hint(ui, "System follows your desktop or browser language.");
    });
}

/// Preview the percentage in the slider during a pointer drag and apply it on release.
/// Keyboard steps apply immediately, while the number field applies a typed value on confirmation.
fn interface_scale(ui: &mut Ui, scale: &mut u16, pending: &mut Option<u16>) {
    let mut value = pending.take().unwrap_or(*scale);
    let slider = egui::Slider::new(&mut value, SCALE_RANGE).step_by(5.0).suffix("%").update_while_editing(false);
    let response = ui.add(slider).accessible_name("Interface scale");
    if !ui.input(|input| input.focused) {
        return;
    }
    if response.is_pointer_button_down_on() {
        *pending = Some(value);
    } else if response.drag_stopped_by(egui::PointerButton::Primary) || response.changed() {
        *scale = value;
    }
}

/// How the scroll wheel and pointer move around the schematic.
fn navigation(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::heading(ui, "Navigation", "How the mouse and trackpad move around the canvas.");
    let navigation = &mut data.preferences.navigation;
    settings::section(ui, "Mouse wheel", |ui| {
        settings::row(ui, "Scrolling", |ui| {
            settings::segmented(ui, &mut navigation.scroll, &[(ScrollAction::Zoom, "Zooms"), (ScrollAction::Pan, "Pans")]);
        });
        if navigation.scroll == ScrollAction::Pan {
            settings::hint(ui, "Hold Ctrl and scroll to zoom. Pinch zooms on a trackpad.");
        }
        settings::row(ui, "Zoom direction", |ui| {
            settings::segmented(ui, &mut navigation.reverse_zoom, &[(false, "Normal"), (true, "Reversed")]);
        });
        settings::row(ui, "Zoom speed", |ui| {
            ui.add(egui::Slider::new(&mut navigation.zoom_speed_percent, ZOOM_SPEED_RANGE).step_by(10.0).suffix("%")).accessible_name("Zoom speed");
        });
    });
    settings::section(ui, "Zoom", |ui| {
        settings::row(ui, "Zoom around", |ui| {
            settings::segmented(ui, &mut navigation.zoom_around, &[(ZoomAround::Pointer, "Pointer"), (ZoomAround::Center, "Center of view")]);
        });
    });
    settings::section(ui, "Mouse buttons", |ui| {
        settings::row_with_keywords(ui, "Middle-button drag", &["middle", "drag", "pan", "zoom"], |ui| {
            settings::segmented(ui, &mut navigation.middle_drag_zoom, &[(false, "Pan"), (true, "Zoom")]);
        });
        settings::row_with_keywords(ui, "Right-button drag", &["right", "drag", "pan", "select", "box"], |ui| {
            settings::segmented(ui, &mut navigation.right_drag_pan, &[(false, "Select"), (true, "Pan view")]);
        });
        if navigation.middle_drag_zoom {
            // The drag follows Zoom direction, so the hint does too.
            let hint = if navigation.reverse_zoom {
                "Drag down to zoom in and up to zoom out. The wheel still follows Mouse wheel."
            } else {
                "Drag up to zoom in and down to zoom out. The wheel still follows Mouse wheel."
            };
            settings::hint(ui, hint);
        }
        if navigation.right_drag_pan {
            settings::hint(ui, "A right drag pans. Right-click menus and tool cancellation are unchanged.");
        }
    });
}

/// Selection following is navigation only, with stable roles even when focus changes.
fn views(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::heading(
        ui,
        "Views",
        "Following brings selections and highlighted nets into view without changing zoom. Primary is the original view, even when detached; closing it transfers that role to the main window’s focused view.",
    );
    settings::section(ui, "Selection", |ui| {
        settings::row_with_keywords(ui, "Follow selection", &["split", "pan", "highlight", "primary", "secondary"], |ui| {
            settings::choice(
                ui,
                "Follow selection mode",
                &mut data.preferences.selection_follow,
                &[
                    (SelectionFollow::Off, "Highlight only"),
                    (SelectionFollow::Both, "All views"),
                    (SelectionFollow::SecondaryFollowsPrimary, "Other views follow primary"),
                    (SelectionFollow::PrimaryFollowsSecondary, "Primary follows other views"),
                ],
            );
        });
    });
}

/// The Assistant's settings, drawn by the Assistant. While searching, one row stands in for them
/// so "agent" or "assistant" still finds this page.
#[cfg(not(target_arch = "wasm32"))]
fn ai_page(ui: &mut Ui, data: &mut PageData<'_>) {
    if settings::is_searching(ui) {
        settings::row_with_keywords(ui, "AI settings", &["assistant", "agent", "model", "AI features"], |ui| {
            ui.label(egui::RichText::new("Press Enter to open").size(pcbcraft_chrome::Tokens::get().font_small));
        });
        return;
    }
    data.request = data.assistant.settings_page(ui);
}

/// The keys PCBCraft answers to, grouped as in the menus. Custom shortcuts can be edited here.
fn shortcuts_page(ui: &mut Ui, data: &mut PageData<'_>) {
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    settings::heading(ui, "Shortcuts", "The keys PCBCraft answers to. Customizable shortcuts can be edited below.");
    let mut sections: Vec<&str> = Vec::new();
    for (section, _, _) in data.shortcuts {
        if !sections.contains(section) {
            sections.push(section);
        }
    }
    for section in sections {
        settings::section(ui, section, |ui| {
            for (_, action, keys) in data.shortcuts.iter().filter(|(s, _, _)| *s == section) {
                if *action == crate::POST_PLACEMENT_SHORTCUT_ACTION {
                    let shortcut = &mut data.preferences.routing.post_placement_shortcut;
                    let formatted = shortcut.format(ui.ctx());
                    settings::row_with_keywords(ui, action, &[formatted.as_str(), "loop", "loops", "remove", "post-placement", "last route"], |ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                settings::key_chip(ui, &formatted);
                                let cmd_label = if mac { "⌘" } else { "Ctrl" };
                                let cmd = settings::checkbox(ui, cmd_label, "Post-placement shortcut Command or Ctrl", &mut shortcut.ctrl_or_cmd);
                                pcbcraft_chrome::automation::publish(ui, &cmd, "preferences:shortcuts:remove_loops_cmd");
                                let shift = settings::checkbox(ui, "Shift", "Post-placement shortcut Shift", &mut shortcut.shift);
                                pcbcraft_chrome::automation::publish(ui, &shift, "preferences:shortcuts:remove_loops_shift");
                                let alt_label = if mac { "Option" } else { "Alt" };
                                let alt = settings::checkbox(ui, alt_label, "Post-placement shortcut Alt or Option", &mut shortcut.alt);
                                pcbcraft_chrome::automation::publish(ui, &alt, "preferences:shortcuts:remove_loops_alt");
                                let key_combo = egui::ComboBox::from_id_salt("preferences_shortcuts_remove_loops_key")
                                    .width(56.0)
                                    .selected_text(shortcut.key.name())
                                    .show_ui(ui, |ui| {
                                        for key in ShortcutKey::ALL {
                                            ui.selectable_value(&mut shortcut.key, key, key.name());
                                        }
                                    });
                                key_combo
                                    .response
                                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Post-placement shortcut key"));
                                if pcbcraft_chrome::controls::small_button(ui, "Reset").clicked() {
                                    *shortcut = CustomShortcut::default();
                                }
                            });
                            if let Some(warning) = shortcut.conflict_warning() {
                                ui.label(pcbcraft_chrome::shell::error(warning));
                            }
                        });
                    });
                } else {
                    settings::row_with_keywords(ui, action, &[keys.as_str()], |ui| {
                        settings::key_chip(ui, keys);
                    });
                }
            }
        });
    }
}

/// Personal discovery controls apply only after the shared Preferences footer confirms them.
fn library_page(ui: &mut Ui, data: &mut PageData<'_>) {
    data.libraries.show(ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Older settings keep their grid defaults. Enabling one legacy opacity-zero grid leaves
    /// the other hidden and supplies a visible PCB style without changing the snap interval.
    #[test]
    fn grid_visibility_restores_legacy_hidden_settings_per_workspace() {
        let mut preferences = Preferences::parse("{\"grid_opacity_percent\":0}");
        assert!(!preferences.grid_visible(false) && !preferences.grid_visible(true));
        let spacing = preferences.schematic_grid_nm;
        preferences.set_grid_visible(true, true);
        assert!(preferences.grid_visible(true));
        assert!(!preferences.grid_visible(false));
        assert_eq!(preferences.board_grid_style, grid::Style::Dots);
        preferences.set_grid_visible(false, true);
        assert!(preferences.grid_visible(false));
        assert_eq!(preferences.schematic_grid_nm, spacing);
        assert_eq!(Preferences::parse(&preferences.to_text()), preferences);
    }

    /// Personal preferences, including the two save cadences, survive a settings round trip.
    #[test]
    fn saved_settings_come_back() {
        let preferences = Preferences {
            theme: ThemeChoice::Light,
            language: LanguageChoice::Hebrew,
            scale_percent: 110,
            navigation: Navigation {
                scroll: ScrollAction::Pan,
                reverse_zoom: true,
                zoom_speed_percent: 150,
                zoom_around: ZoomAround::Center,
                middle_drag_zoom: true,
                right_drag_pan: true,
            },
            grid_opacity_percent: 35,
            schematic_grid_visible: false,
            schematic_grid_outside_paper: false,
            schematic_paper_background: PaperBackground::Custom,
            schematic_paper_color_light: Some([245, 240, 230]),
            schematic_paper_color_dark: Some([30, 40, 50]),
            schematic_canvas_color_light: Some([240, 242, 245]),
            schematic_canvas_color_dark: Some([35, 40, 50]),
            board_grid_visible: true,
            board_grid_style: grid::Style::Dots,
            schematic_grid_nm: 25 * grid::NM_PER_MIL,
            board_grid_nm: 10 * grid::NM_PER_MIL,
            schematic_grid_snap: false,
            board_grid_snap: false,
            auto_heal_wires: false,
            routing: RoutingPreferences {
                auto_finish_on_contact: false,
                continue_past_contact_modifier: RouteClickModifier::Command,
                auto_remove_loops: false,
                modifier_loop_removal: true,
                remove_loops_modifier: RouteClickModifier::CtrlAlt,
                post_placement_loop_removal: true,
                post_placement_shortcut: CustomShortcut { ctrl_or_cmd: true, shift: true, alt: false, key: ShortcutKey::K },
                remove_loops_with_vias: false,
            },
            selection_follow: SelectionFollow::SecondaryFollowsPrimary,
            units: Unit::Mm,
            panel_style: PanelStyle::Compact,
            panel_placement: PanelPlacement::FocusedPane,
            autosave_minutes: 10,
            save_to_project_minutes: 1,
            #[cfg(not(target_arch = "wasm32"))]
            check_updates_automatically: false,
        };
        for style in [grid::Style::Off, grid::Style::Dots, grid::Style::Lines] {
            let preferences = Preferences { board_grid_style: style, ..preferences };
            assert_eq!(Preferences::parse(&preferences.to_text()), preferences);
        }
        assert_eq!(Preferences::parse("{}").panel_placement, PanelPlacement::WindowEdges);
        #[cfg(not(target_arch = "wasm32"))]
        assert!(Preferences::parse("{}").check_updates_automatically);
        // Settings saved before units existed show mils, as the grid did then.
        assert_eq!(Preferences::parse("{\"grid_opacity_percent\":40}").units, Unit::Mil);
        // Settings saved before paper keep the grid outside it, as the canvas did then.
        assert!(Preferences::parse("{\"grid_opacity_percent\":40}").schematic_grid_outside_paper);
        assert_eq!(Preferences::parse("{\"grid_opacity_percent\":40}").schematic_paper_background, PaperBackground::Uniform);
        let hidden = Preferences { grid_opacity_percent: 0, ..Preferences::default() };
        assert_eq!(Preferences::parse(&hidden.to_text()), hidden);
    }

    /// The symbol and footprint editors show their grid by default even though the PCB grid
    /// starts hidden, follow the shared Grid opacity, and are hidden by 0% like the others (#616).
    #[test]
    fn definition_editor_grid_follows_the_shared_opacity() {
        let defaults = Preferences::default();
        assert_eq!(defaults.board_grid_style, grid::Style::Off);
        assert_eq!(defaults.definition_grid(), (grid::OPACITY_DEFAULT, grid::Style::Dots));
        let faded = Preferences { grid_opacity_percent: 35, board_grid_style: grid::Style::Lines, schematic_grid_visible: false, ..defaults };
        assert_eq!(faded.definition_grid(), (35, grid::Style::Dots));
        assert_eq!(Preferences { grid_opacity_percent: 0, ..defaults }.definition_grid().0, 0);
    }

    /// Theme defaults stay dynamic until explicitly overridden, and custom values remain
    /// separate across theme changes and a round trip through personal storage.
    #[test]
    fn paper_and_canvas_defaults_follow_the_active_theme() {
        let ctx = egui::Context::default();
        let defaults = Preferences::parse("{}");
        let custom = Preferences {
            schematic_paper_background: PaperBackground::Custom,
            schematic_canvas_color_light: Some([240, 242, 245]),
            schematic_canvas_color_dark: Some([25, 30, 40]),
            schematic_paper_color_light: Some([250, 245, 230]),
            schematic_paper_color_dark: Some([35, 45, 55]),
            ..defaults
        };
        let custom = Preferences::parse(&custom.to_text());
        for dark in [true, false] {
            pcbcraft_chrome::theme::apply(&ctx, dark);
            let t = pcbcraft_chrome::Tokens::get();
            assert_eq!(defaults.paper(), pcbcraft_chrome::paper::Appearance { canvas: t.canvas, paper: None });
            let rgb = |rgb: [u8; 3]| egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            assert_eq!(custom.paper().canvas, rgb(if dark { [25, 30, 40] } else { [240, 242, 245] }));
            assert_eq!(custom.paper().fill(), rgb(if dark { [35, 45, 55] } else { [250, 245, 230] }));
            let follow = Preferences {
                schematic_canvas_color_light: None,
                schematic_canvas_color_dark: None,
                schematic_paper_color_light: None,
                schematic_paper_color_dark: None,
                ..custom
            };
            assert_eq!(follow.paper().canvas, t.canvas);
            assert_eq!(follow.paper().fill(), t.schematic_paper);
            assert_eq!(Preferences { schematic_paper_background: PaperBackground::Uniform, ..custom }.paper().fill(), custom.paper().canvas);
        }
    }

    #[test]
    fn unreadable_settings_fall_back_to_the_defaults() {
        assert_eq!(Preferences::parse("not json"), Preferences::default());
        assert_eq!(Preferences::parse("{\"theme\":\"Plaid\"}"), Preferences::default());
        assert_eq!(Preferences::parse("{\"scale_percent\":9000}"), Preferences::default());
        assert_eq!(Preferences::parse("{\"scale_percent\":112}").scale_percent, 100);
        assert_eq!(Preferences::parse("{\"navigation\":{\"zoom_speed_percent\":55}}").navigation.zoom_speed_percent, 100);
        assert_eq!(Preferences::parse("{\"theme\":\"Dark\"}").theme, ThemeChoice::Dark);
        assert_eq!(Preferences::parse(r#"{"theme":"Light","navigation":{"reverse_zoom":true}}"#).selection_follow, SelectionFollow::Off);
        // Settings saved before Navigation existed keep their theme and scale.
        let older = Preferences::parse("{\"theme\":\"Light\",\"scale_percent\":125}");
        assert_eq!((older.theme, older.scale_percent, older.navigation), (ThemeChoice::Light, 125, Navigation::default()));
        assert_eq!(older.grid_opacity_percent, grid::OPACITY_DEFAULT);
        assert_eq!(older.board_grid_style, grid::Style::Off);
        let future = Preferences::parse(r#"{"theme":"Light","board_grid_style":"FutureStyle"}"#);
        assert_eq!((future.theme, future.board_grid_style), (ThemeChoice::Light, grid::Style::Off));
        assert_eq!(Preferences::parse(r#"{"panel_style":"Compact"}"#), Preferences::default());
        assert_eq!(Preferences::parse("{\"grid_opacity_percent\":101}").grid_opacity_percent, grid::OPACITY_DEFAULT);
        assert_eq!(Preferences::parse("{\"grid_opacity_percent\":-1}"), Preferences::default());
        assert_eq!(older.schematic_grid_nm, grid::SCHEMATIC_SPACING_DEFAULT_NM);
        assert_eq!(older.board_grid_nm, grid::BOARD_SPACING_DEFAULT_NM);
        assert_eq!(Preferences::default().board_grid_nm, 254_000, "the PCB grid defaults to 10 mil");
        assert_eq!(Preferences::parse("{\"schematic_grid_nm\":635000}").schematic_grid_nm, 635_000);
        assert_eq!(Preferences::parse("{\"board_grid_nm\":254000}").board_grid_nm, 254_000);
        // Settings saved before snapping could be turned off snap in both workspaces.
        assert!(older.schematic_grid_snap && older.board_grid_snap);
        let unsnapped = Preferences::parse("{\"board_grid_snap\":false}");
        assert!(unsnapped.schematic_grid_snap && !unsnapped.board_grid_snap);
        // An out-of-range spacing resets only itself; a value of the wrong type is unreadable,
        // so everything falls back.
        for bad in ["0", "-1270000", "999999999999"] {
            let parsed = Preferences::parse(&format!("{{\"schematic_grid_nm\":{bad},\"grid_opacity_percent\":40}}"));
            assert_eq!(parsed.schematic_grid_nm, grid::SCHEMATIC_SPACING_DEFAULT_NM, "{bad}");
            assert_eq!(parsed.grid_opacity_percent, 40, "{bad}");
            let parsed = Preferences::parse(&format!("{{\"board_grid_nm\":{bad},\"grid_opacity_percent\":40}}"));
            assert_eq!(parsed.board_grid_nm, grid::BOARD_SPACING_DEFAULT_NM, "{bad}");
            assert_eq!(parsed.grid_opacity_percent, 40, "{bad}");
        }
        for bad in ["1.5", "\"50 mil\""] {
            let parsed = Preferences::parse(&format!("{{\"schematic_grid_nm\":{bad},\"grid_opacity_percent\":40}}"));
            assert_eq!(parsed, Preferences::default(), "{bad}");
            let parsed = Preferences::parse(&format!("{{\"board_grid_nm\":{bad},\"grid_opacity_percent\":40}}"));
            assert_eq!(parsed, Preferences::default(), "{bad}");
        }
    }

    /// Unoffered u8 intervals reset only that setting; unreadable types reset the whole file.
    /// Settings saved before these fields existed get neither snapshots nor a timed save.
    #[test]
    fn saving_intervals_keep_only_the_offered_values() {
        let older = Preferences::parse("{\"grid_opacity_percent\":40}");
        assert_eq!((older.autosave_minutes, older.save_to_project_minutes), (0, 0));
        for minutes in [0u8, 1, 5, 10] {
            let parsed = Preferences::parse(&format!("{{\"autosave_minutes\":{minutes},\"save_to_project_minutes\":{minutes}}}"));
            assert_eq!((parsed.autosave_minutes, parsed.save_to_project_minutes), (minutes, minutes));
        }
        for bad in [2u8, 4, 6, 11, 255] {
            let parsed = Preferences::parse(&format!("{{\"autosave_minutes\":{bad},\"grid_opacity_percent\":40}}"));
            assert_eq!((parsed.autosave_minutes, parsed.grid_opacity_percent), (0, 40), "{bad}");
            let parsed = Preferences::parse(&format!("{{\"save_to_project_minutes\":{bad},\"grid_opacity_percent\":40}}"));
            assert_eq!((parsed.save_to_project_minutes, parsed.grid_opacity_percent), (0, 40), "{bad}");
        }
        // A value the stored type cannot hold makes the whole file unreadable, as for grid spacing.
        for bad in ["-1", "256", "1.5", "\"5\"", "null"] {
            assert_eq!(Preferences::parse(&format!("{{\"autosave_minutes\":{bad},\"grid_opacity_percent\":40}}")), Preferences::default(), "{bad}");
        }
    }

    #[test]
    fn the_system_theme_is_followed_only_when_asked() {
        let of = |theme| Preferences { theme, ..Preferences::default() };
        assert!(of(ThemeChoice::System).is_dark(None));
        assert!(!of(ThemeChoice::System).is_dark(Some(egui::Theme::Light)));
        assert!(of(ThemeChoice::Dark).is_dark(Some(egui::Theme::Light)));
        assert!(!of(ThemeChoice::Light).is_dark(Some(egui::Theme::Dark)));
    }

    /// Restoring a page resets its settings and preserves settings owned by other pages.
    #[test]
    fn page_defaults_reset_only_that_page() {
        let custom_routing = RoutingPreferences {
            auto_finish_on_contact: false,
            auto_remove_loops: false,
            modifier_loop_removal: true,
            post_placement_loop_removal: true,
            remove_loops_with_vias: false,
            ..RoutingPreferences::default()
        };
        let mut preferences = Preferences {
            theme: ThemeChoice::Light,
            language: LanguageChoice::Hebrew,
            scale_percent: 150,
            navigation: Navigation { reverse_zoom: true, ..Navigation::default() },
            grid_opacity_percent: 20,
            schematic_grid_visible: false,
            schematic_grid_outside_paper: false,
            schematic_paper_background: PaperBackground::Custom,
            schematic_paper_color_light: Some([245, 240, 230]),
            schematic_paper_color_dark: Some([30, 40, 50]),
            schematic_canvas_color_light: Some([240, 242, 245]),
            schematic_canvas_color_dark: Some([35, 40, 50]),
            board_grid_visible: false,
            board_grid_style: grid::Style::Lines,
            schematic_grid_nm: 10 * grid::NM_PER_MIL,
            board_grid_nm: 25 * grid::NM_PER_MIL,
            schematic_grid_snap: true,
            board_grid_snap: true,
            auto_heal_wires: false,
            routing: custom_routing,
            selection_follow: SelectionFollow::Both,
            units: Unit::Mm,
            panel_style: PanelStyle::Compact,
            panel_placement: PanelPlacement::FocusedPane,
            autosave_minutes: 10,
            save_to_project_minutes: 10,
            #[cfg(not(target_arch = "wasm32"))]
            check_updates_automatically: false,
        };
        #[cfg(not(target_arch = "wasm32"))]
        let (expected_autosave, expected_save_to_project) = {
            restore_page_defaults(&mut preferences, SAVING);
            assert_eq!((preferences.autosave_minutes, preferences.save_to_project_minutes), (0, 0));
            assert_eq!(preferences.theme, ThemeChoice::Light, "the Saving reset leaves other pages alone");
            assert!(!preferences.check_updates_automatically);
            restore_page_defaults(&mut preferences, UPDATES);
            assert!(preferences.check_updates_automatically);
            assert_eq!(preferences.theme, ThemeChoice::Light);
            (0, 0)
        };
        #[cfg(target_arch = "wasm32")]
        let (expected_autosave, expected_save_to_project) = (10, 10);
        restore_page_defaults(&mut preferences, NAVIGATION);
        // Grid spacing is chosen in the views, not on a page, so no page reset touches it.
        assert_eq!(preferences.schematic_grid_nm, 10 * grid::NM_PER_MIL);
        assert_eq!(preferences.navigation, Navigation::default());
        assert_eq!((preferences.theme, preferences.scale_percent, preferences.grid_opacity_percent), (ThemeChoice::Light, 150, 20));
        assert_eq!((preferences.selection_follow, preferences.units), (SelectionFollow::Both, Unit::Mm));
        assert_eq!(preferences.panel_style, PanelStyle::Compact, "another page's reset leaves the panel style alone");
        restore_page_defaults(&mut preferences, VIEWS);
        assert_eq!(preferences.selection_follow, SelectionFollow::Off);
        assert_eq!((preferences.theme, preferences.grid_opacity_percent), (ThemeChoice::Light, 20));
        restore_page_defaults(&mut preferences, APPEARANCE);
        assert_eq!(
            preferences,
            Preferences {
                schematic_grid_nm: 10 * grid::NM_PER_MIL,
                board_grid_nm: 25 * grid::NM_PER_MIL,
                auto_heal_wires: false,
                routing: custom_routing,
                autosave_minutes: expected_autosave,
                save_to_project_minutes: expected_save_to_project,
                ..Preferences::default()
            }
        );
        restore_page_defaults(&mut preferences, SCHEMATIC);
        assert_eq!(
            preferences,
            Preferences {
                schematic_grid_nm: 10 * grid::NM_PER_MIL,
                board_grid_nm: 25 * grid::NM_PER_MIL,
                routing: custom_routing,
                autosave_minutes: expected_autosave,
                save_to_project_minutes: expected_save_to_project,
                ..Preferences::default()
            }
        );
        restore_page_defaults(&mut preferences, PCB_EDITOR);
        assert_eq!(
            preferences,
            Preferences {
                schematic_grid_nm: 10 * grid::NM_PER_MIL,
                board_grid_nm: 25 * grid::NM_PER_MIL,
                autosave_minutes: expected_autosave,
                save_to_project_minutes: expected_save_to_project,
                ..Preferences::default()
            }
        );
    }

    #[test]
    fn language_preferences_normalize_legacy_iw_and_reject_non_strings() {
        for choice in [LanguageChoice::System, LanguageChoice::English, LanguageChoice::Hebrew] {
            let prefs = Preferences { language: choice, ..Preferences::default() };
            assert_eq!(Preferences::parse(&prefs.to_text()).language, choice);
        }
        assert_eq!(Preferences::parse(r#"{"language":"iw"}"#).language, LanguageChoice::Hebrew);
        assert_eq!(Preferences::parse(r#"{"language":"iw-IL"}"#).language, LanguageChoice::Hebrew);
        assert_eq!(Preferences::parse(r#"{"language":"iw_IL.UTF-8"}"#).language, LanguageChoice::Hebrew);
        assert_eq!(Preferences::parse(r#"{"language":"en-US"}"#).language, LanguageChoice::English);
        assert_eq!(Preferences::parse(r#"{"language":"x-he"}"#).language, LanguageChoice::System);
        assert_eq!(Preferences::parse(r#"{"language":"unknown-lang"}"#).language, LanguageChoice::System);
        assert_eq!(Preferences::parse(r#"{"theme":"Light","language":123}"#), Preferences::default());
    }

    #[test]
    fn routing_preferences_round_trip_and_sanitize_modifier_collisions() {
        let defaults = Preferences::default();
        assert!(defaults.routing.auto_finish_on_contact);
        assert_eq!(defaults.routing.continue_past_contact_modifier, RouteClickModifier::Alt);
        assert!(defaults.routing.auto_remove_loops);
        assert!(!defaults.routing.modifier_loop_removal);
        assert_eq!(defaults.routing.remove_loops_modifier, RouteClickModifier::AltShift);
        assert!(!defaults.routing.post_placement_loop_removal);
        assert_eq!(defaults.routing.post_placement_shortcut, CustomShortcut::default());
        assert!(defaults.routing.remove_loops_with_vias);

        let mut custom = Preferences {
            routing: RoutingPreferences {
                auto_finish_on_contact: false,
                continue_past_contact_modifier: RouteClickModifier::Command,
                auto_remove_loops: false,
                modifier_loop_removal: true,
                remove_loops_modifier: RouteClickModifier::Alt,
                post_placement_loop_removal: true,
                post_placement_shortcut: CustomShortcut { ctrl_or_cmd: true, shift: true, alt: false, key: ShortcutKey::K },
                remove_loops_with_vias: false,
            },
            ..Preferences::default()
        };
        assert_eq!(Preferences::parse(&custom.to_text()).routing, custom.routing);

        // Collision prevention: setting one modifier to match the other rejects the collision,
        // and deserializing a hand-edited collision auto-sanitizes to a non-colliding fallback.
        assert!(!custom.routing.set_remove_loops_modifier(RouteClickModifier::Command));
        assert_eq!(custom.routing.remove_loops_modifier, RouteClickModifier::Alt);
        let colliding = r#"{"routing":{"continue_past_contact_modifier":"alt","remove_loops_modifier":"alt"}}"#;
        let sanitized = Preferences::parse(colliding);
        assert!(sanitized.routing.modifier_collision().is_none());
        assert_ne!(sanitized.routing.continue_past_contact_modifier, sanitized.routing.remove_loops_modifier);
    }

    /// Every modifier state egui-winit can report for a physical Alt/Ctrl/Shift/Super combination:
    /// on macOS `command` and `mac_cmd` follow Super (⌘); elsewhere `command` mirrors Ctrl and
    /// `mac_cmd` is always false.
    fn platform_modifier_states(mac: bool) -> Vec<egui::Modifiers> {
        let mut states = Vec::new();
        for bits in 0..16u8 {
            let (alt, ctrl, shift, super_) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
            states.push(egui::Modifiers { alt, ctrl, shift, mac_cmd: mac && super_, command: if mac { super_ } else { ctrl } });
        }
        states
    }

    #[test]
    fn route_click_modifier_pickers_offer_only_reachable_modifiers_per_platform() {
        for mac in [false, true] {
            let states = platform_modifier_states(mac);
            let offered: Vec<_> = RouteClickModifier::offered(mac).collect();
            for option in RouteClickModifier::ALL {
                let reachable = states.iter().any(|&m| option.matches(m));
                assert_eq!(reachable, option.available(mac), "{option:?} on mac={mac}");
                assert_eq!(offered.contains(&option), reachable, "{option:?} on mac={mac}");
                // Each reachable modifier is unambiguous: no state matches two options.
                for &m in &states {
                    let hits = RouteClickModifier::ALL.iter().filter(|o| o.matches(m)).count();
                    assert!(hits <= 1, "{m:?} on mac={mac}");
                }
            }
        }
        assert_eq!(RouteClickModifier::offered(true).count(), RouteClickModifier::ALL.len());
        assert!(!RouteClickModifier::offered(false).any(|o| o == RouteClickModifier::Command));
        // Neither default needs macOS, and a Mac-synced Command choice still loads elsewhere.
        let defaults = RoutingPreferences::default();
        assert!(defaults.continue_past_contact_modifier.available(false));
        assert!(defaults.remove_loops_modifier.available(false));
        let synced = Preferences::parse(r#"{"routing":{"continue_past_contact_modifier":"command"}}"#);
        assert_eq!(synced.routing.continue_past_contact_modifier, RouteClickModifier::Command);
        assert_eq!(RouteClickModifier::Command.label(false), "⌘ (Cmd, macOS only)");
    }

    #[test]
    fn pcb_editor_loop_checkboxes_stay_editable_and_gate_remove_vias() {
        use egui_kittest::{
            Harness,
            kittest::{NodeT, Queryable},
        };

        struct Host {
            window: PreferencesWindow,
            preferences: Preferences,
            library: crate::placement_filters::Settings,
            #[cfg(not(target_arch = "wasm32"))]
            assistant: crate::assistant::Assistant,
        }
        let preferences = Preferences::default();
        let host = Host {
            window: PreferencesWindow::at_pcb_editor(preferences),
            preferences,
            library: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            assistant: Default::default(),
        };
        let mut h = Harness::builder().with_context_setup(pcbcraft_chrome::install).with_size(egui::vec2(1000., 760.)).build_ui_state(
            |ui, host: &mut Host| {
                let ctx = ui.ctx();
                let catalog = pcbcraft_engine::library::sources::Catalog::default();
                let shortcuts = crate::shortcut_list(ctx, host.preferences.navigation, host.preferences.routing);
                #[cfg(not(target_arch = "wasm32"))]
                let _ = host.window.show(ctx, &mut host.preferences, &shortcuts, &mut host.library, &catalog, &mut host.assistant);
                #[cfg(target_arch = "wasm32")]
                let _ = host.window.show(ctx, &mut host.preferences, &shortcuts, &mut host.library, &catalog);
            },
            host,
        );
        h.run();

        // All three loop-removal checkboxes must remain enabled/editable even when Automatic is ON.
        let auto = h.get_by_role_and_label(egui::Role::CheckBox, "Automatic loop removal");
        let modifier = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops when holding modifier during placement");
        let post = h.get_by_role_and_label(egui::Role::CheckBox, "Post-placement \"Remove loops from last route\" shortcut");
        let vias = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias");
        assert!(!auto.accesskit_node().is_disabled());
        assert!(!modifier.accesskit_node().is_disabled());
        assert!(!post.accesskit_node().is_disabled());
        assert!(!vias.accesskit_node().is_disabled());

        // Turn Automatic OFF: all three remain editable, and Remove loops with vias disables once all three are off.
        h.get_by_role_and_label(egui::Role::CheckBox, "Automatic loop removal").click();
        h.run();
        assert!(!h.state().preferences.routing.auto_remove_loops);
        assert!(h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias").accesskit_node().is_disabled());

        // Enabling ONLY modifier re-enables Remove loops with vias.
        h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops when holding modifier during placement").click();
        h.run();
        assert!(h.state().preferences.routing.modifier_loop_removal);
        assert!(!h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias").accesskit_node().is_disabled());

        // Disabling modifier and enabling ONLY post-placement also enables Remove loops with vias.
        let modifier_box = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops when holding modifier during placement");
        modifier_box.scroll_to_me();
        modifier_box.click();
        h.run();
        let post_box = h.get_by_role_and_label(egui::Role::CheckBox, "Post-placement \"Remove loops from last route\" shortcut");
        post_box.scroll_to_me();
        post_box.click();
        h.run();
        assert!(h.state().preferences.routing.post_placement_loop_removal);
        let vias_box = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias");
        vias_box.scroll_to_me();
        assert!(!vias_box.accesskit_node().is_disabled());
    }
}
