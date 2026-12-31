//! The person's settings and the Preferences window. They persist through eframe's storage: a
//! file on the desktop, local storage in the browser. Changes apply as they are made; Cancel
//! puts back what was there when the window opened or at the last Apply.

use egui::Ui;

type Overrides = std::collections::BTreeMap<String, Vec<String>>;
/// Confirmed preferences, last preferences seen by the window (to preserve outside changes),
/// and shortcut overrides at open or last Apply, never the live shortcut draft.
pub(crate) type Rollback = (Preferences, Preferences, Overrides);
use pcbcraft_chrome::canvas_scheme::{self, CanvasScheme};
use pcbcraft_chrome::{
    canvas_scheme_picker, grid,
    i18n::{self, LanguageChoice},
    settings::{self, HostPage, Page},
    theme_picker,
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
    /// Scrolling pans, including from a mouse wheel; hold Ctrl (⌘ on macOS) to zoom. A trackpad
    /// pans by default on its own, through `trackpad_pan`, with or without this setting.
    Pan,
}

/// The point that stays still while zooming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZoomAround {
    #[default]
    Pointer,
    Center,
}

/// Canvas navigation. The defaults keep a wheel zooming around the pointer and a trackpad
/// panning, on the platforms that can tell the two apart.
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
    /// Reverses horizontal panning, independently of `pan_reverse_y`.
    pub pan_reverse_x: bool,
    /// Reverses vertical panning, independently of `pan_reverse_x`.
    pub pan_reverse_y: bool,
    /// A two-finger trackpad scroll pans instead of zooming, where the platform can tell a
    /// trackpad from a wheel. Off makes a trackpad follow `scroll`, like a wheel. A pinch
    /// always zooms, regardless of this setting.
    pub trackpad_pan: bool,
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
            pan_reverse_x: false,
            pan_reverse_y: false,
            trackpad_pan: true,
        }
    }
}

impl Navigation {
    /// The wheel zoom speed as a multiplier.
    pub fn zoom_speed(self) -> f32 {
        f32::from(self.zoom_speed_percent) / 100.0
    }

    /// The per-axis pan direction, `1.0` or `-1.0`, to multiply a pan delta by.
    pub fn pan_signs(self) -> egui::Vec2 {
        let sign = |reversed: bool| if reversed { -1.0 } else { 1.0 };
        egui::vec2(sign(self.pan_reverse_x), sign(self.pan_reverse_y))
    }
}

/// Whether a scroll event on this build ever carries units precise enough to tell a trackpad
/// from a wheel without a platform tag: true on every native platform, false in the browser,
/// where a plain wheel can also report the same precise pixel units. This is the starting value
/// for the running app's own trackpad-detection capability, and the rule `canvas_camera::wheel`
/// uses to guess an untagged event's device from its unit alone.
pub(crate) fn scroll_guess_precise() -> bool {
    cfg!(not(target_arch = "wasm32"))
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
    WindowEdges,
    #[default]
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

    /// Keep an unavailable synced selection visible, but disabled.
    fn picker_options(self, mac: bool) -> impl Iterator<Item = (Self, bool)> {
        Self::ALL.into_iter().filter_map(move |option| {
            let available = option.available(mac);
            (available || option == self).then_some((option, available))
        })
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

    /// Name the gesture modifiers using the platform's Option/Alt convention.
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

    /// Stable automation key for this click modifier.
    fn key(self) -> &'static str {
        match self {
            Self::Alt => "alt",
            Self::AltShift => "alt_shift",
            Self::Command => "command",
            Self::CtrlAlt => "ctrl_alt",
            Self::CtrlShift => "ctrl_shift",
        }
    }

    /// Include the mouse button in the platform-specific routing hint.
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

    /// Translate the stored letter into its logical egui key.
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

    /// Uppercase letter displayed in the shortcut picker.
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
    /// Build logical modifiers, mapping Ctrl/Cmd to the platform command key.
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

    /// Combine the configured logical key and modifiers for egui.
    pub fn egui_shortcut(self) -> egui::KeyboardShortcut {
        egui::KeyboardShortcut::new(self.modifiers(), self.key.egui_key())
    }

    /// Render the shortcut using the current platform's key names.
    pub fn format(self, ctx: &egui::Context) -> String {
        ctx.format_shortcut(&self.egui_shortcut())
    }

    /// Remove matching presses and report whether any were consumed, preserving other
    /// chords, releases and AltGr text events for subsequent handlers.
    pub(super) fn consume_exact(self, input: &mut egui::InputState) -> bool {
        // Keep AltGr text and other chords on the same letter for their own handlers.
        let mut chords = crate::keymap::chord_keys(input).into_iter();
        let mut consumed = false;
        input.events.retain(|event| {
            if !matches!(event, egui::Event::Key { .. }) {
                return true;
            }
            let take =
                chords.next().is_some_and(|chord| chord.pressed && chord.key == self.key.egui_key() && chord.raw.matches_exact(self.modifiers()));
            consumed |= take;
            !take
        });
        consumed
    }

    /// The canonical keymap chord of this binding (`Alt+L`, `Ctrl+Shift+K`).
    pub fn chord(self) -> String {
        let modifiers = egui::Modifiers { ctrl: self.ctrl_or_cmd, command: self.ctrl_or_cmd, shift: self.shift, alt: self.alt, mac_cmd: false };
        crate::keymap::key_name(self.key.egui_key(), modifiers)
    }

    /// Warn when a custom binding overlaps a shortcut that can run on the board (the keymap's
    /// board and global actions, or the fixed routing keys).
    pub fn conflict_warning(self, keymap: &crate::keymap::Keymap) -> Option<String> {
        let chord = self.chord();
        if crate::keymap::is_reserved(&chord)
            || (cfg!(target_arch = "wasm32") && eframe::web_shortcuts::reserved(self.key.egui_key(), self.modifiers()))
        {
            return Some(format!("{chord} is reserved."));
        }
        if cfg!(target_arch = "wasm32") && !eframe::web_shortcuts::delivered(self.key.egui_key(), self.modifiers()) {
            return Some(format!("{chord} is unavailable in browser."));
        }
        if let Some(id) =
            keymap.commands_for(&chord).into_iter().find(|id| crate::keymap::scopes_clash(crate::keymap::scope(id), crate::keymap::Scope::Board))
        {
            let label = crate::keymap::find_spec(id).map_or(id, |spec| spec.label);
            return Some(format!("Conflicts with {chord} ({label})."));
        }
        (!self.ctrl_or_cmd && !self.shift && !self.alt && self.key == ShortcutKey::V)
            .then(|| "Conflicts with V (place via while routing).".to_owned())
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
    /// Whether any of the three global loop-removal mechanisms is enabled.
    pub fn any_loop_removal_enabled(self) -> bool {
        self.auto_remove_loops || self.modifier_loop_removal || self.post_placement_loop_removal
    }

    /// Whether loop cleanup can run (via any global trigger or a per-net `RemoveLoops` override),
    /// making the `Remove loops with vias` sub-option applicable.
    pub fn via_loop_removal_applicable(self, per_net_remove_loops: bool) -> bool {
        self.any_loop_removal_enabled() || per_net_remove_loops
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

    /// Repair a saved collision without changing the continue-past-contact binding.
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// Optional desktop stock directory. Permission to copy files is never remembered.
    pub kicad_step_directory: String,
    /// More folders to search for KiCad models, after [`Self::kicad_step_directory`]. Older
    /// builds ignore them and keep using the first folder.
    pub kicad_more_model_directories: Vec<String>,
    /// System, Dark or Light. With a [`Self::theme_file`] this is that theme's base, which older
    /// builds read as the plain palette.
    pub theme: ThemeChoice,
    /// The ID of a built-in or imported theme replacing PCBcraft's Dark or Light interface
    /// palette. `None`: the plain palette. An ID that is no longer known falls back to
    /// [`Self::theme`]. Ignored with System, which follows the desktop with Dark and Light.
    pub theme_file: Option<String>,
    /// Theme files the person imported, saved in their `solidcraft-theme/1` form so they also
    /// work in the browser. Each is read back through the toolkit's checks; one that no longer
    /// reads is left out instead of discarding every setting.
    #[serde(with = "theme_list")]
    pub custom_themes: Vec<pcbcraft_chrome::theme::ThemeFile>,
    /// The PCB canvas and footprint editor colour scheme by ID: a built-in or one of
    /// [`Self::custom_canvas_schemes`]. `None` follows the interface theme's dark or light base.
    /// An ID that is no longer known falls back to following.
    pub canvas_scheme: Option<String>,
    /// Canvas schemes the person saved or imported, in their `pcbcraft-canvas-scheme/1` form with
    /// the ID each was given. One that no longer reads is left out instead of discarding every
    /// setting.
    #[serde(with = "scheme_list")]
    pub custom_canvas_schemes: Vec<CanvasScheme>,
    /// Interface language preference (`system`, `en`, `he`, `fr`, or `zh`).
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
    /// Distinguish unconfirmed click-to-place previews with screen-space diagonal hatching across
    /// PCB Layout, Schematic Editor, and Footprint & Symbol Editors. Off by default.
    pub hatch_unconfirmed_previews: bool,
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
    /// Keep the wires attached to a symbol when the editor deletes that symbol: each ends at the
    /// former pin with a free end. On by default; off removes them with the symbol. Wires selected
    /// for deletion are removed either way. The editor passes this as `keep_wires`; MCP callers
    /// choose it per request. Never part of a project or its undo history.
    pub keep_wires_on_delete: bool,
    /// Automatic counterpart navigation; highlighting remains enabled when this is Off.
    pub selection_follow: SelectionFollow,
    /// The unit lengths and coordinates are shown in, and that numbers typed without a unit are
    /// read in. It changes only what is shown, never stored geometry or the project.
    pub units: Unit,
    /// The name shown with the person's review comments, remembered from the last one written.
    /// It is never filled in from the computer's account.
    pub comment_author: String,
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
    /// Offer to add a running Linux AppImage to the application menu at startup. Don’t Ask Again
    /// and removing the entry turn it off; Help still opens the menu entry dialog.
    #[cfg(not(target_arch = "wasm32"))]
    pub offer_appimage_menu_entry: bool,
    /// Show the smoothed frame-rate overlay in the bottom-right corner of the main workspace.
    pub show_frame_rate: bool,
    /// Expand the frame-time graph, histogram and renderer info above the frame-rate readout.
    pub frame_rate_details: bool,
    /// Open or focus the Manufacturing workspace with the saved ZIP once a fabrication output run
    /// finishes saving on desktop. On by default; saved with personal preferences, never in
    /// projects, output recipes or exported packages.
    pub open_manufacturing_after_export: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            kicad_step_directory: String::new(),
            kicad_more_model_directories: Vec::new(),
            theme_file: None,
            custom_themes: Vec::new(),
            canvas_scheme: None,
            custom_canvas_schemes: Vec::new(),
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
            hatch_unconfirmed_previews: false,
            schematic_grid_nm: grid::SCHEMATIC_SPACING_DEFAULT_NM,
            board_grid_nm: grid::BOARD_SPACING_DEFAULT_NM,
            schematic_grid_snap: true,
            board_grid_snap: true,
            auto_heal_wires: true,
            routing: RoutingPreferences::default(),
            keep_wires_on_delete: true,
            selection_follow: SelectionFollow::default(),
            units: Unit::default(),
            comment_author: String::new(),
            panel_style: PanelStyle::default(),
            panel_placement: PanelPlacement::default(),
            autosave_minutes: DEFAULT_SNAPSHOT_MINUTES,
            save_to_project_minutes: 0,
            #[cfg(not(target_arch = "wasm32"))]
            check_updates_automatically: true,
            #[cfg(not(target_arch = "wasm32"))]
            offer_appimage_menu_entry: true,
            show_frame_rate: false,
            frame_rate_details: false,
            open_manufacturing_after_export: true,
        }
    }
}

/// Saved imported themes: each in its `solidcraft-theme/1` form. Reading checks each through the
/// toolkit, keeps the IDs it gave them at import, and leaves out any that no longer read.
mod theme_list {
    use pcbcraft_chrome::theme::{ThemeFile, theme_files};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    /// Write the saved schemes as a list of scheme file values, each with its `id`.
    pub(super) fn serialize<S: Serializer>(themes: &[ThemeFile], serializer: S) -> Result<S::Ok, S::Error> {
        themes.iter().map(theme_files::export_file).collect::<Vec<_>>().serialize(serializer)
    }

    /// Read the saved schemes, leaving out (and logging) any entry that no longer reads, so one
    /// bad entry never costs the other preferences.
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<ThemeFile>, D::Error> {
        let saved = Value::deserialize(deserializer)?;
        let mut themes = Vec::new();
        for value in saved.as_array().map(Vec::as_slice).unwrap_or_default().iter().take(theme_files::MAX_CUSTOM) {
            match theme_files::from_value(value).and_then(|theme| theme_files::add(&mut themes, theme)) {
                Ok(_) => {}
                Err(e) => log::warn!("preferences: leaving out an imported theme: {e}"),
            }
        }
        Ok(themes)
    }
}

/// Saved canvas schemes: each a scheme file value with its `id`. Reading leaves out any that no
/// longer read and keeps the others.
mod scheme_list {
    use pcbcraft_chrome::canvas_scheme::{self, CanvasScheme};
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;

    /// Write the saved schemes as a list of scheme file values, each with its `id`.
    pub(super) fn serialize<S: Serializer>(schemes: &[CanvasScheme], serializer: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(&canvas_scheme::save_list(schemes), serializer)
    }

    /// Read the saved schemes, leaving out (and logging) any entry that no longer reads, so one
    /// bad entry never costs the other preferences.
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<CanvasScheme>, D::Error> {
        let (schemes, errors) = canvas_scheme::read_list(&Value::deserialize(deserializer)?);
        for e in errors {
            log::warn!("preferences: leaving out a canvas scheme: {e}");
        }
        Ok(schemes)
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
    /// Every remembered KiCad model folder, in search order.
    pub(crate) fn kicad_model_directories(&self) -> Vec<String> {
        std::iter::once(&self.kicad_step_directory).chain(&self.kicad_more_model_directories).filter(|path| !path.is_empty()).cloned().collect()
    }

    /// Remember the KiCad model folders in search order; none restores automatic discovery.
    pub(crate) fn set_kicad_model_directories(&mut self, directories: Vec<String>) {
        let mut directories = directories.into_iter();
        self.kicad_step_directory = directories.next().unwrap_or_default();
        self.kicad_more_model_directories = directories.collect();
    }

    /// Effective drawing opacity for a workspace, preserving the chosen opacity while hidden.
    pub(crate) fn grid_opacity(&self, board: bool) -> u8 {
        let visible = if board { self.board_grid_visible } else { self.schematic_grid_visible };
        if visible { self.grid_opacity_percent } else { 0 }
    }

    /// Grid opacity and style for the symbol and footprint editors: dots at the shared Grid
    /// opacity, so 0% hides them as it hides the other grids. The schematic and PCB grid
    /// switches stay with their workspaces; the PCB grid starts hidden, which would otherwise
    /// leave the footprint editor without a visible grid. Painting only; snapping is unaffected.
    pub(crate) fn definition_grid(&self) -> (u8, grid::Style) {
        (self.grid_opacity_percent, grid::Style::Dots)
    }

    /// Resolve paper/canvas colours and effective grid visibility for a schematic view.
    /// These inputs affect painting only, never snapping or project geometry.
    pub(crate) fn schematic_display(&self) -> crate::schematic_canvas::Display {
        crate::schematic_canvas::Display {
            opacity: self.grid_opacity(false),
            outside_paper: self.schematic_grid_outside_paper,
            appearance: self.paper(),
            hatch_unconfirmed_previews: self.hatch_unconfirmed_previews,
        }
    }

    /// Resolve canvas and paper colours from the current palette, including System theme changes.
    /// Missing overrides follow the theme. Uniform mode fills the paper with the canvas colour;
    /// the surround is the theme's backdrop, which differs from the canvas under a shared theme.
    /// A personal canvas colour is the exception: it fills the surround too, so a uniform page
    /// with that override is one colour and casts no shadow, under a shared theme as well.
    pub(crate) fn paper(&self) -> pcbcraft_chrome::paper::Appearance {
        let t = pcbcraft_chrome::Tokens::get();
        let dark = pcbcraft_chrome::theme::is_dark();
        let color = |rgb: Option<[u8; 3]>| rgb.map(|[r, g, b]| egui::Color32::from_rgb(r, g, b));
        let custom = color(if dark { self.schematic_canvas_color_dark } else { self.schematic_canvas_color_light });
        let canvas = custom.unwrap_or(t.canvas);
        // A personal canvas colour covers the surround too; otherwise the theme's backdrop does.
        let surround = custom.unwrap_or(t.backdrop);
        let paper = match self.schematic_paper_background {
            PaperBackground::Uniform => None,
            PaperBackground::Shaded => Some(t.schematic_paper),
            PaperBackground::Custom => {
                Some(color(if dark { self.schematic_paper_color_dark } else { self.schematic_paper_color_light }).unwrap_or(t.schematic_paper))
            }
        };
        pcbcraft_chrome::paper::Appearance { canvas, surround, paper }
    }

    /// Whether the workspace currently draws a grid, including legacy opacity-zero and PCB-Off settings.
    pub(crate) fn grid_visible(&self, board: bool) -> bool {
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
    /// A saved theme ID the installed built-in and imported themes no longer offer is dropped,
    /// leaving its base; System drops it too.
    pub fn parse(text: &str) -> Self {
        // A saved theme ID can be checked only once the built-in themes are installed.
        pcbcraft_chrome::theme::install_themes();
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
        if preferences.theme_file.is_some() && preferences.active_theme_file().is_none() {
            log::warn!("preferences: theme {:?} is not available; using its base", preferences.theme_file);
            preferences.theme_file = None;
        }
        if preferences.canvas_scheme.is_some() && preferences.active_canvas_scheme().is_none() {
            log::warn!("preferences: canvas scheme {:?} is not available; following the theme", preferences.canvas_scheme);
            preferences.canvas_scheme = None;
        }
        preferences
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The theme file in use: [`Self::theme_file`] when it names a built-in or imported theme and
    /// the mode is not System. `None` for the plain palettes.
    pub fn active_theme_file(&self) -> Option<&pcbcraft_chrome::theme::ThemeFile> {
        if self.theme == ThemeChoice::System {
            return None;
        }
        pcbcraft_chrome::theme::theme_files::find(self.theme_file.as_deref()?, &self.custom_themes)
    }

    /// The ID of the theme in use as the picker names it: `system`, `dark`, `light`, or a theme
    /// file's ID.
    pub fn theme_id(&self) -> &str {
        match (self.active_theme_file(), self.theme) {
            (Some(file), _) => &file.id,
            (None, ThemeChoice::System) => "system",
            (None, ThemeChoice::Dark) => "dark",
            (None, ThemeChoice::Light) => "light",
        }
    }

    /// Use the theme `id` names: `system`, `dark`, `light`, or a built-in or imported theme, whose
    /// base becomes [`Self::theme`]. An unknown ID changes nothing and is refused.
    pub fn select_theme(&mut self, id: &str) -> Result<(), String> {
        let (theme, file) = match id {
            "system" => (ThemeChoice::System, None),
            "dark" => (ThemeChoice::Dark, None),
            "light" => (ThemeChoice::Light, None),
            _ => {
                let file = pcbcraft_chrome::theme::theme_files::find(id, &self.custom_themes).ok_or_else(|| format!("no theme `{id}`"))?;
                (if file.base.is_dark() { ThemeChoice::Dark } else { ThemeChoice::Light }, Some(file.id.clone()))
            }
        };
        self.theme = theme;
        self.theme_file = file;
        Ok(())
    }

    /// Read a theme file's text through the toolkit's checks and caps, keep it with the imported
    /// themes (replacing one with the same ID) and use it. Returns the ID it is kept under; a file
    /// that does not read changes nothing.
    pub fn import_theme(&mut self, text: &str) -> Result<String, String> {
        let id = self.store_theme(text, true, None)?;
        self.select_theme(&id)?;
        Ok(id)
    }

    /// Read a theme file's text as [`Self::import_theme`] does and keep it with the imported
    /// themes without using it. Returns the ID it is kept under; a file that does not read
    /// changes nothing. A file that would replace the theme in use is refused, since replacing
    /// it would change the interface without the person choosing it.
    pub fn keep_theme(&mut self, text: &str) -> Result<String, String> {
        self.keep_theme_besides(text, None)
    }

    /// [`Self::keep_theme`] while another Preferences window is open: a file that would replace
    /// `confirmed`, the theme that window's Cancel puts back, is refused too, so Cancel restores
    /// the theme the person confirmed rather than a late replacement.
    pub(crate) fn keep_theme_besides(&mut self, text: &str, confirmed: Option<&str>) -> Result<String, String> {
        self.store_theme(text, false, confirmed)
    }

    /// Parse `text` and add it to the imported themes, replacing one with the same ID. Unless
    /// `replace_active`, a file whose ID is the theme in use or `confirmed` is refused and
    /// nothing changes.
    fn store_theme(&mut self, text: &str, replace_active: bool, confirmed: Option<&str>) -> Result<String, String> {
        let theme = pcbcraft_chrome::theme::theme_files::parse(text)?;
        let mut themes = self.custom_themes.clone();
        let id = pcbcraft_chrome::theme::theme_files::add(&mut themes, theme)?;
        if !replace_active && (self.active_theme_file().is_some_and(|file| file.id == id) || confirmed == Some(id.as_str())) {
            return Err(format!("`{id}` is in use; import it from Preferences to replace it."));
        }
        self.custom_themes = themes;
        Ok(id)
    }

    /// Remove an imported theme. When it is in use, its file's dark or light base takes over,
    /// even if [`Self::theme`] still names another base; removing one not in use changes nothing
    /// else.
    pub fn remove_theme(&mut self, id: &str) -> Result<(), String> {
        let index = self.custom_themes.iter().position(|t| t.id == id).ok_or_else(|| format!("no imported theme `{id}`"))?;
        let active_base = self.active_theme_file().filter(|file| file.id == id).map(|file| file.base.is_dark());
        self.custom_themes.remove(index);
        if self.theme_file.as_deref() == Some(id) {
            self.theme_file = None;
        }
        if let Some(dark) = active_base {
            self.theme = if dark { ThemeChoice::Dark } else { ThemeChoice::Light };
        }
        Ok(())
    }

    /// The canvas scheme chosen by ID, or `None` when the canvas follows the interface theme
    /// (including when the saved ID is no longer known).
    pub fn active_canvas_scheme(&self) -> Option<&CanvasScheme> {
        canvas_scheme::find(self.canvas_scheme.as_deref()?, &self.custom_canvas_schemes)
    }

    /// The canvas scheme choice as the picker names it: [`canvas_scheme::FOLLOW`] or a scheme ID.
    pub fn canvas_scheme_id(&self) -> &str {
        self.active_canvas_scheme().map_or(canvas_scheme::FOLLOW, |scheme| &scheme.id)
    }

    /// The scheme the canvases draw with for an interface that is `dark`: the chosen one
    /// (borrowed), or the one that follows the interface as [`Self::followed_canvas_scheme`]
    /// gives it. That is a built-in scheme (borrowed) or, for an imported theme that sets its own
    /// 3D viewport colour, a scheme derived from that theme (owned); otherwise Classic for a dark
    /// interface and Light for a light one.
    pub fn resolved_canvas_scheme(&self, dark: bool) -> std::borrow::Cow<'_, CanvasScheme> {
        self.active_canvas_scheme().map_or_else(|| self.followed_canvas_scheme(dark), std::borrow::Cow::Borrowed)
    }

    /// The scheme "Follow interface theme" gives for an interface that is `dark`: the one
    /// matching the interface theme in use, derived from it for an imported theme (see
    /// [`pcbcraft_chrome::canvas_scheme_themes::imported`]), else Classic for dark and Light for
    /// light.
    pub fn followed_canvas_scheme(&self, dark: bool) -> std::borrow::Cow<'static, CanvasScheme> {
        let file = self.active_theme_file();
        let imported = file.filter(|file| self.custom_themes.iter().any(|custom| custom.id == file.id));
        match imported.and_then(pcbcraft_chrome::canvas_scheme_themes::imported) {
            Some(scheme) => std::borrow::Cow::Owned(scheme),
            None => std::borrow::Cow::Borrowed(canvas_scheme::follow_theme(file.map(|file| file.id.as_str()), dark)),
        }
    }

    /// Whether the scheme in use is one the person saved or imported, whose colours can change.
    pub fn canvas_scheme_editable(&self) -> bool {
        self.canvas_scheme.as_deref().is_some_and(|id| self.custom_canvas_schemes.iter().any(|s| s.id == id))
    }

    /// Use the canvas scheme `id` names: [`canvas_scheme::FOLLOW`], a built-in or a saved scheme.
    /// An unknown ID changes nothing and is refused.
    pub fn select_canvas_scheme(&mut self, id: &str) -> Result<(), String> {
        self.canvas_scheme = match id {
            canvas_scheme::FOLLOW => None,
            _ => Some(canvas_scheme::find(id, &self.custom_canvas_schemes).ok_or_else(|| format!("no canvas scheme `{id}`"))?.id.clone()),
        };
        Ok(())
    }

    /// Read a canvas scheme file's text, keep it with the saved schemes (replacing one with the
    /// same ID) and use it. Returns the ID it is kept under; a file that does not read, or one more
    /// than the saved schemes may hold, changes nothing.
    pub fn import_canvas_scheme(&mut self, text: &str) -> Result<String, String> {
        let scheme = canvas_scheme::parse(text)?;
        self.keep_canvas_scheme(scheme)
    }

    /// Read a canvas scheme file's text as [`Self::import_canvas_scheme`] does and keep it with the
    /// saved schemes without using it. Returns the ID it is kept under. A file that does not read,
    /// or one that would replace the scheme in use, is refused and nothing changes, since replacing
    /// it would recolour the canvas without the person choosing it.
    pub fn keep_canvas_scheme_file(&mut self, text: &str) -> Result<String, String> {
        self.keep_canvas_scheme_file_besides(text, None)
    }

    /// [`Self::keep_canvas_scheme_file`] while another Preferences window is open: a file that
    /// would replace `confirmed`, the scheme that window's Cancel puts back, is refused too.
    pub(crate) fn keep_canvas_scheme_file_besides(&mut self, text: &str, confirmed: Option<&str>) -> Result<String, String> {
        let scheme = canvas_scheme::parse(text)?;
        let mut schemes = self.custom_canvas_schemes.clone();
        let id = canvas_scheme::add(&mut schemes, scheme)?;
        if self.canvas_scheme.as_deref() == Some(id.as_str()) || confirmed == Some(id.as_str()) {
            return Err(format!("`{id}` is in use; import it from Preferences to replace it."));
        }
        self.custom_canvas_schemes = schemes;
        Ok(id)
    }

    /// Save the scheme in use for an interface that is `dark` under `name` and use the copy, so its
    /// colours can be changed. A saved scheme with the same ID is replaced. Returns the new ID.
    pub fn save_canvas_scheme(&mut self, name: &str, dark: bool) -> Result<String, String> {
        let scheme = self.resolved_canvas_scheme(dark).renamed(name)?;
        self.keep_canvas_scheme(scheme)
    }

    /// Keep `scheme` with the saved schemes and use it; nothing changes when it is refused.
    fn keep_canvas_scheme(&mut self, scheme: CanvasScheme) -> Result<String, String> {
        let mut schemes = self.custom_canvas_schemes.clone();
        let id = canvas_scheme::add(&mut schemes, scheme)?;
        self.custom_canvas_schemes = schemes;
        self.canvas_scheme = Some(id.clone());
        Ok(id)
    }

    /// Remove a saved canvas scheme. When it is in use the canvas goes back to following the
    /// interface theme. Built-in schemes cannot be removed.
    pub fn remove_canvas_scheme(&mut self, id: &str) -> Result<(), String> {
        let index = self.custom_canvas_schemes.iter().position(|s| s.id == id).ok_or_else(|| format!("no saved canvas scheme `{id}`"))?;
        self.custom_canvas_schemes.remove(index);
        if self.canvas_scheme.as_deref() == Some(id) {
            self.canvas_scheme = None;
        }
        Ok(())
    }

    /// Set item colours of the scheme in use, by file key (such as `copper.front` or
    /// `copper.inner.2`). Only a saved or imported scheme can change; with a built-in scheme or an
    /// unknown key the whole change is refused and nothing changes.
    pub fn set_canvas_scheme_colors(&mut self, colors: &[(String, egui::Color32)]) -> Result<(), String> {
        let id = self.canvas_scheme.as_deref();
        let Some(kept) = self.custom_canvas_schemes.iter_mut().find(|s| Some(s.id.as_str()) == id) else {
            return Err("built-in canvas schemes cannot be changed; save a copy under a new name first".into());
        };
        let mut scheme = kept.clone();
        for (key, color) in colors {
            if !scheme.set(key, *color) {
                return Err(format!("no canvas scheme item `{key}`"));
            }
        }
        *kept = scheme;
        Ok(())
    }

    /// Whether to use the dark palette: the theme file's base when one is in use. With no answer
    /// from the system, dark, like SolidCraft.
    pub fn is_dark(&self, system: Option<egui::Theme>) -> bool {
        if let Some(file) = self.active_theme_file() {
            return file.base.is_dark();
        }
        match self.theme {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::System => system != Some(egui::Theme::Light),
        }
    }

    pub fn zoom(&self) -> f32 {
        f32::from(self.scale_percent) / 100.0
    }
}

/// The open Preferences window: its page and search, and the settings Cancel goes back to.
pub(crate) struct PreferencesWindow {
    state: settings::State<()>,
    /// What Cancel restores: the settings when the window opened, or at the last Apply, with
    /// changes made outside the window since (see [`adopt_outside_changes`]).
    kept: Preferences,
    kept_keymap: Overrides,
    /// The settings as this window left them last frame, to tell the app's own changes apart.
    seen: Preferences,
    /// Saving values are inert until Apply or OK; a close can replace this dialog.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) saving: Option<(u8, u8)>,
    /// The slider's displayed value while a pointer gesture still owns it.
    pending_scale: Option<u16>,
    libraries: Option<crate::placement_filters::Editor>,
    pub(crate) return_to_catalog: bool,
    /// The theme picker asked to import a theme file; the app opens its picker and clears this.
    pub(crate) import_theme: bool,
    /// Appearance asked to import or export a colour scheme file; the app opens its
    /// picker and clears this.
    pub(crate) scheme_file: Option<SchemeFile>,
    /// The name typed for saving the scheme in use, and why the last save was refused.
    scheme_name: String,
    scheme_error: Option<String>,
    /// Whether any saved per-net override forces automatic loop removal (`RemoveLoops`), refreshed
    /// by the host before showing the window so `Remove loops with vias` stays editable.
    pub(crate) per_net_loop_removal: bool,
    /// Whether this running app can tell a two-finger trackpad scroll from a wheel scroll right
    /// now, refreshed by the host before showing the window so Navigation's trackpad row and
    /// Shortcuts' trackpad wording match the app's own capability. Defaults to
    /// [`scroll_guess_precise`] so a window built directly, without going through the app (as in
    /// a test), still shows the row on every native platform.
    pub(crate) trackpad_detection_available: bool,
    /// Identifies this opening of the window, so a theme file picked for it is used only while
    /// it stays open, never by a later Preferences window.
    session: u64,
}

/// The toolkit's window state has no `Debug`; the dialog report names the window only.
impl std::fmt::Debug for PreferencesWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreferencesWindow").field("session", &self.session).finish_non_exhaustive()
    }
}

/// A colour scheme file Appearance asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SchemeFile {
    Import,
    /// Export the scheme in use.
    Export,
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

/// Page handles, which name the pages for automation and for opening the window on one.
const APPEARANCE: &str = "preferences:page:Appearance";
const VIEWS: &str = "preferences:page:Views";
const SCHEMATIC: &str = "preferences:page:Schematic";
const LIBRARIES: &str = "preferences:page:Libraries";
const NAVIGATION: &str = "preferences:page:Navigation";
const SHORTCUTS: &str = "preferences:page:Shortcuts";
const PCB_EDITOR: &str = "preferences:page:PCB Editor";
/// Recovery snapshots and timed saves to the project folder. Desktop only: the browser keeps
/// no recovery store and saves by download.
#[cfg(not(target_arch = "wasm32"))]
const SAVING: &str = "preferences:page:Saving";
#[cfg(not(target_arch = "wasm32"))]
const AI: &str = "preferences:page:AI";
#[cfg(not(target_arch = "wasm32"))]
const UPDATES: &str = "preferences:page:Updates";

/// One page of the window, under `group` when it starts one.
fn page<'a>(
    icon: &'static str,
    label: &'static str,
    group: Option<&'static str>,
    handle: &'static str,
    draw: fn(&mut Ui, &mut PageData<'a>),
    defaults: fn(&mut PageData<'a>),
) -> Page<PageData<'a>> {
    Page::Host(HostPage { icon: settings::Icon::Kit(icon), label, group, handle, scroll: true, draw, defaults })
}

/// The pages in the order the window lists them, grouped as SolidCraft's are. Saving, AI and
/// Updates are desktop pages; Updates shows only in packaged builds.
fn pages<'a>() -> Vec<Page<PageData<'a>>> {
    let mut pages = vec![
        page("prefs_appearance", "Appearance", Some("Look"), APPEARANCE, appearance, |data| restore_page_defaults(data.preferences, APPEARANCE)),
        page("prefs_layout", "Views", None, VIEWS, views, |data| restore_page_defaults(data.preferences, VIEWS)),
        page("prefs_sketch", "Schematic", Some("Work"), SCHEMATIC, schematic, |data| restore_page_defaults(data.preferences, SCHEMATIC)),
        page("prefs_layout", "PCB Editor", None, PCB_EDITOR, pcb_editor, |data| restore_page_defaults(data.preferences, PCB_EDITOR)),
        page("library", "Libraries", None, LIBRARIES, library_page, |data| data.libraries.defaults()),
    ];
    // Saving values stay a draft until Apply or OK, so their defaults go into the draft.
    #[cfg(not(target_arch = "wasm32"))]
    pages.push(page("save", "Saving", None, SAVING, saving, |data| {
        let mut defaults = data.preferences.clone();
        restore_page_defaults(&mut defaults, SAVING);
        *data.saving = Some((defaults.autosave_minutes, defaults.save_to_project_minutes));
    }));
    pages.push(page("prefs_navigation", "Navigation", Some("Input"), NAVIGATION, navigation, |data| {
        restore_page_defaults(data.preferences, NAVIGATION);
    }));
    pages.push(page("prefs_shortcuts", "Shortcuts", None, SHORTCUTS, shortcuts_page, |data| {
        data.keymap.stop_capture();
        data.keymap.reset_all();
        restore_page_defaults(data.preferences, SHORTCUTS);
    }));
    #[cfg(not(target_arch = "wasm32"))]
    pages.push(page("prefs_assistant", "AI", Some("Extend"), AI, ai_page, |_| {}));
    #[cfg(not(target_arch = "wasm32"))]
    if crate::desktop_update::PACKAGED {
        pages.push(page("update", "Updates", None, UPDATES, updates, |data| restore_page_defaults(data.preferences, UPDATES)));
    }
    pages
}

/// A window state opened on the page with `handle`.
fn opened_at(handle: &str) -> settings::State<()> {
    let pages = pages();
    let mut state = settings::State::default();
    state.open_at(pages.iter().position(|Page::Host(page)| page.handle == handle).unwrap_or(0), pages.len());
    state
}

/// The settings a page draws, and the keymap shown on the interactive Shortcuts page.
pub(crate) struct PageData<'a> {
    pub preferences: &'a mut Preferences,
    /// Whether the settings, the library filters and the saving draft were as at opening or the
    /// last Apply when this frame began: Apply then has nothing to keep.
    unchanged: bool,
    window: &'a mut settings::State<()>,
    /// Set when the theme picker's Import button asks the app to open its file picker.
    import_theme: bool,
    /// Set when Appearance asks the app to import or export a colour scheme file.
    scheme_file: Option<SchemeFile>,
    scheme_name: &'a mut String,
    scheme_error: &'a mut Option<String>,
    /// The ID of a scheme Save as kept, whose colours Cancel then restores to the saved ones.
    saved_scheme: Option<String>,
    libraries: &'a mut crate::placement_filters::Editor,
    pub keymap: &'a mut crate::keymap::Keymap,
    was_searching: bool,
    shortcuts_shown: bool,
    per_net_loop_removal: bool,
    /// Whether this running app can tell a two-finger trackpad scroll from a wheel scroll right
    /// now, gating the Navigation page's trackpad row and the Shortcuts page's trackpad wording.
    trackpad_detection_available: bool,
    pending_scale: &'a mut Option<u16>,
    #[cfg(not(target_arch = "wasm32"))]
    saving: &'a mut Option<(u8, u8)>,
    /// The Assistant draws the AI page and may ask to add an agent from it.
    #[cfg(not(target_arch = "wasm32"))]
    pub assistant: &'a mut crate::assistant::Assistant,
    #[cfg(not(target_arch = "wasm32"))]
    pub request: Option<crate::assistant::SettingsRequest>,
}

/// The toolkit window keeps no snapshot of its own: Cancel's restore needs the app's rules for
/// theme and scheme files (see [`cancel`]), so [`PreferencesWindow::show`] applies the buttons.
impl settings::Host for PageData<'_> {
    type Snapshot = ();

    fn window(&mut self) -> &mut settings::State<()> {
        self.window
    }

    fn window_ref(&self) -> &settings::State<()> {
        self.window
    }

    fn keys_captured(&self) -> bool {
        self.keymap.capturing()
    }

    fn page_left(&mut self) {
        self.keymap.stop_capture();
    }

    /// Opening a Shortcuts result clears the local filter so it cannot hide the reveal target.
    fn result_opened(&mut self, page: usize) {
        if matches!(pages().get(page), Some(Page::Host(page)) if page.handle == SHORTCUTS) {
            self.keymap.clear_filter();
        }
    }

    fn take_snapshot(&self) {}

    fn matches(&self, _: &()) -> bool {
        self.unchanged
    }

    fn restore(&mut self, _: &()) -> Result<(), String> {
        Ok(())
    }
}

impl PreferencesWindow {
    /// Open on Appearance, remembering the current settings for Cancel.
    pub(crate) fn new(preferences: Preferences, keymap: &crate::keymap::Keymap) -> Self {
        Self {
            state: opened_at(APPEARANCE),
            seen: preferences.clone(),
            kept: preferences,
            kept_keymap: keymap.custom.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            saving: None,
            pending_scale: None,
            libraries: None,
            return_to_catalog: false,
            import_theme: false,
            scheme_file: None,
            scheme_name: String::new(),
            scheme_error: None,
            per_net_loop_removal: false,
            trackpad_detection_available: scroll_guess_precise(),
            session: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
        }
    }

    /// This opening of the window: unique among the windows opened in this process.
    pub(crate) fn session(&self) -> u64 {
        self.session
    }

    /// What Cancel restores and the settings as this window last left them, for the app to
    /// cancel the window with [`cancel_replaced`] when another dialog replaces it.
    pub(crate) fn rollback(&self) -> Rollback {
        (self.kept.clone(), self.seen.clone(), self.kept_keymap.clone())
    }

    /// Overrides confirmed at open or last Apply, used for persistence until confirmation.
    pub(crate) fn kept_keymap(&self) -> &Overrides {
        &self.kept_keymap
    }

    /// The imported theme Cancel puts back, if one: a late file from another window must not
    /// replace it.
    pub(crate) fn kept_theme(&self) -> Option<&str> {
        self.kept.theme_file.as_deref()
    }

    /// The canvas scheme Cancel puts back, if one is chosen: a late file from another window must
    /// not replace it.
    pub(crate) fn kept_canvas_scheme(&self) -> Option<&str> {
        self.kept.canvas_scheme.as_deref()
    }

    /// Make the saved scheme `id`, as `preferences` holds it now, what Cancel restores its
    /// colours to; for a scheme imported or kept from a file while this window is open.
    pub(crate) fn keep_scheme_for_cancel(&mut self, preferences: &Preferences, id: &str) {
        rebase_scheme(&mut self.kept, preferences, id);
    }

    /// Show the page `other` opens on in this window, which keeps its draft and what Cancel
    /// restores: opening Preferences again while it is open comes back here.
    pub(crate) fn turn_to(&mut self, other: Self) {
        self.state = other.state;
        self.return_to_catalog |= other.return_to_catalog;
    }

    /// Open placement discovery settings while retaining the originating catalog's browsing state.
    pub(crate) fn at_libraries(preferences: Preferences, keymap: &crate::keymap::Keymap) -> Self {
        Self { state: opened_at(LIBRARIES), return_to_catalog: true, ..Self::new(preferences, keymap) }
    }
    /// Open on Views from the View ribbon, with the same Apply and Cancel behavior.
    pub(crate) fn at_views(preferences: Preferences, keymap: &crate::keymap::Keymap) -> Self {
        Self { state: opened_at(VIEWS), ..Self::new(preferences, keymap) }
    }

    /// Open on PCB Editor / Routing preferences.
    #[cfg(test)]
    pub(crate) fn at_pcb_editor(preferences: Preferences) -> Self {
        Self { state: opened_at(PCB_EDITOR), ..Self::new(preferences, &crate::keymap::Keymap::default()) }
    }

    /// Open on the Shortcuts page, for Help › Keyboard Shortcuts.
    pub(crate) fn at_shortcuts(preferences: Preferences, keymap: &crate::keymap::Keymap) -> Self {
        Self { state: opened_at(SHORTCUTS), ..Self::new(preferences, keymap) }
    }

    /// Open on the AI page, for the Assistant's own Settings button.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn at_ai(preferences: Preferences, keymap: &crate::keymap::Keymap) -> Self {
        Self { state: opened_at(AI), ..Self::new(preferences, keymap) }
    }

    /// Draw the window. OK keeps the changes; Cancel, Esc and × restore the kept settings;
    /// Apply keeps them and stays open; Restore page defaults resets the open page only.
    /// `keymap` drives the interactive Shortcuts page. The AI page saves its
    /// own settings as they change, so Cancel doesn't undo them, and asking to add an agent
    /// returns [`Outcome::AddAgent`] with this window left as it was.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        preferences: &mut Preferences,
        keymap: &mut crate::keymap::Keymap,
        library_preferences: &mut crate::placement_filters::Settings,
        catalog: &pcbcraft_engine::library::sources::Catalog,
        #[cfg(not(target_arch = "wasm32"))] assistant: &mut crate::assistant::Assistant,
    ) -> Outcome {
        adopt_outside_changes(&mut self.kept, &self.seen, preferences);
        let libraries = self.libraries.get_or_insert_with(|| crate::placement_filters::Editor::new(library_preferences.clone(), catalog));
        let pages = pages();
        // The app closes the window by dropping it; a refused OK keeps it open.
        self.state.open = true;
        #[cfg(not(target_arch = "wasm32"))]
        let saving_dirty = self.saving.is_some_and(|draft| draft != (preferences.autosave_minutes, preferences.save_to_project_minutes));
        #[cfg(target_arch = "wasm32")]
        let saving_dirty = false;
        let unchanged = keymap.custom == self.kept_keymap && *preferences == self.kept && !libraries.dirty() && !saving_dirty;
        let was_searching = !self.state.filter.trim().is_empty();
        let mut data = PageData {
            preferences,
            unchanged,
            window: &mut self.state,
            import_theme: false,
            scheme_file: None,
            scheme_name: &mut self.scheme_name,
            scheme_error: &mut self.scheme_error,
            saved_scheme: None,
            libraries,
            keymap,
            was_searching,
            shortcuts_shown: false,
            per_net_loop_removal: self.per_net_loop_removal,
            trackpad_detection_available: self.trackpad_detection_available,
            pending_scale: &mut self.pending_scale,
            #[cfg(not(target_arch = "wasm32"))]
            saving: &mut self.saving,
            #[cfg(not(target_arch = "wasm32"))]
            assistant,
            #[cfg(not(target_arch = "wasm32"))]
            request: None,
        };
        let button = settings::window(ctx, "Preferences", &mut data, &pages);
        let is_searching = !data.window.filter.trim().is_empty();
        if button.is_some() || !data.shortcuts_shown || (data.was_searching && !is_searching) {
            if data.keymap.capturing() {
                ctx.request_repaint();
            }
            data.keymap.stop_capture();
        }
        if button.is_some() || (unchanged && data.keymap.custom != self.kept_keymap) {
            ctx.request_repaint();
        }
        #[cfg(not(target_arch = "wasm32"))]
        let PageData { preferences, keymap, import_theme, scheme_file, saved_scheme, libraries, pending_scale, saving, request, .. } = data;
        #[cfg(target_arch = "wasm32")]
        let PageData { preferences, keymap, import_theme, scheme_file, saved_scheme, libraries, pending_scale, .. } = data;
        self.seen = preferences.clone();
        self.import_theme |= import_theme;
        self.scheme_file = scheme_file.or(self.scheme_file);
        if let Some(id) = saved_scheme {
            rebase_scheme(&mut self.kept, preferences, &id);
        }
        // Discard an interrupted drag even when search or a page switch hid the slider.
        if button.is_some() || !ctx.input(|input| input.focused && input.pointer.primary_down()) {
            *pending_scale = None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(crate::assistant::SettingsRequest::Add(form)) = request
            && button.is_none()
        {
            keymap.stop_capture();
            return Outcome::AddAgent(form);
        }
        if matches!(button, Some(settings::Button::Apply | settings::Button::Ok)) {
            match libraries.value() {
                Ok(value) => {
                    *library_preferences = value.clone();
                    libraries.applied(value);
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some((snapshots, project)) = saving.take() {
                        preferences.autosave_minutes = snapshots;
                        preferences.save_to_project_minutes = project;
                    }
                }
                Err(error) => {
                    libraries.error = Some(error);
                    return Outcome::Open;
                }
            }
        }
        match button {
            None | Some(settings::Button::Defaults) => Outcome::Open,
            Some(settings::Button::Ok) => Outcome::Closed,
            Some(settings::Button::Apply) => {
                self.kept = preferences.clone();
                self.kept_keymap.clone_from(&keymap.custom);
                Outcome::Open
            }
            Some(settings::Button::Cancel) => {
                keymap.custom.clone_from(&self.kept_keymap);
                cancel(&self.kept, preferences);
                Outcome::Closed
            }
        }
    }
}

/// Put back `kept`, as Cancel does. Explicit live preference changes survive, and so do theme
/// files imported or removed meanwhile; the theme choice itself goes back. A restored theme ID
/// whose file was removed meanwhile is cleared, leaving its base, so a later file with that ID
/// is only kept, never used. When the restored file was replaced meanwhile, the saved dark or
/// light base follows the file that stays in use.
///
/// Canvas schemes saved, imported or removed meanwhile stay that way, but colour changes go back
/// to the colours `kept` holds for the scheme (see [`rebase_scheme`]), and so does the scheme
/// choice. A restored scheme ID that was removed meanwhile goes back to following the interface.
fn cancel(kept: &Preferences, preferences: &mut Preferences) {
    let schemes = std::mem::take(&mut preferences.custom_canvas_schemes)
        .into_iter()
        .map(|scheme| kept.custom_canvas_schemes.iter().find(|old| old.id == scheme.id).cloned().unwrap_or(scheme))
        .collect();
    *preferences = Preferences {
        autosave_minutes: preferences.autosave_minutes,
        save_to_project_minutes: preferences.save_to_project_minutes,
        custom_themes: std::mem::take(&mut preferences.custom_themes),
        custom_canvas_schemes: schemes,
        ..kept.clone()
    };
    if preferences.canvas_scheme.is_some() && preferences.active_canvas_scheme().is_none() {
        preferences.canvas_scheme = None;
    }
    let Some(id) = preferences.theme_file.as_deref() else { return };
    match pcbcraft_chrome::theme::theme_files::find(id, &preferences.custom_themes).map(|file| file.base.is_dark()) {
        None => preferences.theme_file = None,
        Some(dark) if preferences.theme != ThemeChoice::System => {
            preferences.theme = if dark { ThemeChoice::Dark } else { ThemeChoice::Light };
        }
        Some(_) => {}
    }
}

/// Cancel a window another dialog replaced, given its [`PreferencesWindow::rollback`]: a setting
/// changed outside it since it last drew survives, as it would have at its next frame.
pub(crate) fn cancel_replaced(mut kept: Preferences, seen: &Preferences, preferences: &mut Preferences) {
    adopt_outside_changes(&mut kept, seen, preferences);
    cancel(&kept, preferences);
}

/// Settings whose changes while the window is open come from the window itself, by way of the
/// theme and colour scheme files it asked the app to read; Cancel's own rules cover them.
const WINDOW_OWNED: [&str; 5] = ["theme", "theme_file", "custom_themes", "canvas_scheme", "custom_canvas_schemes"];

/// Copy into `kept` each setting that changed between `seen`, as the window left it, and `now`:
/// the app changed it outside the window (a status bar or ribbon control), so Cancel keeps it.
/// Within a group such as Navigation only the changed fields are copied, so a window edit beside
/// them still goes back. The settings in [`WINDOW_OWNED`] are left to Cancel.
fn adopt_outside_changes(kept: &mut Preferences, seen: &Preferences, now: &Preferences) {
    if seen == now {
        return;
    }
    let values = [&*kept, seen, now].map(serde_json::to_value);
    let [Ok(mut base), Ok(seen_value), Ok(now_value)] = values else {
        return;
    };
    adopt_changed_fields(&mut base, &seen_value, &now_value, &WINDOW_OWNED);
    if let Ok(adopted) = serde_json::from_value(base) {
        *kept = adopted;
    }
    // A grid shows only with its flag, style and opacity together; show or hide it as the app
    // did, rather than combine a copied flag with a style the window never confirmed.
    for board in [false, true] {
        if seen.grid_visible(board) != now.grid_visible(board) {
            kept.set_grid_visible(board, now.grid_visible(board));
        }
    }
}

/// Copy into `base` each field of `now` that differs from `seen`, descending into objects all
/// three hold, except the top-level fields named in `skip`.
fn adopt_changed_fields(base: &mut serde_json::Value, seen: &serde_json::Value, now: &serde_json::Value, skip: &[&str]) {
    let (serde_json::Value::Object(base), serde_json::Value::Object(seen), serde_json::Value::Object(now)) = (base, seen, now) else { return };
    for (key, value) in now {
        let Some(old) = seen.get(key).filter(|old| *old != value) else {
            if !seen.contains_key(key) && !skip.contains(&key.as_str()) {
                base.insert(key.clone(), value.clone());
            }
            continue;
        };
        if skip.contains(&key.as_str()) {
            continue;
        }
        match base.get_mut(key) {
            Some(field @ serde_json::Value::Object(_)) if value.is_object() && old.is_object() => adopt_changed_fields(field, old, value, &[]),
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Record the saved scheme `id` from `preferences` in `kept`, replacing an older copy, so Cancel
/// keeps a scheme saved or imported while the window is open, and a late file kept meanwhile,
/// but still undoes later colour edits to it. An ID `preferences` does not hold changes nothing.
fn rebase_scheme(kept: &mut Preferences, preferences: &Preferences, id: &str) {
    let Some(scheme) = preferences.custom_canvas_schemes.iter().find(|s| s.id == id) else { return };
    match kept.custom_canvas_schemes.iter_mut().find(|s| s.id == id) {
        Some(old) => *old = scheme.clone(),
        None => kept.custom_canvas_schemes.push(scheme.clone()),
    }
}

/// Reset the settings on the page with `handle` and leave the others as they are.
fn restore_page_defaults(preferences: &mut Preferences, handle: &str) {
    let defaults = Preferences::default();
    match handle {
        APPEARANCE => {
            preferences.theme = defaults.theme;
            preferences.theme_file = defaults.theme_file;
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
            preferences.hatch_unconfirmed_previews = defaults.hatch_unconfirmed_previews;
            preferences.units = defaults.units;
            preferences.panel_style = defaults.panel_style;
            preferences.panel_placement = defaults.panel_placement;
            // Saved canvas schemes stay; only the choice goes back to following the interface.
            preferences.canvas_scheme = defaults.canvas_scheme;
            preferences.show_frame_rate = defaults.show_frame_rate;
            preferences.frame_rate_details = defaults.frame_rate_details;
        }
        NAVIGATION => preferences.navigation = defaults.navigation,
        VIEWS => preferences.selection_follow = defaults.selection_follow,
        SCHEMATIC => {
            preferences.auto_heal_wires = defaults.auto_heal_wires;
            preferences.keep_wires_on_delete = defaults.keep_wires_on_delete;
        }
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
    settings::heading(ui, "Updates", "How PCBCraft looks for new versions.");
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
            "Keeps a copy of unsaved work in a recovery folder outside the project, renewed at this interval and right after a slow change. Off keeps nothing. Copies left by earlier sessions are removed after 14 days. Desktop startup offers abandoned recovery entries without changing saved projects.",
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
/// Keep wires on delete decides what Delete does to the wires of a deleted symbol.
fn schematic(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::heading(ui, "Schematic", "How the schematic editor treats wires.");
    settings::section(ui, "Wiring", |ui| {
        settings::row_with_keywords(ui, "Auto-heal wires", &["smart routing", "cleanup", "detours", "loops", "overlaps"], |ui| {
            settings::checkbox(ui, "Enabled", "Auto-heal wires", &mut data.preferences.auto_heal_wires);
        });
        settings::hint(
            ui,
            "Simplifies overlapping routes, detours and loops while drawing or moving. Turn off to preserve their shape; use Heal for manual cleanup.",
        );
        settings::row_with_keywords(ui, "Keep wires on delete", &["symbols", "delete", "replace", "remove", "dangling", "pins"], |ui| {
            let response = settings::checkbox(ui, "Enabled", "Keep wires on delete", &mut data.preferences.keep_wires_on_delete);
            pcbcraft_chrome::automation::publish(ui, &response, "prefs:keep_wires_on_delete");
        });
        settings::hint(
            ui,
            "When you delete a symbol, wires attached to it stay and end where its pins were, ready for a replacement. Selected wires are still deleted.",
        );
    });
}

/// Combo box for one routing click modifier. Offers only the modifiers the platform can press
/// (`RouteClickModifier::picker_options`); the one the other picker uses is shown disabled. A current
/// value the platform cannot press (a macOS-only choice loaded from a synced preferences file)
/// stays listed, disabled, with a warning so it is never silently non-functional.
#[allow(clippy::too_many_arguments)]
fn route_modifier_picker(
    ui: &mut Ui,
    id_salt: &str,
    handle: &str,
    name: &str,
    current: RouteClickModifier,
    forbidden: RouteClickModifier,
    forbidden_note: &str,
    mac: bool,
) -> RouteClickModifier {
    let mut chosen = current;
    let combo = egui::ComboBox::from_id_salt(id_salt).selected_text(current.click_label(mac)).show_ui(ui, |ui| {
        for (option, available) in current.picker_options(mac) {
            let collides = option == forbidden;
            let text = if collides { format!("{} ({forbidden_note})", option.click_label(mac)) } else { option.click_label(mac) };
            ui.add_enabled_ui(available && !collides, |ui| {
                let response = ui.selectable_value(&mut chosen, option, text);
                pcbcraft_chrome::automation::publish(ui, &response, format!("{handle}:{}", option.key()));
            });
        }
    });
    pcbcraft_chrome::shell::keep_dropdown_above(ui, &combo.response);
    combo.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name));
    pcbcraft_chrome::automation::publish(ui, &combo.response, handle);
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
                    "preferences:routing:continue_past_contact_modifier",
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
        let toggle = data.keymap.display_or_empty(crate::keymap::BOARD_TOGGLE_LOOP_REMOVAL);
        settings::row_with_keywords(
            ui,
            "Automatic loop removal",
            &["routing", "shaping", "auto-clean", "cleanup", "loop", "loops", "remove", &toggle, "altium"],
            |ui| {
                let response = settings::checkbox(ui, "Enabled", "Automatic loop removal", &mut routing.auto_remove_loops);
                pcbcraft_chrome::automation::publish(ui, &response, "preferences:routing:auto_remove_loops");
            },
        );
        let mut hint = String::from(
            "Auto-clean up tracks removes the redundant old span when a track reconnects to the same net. Loops closed while off remain intact.",
        );
        if !toggle.is_empty() {
            hint.push_str(&format!(" Press {toggle} while routing or shaping to toggle it."));
        }
        settings::hint(ui, &hint);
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
                    "preferences:routing:remove_loops_modifier",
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
            "Whenever automatic loop removal is off (globally, via the routing toggle, or by per-net override), holding this modifier on a route-finishing click removes redundant loops. Ctrl (grid snap off), Shift (place next section), and the Continue past contact modifier are reserved.",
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
            "When enabled before placing a route, remembers the last route placed without loop removal until the next board edit or undo, so the shortcut removes its redundant loop as one separate undo step. Customize the key in Preferences → Shortcuts.",
        );
        let vias_enabled = routing.via_loop_removal_applicable(data.per_net_loop_removal);
        settings::row_with_keywords(ui, "Remove loops with vias", &["routing", "loop", "loops", "vias", "remove_vias"], |ui| {
            ui.add_enabled_ui(vias_enabled, |ui| {
                let response = settings::checkbox(ui, "Enabled", "Remove loops with vias", &mut routing.remove_loops_with_vias);
                pcbcraft_chrome::automation::publish(ui, &response, "preferences:routing:remove_loops_with_vias");
            });
        });
        settings::hint(
            ui,
            "Also removes redundant internal vias along a replaced loop span. Active whenever any loop-removal option above or a per-net Remove loops override is enabled.",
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

/// What Uniform paper shows around the page with the current theme and canvas colour.
fn uniform_hint(paper: pcbcraft_chrome::paper::Appearance) -> &'static str {
    if paper.surround == paper.canvas {
        "The page and the area around it both use the canvas color."
    } else {
        "The page uses the canvas color. This theme has its own color around the page; set a canvas color to use one color for both."
    }
}

/// Theme, scale, panel style, grid display, schematic paper/canvas colours and units.
/// The PCB style reflects effective visibility; choosing dots or lines restores a hidden grid.
fn appearance(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::heading(ui, "Appearance", "How PCBCraft looks.");
    let preferences = &mut *data.preferences;
    let choices = theme_picker::choices(&preferences.custom_themes, ui.ctx().system_theme() != Some(egui::Theme::Light));
    let count = format!("{} themes", choices.len());
    settings::counted_section(ui, "Theme", Some(&count), |ui| {
        let picked = settings::wide_row(
            ui,
            "Theme",
            &["dark", "light", "appearance", "palette", "color", "colour", "import", "contrast", "system", "filter"],
            |ui| theme_picker::show(ui, &choices, preferences.theme_id()),
        );
        match picked.flatten() {
            Some(theme_picker::Action::Choose(id)) => {
                if let Err(e) = preferences.select_theme(&id) {
                    log::warn!("preferences: {e}");
                }
            }
            Some(theme_picker::Action::Remove(id)) => {
                if let Err(e) = preferences.remove_theme(&id) {
                    log::warn!("preferences: {e}");
                }
            }
            Some(theme_picker::Action::Import) => data.import_theme = true,
            None => {}
        }
        settings::hint(
            ui,
            "Themes change the interface and the schematic colors. Stackup materials keep PCBCraft's own colors, following the theme's light or dark base.",
        );
    });
    let preferences = &mut *data.preferences;
    settings::section(ui, "Schematic canvas", |ui| {
        settings::row_with_keywords(ui, "Paper background", &["sheet", "shade", "uniform", "color", "colour"], |ui| {
            settings::segmented(
                ui,
                &mut preferences.schematic_paper_background,
                &[(PaperBackground::Uniform, "Uniform"), (PaperBackground::Shaded, "Shaded"), (PaperBackground::Custom, "Custom")],
            );
        });
        if preferences.schematic_paper_background == PaperBackground::Uniform {
            settings::hint(ui, uniform_hint(preferences.paper()));
        }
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
        settings::row_with_keywords(ui, "Interface scale", &["zoom", "size", "dpi"], |ui| {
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
        canvas_scheme_row(ui, data);
        let preferences = &mut *data.preferences;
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
        settings::row_with_keywords(ui, "Hatch previews", &["preview", "hatch", "placed", "routing", "drawing", "appearance"], |ui| {
            settings::checkbox(ui, "Enabled", "Hatch previews", &mut preferences.hatch_unconfirmed_previews).on_hover_text(
                "Placed geometry stays solid. The next click places the hatched preview. \
                 Hold Shift while routing to place only the first section and leave the dimmed sections for later.",
            );
        });
        settings::row_with_keywords(ui, "Units", &["mil", "mm", "millimetres", "millimeters", "metric", "imperial", "inch"], |ui| {
            settings::segmented(ui, &mut preferences.units, &[(Unit::Mil, "mil"), (Unit::Mm, "mm")]);
        });
        settings::hint(ui, "Coordinates and the grid show in this unit, and numbers typed without one use it. Stored geometry never changes.");
        canvas_scheme_colors(ui, data);
    });
    let preferences = &mut *data.preferences;
    settings::section(ui, "Language", |ui| {
        let options = i18n::language_options(preferences.language);
        let refs: Vec<(LanguageChoice, &str)> = options.iter().map(|(choice, label)| (*choice, label.as_str())).collect();
        settings::row_with_keywords(ui, "Language", &["language", "locale", "hebrew", "rtl", "עברית"], |ui| {
            settings::choice(ui, "Language", &mut preferences.language, &refs);
        });
        settings::hint(ui, "System follows your desktop or browser language.");
    });
    settings::section(ui, "Performance", |ui| {
        settings::row_with_keywords(ui, "Show frame rate", &["fps", "frame rate", "performance", "counter"], |ui| {
            let response = settings::checkbox(ui, "Enabled", "Show frame rate", &mut preferences.show_frame_rate);
            pcbcraft_chrome::automation::publish(ui, &response, "prefs:show_frame_rate");
        });
        settings::hint(ui, "Shows frames per second in the bottom-right corner.");
        settings::row_with_keywords(ui, "Frame rate details", &["fps", "frame rate", "performance", "counter"], |ui| {
            ui.add_enabled_ui(preferences.show_frame_rate, |ui| {
                let response = settings::checkbox(ui, "Enabled", "Frame rate details", &mut preferences.frame_rate_details);
                pcbcraft_chrome::automation::publish(ui, &response, "prefs:frame_rate_details");
            });
        });
        settings::hint(ui, "Adds a frame-time graph, histogram and renderer info. Click the frame rate readout to show or hide it.");
    });
}

/// Appearance › Canvas's "Color scheme" row: the PCB canvas colour scheme cards and the import
/// button. Choosing or removing a card changes the preferences at once; Import asks the app for
/// its file picker.
fn canvas_scheme_row(ui: &mut Ui, data: &mut PageData<'_>) {
    let dark = pcbcraft_chrome::theme::is_dark();
    let preferences = &mut *data.preferences;
    let keywords = ["pcb colors", "pcb colours", "scheme", "color", "colour", "canvas", "layer", "copper", "palette", "import", "board"];
    let picked = settings::wide_row(ui, "Color scheme", &keywords, |ui| {
        let choices = canvas_scheme_picker::choices(&preferences.custom_canvas_schemes, &preferences.followed_canvas_scheme(dark));
        canvas_scheme_picker::show(ui, &choices, preferences.canvas_scheme_id())
    });
    let result = match picked.flatten() {
        Some(canvas_scheme_picker::Action::Choose(id)) => preferences.select_canvas_scheme(&id),
        Some(canvas_scheme_picker::Action::Remove(id)) => preferences.remove_canvas_scheme(&id),
        Some(canvas_scheme_picker::Action::Import) => {
            data.scheme_file = Some(SchemeFile::Import);
            Ok(())
        }
        None => Ok(()),
    };
    if let Err(e) = result {
        log::warn!("preferences: {e}");
    }
    settings::hint(
        ui,
        "Colors for the PCB canvas, the footprint editor and board thumbnails. A color set on one board's layer wins over the scheme.",
    );
}

/// Appearance › Canvas's "PCB colors" group: saving the scheme in use under a name, export, and
/// the colours of a saved scheme. Built-in schemes are read-only; saving one makes an editable
/// copy. A save error is shown under the field until the next save.
fn canvas_scheme_colors(ui: &mut Ui, data: &mut PageData<'_>) {
    let dark = pcbcraft_chrome::theme::is_dark();
    let preferences = &mut *data.preferences;
    settings::subheading(ui, "PCB colors");
    let keywords = ["pcb colors", "pcb colours", "scheme", "save", "copy", "name", "export", "color", "colour"];
    settings::row_with_keywords(ui, "Save as", &keywords, |ui| {
        ui.horizontal(|ui| {
            let field = pcbcraft_chrome::controls::text(ui, data.scheme_name);
            pcbcraft_chrome::automation::publish(ui, &field, "preferences:canvas_scheme_name");
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let named = !data.scheme_name.trim().is_empty();
            if pcbcraft_chrome::controls::form_button(ui, named, "Save", "preferences:canvas_scheme_save").clicked() || enter && named {
                match preferences.save_canvas_scheme(data.scheme_name, dark) {
                    Ok(id) => {
                        data.saved_scheme = Some(id);
                        data.scheme_name.clear();
                        *data.scheme_error = None;
                    }
                    Err(e) => *data.scheme_error = Some(e),
                }
            }
            if pcbcraft_chrome::controls::form_button(ui, true, "Export…", "preferences:canvas_scheme_export").clicked() {
                data.scheme_file = Some(SchemeFile::Export);
            }
        });
    });
    if let Some(error) = data.scheme_error.as_deref() {
        ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
    }
    if !preferences.canvas_scheme_editable() {
        settings::hint(ui, "Save keeps a copy of the scheme in use under a new name, whose colors can then be changed. Export writes it to a file.");
        return;
    }
    let scheme = preferences.resolved_canvas_scheme(dark).into_owned();
    let mut changes = Vec::new();
    let mut edit = |ui: &mut Ui, key: String, label: &str, color: egui::Color32| {
        settings::row_with_keywords(ui, label, &["pcb colors", "scheme", "color", "colour", "layer"], |ui| {
            let [r, g, b, _] = color.to_array();
            let mut rgb = [r, g, b];
            if settings::named_color(ui, label, &mut rgb, &format!("preferences:canvas_color:{key}")).changed() {
                changes.push((key, egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])));
            }
        });
    };
    for item in canvas_scheme::ITEMS.iter().filter(|item| item.group == "Canvas") {
        edit(ui, item.key.to_owned(), item.label, (item.get)(&scheme));
    }
    for item in canvas_scheme::ITEMS.iter().filter(|item| item.group == "Copper") {
        edit(ui, item.key.to_owned(), item.label, (item.get)(&scheme));
    }
    for (index, color) in scheme.copper_inner.iter().enumerate() {
        edit(ui, format!("{}.{}", canvas_scheme::INNER_KEY, index + 1), &format!("Inner {} copper", index + 1), *color);
    }
    let inner = scheme.copper_inner.len();
    let more = inner < canvas_scheme::MAX_INNER;
    let add_inner = settings::row_with_keywords(ui, "More inner layers", &["pcb colors", "inner", "copper", "layer", "add"], |ui| {
        pcbcraft_chrome::controls::form_button(ui, more, "Add inner color", "preferences:canvas_scheme_add_inner").clicked() && more
    }) == Some(true);
    for item in canvas_scheme::ITEMS.iter().filter(|item| item.group != "Canvas" && item.group != "Copper") {
        edit(ui, item.key.to_owned(), item.label, (item.get)(&scheme));
    }
    settings::hint(ui, "Inner layers past the last inner color repeat the list from Inner 1.");
    if add_inner {
        // The new row starts as the colour that layer already shows, so nothing repaints.
        changes.push((format!("{}.{}", canvas_scheme::INNER_KEY, inner + 1), scheme.inner(inner)));
    }
    if !changes.is_empty()
        && let Err(e) = preferences.set_canvas_scheme_colors(&changes)
    {
        log::warn!("preferences: {e}");
    }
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

/// How the scroll wheel and pointer move around the schematic. The two-finger scroll row only
/// draws where `data.trackpad_detection_available` is true: a build or platform that cannot
/// tell a trackpad from a wheel must not offer a setting it can never honor.
fn navigation(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::heading(ui, "Navigation", "How the mouse and trackpad move around the canvas.");
    let trackpad_detection_available = data.trackpad_detection_available;
    let navigation = &mut data.preferences.navigation;
    settings::section(ui, "Wheel and trackpad", |ui| {
        settings::row(ui, "Scrolling", |ui| {
            settings::segmented(ui, &mut navigation.scroll, &[(ScrollAction::Zoom, "Zooms"), (ScrollAction::Pan, "Pans")]);
        });
        if trackpad_detection_available {
            settings::row_with_keywords(ui, "Two-finger scroll pans", &["trackpad", "touchpad", "two-finger", "scroll", "pan"], |ui| {
                let response = settings::checkbox(ui, "Enabled", "Two-finger scroll pans", &mut navigation.trackpad_pan);
                pcbcraft_chrome::automation::publish(ui, &response, "prefs:trackpad_pan");
            });
            settings::hint(
                ui,
                "A trackpad scroll pans and a pinch zooms. Hold Ctrl (Cmd on macOS) and scroll to zoom. Off: a trackpad follows Scrolling.",
            );
        }
        if navigation.scroll == ScrollAction::Pan {
            settings::hint(ui, "Hold Ctrl and scroll to zoom.");
        }
        settings::row_with_keywords(ui, "Horizontal pan", &["pan", "reverse", "invert", "direction", "trackpad", "scroll"], |ui| {
            let response = settings::checkbox(ui, "Reversed", "Reverse horizontal pan direction", &mut navigation.pan_reverse_x);
            pcbcraft_chrome::automation::publish(ui, &response, "prefs:pan_reverse_x");
        });
        settings::row_with_keywords(ui, "Vertical pan", &["pan", "reverse", "invert", "direction", "trackpad", "scroll"], |ui| {
            let response = settings::checkbox(ui, "Reversed", "Reverse vertical pan direction", &mut navigation.pan_reverse_y);
            pcbcraft_chrome::automation::publish(ui, &response, "prefs:pan_reverse_y");
        });
        settings::hint(ui, "Applies to scrolling that pans. On macOS the system's natural scrolling setting is applied first.");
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
                "Drag down to zoom in and up to zoom out. The wheel still follows Wheel and trackpad."
            } else {
                "Drag up to zoom in and down to zoom out. The wheel still follows Wheel and trackpad."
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
    settings::heading(ui, "AI", "The Assistant and the agents it can use.");
    data.request = data.assistant.settings_page(ui);
}

/// Mouse-wheel, trackpad and pointer gesture hints derived from the current navigation
/// preferences, shown in the View section of Preferences → Shortcuts. The two-finger scroll and
/// pinch entries only appear where `trackpad_detection_available` is true, the same capability
/// `fn navigation` gates the setting's row on.
pub(crate) fn navigation_shortcut_rows(
    ctx: &egui::Context,
    navigation: Navigation,
    trackpad_detection_available: bool,
) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let wheel_pans = navigation.scroll == ScrollAction::Pan;
    let trackpad = trackpad_detection_available && navigation.trackpad_pan;
    let mut pan_keys: Vec<&str> = Vec::new();
    if wheel_pans {
        pan_keys.push("mouse wheel");
    }
    if !navigation.middle_drag_zoom {
        pan_keys.push("middle-button drag");
    }
    if navigation.right_drag_pan {
        pan_keys.push("right-button drag");
    }
    if trackpad {
        pan_keys.push("two-finger scroll");
    }
    let zoom_wheel = if wheel_pans {
        let command = if ctx.os() == egui::os::OperatingSystem::Mac { "Cmd" } else { "Ctrl" };
        format!("{command}+mouse wheel")
    } else {
        "Mouse wheel".to_owned()
    };
    let mut zoom_keys = if navigation.middle_drag_zoom { format!("{zoom_wheel} or middle-button drag") } else { zoom_wheel };
    // A pinch zooms whether or not a two-finger scroll pans, so it follows detection alone.
    if trackpad_detection_available {
        zoom_keys = format!("{zoom_keys} or pinch");
    }
    rows.push(("Zoom", zoom_keys));
    if !pan_keys.is_empty() {
        rows.push(("Pan", pan_keys.join(" or ")));
    }
    rows
}

/// Read-only modal, gesture, and navigation rows shown alongside the keymap-driven entries in
/// Preferences → Shortcuts so discoverability matches the pre-keymap Shortcuts page.
pub(crate) fn supplementary_shortcut_rows(
    ctx: &egui::Context,
    navigation: Navigation,
    routing: RoutingPreferences,
    keymap: &crate::keymap::Keymap,
    section: &str,
    trackpad_detection_available: bool,
) -> Vec<(&'static str, String)> {
    match section {
        "View" => {
            let mut rows = navigation_shortcut_rows(ctx, navigation, trackpad_detection_available);
            rows.push(("Back from Home", "Esc".to_owned()));
            rows
        }
        "Schematic" => vec![("Cancel the current tool", "Esc".to_owned()), ("Zoom in", "+".to_owned()), ("Zoom out", "-".to_owned())],
        "Board" => {
            let via_layers = match (keymap.display_for(crate::keymap::BOARD_FRONT_LAYER), keymap.display_for(crate::keymap::BOARD_BACK_LAYER)) {
                (Some(front), Some(back)) => format!("{front} / {back}"),
                (Some(front), None) => front,
                (None, Some(back)) => back,
                (None, None) => "Unassigned".to_owned(),
            };
            let mac = ctx.os() == egui::os::OperatingSystem::Mac;
            let finish = if routing.auto_finish_on_contact { "Click a same-net contact, double-click or Enter" } else { "Double-click or Enter" };
            let mut rows = vec![
                ("Delete selected items", "Del or Backspace".to_owned()),
                ("Cancel placement", "Esc or right click".to_owned()),
                ("Bypass the routing grid", "Hold Ctrl".to_owned()),
                ("Cycle overlapping items under the pointer", "Shift+Space".to_owned()),
                ("Nudge selection one grid step", "Arrows or Ctrl+Arrows".to_owned()),
                ("Nudge selection ten grid steps", "Shift+Arrows or Ctrl+Shift+Arrows".to_owned()),
                ("Nudge selection one tenth of a grid step", "Alt+Arrows".to_owned()),
                ("Flip track posture", "/".to_owned()),
                ("Place next section", "Shift+Click".to_owned()),
                ("Place via and switch layer while routing", "V".to_owned()),
                ("Via to front or back copper while routing", via_layers),
                ("Finish track", finish.to_owned()),
                ("Continue routing past same-net contact", routing.continue_past_contact_modifier.click_label(mac)),
                ("Remove last track vertex", "Backspace".to_owned()),
            ];
            if routing.modifier_loop_removal {
                rows.push(("Remove loops when finishing", routing.remove_loops_modifier.click_label(mac)));
            }
            rows
        }
        _ => Vec::new(),
    }
}

pub(crate) const BROWSER_SHORTCUT_HELP: &str = "In a browser, use L then Scope → Global, Analyze → Measure, and Capture → Modify → Find and Replace… instead. \
     The address bar, browser tools and AltGr text input can take those shortcuts.";

/// Read-only default bindings per platform, so the browser column never offers a chord the
/// page cannot receive.
fn platform_defaults(ui: &mut Ui) {
    ui.collapsing("Platform defaults and limits", |ui| {
        ui.label("Windows and Linux use Ctrl. macOS uses Cmd. Browsers accept Ctrl or Cmd when the page receives the key.");
        ui.label(BROWSER_SHORTCUT_HELP);
        ui.label("AltGr types characters such as @, € and ł. Layouts, system shortcuts and browser extensions can change delivery.");
        ui.label("These are simulated defaults, not hardware results. Library Editors means Symbol and Footprint; courtyard is Footprint only.");
        let defaults = crate::keymap::Keymap::default();
        for spec in crate::keymap::SHORTCUTS.iter().filter(|spec| !spec.defaults.is_empty()) {
            let desktop = defaults.labels(spec.id, false, false).collect::<Vec<_>>().join(" / ");
            let mac = defaults.labels(spec.id, true, false).collect::<Vec<_>>().join(" / ");
            let browser = if defaults.labels(spec.id, false, true).next().is_none() {
                "unavailable"
            } else if spec.id == crate::keymap::FILE_SAVE {
                "library export only"
            } else {
                "same keys"
            };
            ui.label(format!("{} · {} — Windows/Linux: {desktop}; Mac: {mac}; browser: {browser}", spec.section, spec.label));
        }
    });
}

/// Stop recording when the visible page leaves global search. Probes only count matches;
/// they must not clear the local filter or interrupt a recording.
fn shortcuts_page(ui: &mut Ui, data: &mut PageData<'_>) {
    let searching = settings::is_searching(ui);
    if !settings::is_probing(ui) {
        data.shortcuts_shown = true;
        if data.was_searching && !searching {
            data.was_searching = false;
            if data.keymap.capturing() {
                ui.ctx().request_repaint();
            }
            data.keymap.stop_capture();
        }
    }
    let query = settings::search_query(ui);
    if !searching {
        settings::heading(ui, "Shortcuts", "Click a shortcut to rebind it. Esc cancels recording.");
        platform_defaults(ui);
    }
    let mut matched = data.keymap.page(ui, searching, &query);
    // Fixed keys follow the local filter too; global search filters them through the rows.
    let filter = if searching { String::new() } else { data.keymap.local_filter() };
    let shortcut = &mut data.preferences.routing.post_placement_shortcut;
    if "board routing".contains(&filter)
        || crate::POST_PLACEMENT_SHORTCUT_ACTION.to_lowercase().contains(&filter)
        || shortcut.format(ui.ctx()).to_lowercase().contains(&filter)
    {
        matched = true;
        settings::section(ui, "Board routing", |ui| post_placement_shortcut_row(ui, shortcut, data.keymap));
    }
    for &section in crate::keymap::SECTIONS {
        let mut extra = supplementary_shortcut_rows(
            ui.ctx(),
            data.preferences.navigation,
            data.preferences.routing,
            data.keymap,
            section,
            data.trackpad_detection_available,
        );
        if !filter.is_empty() && !section.to_lowercase().contains(&filter) {
            extra.retain(|(action, keys)| action.to_lowercase().contains(&filter) || keys.to_lowercase().contains(&filter));
        }
        if extra.is_empty() {
            continue;
        }
        matched = true;
        settings::section(ui, &format!("{section} (fixed keys)"), |ui| {
            for (action, keys) in &extra {
                settings::row_with_keywords(ui, action, &[keys.as_str()], |ui| {
                    settings::key_chip(ui, keys);
                });
            }
        });
    }
    if !searching && !matched {
        ui.label("No matching shortcuts");
    }
}

/// The editable "Remove loops from last route" row of the Board shortcuts: its chord is a
/// personal routing preference, warned about when a board or global shortcut already holds it.
fn post_placement_shortcut_row(ui: &mut Ui, shortcut: &mut CustomShortcut, keymap: &crate::keymap::Keymap) {
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    let formatted = shortcut.format(ui.ctx());
    let action = crate::POST_PLACEMENT_SHORTCUT_ACTION;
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
                            let response = ui.selectable_value(&mut shortcut.key, key, key.name());
                            pcbcraft_chrome::automation::publish(
                                ui,
                                &response,
                                format!("preferences:shortcuts:remove_loops_key:{}", key.name().to_ascii_lowercase()),
                            );
                        }
                    });
                pcbcraft_chrome::shell::keep_dropdown_above(ui, &key_combo.response);
                key_combo.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Post-placement shortcut key"));
                pcbcraft_chrome::automation::publish(ui, &key_combo.response, "preferences:shortcuts:remove_loops_key");
                let reset = pcbcraft_chrome::controls::small_button(ui, "Reset");
                pcbcraft_chrome::automation::publish(ui, &reset, "preferences:shortcuts:remove_loops_reset");
                if reset.clicked() {
                    *shortcut = CustomShortcut::default();
                }
            });
            if let Some(warning) = shortcut.conflict_warning(keymap) {
                ui.label(pcbcraft_chrome::shell::error(warning));
            }
        });
    });
}

/// Personal discovery controls apply only after the shared Preferences footer confirms them.
fn library_page(ui: &mut Ui, data: &mut PageData<'_>) {
    settings::heading(ui, "Libraries", "Which parts the parts catalog offers for placement.");
    data.libraries.show(ui);
}

#[cfg(test)]
mod tests {
    #[test]
    fn browser_measure_help_names_the_analyze_tab() {
        // Board ribbon index 2 dispatches to board_analyze_tab.
        let path = format!("{} → Measure", crate::BOARD_RIBBON_TABS[2]);
        assert!(super::BROWSER_SHORTCUT_HELP.contains(&path));
    }

    /// Showing a grid from outside the window keeps it showing after Cancel, even when the
    /// window had already chosen the style the grid now shows in.
    #[test]
    fn cancel_keeps_a_grid_shown_outside_the_window() {
        let mut kept = Preferences::default();
        assert!(!kept.grid_visible(true));
        let mut seen = kept.clone();
        seen.board_grid_style = grid::Style::Dots;
        seen.set_grid_visible(true, false);
        let mut now = seen.clone();
        now.set_grid_visible(true, true);
        adopt_outside_changes(&mut kept, &seen, &now);
        assert!(kept.grid_visible(true));
    }

    /// A window another dialog replaced cancels its draft but keeps a setting changed outside it
    /// after it last drew.
    #[test]
    fn a_replaced_window_keeps_an_outside_change_made_after_it_drew() {
        let kept = Preferences::default();
        let mut seen = kept.clone();
        seen.theme = ThemeChoice::Light;
        let mut now = seen.clone();
        now.units = kept.units.toggled();
        cancel_replaced(kept.clone(), &seen, &mut now);
        assert_eq!(now.theme, kept.theme);
        assert_eq!(now.units, kept.units.toggled());
    }

    /// Cancel keeps a setting changed outside the window but not a window edit beside it in the
    /// same group.
    #[test]
    fn cancel_adopts_only_the_setting_changed_outside_the_window() {
        let mut kept = Preferences::default();
        let mut seen = kept.clone();
        seen.navigation.reverse_zoom = !kept.navigation.reverse_zoom;
        let mut now = seen.clone();
        now.navigation.zoom_speed_percent += 10;
        adopt_outside_changes(&mut kept, &seen, &now);
        assert_eq!(kept.navigation.zoom_speed_percent, now.navigation.zoom_speed_percent);
        assert_eq!(kept.navigation.reverse_zoom, Preferences::default().navigation.reverse_zoom);
    }

    /// A pan reversal or a trackpad-pan change outside the window survives Cancel, while a
    /// window edit to zoom speed beside it in the same Navigation group still goes back. The
    /// merge itself has no per-field code to exercise field by field; this only guards that
    /// `trackpad_pan` rides along with the rest of the serialized preferences.
    #[test]
    fn cancel_adopts_a_pan_reversal_changed_outside_the_window() {
        let mut kept = Preferences::default();
        let mut seen = kept.clone();
        seen.navigation.zoom_speed_percent += 10;
        let mut now = seen.clone();
        now.navigation.pan_reverse_x = !kept.navigation.pan_reverse_x;
        now.navigation.trackpad_pan = !kept.navigation.trackpad_pan;
        adopt_outside_changes(&mut kept, &seen, &now);
        assert_eq!(kept.navigation.pan_reverse_x, now.navigation.pan_reverse_x);
        assert_eq!(kept.navigation.trackpad_pan, now.navigation.trackpad_pan);
        assert_eq!(kept.navigation.zoom_speed_percent, Preferences::default().navigation.zoom_speed_percent);
    }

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
            kicad_step_directory: "/models".into(),
            kicad_more_model_directories: vec!["/parts".into()],
            theme: ThemeChoice::Light,
            theme_file: None,
            custom_themes: Vec::new(),
            canvas_scheme: Some("bench".into()),
            custom_canvas_schemes: vec![canvas_scheme::find("realistic", &[]).unwrap().renamed("Bench").unwrap()],
            language: LanguageChoice::Hebrew,
            scale_percent: 110,
            navigation: Navigation {
                scroll: ScrollAction::Pan,
                reverse_zoom: true,
                zoom_speed_percent: 150,
                zoom_around: ZoomAround::Center,
                middle_drag_zoom: true,
                right_drag_pan: true,
                pan_reverse_x: true,
                pan_reverse_y: true,
                trackpad_pan: false,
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
            hatch_unconfirmed_previews: true,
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
            keep_wires_on_delete: true,
            selection_follow: SelectionFollow::SecondaryFollowsPrimary,
            units: Unit::Mm,
            comment_author: "Ada".into(),
            panel_style: PanelStyle::Compact,
            panel_placement: PanelPlacement::FocusedPane,
            autosave_minutes: 10,
            save_to_project_minutes: 1,
            #[cfg(not(target_arch = "wasm32"))]
            check_updates_automatically: false,
            #[cfg(not(target_arch = "wasm32"))]
            offer_appimage_menu_entry: false,
            show_frame_rate: true,
            frame_rate_details: true,
            open_manufacturing_after_export: false,
        };
        for style in [grid::Style::Off, grid::Style::Dots, grid::Style::Lines] {
            let preferences = Preferences { board_grid_style: style, ..preferences.clone() };
            assert_eq!(Preferences::parse(&preferences.to_text()), preferences);
        }
        assert_eq!(Preferences::parse("{}").panel_placement, PanelPlacement::FocusedPane);
        assert!(!Preferences::default().hatch_unconfirmed_previews);
        assert!(!Preferences::parse("{}").hatch_unconfirmed_previews);
        assert!(Preferences::parse(r#"{"hatch_unconfirmed_previews":true}"#).hatch_unconfirmed_previews);
        // Settings saved before the keep-wires choice get its default, and a saved Off stays Off.
        assert!(Preferences::default().keep_wires_on_delete && Preferences::parse("{}").keep_wires_on_delete);
        let removing = Preferences { keep_wires_on_delete: false, ..Preferences::default() };
        assert_eq!(Preferences::parse(&removing.to_text()), removing);
        #[cfg(not(target_arch = "wasm32"))]
        assert!(Preferences::parse("{}").check_updates_automatically);
        // Settings saved before the AppImage menu offer still offer it once.
        #[cfg(not(target_arch = "wasm32"))]
        assert!(Preferences::parse("{}").offer_appimage_menu_entry);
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
        let faded = Preferences { grid_opacity_percent: 35, board_grid_style: grid::Style::Lines, schematic_grid_visible: false, ..defaults.clone() };
        assert_eq!(faded.definition_grid(), (35, grid::Style::Dots));
        assert_eq!(Preferences { grid_opacity_percent: 0, ..defaults.clone() }.definition_grid().0, 0);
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
            ..defaults.clone()
        };
        let custom = Preferences::parse(&custom.to_text());
        for dark in [true, false] {
            pcbcraft_chrome::theme::apply(&ctx, dark);
            let t = pcbcraft_chrome::Tokens::get();
            assert_eq!(defaults.paper(), pcbcraft_chrome::paper::Appearance { canvas: t.canvas, surround: t.backdrop, paper: None });
            let rgb = |rgb: [u8; 3]| egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            assert_eq!(custom.paper().canvas, rgb(if dark { [25, 30, 40] } else { [240, 242, 245] }));
            assert_eq!(custom.paper().fill(), rgb(if dark { [35, 45, 55] } else { [250, 245, 230] }));
            let follow = Preferences {
                schematic_canvas_color_light: None,
                schematic_canvas_color_dark: None,
                schematic_paper_color_light: None,
                schematic_paper_color_dark: None,
                ..custom.clone()
            };
            assert_eq!(follow.paper().canvas, t.canvas);
            assert_eq!(follow.paper().fill(), t.schematic_paper);
            assert_eq!(Preferences { schematic_paper_background: PaperBackground::Uniform, ..custom.clone() }.paper().fill(), custom.paper().canvas);
        }
    }

    /// The Uniform hint says when the theme colours the area around the page differently, and a
    /// canvas colour override brings both back to one colour.
    #[test]
    fn uniform_hint_follows_the_surround() {
        let ctx = egui::Context::default();
        pcbcraft_chrome::theme::apply(&ctx, false);
        let mut preferences = Preferences::default();
        assert!(uniform_hint(preferences.paper()).contains("both use the canvas color"));
        pcbcraft_chrome::theme::install_themes();
        preferences.select_theme("solidcraft-95").unwrap();
        pcbcraft_chrome::theme::apply_theme(&ctx, false, preferences.active_theme_file());
        assert!(uniform_hint(preferences.paper()).contains("its own color around the page"));
        preferences.schematic_canvas_color_light = Some([240, 242, 245]);
        assert!(uniform_hint(preferences.paper()).contains("both use the canvas color"));
        pcbcraft_chrome::theme::apply(&ctx, true);
    }

    /// Switch the actual chrome theme without rendering a window or changing the project.
    /// Neither print style may inherit view inks; the same style produces identical PDF bytes.
    #[test]
    fn schematic_pdf_print_ink_is_independent_of_app_theme() {
        use pcbcraft_engine::{
            Session,
            schematic_pdf::{PrintStyle, export_project_with_style},
        };
        use serde_json::json;

        let ctx = egui::Context::default();
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let sheet = session.project().unwrap().sheet_target().id();
        let rev = session.revision();
        session
            .apply(
                "schematic.place_net_label",
                &json!({"sheet": sheet, "style": "global", "name": "PRINT_INK", "x_nm": 25_400_000, "y_nm": 25_400_000, "expected_revision": rev}),
            )
            .unwrap();
        let project = session.project().unwrap();
        let export = |theme| {
            let prefs = Preferences { theme, ..Preferences::default() };
            pcbcraft_chrome::theme::apply(&ctx, prefs.is_dark(None));
            assert_eq!(ctx.global_style().visuals.dark_mode, theme == ThemeChoice::Dark);
            [PrintStyle::Monochrome, PrintStyle::Color].map(|style| export_project_with_style(project, style).unwrap())
        };
        let dark = export(ThemeChoice::Dark);
        let light = export(ThemeChoice::Light);
        assert_ne!(dark[0], dark[1]);
        assert_eq!(dark, light);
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

    // Settings saved before pan reversal existed keep today's unreversed panning direction.
    #[test]
    fn navigation_saved_before_pan_reversal_keeps_today_s_direction() {
        let older = Preferences::parse(r#"{"navigation":{"scroll":"Pan","reverse_zoom":true}}"#).navigation;
        assert_eq!((older.scroll, older.reverse_zoom), (ScrollAction::Pan, true));
        assert!(!older.pan_reverse_x && !older.pan_reverse_y);
        assert!(older.trackpad_pan);
        assert_eq!(Navigation::default().pan_signs(), egui::vec2(1.0, 1.0));
    }

    /// Every row label on the Navigation page fits `settings::row_with_keywords`'s fixed label
    /// column at the default label font, so a future long label fails here instead of silently
    /// truncating with an ellipsis.
    #[test]
    fn navigation_row_labels_fit_the_settings_label_column() {
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let labels = [
            "Scrolling",
            "Two-finger scroll pans",
            "Horizontal pan",
            "Vertical pan",
            "Zoom direction",
            "Zoom speed",
            "Zoom around",
            "Middle-button drag",
            "Right-button drag",
        ];
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let t = pcbcraft_chrome::Tokens::get();
            let column = t.form_label_width * 2.0 + t.space_8;
            for label in labels {
                let width = ui.painter().layout_no_wrap(label.into(), egui::FontId::proportional(t.font_label), t.text).size().x;
                assert!(width <= column, "{label:?} is {width} wide, wider than the {column}-wide label column");
            }
        });
        output.textures_delta.clear();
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

    /// A small light-based theme file, as a person might write one.
    const BENCH: &str = r##"{"format":"solidcraft-theme/1","name":"Bench","base":"light","colors":{"panel":"#f4efe2","accent":"#8a4b12"}}"##;

    /// Older files that saved only System, Dark or Light load as before; a saved theme ID and
    /// imported files come back; an ID no longer offered falls back to its saved base.
    #[test]
    fn theme_ids_and_imported_themes_survive_a_round_trip_and_older_files_still_load() {
        pcbcraft_chrome::theme::install_themes();
        for (saved, theme) in [("System", ThemeChoice::System), ("Dark", ThemeChoice::Dark), ("Light", ThemeChoice::Light)] {
            let older = Preferences::parse(&format!("{{\"theme\":\"{saved}\",\"scale_percent\":125}}"));
            assert_eq!((older.theme, older.theme_file.as_deref(), older.scale_percent), (theme, None, 125), "{saved}");
            assert!(older.custom_themes.is_empty());
        }
        let mut preferences = Preferences::default();
        preferences.select_theme("gruvbox-light").unwrap();
        assert_eq!((preferences.theme, preferences.theme_id()), (ThemeChoice::Light, "gruvbox-light"));
        // Older builds read the base from `theme` and ignore the new fields.
        let text = preferences.to_text();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!((value["theme"].as_str(), value["theme_file"].as_str()), (Some("Light"), Some("gruvbox-light")));
        assert_eq!(Preferences::parse(&text), preferences);

        assert_eq!(preferences.import_theme(BENCH), Ok("bench".into()));
        let text = preferences.to_text();
        let back = Preferences::parse(&text);
        assert_eq!(back, preferences);
        assert_eq!((back.theme_id(), back.custom_themes.len()), ("bench", 1));
        assert!(back.active_theme_file().is_some_and(|file| !file.base.is_dark()));

        // A removed or unknown ID keeps its base; System never uses a theme file.
        let gone = Preferences::parse(r#"{"theme":"Light","theme_file":"retired-theme"}"#);
        assert_eq!((gone.theme, gone.theme_file.as_deref(), gone.theme_id()), (ThemeChoice::Light, None, "light"));
        let system = Preferences::parse(r#"{"theme":"System","theme_file":"nord"}"#);
        assert_eq!((system.theme_file.as_deref(), system.theme_id()), (None, "system"));
        // A saved imported theme that no longer reads is left out, not every setting with it.
        let damaged = Preferences::parse(
            r#"{"scale_percent":150,"custom_themes":[{"format":"solidcraft-theme/1"},{"format":"solidcraft-theme/1","name":"Ok","base":"dark"}]}"#,
        );
        assert_eq!((damaged.scale_percent, damaged.custom_themes.len()), (150, 1));
    }

    /// Imports go through the toolkit's checks: a malformed file changes nothing. Removing the
    /// theme in use leaves its base.
    #[test]
    fn importing_a_theme_file_uses_it_and_refuses_malformed_ones() {
        pcbcraft_chrome::theme::install_themes();
        let mut preferences = Preferences::default();
        for bad in ["not json", r#"{"format":"solidcraft-theme/1"}"#, r#"{"format":"other","name":"X"}"#] {
            assert!(preferences.import_theme(bad).is_err(), "{bad}");
        }
        assert_eq!(preferences, Preferences::default());
        assert!(preferences.import_theme(&" ".repeat(pcbcraft_chrome::theme::theme_files::MAX_BYTES + 1)).is_err());
        assert_eq!(preferences.import_theme(BENCH), Ok("bench".into()));
        assert!(!preferences.is_dark(Some(egui::Theme::Dark)), "the file's light base wins over Dark");
        // Importing it again replaces it; a name taken by a built-in theme gets its own ID.
        assert_eq!(preferences.import_theme(BENCH), Ok("bench".into()));
        assert_eq!(preferences.import_theme(r#"{"format":"solidcraft-theme/1","name":"Nord","base":"dark"}"#), Ok("custom-nord".into()));
        assert_eq!(preferences.custom_themes.len(), 2);
        preferences.remove_theme("custom-nord").unwrap();
        assert_eq!((preferences.theme, preferences.theme_id()), (ThemeChoice::Dark, "dark"));
        assert!(preferences.remove_theme("nord").is_err(), "built-in themes cannot be removed");
        assert!(preferences.select_theme("no-such-theme").is_err());
    }

    /// Removing the imported theme in use hands over to that file's base, even when a Cancel
    /// left `theme` naming the other base; removing one not in use leaves the theme alone.
    #[test]
    fn removing_the_theme_in_use_keeps_its_files_base() {
        pcbcraft_chrome::theme::install_themes();
        let dark_bench = r##"{"format":"solidcraft-theme/1","name":"Bench","base":"dark","colors":{"panel":"#202020"}}"##;
        let mut preferences = Preferences::default();
        preferences.import_theme(BENCH).unwrap();
        let kept = preferences.clone();
        // A dark-based file replaces Bench, then Cancel keeps the file, and the saved base
        // follows it, so the fallback for an unavailable ID or an older build is dark too.
        preferences.import_theme(dark_bench).unwrap();
        cancel(&kept, &mut preferences);
        assert_eq!((preferences.theme, preferences.theme_id()), (ThemeChoice::Dark, "bench"));
        assert!(preferences.is_dark(None), "the replacement's dark base is in use");
        preferences.remove_theme("bench").unwrap();
        assert_eq!(preferences.theme_id(), "dark");

        let other = r##"{"format":"solidcraft-theme/1","name":"Other","base":"light"}"##;
        let mut preferences = Preferences { theme: ThemeChoice::System, ..Preferences::default() };
        assert_eq!(preferences.keep_theme(other), Ok("other".into()));
        assert_eq!(preferences.theme_id(), "system", "keeping a file does not use it");
        preferences.remove_theme("other").unwrap();
        assert_eq!((preferences.theme, preferences.custom_themes.len()), (ThemeChoice::System, 0));
    }

    /// Removing the theme in use and then cancelling leaves it removed: the restored ID is
    /// cleared, so a late file with that ID is kept without being used, and its base stays.
    #[test]
    fn cancel_after_removing_the_theme_in_use_keeps_it_unused() {
        pcbcraft_chrome::theme::install_themes();
        let mut preferences = Preferences::default();
        preferences.import_theme(BENCH).unwrap();
        let kept = preferences.clone();
        preferences.remove_theme("bench").unwrap();
        cancel(&kept, &mut preferences);
        assert_eq!((preferences.theme_file.as_deref(), preferences.theme_id()), (None, "light"));
        assert_eq!(preferences.keep_theme(BENCH), Ok("bench".into()));
        assert_eq!(preferences.theme_id(), "light", "a late file does not bring the removed theme back");
        assert_eq!(preferences.custom_themes.len(), 1);
    }

    /// Keeping a file never changes the theme in use: one that would replace it is refused and
    /// leaves the stored file as it was, while one not in use is replaced.
    #[test]
    fn keeping_a_file_never_replaces_the_theme_in_use() {
        pcbcraft_chrome::theme::install_themes();
        let dark_bench = r##"{"format":"solidcraft-theme/1","name":"Bench","base":"dark","colors":{"panel":"#202020"}}"##;
        let mut preferences = Preferences::default();
        preferences.import_theme(BENCH).unwrap();
        let before = preferences.clone();
        assert!(preferences.keep_theme(dark_bench).is_err());
        assert_eq!(preferences, before, "the theme in use and its file are unchanged");
        assert!(!preferences.is_dark(None));

        preferences.select_theme("dark").unwrap();
        assert_eq!(preferences.keep_theme(dark_bench), Ok("bench".into()));
        assert_eq!((preferences.theme_id(), preferences.custom_themes.len()), ("dark", 1));
        assert!(preferences.custom_themes[0].base.is_dark(), "a theme not in use is replaced");
    }

    /// A late file while another Preferences window previews a different theme cannot replace
    /// the theme that window's Cancel puts back, so Cancel restores the confirmed colours.
    #[test]
    fn keeping_a_file_never_replaces_the_confirmed_theme() {
        pcbcraft_chrome::theme::install_themes();
        let dark_bench = r##"{"format":"solidcraft-theme/1","name":"Bench","base":"dark","colors":{"panel":"#202020"}}"##;
        let mut preferences = Preferences::default();
        preferences.import_theme(BENCH).unwrap();
        let window = PreferencesWindow::new(preferences.clone(), &Default::default());
        preferences.select_theme("dark").unwrap();
        let before = preferences.clone();
        assert!(preferences.keep_theme_besides(dark_bench, window.kept_theme()).is_err());
        assert_eq!(preferences, before, "the confirmed theme's file is unchanged");
        cancel(&window.kept, &mut preferences);
        assert_eq!(preferences.theme_id(), "bench");
        assert!(!preferences.is_dark(None), "Cancel restores the confirmed light Bench");
        let other = r##"{"format":"solidcraft-theme/1","name":"Other","base":"light"}"##;
        assert_eq!(preferences.keep_theme_besides(other, Some("bench")), Ok("other".into()));
    }

    /// Choosing a theme changes the interface palette at once. Cancel puts the previous choice
    /// back, Apply keeps the new one, and an imported file stays imported either way.
    #[test]
    fn theme_choices_follow_cancel_and_apply() {
        pcbcraft_chrome::theme::install_themes();
        let ctx = egui::Context::default();
        let apply = |preferences: &Preferences| {
            let dark = preferences.is_dark(None);
            pcbcraft_chrome::theme::apply_theme(&ctx, dark, preferences.active_theme_file());
            pcbcraft_chrome::Tokens::get()
        };
        let mut preferences = Preferences::default();
        let plain = apply(&preferences);
        assert_eq!(plain, pcbcraft_chrome::Tokens::dark());
        let mut window = PreferencesWindow::new(preferences.clone(), &Default::default());
        preferences.select_theme("nord").unwrap();
        let nord = apply(&preferences);
        assert_ne!(nord.panel, plain.panel, "the chrome follows the theme");
        assert_ne!(nord.canvas, plain.canvas, "the schematic canvas follows the theme");
        // As the frame does: Follow takes the scheme matching the theme.
        pcbcraft_chrome::canvas_scheme::apply(Some(&preferences.resolved_canvas_scheme(true)));
        assert_eq!(pcbcraft_chrome::canvas_scheme::active().id, "nord", "Nord gets its own board canvas");
        preferences.import_theme(BENCH).unwrap();
        cancel(&window.kept, &mut preferences);
        assert_eq!((preferences.theme_id(), preferences.custom_themes.len()), ("dark", 1));
        assert_eq!(apply(&preferences), plain);
        preferences.select_theme("bench").unwrap();
        window.kept = preferences.clone();
        cancel(&window.kept, &mut preferences);
        assert_eq!(preferences.theme_id(), "bench", "Cancel after Apply keeps the applied theme");
        let bench = apply(&preferences);
        assert_eq!(bench.panel, egui::Color32::from_rgb(0xf4, 0xef, 0xe2));
        assert_ne!(bench.canvas, bench.backdrop, "the schematic draws on an opaque sheet apart from the theme's backdrop");
        pcbcraft_chrome::theme::apply(&ctx, true);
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
            kicad_step_directory: String::new(),
            kicad_more_model_directories: Vec::new(),
            theme: ThemeChoice::Light,
            theme_file: None,
            custom_themes: Vec::new(),
            canvas_scheme: None,
            custom_canvas_schemes: Vec::new(),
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
            hatch_unconfirmed_previews: true,
            schematic_grid_nm: 10 * grid::NM_PER_MIL,
            board_grid_nm: 25 * grid::NM_PER_MIL,
            schematic_grid_snap: true,
            board_grid_snap: true,
            auto_heal_wires: false,
            routing: custom_routing,
            keep_wires_on_delete: true,
            selection_follow: SelectionFollow::Both,
            units: Unit::Mm,
            comment_author: "Ada".into(),
            panel_style: PanelStyle::Compact,
            panel_placement: PanelPlacement::FocusedPane,
            autosave_minutes: 10,
            save_to_project_minutes: 10,
            #[cfg(not(target_arch = "wasm32"))]
            check_updates_automatically: false,
            #[cfg(not(target_arch = "wasm32"))]
            offer_appimage_menu_entry: false,
            show_frame_rate: true,
            frame_rate_details: true,
            open_manufacturing_after_export: false,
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
                // The name on comments is typed beside them, not on a page.
                comment_author: "Ada".into(),
                auto_heal_wires: false,
                routing: custom_routing,
                keep_wires_on_delete: true,
                autosave_minutes: expected_autosave,
                save_to_project_minutes: expected_save_to_project,
                open_manufacturing_after_export: false,
                // No page reset brings back a declined AppImage menu offer.
                #[cfg(not(target_arch = "wasm32"))]
                offer_appimage_menu_entry: false,
                ..Preferences::default()
            }
        );
        restore_page_defaults(&mut preferences, SCHEMATIC);
        assert_eq!(
            preferences,
            Preferences {
                schematic_grid_nm: 10 * grid::NM_PER_MIL,
                board_grid_nm: 25 * grid::NM_PER_MIL,
                comment_author: "Ada".into(),
                routing: custom_routing,
                autosave_minutes: expected_autosave,
                save_to_project_minutes: expected_save_to_project,
                open_manufacturing_after_export: false,
                #[cfg(not(target_arch = "wasm32"))]
                offer_appimage_menu_entry: false,
                ..Preferences::default()
            }
        );
        restore_page_defaults(&mut preferences, PCB_EDITOR);
        assert_eq!(
            preferences,
            Preferences {
                schematic_grid_nm: 10 * grid::NM_PER_MIL,
                board_grid_nm: 25 * grid::NM_PER_MIL,
                comment_author: "Ada".into(),
                autosave_minutes: expected_autosave,
                save_to_project_minutes: expected_save_to_project,
                open_manufacturing_after_export: false,
                #[cfg(not(target_arch = "wasm32"))]
                offer_appimage_menu_entry: false,
                ..Preferences::default()
            }
        );
    }

    #[test]
    fn language_preferences_normalize_legacy_iw_and_reject_non_strings() {
        for choice in [LanguageChoice::System, LanguageChoice::English, LanguageChoice::Hebrew, LanguageChoice::French, LanguageChoice::Chinese] {
            let prefs = Preferences { language: choice, ..Preferences::default() };
            assert_eq!(Preferences::parse(&prefs.to_text()).language, choice);
        }
        assert_eq!(Preferences::parse(r#"{"language":"fr-FR"}"#).language, LanguageChoice::French);
        assert_eq!(Preferences::parse(r#"{"language":"iw"}"#).language, LanguageChoice::Hebrew);
        assert_eq!(Preferences::parse(r#"{"language":"iw-IL"}"#).language, LanguageChoice::Hebrew);
        assert_eq!(Preferences::parse(r#"{"language":"iw_IL.UTF-8"}"#).language, LanguageChoice::Hebrew);
        assert_eq!(Preferences::parse(r#"{"language":"zh-CN"}"#).language, LanguageChoice::Chinese);
        assert_eq!(Preferences::parse(r#"{"language":"zh-Hans"}"#).language, LanguageChoice::Chinese);
        assert_eq!(Preferences::parse(r#"{"language":"zh-TW"}"#).language, LanguageChoice::System);
        assert_eq!(Preferences::parse(r#"{"language":"en-US"}"#).language, LanguageChoice::English);
        assert_eq!(Preferences::parse(r#"{"language":"x-he"}"#).language, LanguageChoice::System);
        assert_eq!(Preferences::parse(r#"{"language":"unknown-lang"}"#).language, LanguageChoice::System);
        assert_eq!(Preferences::parse(r#"{"theme":"Light","language":123}"#), Preferences::default());
    }

    /// Check legacy defaults and persistence, including repair of conflicting gestures.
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

    /// Match platform-reachable modifier states while retaining synced Mac-only choices.
    #[test]
    fn route_click_modifier_pickers_offer_only_reachable_modifiers_per_platform() {
        for mac in [false, true] {
            let states = platform_modifier_states(mac);
            let offered: Vec<_> = RouteClickModifier::Alt.picker_options(mac).collect();
            for option in RouteClickModifier::ALL {
                let reachable = states.iter().any(|&m| option.matches(m));
                assert_eq!(reachable, option.available(mac), "{option:?} on mac={mac}");
                assert_eq!(offered.contains(&(option, true)), reachable, "{option:?} on mac={mac}");
                // Each reachable modifier is unambiguous: no state matches two options.
                for &m in &states {
                    let hits = RouteClickModifier::ALL.iter().filter(|o| o.matches(m)).count();
                    assert!(hits <= 1, "{m:?} on mac={mac}");
                }
            }
        }
        assert_eq!(RouteClickModifier::Alt.picker_options(true).count(), RouteClickModifier::ALL.len());
        assert!(!RouteClickModifier::Alt.picker_options(false).any(|(o, _)| o == RouteClickModifier::Command));
        // Neither default needs macOS, and a Mac-synced Command choice still loads elsewhere.
        let defaults = RoutingPreferences::default();
        assert!(defaults.continue_past_contact_modifier.available(false));
        assert!(defaults.remove_loops_modifier.available(false));
        let synced = Preferences::parse(r#"{"routing":{"continue_past_contact_modifier":"command"}}"#);
        assert_eq!(synced.routing.continue_past_contact_modifier, RouteClickModifier::Command);
        assert_eq!(RouteClickModifier::Command.label(false), "⌘ (Cmd, macOS only)");
        let options: Vec<_> = synced.routing.continue_past_contact_modifier.picker_options(false).collect();
        assert_eq!(options, RouteClickModifier::ALL.map(|o| (o, o != RouteClickModifier::Command)));
    }

    /// Automatic does not disable manual triggers; only their combined state gates vias.
    #[test]
    fn pcb_editor_loop_checkboxes_stay_editable_and_gate_remove_vias() {
        use egui_kittest::{
            Harness,
            kittest::{NodeT, Queryable},
        };

        struct Host {
            window: PreferencesWindow,
            preferences: Preferences,
            keymap: crate::keymap::Keymap,
            library: crate::placement_filters::Settings,
            per_net_loop_removal: bool,
            #[cfg(not(target_arch = "wasm32"))]
            assistant: crate::assistant::Assistant,
        }
        let preferences = Preferences::default();
        let host = Host {
            window: PreferencesWindow::at_pcb_editor(preferences.clone()),
            preferences,
            keymap: Default::default(),
            library: Default::default(),
            per_net_loop_removal: false,
            #[cfg(not(target_arch = "wasm32"))]
            assistant: Default::default(),
        };
        let mut h = Harness::builder().with_context_setup(pcbcraft_chrome::install).with_size(egui::vec2(1000., 760.)).build_ui_state(
            |ui, host: &mut Host| {
                let ctx = ui.ctx();
                let catalog = pcbcraft_engine::library::sources::Catalog::default();
                host.window.per_net_loop_removal = host.per_net_loop_removal;
                #[cfg(not(target_arch = "wasm32"))]
                let _ = host.window.show(ctx, &mut host.preferences, &mut host.keymap, &mut host.library, &catalog, &mut host.assistant);
                #[cfg(target_arch = "wasm32")]
                let _ = host.window.show(ctx, &mut host.preferences, &mut host.keymap, &mut host.library, &catalog);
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

        // Turn post-placement OFF so all three global triggers are off: Remove loops with vias
        // disables without per-net overrides, then re-enables when a per-net RemoveLoops rule exists.
        let post_box = h.get_by_role_and_label(egui::Role::CheckBox, "Post-placement \"Remove loops from last route\" shortcut");
        post_box.scroll_to_me();
        post_box.click();
        h.run();
        assert!(!h.state().preferences.routing.post_placement_loop_removal);
        let vias_box = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias");
        vias_box.scroll_to_me();
        assert!(vias_box.accesskit_node().is_disabled());

        h.state_mut().per_net_loop_removal = true;
        h.run();
        let vias_box = h.get_by_role_and_label(egui::Role::CheckBox, "Remove loops with vias");
        vias_box.scroll_to_me();
        assert!(!vias_box.accesskit_node().is_disabled());
        vias_box.click();
        h.run();
        assert!(!h.state().preferences.routing.remove_loops_with_vias);
    }

    const MINE: &str = r##"{"format":"pcbcraft-canvas-scheme/1","name":"Mine","base":"light","colors":{"background":"#fafaf0"}}"##;

    /// Choosing, importing, saving, editing and removing canvas schemes by ID; refusals change
    /// nothing.
    #[test]
    fn canvas_schemes_are_chosen_saved_edited_and_removed_by_id() {
        let mut preferences = Preferences::default();
        assert_eq!(preferences.canvas_scheme_id(), canvas_scheme::FOLLOW);
        assert_eq!(*preferences.resolved_canvas_scheme(true), *canvas_scheme::classic());
        assert_eq!(*preferences.resolved_canvas_scheme(false), *canvas_scheme::light());
        preferences.select_canvas_scheme("realistic").unwrap();
        assert_eq!(preferences.resolved_canvas_scheme(false).id, "realistic", "a chosen scheme ignores the interface");
        let before = preferences.clone();
        assert!(preferences.select_canvas_scheme("no-such-scheme").is_err());
        assert!(preferences.set_canvas_scheme_colors(&[("background".into(), egui::Color32::WHITE)]).is_err(), "built-ins are read-only");
        assert!(preferences.remove_canvas_scheme("realistic").is_err());
        assert!(preferences.import_canvas_scheme(r#"{"format":"pcbcraft-canvas-scheme/1"}"#).is_err());
        assert!(preferences.save_canvas_scheme("   ", true).is_err());
        assert_eq!(preferences, before);

        // Saving copies the scheme in use under a new ID and uses it; its colours can change.
        assert_eq!(preferences.save_canvas_scheme("Bench green", true), Ok("bench-green".into()));
        assert!(preferences.canvas_scheme_editable());
        assert_eq!(preferences.resolved_canvas_scheme(true).background, canvas_scheme::find("realistic", &[]).unwrap().background);
        preferences.set_canvas_scheme_colors(&[("copper.inner.2".into(), egui::Color32::RED), ("mask.back".into(), egui::Color32::BLUE)]).unwrap();
        let scheme = preferences.resolved_canvas_scheme(true);
        assert_eq!(
            (scheme.inner(1), scheme.mask.back, scheme.mask.front),
            (egui::Color32::RED, egui::Color32::BLUE, canvas_scheme::find("realistic", &[]).unwrap().mask.front)
        );
        let edited = preferences.clone();
        assert!(
            preferences
                .set_canvas_scheme_colors(&[("background".into(), egui::Color32::WHITE), ("copper.inner.31".into(), egui::Color32::WHITE)])
                .is_err()
        );
        assert_eq!(preferences, edited, "an unknown key refuses the whole change");

        // Saved schemes, edits and the choice survive a settings round trip.
        assert_eq!(Preferences::parse(&preferences.to_text()), preferences);

        // An import is kept and used; removing the scheme in use goes back to following.
        assert_eq!(preferences.import_canvas_scheme(MINE), Ok("mine".into()));
        assert_eq!(preferences.resolved_canvas_scheme(true).background, egui::Color32::from_rgb(0xfa, 0xfa, 0xf0));
        preferences.remove_canvas_scheme("mine").unwrap();
        assert_eq!(preferences.canvas_scheme_id(), canvas_scheme::FOLLOW);
        assert_eq!(preferences.custom_canvas_schemes.len(), 1);
    }

    /// A saved choice whose scheme is gone reads back as following the interface, and a saved
    /// scheme that no longer reads is left out without losing the other settings.
    #[test]
    fn unknown_or_broken_saved_canvas_schemes_fall_back() {
        let preferences = Preferences::parse(r#"{"scale_percent":125,"canvas_scheme":"gone"}"#);
        assert_eq!((preferences.canvas_scheme.as_deref(), preferences.scale_percent), (None, 125));
        let mine = canvas_scheme::parse(MINE).unwrap();
        let mut saved = canvas_scheme::save_list(&[mine]);
        saved
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"format":"pcbcraft-canvas-scheme/1","name":"Broken","base":"dark","colors":{"background":"blue"}}));
        let text = serde_json::json!({"scale_percent":125,"canvas_scheme":"mine","custom_canvas_schemes":saved}).to_string();
        let preferences = Preferences::parse(&text);
        assert_eq!((preferences.canvas_scheme_id(), preferences.custom_canvas_schemes.len(), preferences.scale_percent), ("mine", 1, 125));
    }

    /// Saving or importing a name whose ID is taken by another name keeps both; the same name
    /// replaces.
    #[test]
    fn schemes_with_colliding_ids_are_kept_side_by_side() {
        let mut preferences = Preferences::default();
        assert_eq!(preferences.import_canvas_scheme(MINE).as_deref(), Ok("mine"));
        assert_eq!(preferences.import_canvas_scheme(&MINE.replace("\"Mine\"", "\"Mine!\"")).as_deref(), Ok("mine-2"));
        assert_eq!(preferences.save_canvas_scheme("mine?", true).as_deref(), Ok("mine-3"));
        assert_eq!(preferences.import_canvas_scheme(MINE).as_deref(), Ok("mine"));
        let names: Vec<_> = preferences.custom_canvas_schemes.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Mine", "Mine!", "mine?"]);
    }

    /// Follow interface theme takes the canvas scheme of the theme in use, light or dark, and a
    /// chosen scheme stays put. A theme without one falls back to the base's scheme.
    #[test]
    fn following_takes_the_interface_themes_canvas_scheme() {
        pcbcraft_chrome::theme::install_themes();
        let mut preferences = Preferences::default();
        preferences.select_theme("solidcraft-95").unwrap();
        assert_eq!(preferences.resolved_canvas_scheme(false).name, "SolidCraft 95");
        preferences.select_theme("solarized-light").unwrap();
        assert_eq!(preferences.resolved_canvas_scheme(false).id, "solarized-light");
        preferences.select_canvas_scheme("realistic").unwrap();
        assert_eq!(preferences.resolved_canvas_scheme(false).id, "realistic");
        preferences.select_canvas_scheme(canvas_scheme::FOLLOW).unwrap();
        // Every built-in theme has a scheme; an imported one falls back to its base's.
        preferences.import_theme(BENCH).unwrap();
        assert_eq!(*preferences.resolved_canvas_scheme(false), *canvas_scheme::light());
        // An imported theme with a 3D viewport gets a canvas derived from it, as a built-in one
        // does; a colour it lacks comes from its base, so its layers still differ.
        const MOSS: &str = r##"{"format":"solidcraft-theme/1","name":"Moss","base":"dark","colors":{"viewport_bottom":"#1f211a","text":"#e8e6d8","text_dim":"#a0a090","accent":"#d0a040"}}"##;
        preferences.import_theme(MOSS).unwrap();
        let scheme = preferences.resolved_canvas_scheme(true);
        assert_eq!((scheme.name.as_str(), scheme.dark, scheme.background), ("Moss", true, egui::Color32::from_rgb(0x1f, 0x21, 0x1a)));
        assert_ne!(scheme.copper_front, scheme.background);
        assert_ne!(scheme.copper_front, scheme.copper_back, "front and back copper stay apart");
        let inner = &scheme.copper_inner;
        let apart = inner.iter().enumerate().all(|(index, color)| !inner[index + 1..].contains(color));
        assert!(apart, "inner layers stay apart: {inner:?}");
    }

    /// A file kept after its Preferences window closed is not used, and one that would replace
    /// the scheme in use is refused.
    #[test]
    fn a_late_scheme_file_is_kept_but_never_recolours_the_canvas() {
        let mut preferences = Preferences::default();
        assert_eq!(preferences.keep_canvas_scheme_file(MINE).as_deref(), Ok("mine"));
        assert_eq!((preferences.canvas_scheme_id(), preferences.custom_canvas_schemes.len()), (canvas_scheme::FOLLOW, 1));
        preferences.select_canvas_scheme("mine").unwrap();
        let replaced = MINE.replace("#fafaf0", "#000000");
        assert!(preferences.keep_canvas_scheme_file(&replaced).is_err());
        assert_eq!(preferences.resolved_canvas_scheme(true).background, egui::Color32::from_rgb(0xfa, 0xfa, 0xf0));
        assert!(preferences.keep_canvas_scheme_file("{}").is_err());
    }

    /// Cancel puts back the scheme choice and colour edits to schemes that were already kept;
    /// schemes saved or imported meanwhile stay, and a restored choice that was removed follows.
    /// Restore page defaults goes back to following and keeps the saved schemes.
    #[test]
    fn cancel_and_page_defaults_restore_the_canvas_scheme() {
        let mut preferences = Preferences::default();
        preferences.save_canvas_scheme("Bench", true).unwrap();
        let window = PreferencesWindow::new(preferences.clone(), &Default::default());
        preferences.set_canvas_scheme_colors(&[("background".into(), egui::Color32::WHITE)]).unwrap();
        preferences.import_canvas_scheme(MINE).unwrap();
        cancel(&window.kept, &mut preferences);
        assert_eq!(preferences.canvas_scheme_id(), "bench");
        assert_eq!(preferences.resolved_canvas_scheme(true).background, canvas_scheme::classic().background, "the edit went back");
        assert!(preferences.custom_canvas_schemes.iter().any(|s| s.id == "mine"), "the import stays");

        let window = PreferencesWindow::new(preferences.clone(), &Default::default());
        preferences.remove_canvas_scheme("bench").unwrap();
        cancel(&window.kept, &mut preferences);
        assert_eq!(preferences.canvas_scheme_id(), canvas_scheme::FOLLOW);

        preferences.select_canvas_scheme("mine").unwrap();
        restore_page_defaults(&mut preferences, APPEARANCE);
        assert_eq!((preferences.canvas_scheme_id(), preferences.custom_canvas_schemes.len()), (canvas_scheme::FOLLOW, 1));
    }

    /// A scheme saved during the session stays after Cancel, but its colour edits go back to the
    /// saved colours; a late file another window kept meanwhile survives this window's Cancel.
    #[test]
    fn cancel_keeps_new_and_late_schemes_but_undoes_their_edits() {
        let mut preferences = Preferences::default();
        let mut window = PreferencesWindow::new(preferences.clone(), &Default::default());
        let id = preferences.save_canvas_scheme("Bench", true).unwrap();
        window.keep_scheme_for_cancel(&preferences, &id);
        preferences.set_canvas_scheme_colors(&[("background".into(), egui::Color32::WHITE)]).unwrap();
        cancel(&window.kept, &mut preferences);
        assert!(preferences.custom_canvas_schemes.iter().any(|s| s.id == "bench"), "the new scheme stays");
        preferences.select_canvas_scheme("bench").unwrap();
        assert_eq!(preferences.resolved_canvas_scheme(true).background, canvas_scheme::classic().background, "its edit went back");

        preferences.keep_canvas_scheme_file(MINE).unwrap();
        let mut window = PreferencesWindow::new(preferences.clone(), &Default::default());
        let replaced = MINE.replace("#fafaf0", "#000000");
        assert!(preferences.keep_canvas_scheme_file_besides(&replaced, Some("mine")).is_err(), "the confirmed scheme is protected");
        let id = preferences.keep_canvas_scheme_file_besides(&replaced, window.kept_canvas_scheme()).unwrap();
        window.keep_scheme_for_cancel(&preferences, &id);
        cancel(&window.kept, &mut preferences);
        preferences.select_canvas_scheme("mine").unwrap();
        assert_eq!(preferences.resolved_canvas_scheme(true).background, egui::Color32::BLACK, "the late file stays");
    }

    /// Cancel the open Preferences window in `app` as its Cancel button does.
    #[cfg(not(target_arch = "wasm32"))]
    fn cancel_open_window(app: &mut crate::PcbApp) {
        let crate::Dialog::Preferences(window) = &app.dialog else { panic!("Preferences is open") };
        cancel(&window.kept, &mut app.preferences);
    }

    /// A scheme `app.set_preferences` saves while Preferences is open stays after Cancel with the
    /// colours that call gave it; a later colour edit goes back.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn cancel_keeps_a_scheme_the_command_saves_but_undoes_later_edits() {
        let ctx = egui::Context::default();
        let mut app = crate::PcbApp::default();
        app.dialog = crate::Dialog::Preferences(PreferencesWindow::new(app.preferences.clone(), &app.keymap));
        let save = serde_json::json!({"canvas_scheme_save": "Bench", "canvas_scheme_colors": {"background": "#112233"}});
        app.run_window_command(&ctx, "app.set_preferences", &save).unwrap();
        let edit = serde_json::json!({"canvas_scheme_colors": {"background": "#ffffff"}});
        app.run_window_command(&ctx, "app.set_preferences", &edit).unwrap();
        cancel_open_window(&mut app);
        app.preferences.select_canvas_scheme("bench").unwrap();
        assert_eq!(app.preferences.resolved_canvas_scheme(true).background, egui::Color32::from_rgb(0x11, 0x22, 0x33));
    }

    /// A saved scheme `app.set_preferences` replaces while Preferences is open keeps the
    /// replacement's colours after Cancel instead of the ones the window opened with.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn cancel_keeps_a_scheme_the_command_replaces() {
        let ctx = egui::Context::default();
        let mut app = crate::PcbApp::default();
        app.preferences.import_canvas_scheme(MINE).unwrap();
        app.dialog = crate::Dialog::Preferences(PreferencesWindow::new(app.preferences.clone(), &app.keymap));
        let replace = serde_json::json!({"canvas_scheme_import": MINE.replace("#fafaf0", "#000000")});
        app.run_window_command(&ctx, "app.set_preferences", &replace).unwrap();
        cancel_open_window(&mut app);
        assert_eq!(app.preferences.canvas_scheme_id(), "mine");
        assert_eq!(app.preferences.resolved_canvas_scheme(true).background, egui::Color32::BLACK);
    }

    /// Older settings default both frame-rate toggles off, round trips preserve enabled flags,
    /// and Appearance Defaults resets both without touching other pages.
    #[test]
    fn frame_rate_preferences_default_off_round_trip_and_reset_with_appearance() {
        let legacy = Preferences::parse(r#"{"theme":"Light"}"#);
        assert!(!legacy.show_frame_rate && !legacy.frame_rate_details);

        let enabled = Preferences { show_frame_rate: true, frame_rate_details: true, ..Preferences::default() };
        let restored = Preferences::parse(&enabled.to_text());
        assert!(restored.show_frame_rate && restored.frame_rate_details);

        let mut reset = Preferences { auto_heal_wires: false, ..enabled };
        restore_page_defaults(&mut reset, APPEARANCE);
        assert!(!reset.show_frame_rate && !reset.frame_rate_details);
        assert!(!reset.auto_heal_wires);
    }

    /// Opening Manufacturing after an output run defaults on for fresh and legacy settings,
    /// preserves a saved off choice across round trips, and is untouched by Preferences page resets.
    #[test]
    fn open_manufacturing_after_export_defaults_on_and_round_trips() {
        assert!(Preferences::default().open_manufacturing_after_export);
        assert!(Preferences::parse(r#"{"theme":"Light"}"#).open_manufacturing_after_export);

        let disabled = Preferences { open_manufacturing_after_export: false, ..Preferences::default() };
        let restored = Preferences::parse(&disabled.to_text());
        assert!(!restored.open_manufacturing_after_export);

        let mut reset = disabled;
        for page in [APPEARANCE, NAVIGATION, VIEWS, SCHEMATIC] {
            restore_page_defaults(&mut reset, page);
            assert!(!reset.open_manufacturing_after_export);
        }
    }
}
