//! Centralized keyboard shortcut registry, workspace-scoped conflict rules, sparse JSON
//! persistence, and the interactive Preferences → Shortcuts editor.
//!
//! Both the keymap core (canonical chord normalization, AltGr handling, sparse persistence,
//! conflict checking, and binding mutations) and the interactive `Recorder` / `page` UI are
//! ported from SolidCraft's `crates/ui-egui/src/keymap.rs` (see `ATTRIBUTION.md`).

use std::collections::BTreeMap;
use std::fmt;

use pcbcraft_chrome::shortcuts::{self, BackingTooltipExt as _};
use pcbcraft_chrome::{Tokens, automation, settings};
use pcbcraft_engine::schematic::QuarterTurn;
use serde_json::{Value, json};

/// Separate eframe storage key for sparse shortcut overrides, leaving `pcbcraft.preferences`
/// (`Preferences: Copy`) untouched and backward-compatible.
pub const STORAGE_KEY: &str = "pcbcraft.shortcuts";

/// Maximum number of bindings kept for one action; extra entries in a saved file are dropped.
pub const MAX_KEYS: usize = 8;

/// Maximum number of persisted override entries read from storage.
const MAX_PERSISTED_ENTRIES: usize = 2000;

/// Maximum byte length of a single chord string accepted by parsing or persistence.
const MAX_KEY_BYTES: usize = 256;

// --- Action IDs ---

// File
pub const FILE_NEW: &str = "file.new";
pub const FILE_OPEN: &str = "file.open";
pub const FILE_SAVE: &str = "file.save";
pub const FILE_SAVE_AS: &str = "file.save_as";
pub const FILE_PREFERENCES: &str = "file.preferences";
pub const FILE_COMMAND_SEARCH: &str = "file.command_search";
pub const FILE_QUIT: &str = "file.quit";

// Edit
pub const EDIT_UNDO: &str = "edit.undo";
pub const EDIT_REDO: &str = "edit.redo";
pub const EDIT_COPY: &str = "edit.copy";
pub const EDIT_CUT: &str = "edit.cut";
pub const EDIT_PASTE: &str = "edit.paste";
pub const EDIT_PASTE_OPTIONS: &str = "edit.paste_options";
pub const EDIT_DUPLICATE: &str = "edit.duplicate";
pub const EDIT_SELECT_ALL: &str = "edit.select_all";
pub const EDIT_DELETE: &str = "edit.delete";

// View
pub const VIEW_SWITCH_UNITS: &str = "view.switch_units";
pub const VIEW_GRID_FINER: &str = "view.grid_finer";
pub const VIEW_GRID_COARSER: &str = "view.grid_coarser";
pub const VIEW_HIGHLIGHT_NET: &str = "view.highlight_net";
pub const VIEW_PAN_MODE: &str = "view.pan_mode";
pub const VIEW_ORBIT_MODE: &str = "view.orbit_mode";
pub const VIEW_ZOOM_MODE: &str = "view.zoom_mode";

// Schematic
pub const SCHEMATIC_ADD_SYMBOL: &str = "schematic.add_symbol";
pub const SCHEMATIC_ADD_POWER: &str = "schematic.add_power";
pub const SCHEMATIC_DRAW_WIRE: &str = "schematic.draw_wire";
/// Shortcut action that starts the Bus tool in the schematic editor.
pub const SCHEMATIC_DRAW_BUS: &str = "schematic.draw_bus";
pub const SCHEMATIC_ADD_TEXT: &str = "schematic.add_text";
pub const SCHEMATIC_ADD_LOCAL_LABEL: &str = "schematic.add_local_label";
pub const SCHEMATIC_ADD_GLOBAL_LABEL: &str = "schematic.add_global_label";
pub const SCHEMATIC_ADD_HIERARCHICAL_LABEL: &str = "schematic.add_hierarchical_label";
pub const SCHEMATIC_ADD_SHEET: &str = "schematic.add_sheet";
pub const SCHEMATIC_MOVE: &str = "schematic.move";
pub const SCHEMATIC_GRAB: &str = "schematic.grab";
pub const SCHEMATIC_ROTATE: &str = "schematic.rotate";
pub const SCHEMATIC_ROTATE_CW: &str = "schematic.rotate_cw";
pub const SCHEMATIC_MIRROR_X: &str = "schematic.mirror_x";
pub const SCHEMATIC_MIRROR_Y: &str = "schematic.mirror_y";
pub const SCHEMATIC_EDIT: &str = "schematic.edit";
pub const SCHEMATIC_DATASHEET: &str = "schematic.datasheet";
pub const SCHEMATIC_NO_CONNECT: &str = "schematic.no_connect";
pub const SCHEMATIC_LEAVE_SHEET: &str = "schematic.leave_sheet";
pub const SCHEMATIC_FIND_REPLACE: &str = "schematic.find_replace";

// Board
pub const BOARD_ROUTE: &str = "board.route";
/// Start Route › Pair, which routes both tracks of a differential pair together.
pub const BOARD_ROUTE_PAIR: &str = "board.route_pair";
/// Start Route › Track group, which routes several nets side by side.
pub const BOARD_ROUTE_GROUP: &str = "board.route_group";
/// Start Route › Tune length, which adds a meander to a straight track or pair.
pub const BOARD_TUNE_LENGTH: &str = "board.tune_length";
pub const BOARD_VIA: &str = "board.via";
pub const BOARD_MEASURE: &str = "board.measure";
pub const BOARD_POUR_COPPER: &str = "board.pour_copper";
pub const BOARD_REMOVE_POURS: &str = "board.remove_pours";
pub const BOARD_FRONT_LAYER: &str = "board.front_layer";
pub const BOARD_BACK_LAYER: &str = "board.back_layer";
/// Board action to select and frame the next matching DRC finding, wrapping at the end.
pub const BOARD_NEXT_FINDING: &str = "board.next_finding";
/// Board action to step backward through matching DRC findings, wrapping at the start.
pub const BOARD_PREVIOUS_FINDING: &str = "board.previous_finding";
pub const BOARD_NEXT_LAYER: &str = "board.next_layer";
pub const BOARD_PREV_LAYER: &str = "board.prev_layer";
pub const BOARD_MOVE: &str = "board.move";
pub const BOARD_ROTATE_CCW: &str = "board.rotate_ccw";
pub const BOARD_ROTATE_CW: &str = "board.rotate_cw";
pub const BOARD_FLIP: &str = "board.flip";
pub const BOARD_SELECT_CONNECTED: &str = "board.select_connected";
pub const BOARD_DRAG_TRACK: &str = "board.drag_track";
pub const BOARD_TOGGLE_LOOP_REMOVAL: &str = "board.toggle_loop_removal";
/// Switch between an angle and a step sideways while routing a differential pair.
pub const BOARD_ROUTE_OFFSET: &str = "board.route_offset";
/// Make the corner radius larger while routing.
pub const BOARD_RADIUS_UP: &str = "board.corner_radius_up";
/// Make the corner radius smaller while routing; below half the track width the corners are sharp.
pub const BOARD_RADIUS_DOWN: &str = "board.corner_radius_down";
/// Make the gap between the tracks of a group larger while routing.
pub const BOARD_GAP_UP: &str = "board.group_gap_up";
/// Make the gap between the tracks of a group smaller while routing, down to the clearance.
pub const BOARD_GAP_DOWN: &str = "board.group_gap_down";
/// Switch between 45° and 90° corners while routing.
pub const BOARD_ROUTE_CORNERS: &str = "board.route_corners";
pub const BOARD_VIEW_PRESET_ALL: &str = "board.view_preset_all";
pub const BOARD_VIEW_PRESET_TOP: &str = "board.view_preset_top";
pub const BOARD_VIEW_PRESET_BOTTOM: &str = "board.view_preset_bottom";
pub const BOARD_VIEW_PRESET_INNER: &str = "board.view_preset_inner";
pub const BOARD_VIEW_PRESET_TOP_ASSEMBLY: &str = "board.view_preset_top_assembly";
pub const BOARD_VIEW_PRESET_BOTTOM_ASSEMBLY: &str = "board.view_preset_bottom_assembly";
pub const BOARD_VIEW_PRESET_SAVED_1: &str = "board.view_preset_saved_1";
pub const BOARD_VIEW_PRESET_SAVED_2: &str = "board.view_preset_saved_2";
pub const BOARD_VIEW_PRESET_SAVED_3: &str = "board.view_preset_saved_3";
pub const BOARD_VIEW_PRESET_SAVED_4: &str = "board.view_preset_saved_4";

// Library Editors
pub const LIBRARY_PLACE_PIN_PAD: &str = "library.place_pin_pad";
pub const LIBRARY_PLACE_LINE: &str = "library.place_line";
pub const LIBRARY_PLACE_TEXT: &str = "library.place_text";
pub const LIBRARY_PLACE_COURTYARD: &str = "library.place_courtyard";
pub const LIBRARY_MOVE: &str = "library.move";
pub const LIBRARY_ROTATE_CCW: &str = "library.rotate_ccw";
pub const LIBRARY_ROTATE_CW: &str = "library.rotate_cw";
pub const LIBRARY_PROPERTIES: &str = "library.properties";

// Assistant
pub const ASSISTANT_TOGGLE: &str = "assistant.toggle";
pub const ASSISTANT_NEW_CHAT: &str = "assistant.new_chat";

/// Keys handled directly by modals, text editing, arrow nudging, or desktop `egui-winit`
/// clipboard translation (`Event::Copy`/`Cut`/`Paste`) that cannot be arbitrarily rebound.
pub const RESERVED: &[&str] = &[
    "Escape",
    "Enter",
    "Tab",
    "Shift+Tab",
    "Backspace",
    "Delete",
    "Left",
    "Right",
    "Up",
    "Down",
    "Shift+Left",
    "Shift+Right",
    "Shift+Up",
    "Shift+Down",
    "Ctrl+Left",
    "Ctrl+Right",
    "Ctrl+Up",
    "Ctrl+Down",
    "Ctrl+Shift+Left",
    "Ctrl+Shift+Right",
    "Ctrl+Shift+Up",
    "Ctrl+Shift+Down",
    "Alt+Left",
    "Alt+Right",
    "Alt+Up",
    "Alt+Down",
    "Ctrl+C",
    "Ctrl+X",
    "Ctrl+V",
    // egui-winit's command_only() still translates Command with physical Control held.
    // Reserve the accumulated chord too: Command can arrive after the letter while recording.
    "Ctrl+Cmd+C",
    "Ctrl+Cmd+X",
    "Ctrl+Cmd+V",
];

/// Windows-only `egui-winit` clipboard aliases: `Shift+Delete` (Cut), `Ctrl+Insert` (Copy), and
/// `Shift+Insert` (Paste) arrive as `Event::Cut`/`Copy`/`Paste` instead of key events on
/// Windows, so a binding there could never fire. Other platforms keep them bindable.
///
/// The adapter tests only for the named modifier, so the same chords with extra modifiers
/// (`Ctrl+Shift+Delete`, `Ctrl+Alt+Insert`, `Alt+Shift+Insert`, ...) are aliases too;
/// [`is_windows_clipboard_alias`] reserves all of them.
pub const WINDOWS_RESERVED: &[&str] = &["Shift+Delete", "Ctrl+Insert", "Shift+Insert"];

/// Whether the canonical `key` is one the Windows `egui-winit` adapter turns into a clipboard
/// event: `Delete` with `Shift` held (Cut), or `Insert` with `Ctrl` (Copy) or `Shift` (Paste)
/// held, whatever other modifiers are also down.
fn is_windows_clipboard_alias(key: &str) -> bool {
    let Some((mods, name)) = key.rsplit_once('+') else {
        return false;
    };
    let held = |m: &str| mods.split('+').any(|part| part == m);
    match name {
        "Delete" => held("Shift"),
        "Insert" => held("Ctrl") || held("Shift"),
        _ => false,
    }
}

/// Chords the schematic sheet consumes for zoom before workspace or application shortcuts run
/// (`+`/`=` zoom in and `-` zoom out, with any extra `Shift`/`Alt`). Actions that can run on a
/// sheet (`Scope::Schematic` and `Scope::Everywhere`) cannot be bound to them.
pub const SCHEMATIC_ZOOM: &[&str] = &[
    "Plus",
    "Shift+Plus",
    "Alt+Plus",
    "Alt+Shift+Plus",
    "Equals",
    "Shift+Equals",
    "Alt+Equals",
    "Alt+Shift+Equals",
    "Minus",
    "Shift+Minus",
    "Alt+Minus",
    "Alt+Shift+Minus",
];

/// Application-wide actions that Symbol/Footprint definition editors never dispatch (`#418`
/// keeps them unbound there). Together with every Schematic- and Board-scoped action
/// ([`inactive_in_definition_editors`]) they are passed as the ignore list of every
/// modifier-tolerant dispatch in the definition editors (Save/Publish, Undo/Redo, Preferences,
/// Command Search, Quit, Select All, Duplicate, Assistant), and their exact bindings never block
/// modifier-tolerant matching of `Scope::LibraryEditor` actions.
const DEFINITION_EDITOR_INACTIVE: &[&str] =
    &[FILE_NEW, FILE_OPEN, FILE_SAVE_AS, EDIT_PASTE_OPTIONS, VIEW_SWITCH_UNITS, VIEW_GRID_FINER, VIEW_GRID_COARSER, VIEW_HIGHLIGHT_NET];

/// Action ids that cannot run in a Symbol/Footprint definition editor.
pub fn inactive_in_definition_editors() -> Vec<&'static str> {
    SHORTCUTS
        .iter()
        .filter(|spec| matches!(spec.scope, Scope::Schematic | Scope::Board) || DEFINITION_EDITOR_INACTIVE.contains(&spec.id))
        .map(|spec| spec.id)
        .collect()
}

/// Action ids of every workspace-scoped editor (Schematic, Board, Library editor), which cannot
/// run in a workspace without such an editor (3D Render, Parts Library catalog). Passed as the
/// ignore list there so their bindings never block a modifier-tolerant application shortcut.
pub fn inactive_outside_editors() -> Vec<&'static str> {
    SHORTCUTS.iter().filter(|spec| spec.scope_on(cfg!(target_arch = "wasm32")) != Scope::Everywhere).map(|spec| spec.id).collect()
}

/// Editable action ids that a Symbol/Footprint definition editor can run.
pub fn active_in_definition_editors() -> Vec<&'static str> {
    let inactive = inactive_in_definition_editors();
    SHORTCUTS.iter().filter(|spec| spec.editable && !inactive.contains(&spec.id)).map(|spec| spec.id).collect()
}

/// Editable action ids that can run in a workspace of `scope` (that scope and `Everywhere`)
/// on the current target. Desktop-only actions cannot claim browser key events.
pub fn active_in(scope: Scope) -> Vec<&'static str> {
    let web = cfg!(target_arch = "wasm32");
    SHORTCUTS.iter().filter(|spec| spec.editable && scopes_clash(spec.scope_on(web), scope) && spec.available_on(web)).map(|spec| spec.id).collect()
}

const WINDOWS: bool = cfg!(target_os = "windows");
const MAC: bool = cfg!(target_os = "macos");

/// How [`Keymap`] consumes a matching key event from the frame's input.
#[derive(Clone, Copy)]
struct ConsumeOptions<'a> {
    /// Apply Windows AltGr normalization ([`with_altgr`]).
    windows: bool,
    /// On macOS a `Ctrl+` binding means Command; physical Control alone never matches it.
    mac: bool,
    /// Allow physical `Ctrl` to be held for the routing-grid bypass.
    ctrl_bypass: bool,
    /// Inactive actions whose exact bindings do not block modifier-tolerant matching.
    ignore: &'a [&'a str],
    mode: MatchMode,
    /// Only take command chords (raw `Ctrl`/`Cmd`), leaving text-producing keys to a focused editor.
    command_only: bool,
}

impl<'a> ConsumeOptions<'a> {
    const fn new(ignore: &'a [&'a str]) -> Self {
        Self { windows: WINDOWS, mac: MAC, ctrl_bypass: false, ignore, mode: MatchMode::Logical, command_only: false }
    }
}

/// Workspace scope governing whether two actions can share a chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Everywhere,
    Schematic,
    Board,
    LibraryEditor,
}

/// Modifier matching policy when comparing a pressed key event against an action's bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchMode {
    /// Require the exact canonical chord (plus the US-keyboard `Shift+Plus`/`Shift+Equals` alias
    /// when bound to `"Plus"`).
    Exact,
    /// Match exact chords first, then fall back to egui's `Modifiers::matches_logically`
    /// semantics (ignoring extra `Shift` and/or `Alt` while keeping `Ctrl`/`Cmd` exact) whenever
    /// the pressed chord is neither reserved nor bound to a clashing action.
    Logical,
    /// Match exact chords first, then tolerate any extra held modifiers (`Ctrl`/`Cmd`, `Alt`,
    /// `Shift`) whenever the pressed chord is neither reserved nor bound to a clashing action.
    AnyModifier,
}

/// Static catalog descriptor for one shortcut action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortcutSpec {
    pub id: &'static str,
    pub section: &'static str,
    pub label: &'static str,
    pub defaults: &'static [&'static str],
    pub scope: Scope,
    pub desktop_only: bool,
    pub editable: bool,
}

/// Ordered section names shown in Preferences → Shortcuts.
pub const SECTIONS: &[&str] = &["File", "Edit", "View", "Schematic", "Board", "Library Editors", "Assistant"];

const fn spec(id: &'static str, section: &'static str, label: &'static str, defaults: &'static [&'static str], scope: Scope) -> ShortcutSpec {
    ShortcutSpec { id, section, label, defaults, scope, desktop_only: false, editable: true }
}

const fn desktop(id: &'static str, section: &'static str, label: &'static str, defaults: &'static [&'static str], scope: Scope) -> ShortcutSpec {
    ShortcutSpec { id, section, label, defaults, scope, desktop_only: true, editable: true }
}

const fn read_only(id: &'static str, section: &'static str, label: &'static str, defaults: &'static [&'static str]) -> ShortcutSpec {
    ShortcutSpec { id, section, label, defaults, scope: Scope::Everywhere, desktop_only: false, editable: false }
}

/// Static catalog of every shortcut registered in PCBCraft.
/// Actions whose default shortcut came after users could save their own, with the scope it applies
/// in. On load, a saved shortcut of another action that uses such a default keeps it, and the newer
/// action starts unbound until the chord is free again.
const NEWER_DEFAULTS: [(&str, Scope); 15] = [
    (SCHEMATIC_DRAW_BUS, Scope::Schematic),
    (BOARD_NEXT_FINDING, Scope::Board),
    (BOARD_PREVIOUS_FINDING, Scope::Board),
    (BOARD_TOGGLE_LOOP_REMOVAL, Scope::Board),
    (BOARD_ROUTE_PAIR, Scope::Board),
    (BOARD_ROUTE_GROUP, Scope::Board),
    (BOARD_TUNE_LENGTH, Scope::Board),
    (BOARD_ROUTE_OFFSET, Scope::Board),
    (BOARD_RADIUS_UP, Scope::Board),
    (BOARD_RADIUS_DOWN, Scope::Board),
    (BOARD_GAP_UP, Scope::Board),
    (BOARD_GAP_DOWN, Scope::Board),
    (BOARD_ROUTE_CORNERS, Scope::Board),
    (SCHEMATIC_FIND_REPLACE, Scope::Schematic),
    (SCHEMATIC_ROTATE_CW, Scope::Schematic),
];

pub const SHORTCUTS: &[ShortcutSpec] = &[
    // File
    desktop(FILE_NEW, "File", "New project", &["Ctrl+N"], Scope::Everywhere),
    desktop(FILE_OPEN, "File", "Open project", &["Ctrl+O"], Scope::Everywhere),
    spec(FILE_SAVE, "File", "Save / Publish", &["Ctrl+S"], Scope::Everywhere),
    desktop(FILE_SAVE_AS, "File", "Save project as", &["Ctrl+Shift+S"], Scope::Everywhere),
    spec(FILE_PREFERENCES, "File", "Preferences", &["Ctrl+Comma"], Scope::Everywhere),
    desktop(FILE_COMMAND_SEARCH, "File", "Search commands", &["Ctrl+K"], Scope::Everywhere),
    desktop(FILE_QUIT, "File", "Quit", &["Ctrl+Q"], Scope::Everywhere),
    // Edit
    spec(EDIT_UNDO, "Edit", "Undo", &["Ctrl+Z"], Scope::Everywhere),
    spec(EDIT_REDO, "Edit", "Redo", &["Ctrl+Y", "Ctrl+Shift+Z"], Scope::Everywhere),
    read_only(EDIT_COPY, "Edit", "Copy", &["Ctrl+C"]),
    read_only(EDIT_CUT, "Edit", "Cut", &["Ctrl+X"]),
    read_only(EDIT_PASTE, "Edit", "Paste", &["Ctrl+V"]),
    spec(EDIT_PASTE_OPTIONS, "Edit", "Paste options", &["Ctrl+Shift+V"], Scope::Everywhere),
    spec(EDIT_DUPLICATE, "Edit", "Duplicate", &["Ctrl+D"], Scope::Everywhere),
    spec(EDIT_SELECT_ALL, "Edit", "Select all", &["Ctrl+A"], Scope::Everywhere),
    read_only(EDIT_DELETE, "Edit", "Delete", &["Delete"]),
    // View
    spec(VIEW_SWITCH_UNITS, "View", "Switch units", &["Ctrl+U"], Scope::Everywhere),
    spec(VIEW_GRID_FINER, "View", "Finer grid", &["N"], Scope::Everywhere),
    spec(VIEW_GRID_COARSER, "View", "Coarser grid", &["Shift+N"], Scope::Everywhere),
    spec(VIEW_HIGHLIGHT_NET, "View", "Highlight net", &["Backtick"], Scope::Everywhere),
    spec(VIEW_PAN_MODE, "View", "Pan Mode", &[], Scope::Everywhere),
    spec(VIEW_ORBIT_MODE, "View", "Orbit Mode", &[], Scope::Everywhere),
    spec(VIEW_ZOOM_MODE, "View", "Zoom Mode", &[], Scope::Everywhere),
    // Schematic
    spec(SCHEMATIC_ADD_SYMBOL, "Schematic", "Add symbol", &["A"], Scope::Schematic),
    spec(SCHEMATIC_ADD_POWER, "Schematic", "Place power/ground", &["P"], Scope::Schematic),
    spec(SCHEMATIC_DRAW_WIRE, "Schematic", "Draw wire", &["W"], Scope::Schematic),
    spec(SCHEMATIC_DRAW_BUS, "Schematic", "Draw bus", &["B"], Scope::Schematic),
    spec(SCHEMATIC_ADD_TEXT, "Schematic", "Place text", &["T"], Scope::Schematic),
    spec(SCHEMATIC_ADD_LOCAL_LABEL, "Schematic", "Place local label", &["L"], Scope::Schematic),
    spec(SCHEMATIC_ADD_GLOBAL_LABEL, "Schematic", "Place global label", &["Ctrl+L"], Scope::Schematic),
    spec(SCHEMATIC_ADD_HIERARCHICAL_LABEL, "Schematic", "Place hierarchical label", &["H"], Scope::Schematic),
    spec(SCHEMATIC_ADD_SHEET, "Schematic", "Place hierarchical sheet", &["S"], Scope::Schematic),
    spec(SCHEMATIC_MOVE, "Schematic", "Move", &["M"], Scope::Schematic),
    spec(SCHEMATIC_GRAB, "Schematic", "Grab", &["G"], Scope::Schematic),
    spec(SCHEMATIC_ROTATE, "Schematic", "Rotate", &["R"], Scope::Schematic),
    spec(SCHEMATIC_ROTATE_CW, "Schematic", "Rotate clockwise", &["Shift+R"], Scope::Schematic),
    spec(SCHEMATIC_MIRROR_X, "Schematic", "Mirror X", &["X"], Scope::Schematic),
    spec(SCHEMATIC_MIRROR_Y, "Schematic", "Mirror Y", &["Y"], Scope::Schematic),
    spec(SCHEMATIC_EDIT, "Schematic", "Edit fields", &["E"], Scope::Schematic),
    spec(SCHEMATIC_DATASHEET, "Schematic", "Open component datasheet", &["D"], Scope::Schematic),
    spec(SCHEMATIC_NO_CONNECT, "Schematic", "Mark no connect", &["Q"], Scope::Schematic),
    spec(SCHEMATIC_LEAVE_SHEET, "Schematic", "Leave sheet", &["Alt+Backspace"], Scope::Schematic),
    spec(SCHEMATIC_FIND_REPLACE, "Schematic", "Find and replace", &["Ctrl+Alt+F"], Scope::Schematic),
    // Board
    spec(BOARD_ROUTE, "Board", "Route track", &["X"], Scope::Board),
    spec(BOARD_ROUTE_PAIR, "Board", "Route differential pair", &["6"], Scope::Board),
    spec(BOARD_ROUTE_GROUP, "Board", "Route track group", &["Shift+X"], Scope::Board),
    spec(BOARD_TUNE_LENGTH, "Board", "Tune length", &["7"], Scope::Board),
    spec(BOARD_VIA, "Board", "Place via", &["Ctrl+Shift+X"], Scope::Board),
    spec(BOARD_MEASURE, "Board", "Measure distance", &["Ctrl+Shift+M"], Scope::Board),
    spec(BOARD_POUR_COPPER, "Board", "Pour copper", &["B"], Scope::Board),
    spec(BOARD_REMOVE_POURS, "Board", "Remove pours", &["Ctrl+B"], Scope::Board),
    spec(BOARD_FRONT_LAYER, "Board", "Front copper layer", &["PageUp"], Scope::Board),
    spec(BOARD_BACK_LAYER, "Board", "Back copper layer", &["PageDown"], Scope::Board),
    // Browsers reserve F3 for Find next.
    spec(BOARD_NEXT_FINDING, "Board", "Next finding", if cfg!(target_arch = "wasm32") { &["F8"] } else { &["F3"] }, Scope::Board),
    spec(BOARD_PREVIOUS_FINDING, "Board", "Previous finding", if cfg!(target_arch = "wasm32") { &["Shift+F8"] } else { &["Shift+F3"] }, Scope::Board),
    spec(BOARD_NEXT_LAYER, "Board", "Next layer", &["Plus"], Scope::Board),
    spec(BOARD_PREV_LAYER, "Board", "Previous layer", &["Minus"], Scope::Board),
    spec(BOARD_MOVE, "Board", "Move", &["M"], Scope::Board),
    spec(BOARD_ROTATE_CCW, "Board", "Rotate counterclockwise", &["R"], Scope::Board),
    spec(BOARD_ROTATE_CW, "Board", "Rotate clockwise", &["Shift+R"], Scope::Board),
    spec(BOARD_FLIP, "Board", "Flip", &["F"], Scope::Board),
    spec(BOARD_SELECT_CONNECTED, "Board", "Select connected copper", &["U"], Scope::Board),
    spec(BOARD_DRAG_TRACK, "Board", "Drag track segment", &["D"], Scope::Board),
    spec(BOARD_TOGGLE_LOOP_REMOVAL, "Board", "Toggle automatic loop removal while routing", &["Shift+D"], Scope::Board),
    spec(BOARD_ROUTE_OFFSET, "Board", "Turn or step sideways while routing", &["O"], Scope::Board),
    spec(BOARD_RADIUS_UP, "Board", "Larger corner radius while routing", &["Period"], Scope::Board),
    spec(BOARD_RADIUS_DOWN, "Board", "Smaller corner radius while routing", &["Comma"], Scope::Board),
    // Alt keeps these on the same keys in layouts where Shift turns the period into another character.
    spec(BOARD_GAP_UP, "Board", "Larger track gap while routing a group", &["Alt+Period"], Scope::Board),
    spec(BOARD_GAP_DOWN, "Board", "Smaller track gap while routing a group", &["Alt+Comma"], Scope::Board),
    spec(BOARD_ROUTE_CORNERS, "Board", "Switch 45° and 90° corners while routing", &["Ctrl+Slash"], Scope::Board),
    spec(BOARD_VIEW_PRESET_ALL, "Board", "View preset: all layers", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_TOP, "Board", "View preset: top side", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_BOTTOM, "Board", "View preset: bottom side", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_INNER, "Board", "View preset: inner copper", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_TOP_ASSEMBLY, "Board", "View preset: top assembly", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_BOTTOM_ASSEMBLY, "Board", "View preset: bottom assembly", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_SAVED_1, "Board", "View preset: saved 1", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_SAVED_2, "Board", "View preset: saved 2", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_SAVED_3, "Board", "View preset: saved 3", &[], Scope::Board),
    spec(BOARD_VIEW_PRESET_SAVED_4, "Board", "View preset: saved 4", &[], Scope::Board),
    // Library Editors
    spec(LIBRARY_PLACE_PIN_PAD, "Library Editors", "Place pin / pad", &["P"], Scope::LibraryEditor),
    spec(LIBRARY_PLACE_LINE, "Library Editors", "Draw line", &["L"], Scope::LibraryEditor),
    spec(LIBRARY_PLACE_TEXT, "Library Editors", "Place text", &["T"], Scope::LibraryEditor),
    spec(LIBRARY_PLACE_COURTYARD, "Library Editors", "Draw courtyard", &["C"], Scope::LibraryEditor),
    spec(LIBRARY_MOVE, "Library Editors", "Move", &["M"], Scope::LibraryEditor),
    spec(LIBRARY_ROTATE_CCW, "Library Editors", "Rotate counterclockwise", &["R"], Scope::LibraryEditor),
    spec(LIBRARY_ROTATE_CW, "Library Editors", "Rotate clockwise", &["Shift+R"], Scope::LibraryEditor),
    spec(LIBRARY_PROPERTIES, "Library Editors", "Properties", &["E"], Scope::LibraryEditor),
    // Assistant
    desktop(ASSISTANT_TOGGLE, "Assistant", "Toggle Assistant", &["Ctrl+Shift+A"], Scope::Everywhere),
    desktop(ASSISTANT_NEW_CHAT, "Assistant", "New Assistant chat", &["Ctrl+Shift+L"], Scope::Everywhere),
];

/// Look up a shortcut specification by action id.
pub fn find_spec(id: &str) -> Option<&'static ShortcutSpec> {
    SHORTCUTS.iter().find(|spec| spec.id == id)
}

/// Iterator over catalog entries visible on the current target in `section`.
pub fn entries_in_section(section: &str) -> impl Iterator<Item = &'static ShortcutSpec> {
    entries_in_section_for_browser(section, cfg!(target_arch = "wasm32"))
}

/// Iterator over catalog entries in `section`, omitting desktop-only entries when `in_browser`.
pub fn entries_in_section_for_browser(section: &str, in_browser: bool) -> impl Iterator<Item = &'static ShortcutSpec> {
    SHORTCUTS.iter().filter(move |spec| spec.section == section && spec.available_on(in_browser))
}

impl ShortcutSpec {
    // On web only the Symbol and Footprint editors dispatch Save (Download Library Item).
    fn scope_on(&self, web: bool) -> Scope {
        if web && self.id == FILE_SAVE { Scope::LibraryEditor } else { self.scope }
    }

    fn available_on(&self, web: bool) -> bool {
        !web || !self.desktop_only
    }
}

/// Workspace scope of `id`, defaulting to `Scope::Everywhere` for unknown ids.
pub fn scope(id: &str) -> Scope {
    scope_on(id, cfg!(target_arch = "wasm32"))
}

fn scope_on(id: &str, web: bool) -> Scope {
    find_spec(id).map_or(Scope::Everywhere, |spec| spec.scope_on(web))
}

/// Whether two workspace scopes conflict if assigned the same chord.
pub fn scopes_clash(a: Scope, b: Scope) -> bool {
    a == b || a == Scope::Everywhere || b == Scope::Everywhere
}

/// Whether two action ids cannot share a chord.
pub fn clash(a: &str, b: &str) -> bool {
    scopes_clash(scope(a), scope(b))
}

/// Error returned when a shortcut binding mutation is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindError {
    UnknownAction(String),
    ReadOnly(&'static str),
    InvalidKey(String),
    Reserved(String),
    BrowserOwned(String),
    TooManyKeys { id: &'static str, max: usize },
    Conflict { key: String, holders: Vec<&'static str> },
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownAction(id) => write!(f, "unknown shortcut action `{id}`"),
            Self::ReadOnly(id) => write!(f, "shortcut `{id}` cannot be rebound"),
            Self::InvalidKey(key) => write!(f, "unknown shortcut key `{key}`"),
            Self::Reserved(key) => write!(f, "{key} is reserved by PCBCraft"),
            Self::BrowserOwned(key) => write!(f, "{key} is reserved by the browser"),
            Self::TooManyKeys { id, max } => write!(f, "`{id}` already has the maximum of {max} shortcuts"),
            Self::Conflict { key, holders } => {
                let names: Vec<&str> = holders.iter().map(|id| find_spec(id).map_or(*id, |spec| spec.label)).collect();
                write!(f, "{key} is already used by {}", names.join(", "))
            }
        }
    }
}

impl std::error::Error for BindError {}

/// Settle period after releasing a recorded chord before committing it.
/// This is an editor affordance, not a runtime shortcut activation delay.
pub const RECORD_SETTLE_SECONDS: f64 = 1.0;

/// State machine for click-to-record shortcut capture in Preferences → Shortcuts.
#[derive(Clone, Debug, Default)]
struct Recorder {
    key: Option<egui::Key>,
    modifiers: egui::Modifiers,
    /// Timestamp when all keys and modifiers first became released after capturing a key.
    released_at: Option<f64>,
}

/// Native clipboard action translated by `egui-winit` before key events reach the recorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipboardAction {
    Copy,
    Cut,
    Paste,
}

impl ClipboardAction {
    /// Return the user-facing refusal for a translated action without using clipboard contents.
    fn reserved_message(self) -> &'static str {
        match self {
            Self::Copy => "Copy shortcut is reserved by PCBCraft",
            Self::Cut => "Cut shortcut is reserved by PCBCraft",
            Self::Paste => "Paste shortcut is reserved by PCBCraft",
        }
    }
}

/// Outcome of advancing [`Recorder`] with one frame's input state.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Recording {
    Waiting,
    Cancelled,
    MultipleKeys,
    UnsupportedMacControl,
    ReservedClipboard(ClipboardAction),
    Complete(String),
}

impl Recorder {
    /// Reset the recorder for a fresh capture session.
    fn start(&mut self) {
        self.key = None;
        self.modifiers = egui::Modifiers::NONE;
        self.released_at = None;
    }

    /// Track modifier state: before an ordinary key is pressed, preview only currently held
    /// modifiers; once a key is captured, accumulate modifiers and reset the settle timer when
    /// they change.
    fn add_modifiers(&mut self, modifiers: egui::Modifiers) {
        if self.key.is_none() {
            self.modifiers = modifiers;
        } else {
            let combined = self.modifiers | modifiers;
            if combined != self.modifiers {
                self.modifiers = combined;
                self.released_at = None;
            }
        }
    }

    /// Live preview label shown inside the active capture button (`Ctrl+Shift+…`, `Ctrl+J…`),
    /// or `None` before any key or modifier is held.
    fn preview(&self) -> Option<String> {
        match self.key {
            Some(key) => Some(format!("{}…", shortcuts::chord_label(&key_name(key, self.modifiers)))),
            None if !self.modifiers.is_none() => Some(format!("{}…", shortcuts::chord_label(&modifier_prefix(self.modifiers, None)))),
            None => None,
        }
    }

    /// Inline status hint describing what the recorder is waiting for.
    fn hint(&self, input: &egui::InputState) -> &'static str {
        if self.key.is_none() {
            if self.modifiers.is_none() { "Press a key combination…" } else { "Press a key to complete the shortcut…" }
        } else if !input.keys_down.is_empty() || !input.modifiers.is_none() {
            "Release keys…"
        } else {
            "Saving shortcut…"
        }
    }

    /// Advance the recorder on the current platform.
    fn update(&mut self, input: &egui::InputState) -> Recording {
        self.update_on(input, cfg!(target_os = "windows"), cfg!(target_os = "macos"))
    }

    /// Advance the recorder with explicit platform control (Windows AltGr normalization and macOS
    /// physical-Control rejection) for testing.
    fn update_on(&mut self, input: &egui::InputState, windows: bool, mac: bool) -> Recording {
        if input.events.iter().any(|event| matches!(event, egui::Event::WindowFocused(false))) {
            self.start();
            return Recording::Cancelled;
        }
        let mut altgr = altgr_at_start(input);
        for event in &input.events {
            if let egui::Event::Key { key: egui::Key::AltRight, pressed, .. } = event {
                altgr = *pressed;
            }
            let chord = |modifiers: &egui::Modifiers| with_altgr(*modifiers, altgr, windows);
            match event {
                // Translated clipboard events (Ctrl/Cmd+C/X/V, dedicated Copy/Cut/Paste keys,
                // and Windows Shift+Delete / Ctrl+Insert / Shift+Insert aliases) never inspect or
                // log clipboard contents; cancel any pending candidate and refuse them inline.
                egui::Event::Copy => {
                    self.start();
                    return Recording::ReservedClipboard(ClipboardAction::Copy);
                }
                egui::Event::Cut => {
                    self.start();
                    return Recording::ReservedClipboard(ClipboardAction::Cut);
                }
                egui::Event::Paste(_) | egui::Event::PasteImage(_) => {
                    self.start();
                    return Recording::ReservedClipboard(ClipboardAction::Paste);
                }
                egui::Event::ModifiersChanged(modifiers) => self.add_modifiers(chord(modifiers)),
                // Physical modifier keys carry modifier state and must never occupy the
                // ordinary-key slot of a chord.
                egui::Event::Key {
                    key:
                        egui::Key::ShiftLeft
                        | egui::Key::ShiftRight
                        | egui::Key::ControlLeft
                        | egui::Key::ControlRight
                        | egui::Key::AltLeft
                        | egui::Key::AltRight
                        | egui::Key::SuperLeft
                        | egui::Key::SuperRight,
                    pressed,
                    modifiers,
                    ..
                } => {
                    if *pressed && self.key.is_some() {
                        self.released_at = None;
                    }
                    self.add_modifiers(chord(modifiers));
                }
                egui::Event::Key { key, pressed, repeat, modifiers, .. } => {
                    let modifiers = chord(modifiers);
                    if *pressed && *key == egui::Key::Escape {
                        self.start();
                        return Recording::Cancelled;
                    }
                    if *pressed && !repeat {
                        if self.key.is_some_and(|previous| previous != *key) {
                            self.start();
                            return Recording::MultipleKeys;
                        }
                        if self.key.is_none() {
                            self.key = Some(*key);
                            self.modifiers = modifiers;
                        }
                        self.released_at = None;
                    }
                    self.add_modifiers(modifiers);
                }
                _ => {}
            }
        }
        self.add_modifiers(with_altgr(input.modifiers, altgr, windows));
        if let Some(key) = self.key {
            if input.keys_down.is_empty() && input.modifiers.is_none() {
                let released_at = *self.released_at.get_or_insert(input.time);
                if input.time - released_at >= RECORD_SETTLE_SECONDS {
                    if mac && self.modifiers.ctrl && !self.modifiers.command {
                        self.start();
                        return Recording::UnsupportedMacControl;
                    }
                    return Recording::Complete(key_name(key, self.modifiers));
                }
            } else {
                self.released_at = None;
            }
        }
        Recording::Waiting
    }
}

/// Sparse shortcut override table and transient Preferences → Shortcuts UI state.
/// Only actions whose bindings differ from their defaults are stored in `custom`;
/// an empty `Vec` represents an explicitly unassigned action.
#[derive(Clone, Debug, Default)]
pub struct Keymap {
    pub custom: BTreeMap<String, Vec<String>>,
    filter: String,
    /// Action id currently waiting for a recorded chord.
    capturing: Option<String>,
    /// Slot index being replaced, or equal to the action's current binding count to append.
    slot: usize,
    recorder: Recorder,
    /// Pending conflict: `(target_id, canonical_key, slot, clashing_holders)`.
    conflict: Option<(String, String, usize, Vec<&'static str>)>,
    message: Option<String>,
}

impl PartialEq for Keymap {
    fn eq(&self, other: &Self) -> bool {
        self.custom == other.custom
    }
}

impl Eq for Keymap {}

impl Keymap {
    /// Construct a keymap holding `custom` overrides with default transient UI state.
    pub(crate) fn from_custom(custom: BTreeMap<String, Vec<String>>) -> Self {
        Self { custom, ..Self::default() }
    }

    /// Whether the Shortcuts page is actively waiting for a key combination.
    pub(crate) fn capturing(&self) -> bool {
        self.capturing.is_some()
    }

    /// The Shortcuts page's local `Filter commands or keys` text, trimmed and lower-cased.
    pub(crate) fn local_filter(&self) -> String {
        self.filter.trim().to_lowercase()
    }

    pub(crate) fn start_capture(&mut self, id: &str, slot: usize) {
        self.slot = slot;
        self.capturing = Some(id.to_owned());
        self.recorder.start();
        self.conflict = None;
        self.message = None;
    }

    /// Cancel any active recording, conflict banner, or status message.
    pub(crate) fn stop_capture(&mut self) {
        self.capturing = None;
        self.recorder.start();
        self.conflict = None;
        self.message = None;
    }

    /// Clear the local Shortcuts filter (used when a global Preferences search jumps here).
    pub(crate) fn clear_filter(&mut self) {
        self.filter.clear();
    }
    /// Parse sparse JSON overrides (`{ "<action_id>": "Ctrl+Shift+J" | ["K1","K2"] | "" }`).
    /// Unknown actions, read-only actions, invalid/reserved keys, and entries beyond the bounds
    /// (`MAX_PERSISTED_ENTRIES`, `MAX_KEY_BYTES`, `MAX_KEYS`) are safely dropped.
    pub fn parse(text: &str) -> Self {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            if !text.trim().is_empty() {
                log::warn!("keymap: ignoring unreadable saved shortcuts");
            }
            return Self::default();
        };
        Self::load(&value)
    }

    /// Load sparse overrides from a parsed JSON value. The complete effective keymap is then
    /// validated: an override that leaves two clashing actions on the same chord is dropped
    /// (restoring that action's defaults) until no exact conflict remains, so a saved transfer is
    /// kept only when the previous holder is explicitly cleared or rebound as well.
    pub fn load(value: &Value) -> Self {
        Self::load_on(value, WINDOWS)
    }

    /// [`Self::load`] for an explicit platform: `windows` selects the Windows reserved chords
    /// ([`is_reserved_on`]) used to validate saved keys, so tests can load either platform's
    /// rules. A `value` that is not a JSON object yields the defaults. Of an object, only the first
    /// `MAX_PERSISTED_ENTRIES` entries are read. An entry is dropped (the action keeps its
    /// defaults) when its id is unknown or read-only, or when [`saved_keys`] rejects it: the value
    /// is neither a string nor an array, a key exceeds `MAX_KEY_BYTES`, or no key is left after
    /// skipping non-string items, keys past `MAX_KEYS`, and keys that are invalid or reserved for
    /// that action on that platform. `""` or `[]` saves an unassigned action. The kept overrides
    /// then pass through [`Self::drop_conflicting_overrides`].
    fn load_on(value: &Value, windows: bool) -> Self {
        Self::load_for_target(value, windows, cfg!(target_arch = "wasm32"))
    }

    fn load_for_target(value: &Value, windows: bool, web: bool) -> Self {
        let mut keymap = Self::default();
        let Some(object) = value.as_object() else {
            return keymap;
        };
        for (id, entry) in object.iter().take(MAX_PERSISTED_ENTRIES) {
            let Some(spec) = find_spec(id) else {
                continue;
            };
            if !spec.editable || !spec.available_on(web) {
                continue;
            }
            let Some(keys) = saved_keys(spec.scope_on(web), entry, windows) else {
                continue;
            };
            keymap.set_keys(spec, keys);
        }
        // Saved shortcuts take priority over newly introduced defaults, in the new action's scope.
        let mut suppressed = Vec::new();
        for (id, scope) in NEWER_DEFAULTS {
            let defaults = keymap.keys(id);
            if !keymap.custom.contains_key(id)
                && SHORTCUTS.iter().any(|spec| {
                    scopes_clash(spec.scope_on(web), scope)
                        && keymap.custom.get(spec.id).is_some_and(|keys| keys.iter().any(|key| defaults.contains(key)))
                })
            {
                suppressed.push(id);
                keymap.custom.insert(id.to_owned(), Vec::new());
            }
        }
        keymap.drop_conflicting_overrides(web);
        for id in suppressed {
            keymap.custom.remove(id);
            if keymap.first_conflict(web).is_some() {
                keymap.custom.insert(id.to_owned(), Vec::new());
            }
        }
        keymap
    }

    /// The first pair of clashing actions (catalog order) sharing an exact chord, if any.
    fn first_conflict(&self, web: bool) -> Option<(&'static str, &'static str)> {
        for (i, a) in SHORTCUTS.iter().enumerate() {
            let a_keys = self.keys_slice(a);
            if !a.available_on(web) || a_keys.is_empty() {
                continue;
            }
            let a_scope = a.scope_on(web);
            for b in &SHORTCUTS[i + 1..] {
                if b.available_on(web) && scopes_clash(a_scope, b.scope_on(web)) && self.keys_slice(b).iter().any(|key| a_keys.contains(key)) {
                    return Some((a.id, b.id));
                }
            }
        }
        None
    }

    /// Drop saved overrides until no two clashing actions share a chord. Of a conflicting pair
    /// the later catalog entry's override is dropped first, else the earlier one's. Each pass
    /// removes one override, so this ends after at most `custom.len()` passes; the defaults alone
    /// never clash (checked by the catalog test).
    fn drop_conflicting_overrides(&mut self, web: bool) {
        while let Some((a, b)) = self.first_conflict(web) {
            let victim = if self.custom.contains_key(b) {
                b
            } else if self.custom.contains_key(a) {
                a
            } else {
                break;
            };
            log::warn!("keymap: saved shortcut for `{victim}` conflicts with another action; restoring its default");
            self.custom.remove(victim);
        }
    }

    /// Serialize only overrides differing from defaults as compact JSON.
    pub fn prefs(&self) -> Value {
        Value::Object(
            self.custom
                .iter()
                .filter(|(id, keys)| find_spec(id).is_some_and(|spec| spec.editable && !keys_match_defaults(keys, spec.defaults)))
                .map(|(id, keys)| (id.clone(), keys_value(keys)))
                .collect(),
        )
    }

    /// Serialize sparse overrides to JSON text for `eframe::Storage`.
    pub fn to_text(&self) -> String {
        serde_json::to_string(&self.prefs()).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Primary effective chord for `id` (the first binding shown in menus, tooltips, and ribbons).
    pub fn effective(&self, id: &str) -> Option<String> {
        self.keys(id).into_iter().next()
    }

    /// All effective canonical chords for `id` (user overrides if present, else static defaults).
    pub fn keys(&self, id: &str) -> Vec<String> {
        if let Some(custom) = self.custom.get(id) {
            return custom.clone();
        }
        find_spec(id).map_or_else(Vec::new, |spec| spec.defaults.iter().map(|k| (*k).to_owned()).collect())
    }

    /// Primary platform-formatted chord label for menus, buttons, and ribbon hints.
    pub fn display_for(&self, id: &str) -> Option<String> {
        self.display_for_platform(id, MAC)
    }

    /// Primary platform-formatted chord label, or `""` when unassigned.
    pub fn display_or_empty(&self, id: &str) -> String {
        self.display_for(id).unwrap_or_default()
    }

    /// Primary platform-formatted chord label for an explicit platform (`mac = true` for macOS).
    pub fn display_for_platform(&self, id: &str, mac: bool) -> Option<String> {
        self.labels(id, mac, cfg!(target_arch = "wasm32")).next()
    }

    /// All platform-formatted chord labels for `id` (e.g. for Preferences → Shortcuts).
    pub fn display_all_for(&self, id: &str) -> Vec<String> {
        self.display_all_for_platform(id, MAC)
    }

    /// All platform-formatted chord labels for `id` on an explicit platform.
    pub fn display_all_for_platform(&self, id: &str, mac: bool) -> Vec<String> {
        self.labels(id, mac, cfg!(target_arch = "wasm32")).collect()
    }

    pub(crate) fn labels(&self, id: &str, mac: bool, browser: bool) -> impl Iterator<Item = String> {
        // Save is desktop-only for projects, but still exports a browser library document.
        let desktop = id != FILE_SAVE && find_spec(id).is_some_and(|spec| spec.desktop_only);
        self.keys(id)
            .into_iter()
            .filter(move |key| !browser || (!desktop && browser_delivers(key)))
            .map(move |key| pcbcraft_chrome::chord_label_for_platform(&key, mac))
    }

    /// Action IDs available on this target and bound to canonical chord `key`.
    pub fn commands_for(&self, key: &str) -> Vec<&'static str> {
        self.commands_for_on(key, cfg!(target_arch = "wasm32"))
    }

    fn commands_for_on(&self, key: &str, web: bool) -> Vec<&'static str> {
        SHORTCUTS.iter().filter(|spec| spec.available_on(web) && self.keys_slice(spec).contains(&key)).map(|spec| spec.id).collect()
    }

    fn keys_slice<'a>(&'a self, spec: &'static ShortcutSpec) -> Vec<&'a str> {
        match self.custom.get(spec.id) {
            Some(custom) => custom.iter().map(String::as_str).collect(),
            None => spec.defaults.to_vec(),
        }
    }

    /// Whether a canonical chord string matches any effective binding of `id`.
    pub fn matches_chord(&self, id: &str, chord: &str) -> bool {
        match self.custom.get(id) {
            Some(custom) => custom.iter().any(|k| k == chord),
            None => find_spec(id).is_some_and(|spec| spec.defaults.contains(&chord)),
        }
    }

    /// Whether an action other than `id` that can run where `id` runs holds `chord` exactly.
    /// Actions in `ignore` never count. A `Scope::LibraryEditor` action runs only in the
    /// Symbol/Footprint definition editors, so actions inactive there ([`DEFINITION_EDITOR_INACTIVE`])
    /// never count for it either; exact bindings on active actions still do.
    fn has_clashing_exact_binding(&self, id: &str, chord: &str, ignore: &[&str]) -> bool {
        let definition_editor = scope(id) == Scope::LibraryEditor;
        self.commands_for(chord).into_iter().any(|other| {
            other != id && !ignore.contains(&other) && !(definition_editor && DEFINITION_EDITOR_INACTIVE.contains(&other)) && clash(other, id)
        })
    }

    /// Whether `id` is bound to the chord `key` + `mods`. On macOS a canonical `Ctrl+` chord
    /// means Command, so physical Control without Command never matches a binding.
    fn matches_mods(&self, id: &str, key: egui::Key, mods: egui::Modifiers, mac: bool) -> bool {
        !(mac && mods.ctrl && !mods.command) && self.matches_chord(id, &key_name(key, mods))
    }

    /// Whether the pressed `key` + `modifiers` runs `id`. Precedence: an exact binding of `id`
    /// always matches; on macOS (`mac`) physical Control without Command never matches a binding
    /// ([`Self::matches_mods`]). A clashing exact holder of the pressed chord
    /// ([`Self::has_clashing_exact_binding`]; actions in `ignore` and, for a library-editor
    /// action, actions inactive in the definition editors do not count) wins over both
    /// fallbacks below. Unless such a holder exists, `Shift+Plus`/`Shift+Equals` match a
    /// `"Plus"` binding (in every mode). Then, only in [`MatchMode::Logical`] or
    /// [`MatchMode::AnyModifier`] and only when the pressed chord is neither reserved nor held
    /// exactly by a clashing action, the event matches after dropping extra modifiers: `Logical`
    /// drops `Alt` and/or `Shift`; `AnyModifier` also drops `Ctrl`/`Cmd`. On macOS a physical
    /// Control press spells no bindable chord, so no exact holder blocks either fallback.
    /// [`MatchMode::Exact`] stops after the exact and `Plus` checks.
    fn matches_key_event_with(&self, id: &str, key: egui::Key, modifiers: egui::Modifiers, mode: MatchMode, ignore: &[&str], mac: bool) -> bool {
        if cfg!(target_arch = "wasm32") && eframe::web_shortcuts::reserved(key, modifiers) {
            return false;
        }
        let name = key_name(key, modifiers);
        if self.matches_mods(id, key, modifiers, mac) {
            return true;
        }
        // On macOS, physical Control alone spells no bindable chord, so no exact holder blocks
        // modifier-tolerant matching (which never keeps that Control; see `matches_mods`).
        let mac_control = mac && modifiers.ctrl && !modifiers.command;
        let clashing = |chord: &str| !mac_control && self.has_clashing_exact_binding(id, chord, ignore);
        if matches!(name.as_str(), "Shift+Plus" | "Shift+Equals") && self.matches_chord(id, "Plus") && !clashing(&name) {
            return true;
        }
        if mode == MatchMode::Exact || is_reserved(&name) || clashing(&name) {
            return false;
        }
        match mode {
            MatchMode::Exact => false,
            MatchMode::Logical => {
                (modifiers.alt && self.matches_mods(id, key, egui::Modifiers { alt: false, ..modifiers }, mac))
                    || (modifiers.shift && self.matches_mods(id, key, egui::Modifiers { shift: false, ..modifiers }, mac))
                    || (modifiers.alt
                        && modifiers.shift
                        && self.matches_mods(id, key, egui::Modifiers { alt: false, shift: false, ..modifiers }, mac))
            }
            MatchMode::AnyModifier => {
                let mut cmd_states = [(modifiers.ctrl, modifiers.mac_cmd, modifiers.command); 3];
                let mut cmd_len = 1;
                if modifiers.ctrl && modifiers.mac_cmd {
                    cmd_states[cmd_len] = (true, false, true);
                    cmd_len += 1;
                }
                if modifiers.ctrl || modifiers.mac_cmd || modifiers.command {
                    cmd_states[cmd_len] = (false, false, false);
                    cmd_len += 1;
                }
                let alt_states = if modifiers.alt { &[true, false][..] } else { &[false][..] };
                let shift_states = if modifiers.shift { &[true, false][..] } else { &[false][..] };
                for &(ctrl, mac_cmd, command) in &cmd_states[..cmd_len] {
                    for &alt in alt_states {
                        for &shift in shift_states {
                            if (ctrl, mac_cmd, command, alt, shift)
                                == (modifiers.ctrl, modifiers.mac_cmd, modifiers.command, modifiers.alt, modifiers.shift)
                            {
                                continue;
                            }
                            let candidate = egui::Modifiers { ctrl, mac_cmd, command, alt, shift };
                            if self.matches_mods(id, key, candidate, mac) {
                                return true;
                            }
                        }
                    }
                }
                false
            }
        }
    }

    /// Whether a single pressed `(key, modifiers)` event matches `id` using logical modifier
    /// matching (exact first, then ignoring extra `Shift`/`Alt` when neither reserved nor owned by
    /// a clashing action, plus `Shift+Plus`/`Shift+Equals` for `"Plus"`).
    pub fn matches_key_event(&self, id: &str, key: egui::Key, modifiers: egui::Modifiers) -> bool {
        self.matches_key_event_with(id, key, modifiers, MatchMode::Logical, &[], MAC)
    }

    /// Like [`Self::matches_key_event`], using an explicit [`MatchMode`].
    pub fn matches_key_event_with_mode(&self, id: &str, key: egui::Key, modifiers: egui::Modifiers, mode: MatchMode) -> bool {
        self.matches_key_event_with(id, key, modifiers, mode, &[], MAC)
    }

    /// Like [`Self::matches_key_event`], ignoring exact bindings on actions in `ignore` that are
    /// inactive or have already had their chance to run in the current dispatch context.
    pub fn matches_key_event_ignoring(&self, id: &str, key: egui::Key, modifiers: egui::Modifiers, ignore: &[&str]) -> bool {
        self.matches_key_event_with(id, key, modifiers, MatchMode::Logical, ignore, MAC)
    }

    /// Like [`Self::matches_key_event`], excluding Windows AltGr text input.
    pub fn matches_chord_key(&self, id: &str, event: ChordKey) -> bool {
        self.matches_chord_key_with_mode(id, event, MatchMode::Logical)
    }

    /// Like [`Self::matches_key_event_with_mode`], excluding AltGr text.
    pub fn matches_chord_key_with_mode(&self, id: &str, event: ChordKey, mode: MatchMode) -> bool {
        !event.from_altgr() && self.matches_key_event_with(id, event.key, event.modifiers, mode, &[], MAC)
    }

    /// Like [`Self::matches_key_event_ignoring`], excluding AltGr text.
    pub fn matches_chord_key_ignoring(&self, id: &str, event: ChordKey, ignore: &[&str]) -> bool {
        !event.from_altgr() && self.matches_key_event_with(id, event.key, event.modifiers, MatchMode::Logical, ignore, MAC)
    }

    /// Whether any of `ids` is bound exactly to the chord of `event` (no modifier tolerance).
    /// Fixed fallbacks (raw clipboard keys, Delete) use it to yield to configured bindings.
    pub fn any_exact(&self, ids: &[&str], event: ChordKey) -> bool {
        ids.iter().any(|id| self.matches_chord_key_with_mode(id, event, MatchMode::Exact))
    }

    /// Whether `input` contains a pressed key event matching `id` (without consuming it).
    pub fn matches(&self, id: &str, input: &egui::InputState) -> bool {
        self.matches_with_mode(id, input, MatchMode::Logical)
    }

    /// Like [`Self::matches`], using an explicit [`MatchMode`].
    pub fn matches_with_mode(&self, id: &str, input: &egui::InputState, mode: MatchMode) -> bool {
        self.matches_with_mode_on(id, input, mode, WINDOWS)
    }

    /// Platform-parameterized variant of [`Self::matches_with_mode`] for deterministic testing.
    pub fn matches_with_mode_on(&self, id: &str, input: &egui::InputState, mode: MatchMode, windows: bool) -> bool {
        chord_keys_on(input, windows).into_iter().any(|event| event.pressed && self.matches_chord_key_with_mode(id, event, mode))
    }

    /// Consume the first pressed key event matching `id` in `ctx`.
    pub fn consume(&self, ctx: &egui::Context, id: &str) -> bool {
        ctx.input_mut(|input| self.consume_in_input(input, id))
    }

    /// Consume a pressed schematic rotate key: R turns counterclockwise and Shift+R clockwise by
    /// default. `None` when neither was pressed.
    pub fn consume_schematic_turn(&self, ctx: &egui::Context) -> Option<QuarterTurn> {
        if self.consume(ctx, SCHEMATIC_ROTATE_CW) {
            Some(QuarterTurn::Clockwise)
        } else {
            self.consume(ctx, SCHEMATIC_ROTATE).then_some(QuarterTurn::Counterclockwise)
        }
    }

    /// Like [`Self::consume`], but while `typing` (a text editor owns the keyboard) only command
    /// chords (`Ctrl`/`Cmd` held) are taken: plain, `Shift`, `Alt`, and AltGr chords produce text
    /// and stay with the editor. When not typing this is exactly [`Self::consume`].
    pub fn consume_unless_typing(&self, ctx: &egui::Context, id: &str, typing: bool) -> bool {
        self.consume_unless_typing_ignoring(ctx, id, typing, &[])
    }

    /// Like [`Self::consume_unless_typing`], ignoring exact bindings on inactive actions listed in
    /// `ignore` (as [`Self::consume_ignoring`] does).
    pub fn consume_unless_typing_ignoring(&self, ctx: &egui::Context, id: &str, typing: bool, ignore: &[&str]) -> bool {
        ctx.input_mut(|input| self.consume_with(input, id, ConsumeOptions { command_only: typing, ..ConsumeOptions::new(ignore) }))
    }

    /// Consume the first pressed key event matching `id` in `ctx`, ignoring exact bindings on
    /// inactive actions listed in `ignore`.
    pub fn consume_ignoring(&self, ctx: &egui::Context, id: &str, ignore: &[&str]) -> bool {
        ctx.input_mut(|input| self.consume_with(input, id, ConsumeOptions::new(ignore)))
    }

    /// Consume the first pressed key event matching any action in `ids`, returning
    /// `(index_in_ids, repeat)` so toggle commands can suppress OS key repeats.
    pub(crate) fn consume_any_with_repeat(&self, input: &mut egui::InputState, ids: &[&str]) -> Option<(usize, bool)> {
        self.consume_any_with_repeat_on(input, ids, WINDOWS)
    }

    /// [`Self::consume_any_with_repeat`] that also returns where the pointer was when the key was
    /// pressed, or `None` when it was outside the window. The pointer can move on in the same frame.
    pub(crate) fn consume_any_with_pointer(&self, input: &mut egui::InputState, ids: &[&str]) -> Option<(usize, bool, Option<egui::Pos2>)> {
        let (event_index, id_index, repeat) = self.find_any(input, ids, WINDOWS)?;
        let pointer = pointer_before(input, event_index);
        take_key_event(input, event_index);
        Some((id_index, repeat, pointer))
    }

    /// Platform-parameterized [`Self::consume_any_with_repeat`].
    fn consume_any_with_repeat_on(&self, input: &mut egui::InputState, ids: &[&str], windows: bool) -> Option<(usize, bool)> {
        let (event_index, id_index, repeat) = self.find_any(input, ids, windows)?;
        take_key_event(input, event_index);
        Some((id_index, repeat))
    }

    /// Find the first pressed key event matching any action in `ids`: its index in `input.events`,
    /// the action's index in `ids` and whether it is a repeat. Changes nothing.
    fn find_any(&self, input: &egui::InputState, ids: &[&str], windows: bool) -> Option<(usize, usize, bool)> {
        let mut altgr = altgr_at_start(input);
        for (index, event) in input.events.iter().enumerate() {
            let egui::Event::Key { key, pressed, repeat, modifiers, .. } = event else {
                continue;
            };
            if *key == egui::Key::AltRight {
                altgr = *pressed;
            }
            // A consumed AltRight transition stays behind as a repeat event (see below).
            if !*pressed || (*repeat && *key == egui::Key::AltRight) {
                continue;
            }
            let raw = *modifiers;
            if suppress_altgr_key(*key, raw, altgr, windows) {
                continue;
            }
            let normalized = if Modifier::of(*key).is_some() { raw } else { with_altgr(raw, altgr, windows) };
            let chord_key = ChordKey { key: *key, pressed: true, repeat: *repeat, raw, modifiers: normalized };
            if let Some(id_index) = ids.iter().position(|id| self.matches_chord_key(id, chord_key)) {
                return Some((index, id_index, *repeat));
            }
        }
        None
    }

    /// Consume the first pressed key event matching `id` in `input`.
    pub fn consume_in_input(&self, input: &mut egui::InputState, id: &str) -> bool {
        self.consume_with(input, id, ConsumeOptions::new(&[]))
    }

    /// Consume the first pressed key event bound exactly to `id` (no modifier tolerance).
    pub fn consume_exact_in_input(&self, input: &mut egui::InputState, id: &str) -> bool {
        self.consume_with(input, id, ConsumeOptions { mode: MatchMode::Exact, ..ConsumeOptions::new(&[]) })
    }

    /// Like [`Self::consume_in_input`], optionally permitting physical `Ctrl` to be held to bypass
    /// the routing grid when the action's chord does not itself use `Ctrl`.
    pub fn consume_in_input_allowing_ctrl_bypass(&self, input: &mut egui::InputState, id: &str, allow_ctrl_bypass: bool) -> bool {
        self.consume_with(input, id, ConsumeOptions { ctrl_bypass: allow_ctrl_bypass, ..ConsumeOptions::new(&[]) })
    }

    /// Platform-parameterized consume used by the unit tests (`mac = false`).
    #[cfg(test)]
    fn consume_in_input_on(&self, input: &mut egui::InputState, id: &str, windows: bool, allow_ctrl_bypass: bool, ignore: &[&str]) -> bool {
        self.consume_with(input, id, ConsumeOptions { windows, mac: false, ctrl_bypass: allow_ctrl_bypass, ..ConsumeOptions::new(ignore) })
    }

    /// Whether an applicable action other than `id` (one that clashes with it and is not in
    /// `ignore`) accepts `key` + `modifiers` with logical modifier matching.
    fn claimed_by_other(&self, id: &str, key: egui::Key, modifiers: egui::Modifiers, ignore: &[&str], mac: bool, web: bool) -> bool {
        let scope = scope_on(id, web);
        SHORTCUTS.iter().any(|other| {
            other.id != id
                && other.available_on(web)
                && !ignore.contains(&other.id)
                && scopes_clash(other.scope_on(web), scope)
                && self.matches_key_event_with(other.id, key, modifiers, MatchMode::Logical, ignore, mac)
        })
    }

    /// Find the first pressed, non-AltRight-repeat key event in `input` that runs `id` and remove
    /// it from `input.events`; return whether one was found (nothing changes otherwise). Events
    /// from Windows AltGr are skipped before matching. With `command_only`, events without
    /// `Ctrl`/`Cmd` and ambiguous Ctrl+Alt text input are skipped. With
    /// `ctrl_bypass`, an event that did not come from AltGr and holds `Ctrl` but not macOS `Cmd`
    /// (so a macOS `Ctrl+Cmd` press never bypasses) is also tried with `Ctrl` stripped, always in
    /// [`MatchMode::Logical`] whatever `options.mode` is; that retry is skipped when the full
    /// chord is reserved, held exactly by a clashing action, or accepted by another clashing
    /// action ([`Self::claimed_by_other`]) while `id` is not bound to exactly the stripped chord. Only the matched event is touched: an
    /// `AltRight` transition is kept and marked as a repeat (so later scans keep its AltGr
    /// history) instead of being removed.
    fn consume_with(&self, input: &mut egui::InputState, id: &str, options: ConsumeOptions<'_>) -> bool {
        let ConsumeOptions { windows, mac, ctrl_bypass, ignore, mode, command_only } = options;
        let mut altgr = altgr_at_start(input);
        let mut matched_index = None;
        for (index, event) in input.events.iter().enumerate() {
            let egui::Event::Key { key, pressed, repeat, modifiers, .. } = event else {
                continue;
            };
            if *key == egui::Key::AltRight {
                altgr = *pressed;
            }
            // A consumed AltRight transition stays behind as a repeat event (see below).
            if !*pressed || (*repeat && *key == egui::Key::AltRight) {
                continue;
            }
            let normalized = *modifiers;
            if suppress_altgr_key(*key, normalized, altgr, windows) {
                continue;
            }
            if command_only
                && (!(normalized.ctrl || normalized.command || normalized.mac_cmd)
                    || (normalized.ctrl && normalized.alt && is_text_producing_key(*key)))
            {
                continue;
            }
            if self.matches_key_event_with(id, *key, normalized, mode, ignore, mac) {
                matched_index = Some(index);
                break;
            }
            if ctrl_bypass && normalized.ctrl && !normalized.mac_cmd {
                let full_chord = key_name(*key, normalized);
                let stripped = egui::Modifiers { ctrl: false, command: false, ..normalized };
                // Alt+Comma with Ctrl held is nearer to an Alt+Comma binding than to a Ctrl+Comma one,
                // which would have to ignore Alt.
                let exact = || self.matches_key_event_with(id, *key, stripped, MatchMode::Exact, ignore, mac);
                if !is_reserved(&full_chord)
                    && !self.has_clashing_exact_binding(id, &full_chord, ignore)
                    && (exact() || !self.claimed_by_other(id, *key, normalized, ignore, mac, cfg!(target_arch = "wasm32")))
                    && self.matches_key_event_with(id, *key, stripped, MatchMode::Logical, ignore, mac)
                {
                    matched_index = Some(index);
                    break;
                }
            }
        }
        let Some(index) = matched_index else {
            return false;
        };
        // Removing an AltRight transition would make later scans read the end-of-frame
        // `keys_down` state for earlier keys (a plain `Q` before AltRight would become AltGr
        // `Ctrl+Alt+Q`). Keep the transition as a repeat event, which no binding matches.
        if let Some(egui::Event::Key { key: egui::Key::AltRight, repeat, .. }) = input.events.get_mut(index) {
            *repeat = true;
        } else {
            input.events.remove(index);
        }
        true
    }

    /// Consume every pressed `key` event that `egui`'s `consume_key(Modifiers::NONE, key)` would
    /// take (no `Ctrl`/`Cmd`; extra `Shift`/`Alt` tolerated) unless its exact chord is bound to
    /// one of `ids` ([`Self::any_exact`]); such an event stays in `input` for that binding's own
    /// dispatch. Fixed keys such as Delete use it to yield to configured bindings.
    pub fn consume_unbound_key(&self, input: &mut egui::InputState, key: egui::Key, ids: &[&str]) -> bool {
        self.consume_unbound_key_on(input, key, egui::Modifiers::NONE, ids, WINDOWS)
    }

    /// Idle selection and hover handlers share the same Delete/Backspace fallback. Leave each
    /// exact schematic or application chord for its own dispatcher, even if it runs later.
    /// Active tools handle their own Backspace gestures separately.
    pub(super) fn consume_schematic_delete(&self, ctx: &egui::Context) -> bool {
        ctx.input_mut(|input| {
            if !input.key_pressed(egui::Key::Delete) && !input.key_pressed(egui::Key::Backspace) {
                return false;
            }
            let actions = active_in(Scope::Schematic);
            self.consume_unbound_key(input, egui::Key::Delete, &actions) || self.consume_unbound_key(input, egui::Key::Backspace, &actions)
        })
    }

    /// Raw Copy/Cut/Paste fallbacks tolerate extra Shift/Alt only when no editable action in
    /// this workspace owns that exact chord. Don't build the action list on idle frames.
    pub(super) fn consume_clipboard_key(&self, input: &mut egui::InputState, key: egui::Key, scope: Scope) -> bool {
        input.key_pressed(key) && self.consume_unbound_key_on(input, key, egui::Modifiers::COMMAND, &active_in(scope), WINDOWS)
    }

    /// Match the fixed shortcut against raw modifiers (so AltGr never creates a Command),
    /// but check each event's normalized chord for an exact binding before consuming it.
    fn consume_unbound_key_on(&self, input: &mut egui::InputState, key: egui::Key, required: egui::Modifiers, ids: &[&str], windows: bool) -> bool {
        // `chord_keys_on` yields exactly one entry per key event, in order.
        let mut chords = chord_keys_on(input, windows).into_iter();
        let mut consumed = false;
        input.events.retain(|event| {
            let egui::Event::Key { key: event_key, pressed, modifiers, .. } = event else {
                return true;
            };
            let chord = chords.next();
            let take =
                *pressed && *event_key == key && modifiers.matches_logically(required) && !chord.is_some_and(|chord| self.any_exact(ids, chord));
            consumed |= take;
            !take
        });
        consumed
    }

    /// Replace all keys of `id` with `key` (or clear `id` when `key` is `""`).
    pub fn bind(&mut self, id: &str, key: &str, replace: bool) -> Result<(), BindError> {
        self.bind_at(id, None, key, replace)
    }

    /// Assign `key` to `id`: as its only key (`slot: None`), or replacing/adding at `slot`
    /// (`""` at a slot removes that key). Refused for unknown, read-only, invalid, or reserved
    /// keys, when exceeding `MAX_KEYS`, or when another clashing action holds `key` unless
    /// `replace` is `true` (which removes `key` from those clashing actions).
    pub fn bind_at(&mut self, id: &str, slot: Option<usize>, key: &str, replace: bool) -> Result<(), BindError> {
        self.bind_at_on(id, slot, key, replace, cfg!(target_arch = "wasm32"))
    }

    /// Validate the completed chord for the target before offering a conflict or moving a binding.
    fn bind_at_on(&mut self, id: &str, slot: Option<usize>, key: &str, replace: bool, web: bool) -> Result<(), BindError> {
        let spec = find_spec(id).ok_or_else(|| BindError::UnknownAction(id.to_owned()))?;
        if !spec.editable || !spec.available_on(web) {
            return Err(BindError::ReadOnly(spec.id));
        }
        let canonical = if key.is_empty() { String::new() } else { canonical_key(key).ok_or_else(|| BindError::InvalidKey(key.to_owned()))? };
        let key = canonical.as_str();
        if browser_owned(key, web) {
            return Err(BindError::BrowserOwned(canonical));
        }
        if !key.is_empty() && reserved_for(spec.scope_on(web), key, WINDOWS) {
            return Err(BindError::Reserved(canonical));
        }
        let mut list = self.keys(spec.id);
        if slot.is_some_and(|n| n >= list.len()) && list.len() >= MAX_KEYS {
            return Err(BindError::TooManyKeys { id: spec.id, max: MAX_KEYS });
        }
        if !key.is_empty() {
            let holders: Vec<_> = self
                .commands_for_on(key, web)
                .into_iter()
                .filter(|other| *other != spec.id && scopes_clash(scope_on(other, web), spec.scope_on(web)))
                .collect();
            if !holders.is_empty() {
                if !replace || holders.iter().any(|holder| find_spec(holder).is_some_and(|s| !s.editable)) {
                    return Err(BindError::Conflict { key: canonical, holders });
                }
                for other in holders {
                    if let Some(other_spec) = find_spec(other) {
                        let mut theirs = self.keys(other);
                        theirs.retain(|existing| existing != key);
                        self.set_keys(other_spec, theirs);
                    }
                }
            }
        }
        match slot {
            None => list = if key.is_empty() { Vec::new() } else { vec![key.to_owned()] },
            Some(n) if n < list.len() && key.is_empty() => {
                list.remove(n);
            }
            Some(n) => match list.get_mut(n) {
                Some(existing) => *existing = key.to_owned(),
                None if !key.is_empty() => list.push(key.to_owned()),
                None => {}
            },
        }
        let mut unique = Vec::new();
        for item in list {
            if !item.is_empty() && !unique.contains(&item) {
                unique.push(item);
            }
        }
        self.set_keys(spec, unique);
        Ok(())
    }

    /// Clear all bindings for `id` (explicitly unassigned).
    pub fn clear(&mut self, id: &str) -> Result<(), BindError> {
        self.bind(id, "", false)
    }

    /// Restore `id` to its default bindings. Refused with [`BindError::Conflict`] (leaving the
    /// keymap unchanged) when another clashing action now holds one of those defaults; rebind
    /// with `replace = true` to take a default back explicitly.
    pub fn reset(&mut self, id: &str) -> Result<(), BindError> {
        let spec = find_spec(id).ok_or_else(|| BindError::UnknownAction(id.to_owned()))?;
        for key in spec.defaults {
            let holders: Vec<&'static str> = self.commands_for(key).into_iter().filter(|other| *other != spec.id && clash(other, spec.id)).collect();
            if !holders.is_empty() {
                return Err(BindError::Conflict { key: (*key).to_owned(), holders });
            }
        }
        self.custom.remove(spec.id);
        Ok(())
    }

    /// Restore every action to its default bindings.
    pub fn reset_all(&mut self) {
        self.custom.clear();
    }

    fn set_keys(&mut self, spec: &'static ShortcutSpec, keys: Vec<String>) {
        if keys_match_defaults(&keys, spec.defaults) {
            self.custom.remove(spec.id);
        } else {
            self.custom.insert(spec.id.to_owned(), keys);
        }
    }

    /// Render the interactive Preferences → Shortcuts editor, or its matching rows inside a
    /// global Preferences search (`searching = true`, `global_query` from Preferences search).
    /// Return whether the catalog matched so the caller can also consider fixed keys.
    pub(crate) fn page(&mut self, ui: &mut egui::Ui, searching: bool, global_query: &str) -> bool {
        let ctx = ui.ctx().clone();
        let probing = settings::is_probing(ui);
        let page_matched = searching && settings::page_matched(ui);
        let mut completed = None;

        // Probe passes only count search hits and must never mutate capture state or eat input.
        if !probing {
            // Focusing the global Preferences search box cancels any active recording.
            if settings::search_focused(ui) && self.capturing.is_some() {
                self.stop_capture();
                ctx.request_repaint();
            }
            // Advance the recorder and swallow key/text/paste events while capturing so nothing
            // leaks into the canvas, filter field, or modal buttons.
            if let Some(id) = self.capturing.clone() {
                match ctx.input(|input| self.recorder.update(input)) {
                    Recording::Waiting => {
                        if let Some(released_at) = self.recorder.released_at {
                            let remaining = ctx.input(|input| RECORD_SETTLE_SECONDS - (input.time - released_at));
                            if remaining > 0.0
                                && let Ok(delay) = std::time::Duration::try_from_secs_f64(remaining)
                            {
                                ctx.request_repaint_after(delay);
                            }
                        }
                    }
                    Recording::Cancelled => {
                        self.capturing = None;
                        self.recorder.start();
                        ctx.request_repaint();
                        // Escape cancels recording without also closing Preferences.
                        ctx.input_mut(|input| input.events.retain(|event| !matches!(event, egui::Event::Key { key: egui::Key::Escape, .. })));
                    }
                    Recording::MultipleKeys => {
                        self.capturing = None;
                        self.recorder.start();
                        self.conflict = None;
                        self.message = Some("Press one key with optional modifiers at a time.".to_owned());
                        ctx.request_repaint();
                    }
                    Recording::UnsupportedMacControl => {
                        self.capturing = None;
                        self.recorder.start();
                        self.conflict = None;
                        self.message = Some("Use Command instead of Control alone on macOS, or combine Control+Command.".to_owned());
                        ctx.request_repaint();
                    }
                    Recording::ReservedClipboard(clipboard) => {
                        self.capturing = None;
                        self.recorder.start();
                        self.conflict = None;
                        self.message = Some(clipboard.reserved_message().to_owned());
                        ctx.request_repaint();
                    }
                    Recording::Complete(name) => {
                        completed = Some((id, self.slot, name));
                    }
                }
                ctx.input_mut(|input| {
                    input.events.retain(|event| {
                        !matches!(
                            event,
                            egui::Event::Key { .. }
                                | egui::Event::Text(_)
                                | egui::Event::Copy
                                | egui::Event::Cut
                                | egui::Event::Paste(_)
                                | egui::Event::PasteImage(_)
                        )
                    });
                });
            }
        }

        // Consume recording input before drawing the field, but let a click on the settle
        // frame cancel the candidate before it can change the bindings.
        if !probing && !searching {
            shortcuts::scope(ui, |ui| {
                let filter = ui
                    .allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), Tokens::get().control_height),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| shortcuts::search_field(ui, egui::Id::unique("pcbcraft_keymap_filter"), &mut self.filter, "Filter commands or keys"),
                    )
                    .inner;
                automation::publish(ui, &filter, "keymap:filter");
                if filter.clicked() || (filter.gained_focus() && self.capturing.is_some()) {
                    self.stop_capture();
                    completed = None;
                    ctx.request_repaint();
                }
            });
        }
        if let Some((id, slot, name)) = completed {
            self.stop_capture();
            ctx.request_repaint();
            if let Err(error) = self.bind_at(&id, Some(slot), &name, false) {
                self.message = Some(error.to_string());
                if let BindError::Conflict { key, holders } = error {
                    self.conflict = Some((id, key, slot, holders));
                }
            }
        }
        let local_query = self.local_filter();
        // Collect matching commands grouped by section in catalog order after any capture commit
        // so the commit frame itself renders up-to-date keycaps, hints, and row actions.
        let mut groups = Vec::new();
        for &section in SECTIONS {
            let mut rows = Vec::new();
            for spec in entries_in_section(section) {
                let keys = self.keys(spec.id);
                if row_matches(spec, &keys, searching, page_matched, global_query, &local_query) {
                    if searching {
                        settings::record_search_hit(ui);
                    }
                    rows.push((spec, keys));
                }
            }
            if !rows.is_empty() {
                groups.push((section, rows));
            }
        }
        if probing || groups.is_empty() {
            return !groups.is_empty();
        }

        let query_key = if searching { global_query.trim().to_lowercase() } else { local_query };
        let mut action: Option<RowAction> = None;
        settings::custom_rows(ui, |ui| {
            shortcuts::scope(ui, |ui| {
                let t = Tokens::get();
                if cfg!(target_arch = "wasm32") {
                    shortcuts::text(ui, "Browser shortcuts (tabs, search, F5, paste) are unavailable.", shortcuts::Text::Hint("browser_keys"));
                }
                if let Some(chosen) = self.outcome(ui) {
                    action = Some(chosen);
                }
                if self.capturing.is_some() {
                    let hint = ctx.input(|input| self.recorder.hint(input));
                    shortcuts::text(ui, hint, shortcuts::Text::Hint("shortcut_capture_state"));
                }

                let bindings_width = groups
                    .iter()
                    .flat_map(|(_, rows)| rows)
                    .map(|(spec, keys)| {
                        let slots = self.shortcut_slots(spec, keys);
                        self.shortcut_width(ui, spec, &slots, keys)
                            + if spec.editable && !keys.is_empty() && keys.len() < MAX_KEYS { t.control_height + t.space_8 } else { 0.0 }
                    })
                    .fold(0.0_f32, f32::max);
                let name_width = groups
                    .iter()
                    .flat_map(|(_, rows)| rows)
                    .map(|(spec, _)| {
                        let base = shortcuts::ContentWidth::label(ui, spec.label) + t.space_16;
                        if self.custom.contains_key(spec.id) {
                            base.max(shortcuts::ContentWidth::label(ui, "Changed by you") + t.space_16 + t.space_8)
                        } else {
                            base
                        }
                    })
                    .fold(t.form_label_width, f32::max);

                let columns = [
                    shortcuts::Column::new("Command", 1.0).flex().min_content_width(name_width).frozen(),
                    shortcuts::Column::new("Shortcuts", 1.5).flex().min_content_width(bindings_width),
                    shortcuts::Column::new("", 0.0).icon_only().min_content_width(t.control_height * 2.0 + t.space_4),
                ];
                let mut row_rects = Vec::new();
                shortcuts::table_custom(ui, "shortcuts", &columns, "No matching shortcuts", |ui, table| {
                    table.headers(ui, |_, _| false);
                    for (section, rows) in &groups {
                        let state = egui::Id::unique("pcbcraft_keymap_group").with(*section);
                        let (previous_query, mut open) = ui.data(|data| data.get_temp::<(String, bool)>(state)).unwrap_or((query_key.clone(), true));
                        if previous_query != query_key
                            || searching
                            || rows.iter().any(|(spec, _)| self.capturing.as_deref() == Some(spec.id) || settings::is_revealing(ui, spec.id))
                        {
                            open = true;
                        }
                        table.group(ui, section, section, rows.len(), &mut open);
                        ui.data_mut(|data| data.insert_temp(state, (query_key.clone(), open)));
                        if open {
                            for (spec, keys) in rows {
                                let row_capturing = self.capturing.as_deref() == Some(spec.id);
                                let response = table.row(ui, spec.id, row_capturing, |row| {
                                    if let Some(chosen) = self.shortcut_row(row, spec, keys) {
                                        action = Some(chosen);
                                    }
                                });
                                row_rects.push((spec.id, response.rect));
                            }
                        }
                    }
                });
                for (id, rect) in row_rects {
                    settings::outline_custom_row(ui, id, rect);
                }
            })
        });

        if action.is_some() {
            ctx.request_repaint();
            self.capturing = None;
            self.recorder.start();
        }
        match action {
            Some(RowAction::Capture(id, slot)) => {
                self.start_capture(&id, slot);
            }
            Some(RowAction::RemoveSlot(id, slot)) => {
                let _ = self.bind_at(&id, Some(slot), "", false);
                self.conflict = None;
                self.message = None;
            }
            Some(RowAction::ClearAll(id)) => {
                let _ = self.clear(&id);
                self.conflict = None;
                self.message = None;
            }
            Some(RowAction::Reset(id)) => {
                // A default now held by another command is refused and leaves the row unchanged;
                // say why rather than appearing to do nothing.
                self.conflict = None;
                self.message = self.reset(&id).err().map(|error| error.to_string());
            }
            Some(RowAction::ReplaceConflict) => {
                if let Some((id, key, slot, _)) = self.conflict.take() {
                    let _ = self.bind_at(&id, Some(slot), &key, true);
                }
                self.message = None;
            }
            Some(RowAction::Cancel) => {
                self.conflict = None;
                self.message = None;
            }
            None => {}
        }
        true
    }

    /// Whether binding `slot` renders its own inline per-slot remove icon next to its keycap.
    /// Single-key rows keep the row-end `Remove` button; multi-key rows show an inline `×` beside
    /// each non-capturing binding plus a distinct row-end `Clear all` button.
    fn slot_removable(&self, spec: &ShortcutSpec, keys: &[String], slot: usize) -> bool {
        spec.editable && keys.len() > 1 && slot < keys.len() && !(self.capturing.as_deref() == Some(spec.id) && slot == self.slot)
    }

    /// Build the visible binding slots for one command row, adding a spare slot only when
    /// unassigned or actively recording an alternate chord.
    fn shortcut_slots(&self, spec: &ShortcutSpec, keys: &[String]) -> Vec<(usize, String)> {
        let mut slots: Vec<_> = keys.iter().enumerate().map(|(slot, key)| (slot, slot_label(key, cfg!(target_arch = "wasm32")))).collect();
        if slots.is_empty() || (spec.editable && slots.len() < MAX_KEYS && self.capturing.as_deref() == Some(spec.id) && self.slot == slots.len()) {
            slots.push((slots.len(), String::new()));
        }
        for (slot, text) in &mut slots {
            if self.capturing.as_deref() == Some(spec.id) && *slot == self.slot {
                *text = self.recorder.preview().unwrap_or_else(|| "Press a key...".to_owned());
            }
        }
        slots
    }

    /// Total horizontal width of all binding keycaps (or active capture button) and per-slot
    /// remove icons in a row.
    fn shortcut_width(&self, ui: &egui::Ui, spec: &ShortcutSpec, slots: &[(usize, String)], keys: &[String]) -> f32 {
        let t = Tokens::get();
        let slot_gap = if keys.len() > 1 { t.space_8 } else { t.space_16 };
        slots
            .iter()
            .map(|(slot, text)| {
                let base = if self.capturing.as_deref() == Some(spec.id) && *slot == self.slot {
                    shortcuts::ContentWidth::button(ui, text)
                } else {
                    shortcuts::shortcut_binding_width(ui, text, "Not assigned")
                };
                if self.slot_removable(spec, keys, *slot) { base + SLOT_REMOVE_GAP + SLOT_REMOVE_SIZE } else { base }
            })
            .sum::<f32>()
            + slots.len().saturating_sub(1) as f32 * slot_gap
    }

    /// Draw the three cells of one shortcut row (command label + customization hint, clickable
    /// binding keycaps + per-slot remove icons + hover/focus `+` button, and row-end
    /// Remove/Clear-all/Reset icon actions).
    fn shortcut_row(&self, row: &mut shortcuts::TableRow<'_>, spec: &ShortcutSpec, keys: &[String]) -> Option<RowAction> {
        let t = Tokens::get();
        let row_capturing = self.capturing.as_deref() == Some(spec.id);
        let mut action = None;
        row.cell(|ui| {
            if self.custom.contains_key(spec.id) {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    shortcuts::text(ui, spec.label, shortcuts::Text::Inline).backing_on_hover_text(spec.id);
                    shortcuts::text(ui, "Changed by you", shortcuts::Text::Hint("shortcut_source"));
                });
            } else {
                shortcuts::text(ui, spec.label, shortcuts::Text::Cell).backing_on_hover_text(spec.id);
            }
        });
        row.cell(|ui| {
            let cell = ui.max_rect();
            let slots = self.shortcut_slots(spec, keys);
            let width = self.shortcut_width(ui, spec, &slots, keys);
            let add_room = if spec.editable && !keys.is_empty() && keys.len() < MAX_KEYS { t.space_8 + t.control_height } else { 0.0 };
            let centered_left = cell.left() + (cell.width() - width).max(0.0) * 0.5;
            let max_left = (cell.right() - width - add_room).max(cell.left());
            let bounds = egui::Rect::from_min_size(
                egui::pos2(centered_left.min(max_left), cell.center().y - t.control_height * 0.5),
                egui::vec2(width, t.control_height),
            );
            let add_id = ui.make_persistent_id(("icon_button", "plus", "Add"));
            let mut focused = ui.memory(|memory| memory.has_focus(add_id));
            let slot_gap = if keys.len() > 1 { t.space_8 } else { t.space_16 };
            ui.scope_builder(
                egui::UiBuilder::new().id_salt("bindings").max_rect(bounds).layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (slot, text) in slots {
                        if slot > 0 {
                            ui.add_space(slot_gap);
                        }
                        let capture = if row_capturing && slot == self.slot {
                            shortcuts::button(ui, &text, shortcuts::Button::Primary)
                                .backing_on_hover_text("Press a key combination, or Esc to cancel")
                        } else {
                            shortcuts::shortcut_binding(ui, &text, "Not assigned", spec.editable).backing_on_hover_text(if spec.editable {
                                "Click, then press the new key"
                            } else {
                                "Built-in shortcut"
                            })
                        };
                        focused |= capture.has_focus();
                        let name = if slot == 0 { format!("keymap:capture:{}", spec.id) } else { format!("keymap:capture:{}:{slot}", spec.id) };
                        automation::publish_enabled(ui, &capture, name, spec.editable);
                        if spec.editable && capture.clicked() {
                            capture.surrender_focus();
                            action = Some(RowAction::Capture(spec.id.to_owned(), slot));
                        }
                        if self.slot_removable(spec, keys, slot) {
                            ui.add_space(SLOT_REMOVE_GAP);
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(SLOT_REMOVE_SIZE, t.control_height), egui::Sense::hover());
                            let button_rect = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(SLOT_REMOVE_SIZE));
                            let label = format!("Remove {text}");
                            let remove =
                                ui.push_id(("slot_remove", slot), |ui| shortcuts::bare_icon_button_at(ui, button_rect, "close", &label)).inner;
                            focused |= remove.has_focus();
                            let remove_name =
                                if slot == 0 { format!("keymap:remove:{}", spec.id) } else { format!("keymap:remove:{}:{slot}", spec.id) };
                            automation::publish(ui, &remove, remove_name);
                            if remove.clicked() {
                                remove.surrender_focus();
                                action = Some(RowAction::RemoveSlot(spec.id.to_owned(), slot));
                            }
                        }
                    }
                },
            );
            if spec.editable && !row_capturing && !keys.is_empty() && keys.len() < MAX_KEYS && (ui.rect_contains_pointer(cell) || focused) {
                let rect = egui::Rect::from_min_size(bounds.right_top() + egui::vec2(t.space_8, 0.0), egui::Vec2::splat(t.control_height));
                let add = shortcuts::bare_icon_button_at(ui, rect, "plus", "Add");
                automation::publish(ui, &add, format!("keymap:add:{}", spec.id));
                if add.clicked() {
                    add.surrender_focus();
                    action = Some(RowAction::Capture(spec.id.to_owned(), keys.len()));
                }
            }
        });
        row.cell(|ui| {
            if !spec.editable {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = t.space_4;
                let modified = !keys_match_defaults(keys, spec.defaults);
                if keys.len() == 1 {
                    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(t.control_height), egui::Sense::hover());
                    let button = shortcuts::bare_icon_button_at(ui, rect, "close", "Remove");
                    automation::publish(ui, &button, format!("keymap:remove:{}", spec.id));
                    if button.clicked() {
                        action = Some(RowAction::RemoveSlot(spec.id.to_owned(), 0));
                    }
                } else if keys.len() > 1 {
                    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(t.control_height), egui::Sense::hover());
                    let button = shortcuts::bare_icon_button_at(ui, rect, "close", "Clear all");
                    automation::publish(ui, &button, format!("keymap:clear:{}", spec.id));
                    if button.clicked() {
                        action = Some(RowAction::ClearAll(spec.id.to_owned()));
                    }
                }
                if modified {
                    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(t.control_height), egui::Sense::hover());
                    let button = shortcuts::bare_icon_button_at(ui, rect, "undo", "Reset");
                    automation::publish(ui, &button, format!("keymap:reset:{}", spec.id));
                    if button.clicked() {
                        action = Some(RowAction::Reset(spec.id.to_owned()));
                    }
                }
            });
        });
        action
    }

    /// Draw the inline recording message (reserved key, multi-key error, or conflict notice)
    /// and, when a chord clashes with another command, the Move / Cancel resolution buttons.
    fn outcome(&self, ui: &mut egui::Ui) -> Option<RowAction> {
        let mut chosen = None;
        if let Some(message) = &self.message {
            shortcuts::text(ui, message, shortcuts::Text::Report("keymap_message", true));
        }
        if let Some((id, key, _, holders)) = &self.conflict {
            let from: Vec<&str> = holders
                .iter()
                .copied()
                .filter(|other| *other != id.as_str() && clash(other, id))
                .map(|other| find_spec(other).map_or(other, |spec| spec.label))
                .collect();
            let target = find_spec(id).map_or(id.as_str(), |spec| spec.label);
            let label = format!("Move {} from {} to {target}", shortcuts::chord_label(key), from.join(", "));
            ui.horizontal_wrapped(|ui| {
                let replace = shortcuts::button(ui, label, shortcuts::Button::Primary);
                automation::publish(ui, &replace, "keymap:conflict:move");
                if replace.clicked() {
                    chosen = Some(RowAction::ReplaceConflict);
                }
                let cancel = shortcuts::button(ui, "Cancel", shortcuts::Button::Normal);
                automation::publish(ui, &cancel, "keymap:conflict:cancel");
                if cancel.clicked() {
                    chosen = Some(RowAction::Cancel);
                }
            });
        }
        chosen
    }
}

/// Compact inline per-slot remove icon sizing for multi-key shortcut rows.
const SLOT_REMOVE_SIZE: f32 = 14.0;
const SLOT_REMOVE_GAP: f32 = 2.0;

/// User interaction picked while drawing [`Keymap::page`], applied after the table layout pass.
enum RowAction {
    Capture(String, usize),
    RemoveSlot(String, usize),
    ClearAll(String),
    Reset(String),
    ReplaceConflict,
    Cancel,
}

/// Whether one shortcut catalog entry matches the local Shortcuts filter or the active global
/// Preferences search (by label, action ID, section name, canonical chord, or platform label).
fn row_matches(spec: &ShortcutSpec, keys: &[String], searching: bool, page_matched: bool, global_query: &str, local_query: &str) -> bool {
    let displayed: Vec<String> = keys.iter().map(|key| shortcuts::chord_label(key)).collect();
    let mac_symbols: Vec<String> =
        keys.iter().filter(|key| key.contains("Ctrl+") || key.contains("Cmd+")).map(|key| key.replace("Ctrl+", "⌘").replace("Cmd+", "⌘")).collect();
    let candidates = || {
        [spec.label, spec.id, spec.section]
            .into_iter()
            .chain(keys.iter().map(String::as_str))
            .chain(displayed.iter().map(String::as_str))
            .chain(mac_symbols.iter().map(String::as_str))
    };
    if searching {
        page_matched || candidates().any(|text| settings::matches_query(global_query, text))
    } else {
        local_query.is_empty() || candidates().any(|text| text.to_lowercase().contains(local_query))
    }
}

/// Whether canonical chord `key` reaches the app as a key event in a browser.
fn browser_delivers(key: &str) -> bool {
    chord(key).is_some_and(|c| eframe::web_shortcuts::delivered(c.logical_key, c.modifiers))
}

/// Keycap text for one assigned chord; in a browser a chord the page never receives says so,
/// and clicking it still records a replacement.
fn slot_label(key: &str, browser: bool) -> String {
    if browser && !browser_delivers(key) { format!("{} (unavailable in browser)", shortcuts::chord_label(key)) } else { shortcuts::chord_label(key) }
}

/// Refuse new assignments for common browser actions that eframe leaves to the browser.
/// Check the canonical chord: the user can press the letter before the modifier, bypassing
/// the browser action during capture but not during dispatch. Keep desktop defaults intact.
fn browser_owned(key: &str, web: bool) -> bool {
    if !web {
        return false;
    }
    let tabs = matches!(key, "Ctrl+T" | "Ctrl+Shift+T" | "Ctrl+W" | "Ctrl+Shift+W" | "Ctrl+Tab" | "Ctrl+Shift+Tab" | "Ctrl+F4");
    // Command+[ and Command+] navigate history. Web Command and Option become Ctrl and Alt.
    let primary = key.strip_prefix("Ctrl+");
    let history = primary == Some(egui::Key::OpenBracket.name()) || primary == Some(egui::Key::CloseBracket.name());
    if history || matches!(key, "Alt+Home" | "Ctrl+Shift+H") {
        return true;
    }
    let cycle_tab = matches!(key, "Ctrl+PageUp" | "Ctrl+PageDown" | "Ctrl+Alt+Left" | "Ctrl+Alt+Right");
    let move_tab = matches!(key, "Ctrl+Shift+PageUp" | "Ctrl+Shift+PageDown");
    // Shifted brackets can arrive as braces depending on the browser's logical key translation.
    let brackets = key
        .strip_prefix("Ctrl+Shift+")
        .is_some_and(|name| ["[", "]", "{", "}"].into_iter().filter_map(egui::Key::from_name).any(|key| key.name() == name));
    let select_tab = matches!(key, "Ctrl+1" | "Ctrl+2" | "Ctrl+3" | "Ctrl+4" | "Ctrl+5" | "Ctrl+6" | "Ctrl+7" | "Ctrl+8" | "Ctrl+9");
    let windows = matches!(key, "Ctrl+N" | "Ctrl+Shift+N" | "Ctrl+Q" | "Ctrl+Shift+Q" | "Alt+F4" | "Ctrl+H" | "Ctrl+Alt+H" | "Ctrl+M");
    // Source, bookmark, Mac history and profile switcher overlap editable PCB defaults.
    // Only refuse new assignments; loading or restoring those defaults is still valid.
    if matches!(key, "Ctrl+U" | "Ctrl+D" | "Ctrl+Y" | "Ctrl+Shift+M") {
        return true;
    }
    let full_screen = matches!(key, "Ctrl+Cmd+F" | "F11");
    let pages = matches!(key, "Ctrl+J" | "Ctrl+Shift+B" | "Ctrl+Shift+O" | "Ctrl+Alt+B" | "Ctrl+Shift+D" | "Ctrl+Shift+Delete" | "F1");
    let mac_pages = matches!(key, "Ctrl+Alt+U" | "Ctrl+Alt+P" | "Ctrl+Alt+N" | "Alt+Shift+N" | "Ctrl+Alt+Up" | "Ctrl+Alt+Down");
    let menus = matches!(key, "F6" | "Shift+F6" | "Ctrl+F6" | "F7" | "F10" | "Shift+Escape" | "Alt+F" | "Alt+E" | "Alt+Shift+T" | "Ctrl+Shift+A");
    let dialogs = matches!(key, "Alt+Shift+I" | "Ctrl+Alt+Shift+I" | "Alt+Shift+A" | "Ctrl+Alt+Shift+A");
    let search = matches!(key, "Ctrl+K" | "Ctrl+E" | "Ctrl+L" | "Alt+D" | "Ctrl+F" | "Ctrl+Alt+F" | "Ctrl+G" | "Ctrl+Shift+G" | "F3" | "Shift+F3");
    let reload = matches!(key, "F5" | "Ctrl+F5" | "Shift+F5" | "Ctrl+Shift+F5" | "Ctrl+R" | "Ctrl+Shift+R");
    let zoom = matches!(key, "Ctrl+Plus" | "Ctrl+Shift+Plus" | "Ctrl+Equals" | "Ctrl+Shift+Equals" | "Ctrl+Minus" | "Ctrl+0");
    let tools = matches!(key, "F12" | "Ctrl+Shift+C" | "Ctrl+Shift+E" | "Ctrl+Shift+I" | "Ctrl+Shift+J" | "Ctrl+Shift+K");
    let mac_tools = matches!(key, "Ctrl+Alt+C" | "Ctrl+Alt+E" | "Ctrl+Alt+I" | "Ctrl+Alt+J" | "Ctrl+Alt+K");
    let clipboard = matches!(key, "Ctrl+C" | "Ctrl+X" | "Ctrl+V" | "Ctrl+Shift+V");
    let tab_keys = tabs || cycle_tab || move_tab || brackets || select_tab;
    let window_keys = windows || full_screen || pages || mac_pages || menus || dialogs;
    tab_keys || window_keys || search || reload || zoom || tools || mac_tools || clipboard
}

/// Whether `key` (in canonical form) is reserved and cannot be bound on this platform.
pub fn is_reserved(key: &str) -> bool {
    is_reserved_on(key, WINDOWS)
}

/// Platform-parameterized variant of [`is_reserved`]: [`WINDOWS_RESERVED`] applies on Windows only.
pub fn is_reserved_on(key: &str, windows: bool) -> bool {
    RESERVED.contains(&key) || (windows && (WINDOWS_RESERVED.contains(&key) || is_windows_clipboard_alias(key)))
}

/// Protect fixed canvas gestures only in scopes where they can run.
fn reserved_for(scope: Scope, key: &str, windows: bool) -> bool {
    is_reserved_on(key, windows)
        || (scopes_clash(scope, Scope::Schematic) && SCHEMATIC_ZOOM.contains(&key))
        || (scopes_clash(scope, Scope::Board) && key == "Shift+Space")
}

fn keys_match_defaults(keys: &[String], defaults: &[&str]) -> bool {
    keys.len() == defaults.len() && keys.iter().map(String::as_str).eq(defaults.iter().copied())
}

/// A command's keys as persisted in sparse JSON: `""` (unassigned), one string, or an array.
fn keys_value(keys: &[String]) -> Value {
    match keys {
        [] => json!(""),
        [key] => json!(key),
        _ => json!(keys),
    }
}

/// Decode one persisted override value (`""`, a single chord string, or an array of chords).
fn saved_keys(scope: Scope, v: &Value, windows: bool) -> Option<Vec<String>> {
    let raw: Vec<&str> = match v {
        Value::String(key) => vec![key.as_str()],
        Value::Array(keys) => keys.iter().filter_map(Value::as_str).filter(|k| !k.is_empty()).take(MAX_KEYS).collect(),
        _ => return None,
    };
    if raw.iter().any(|key| key.len() > MAX_KEY_BYTES) {
        log::warn!("keymap: saved shortcut exceeds {MAX_KEY_BYTES} bytes; binding ignored");
        return None;
    }
    if matches!(v, Value::String(s) if s.is_empty()) || matches!(v, Value::Array(a) if a.is_empty()) {
        return Some(Vec::new());
    }
    let mut keys = Vec::new();
    for key in raw.into_iter().filter(|key| !key.is_empty()) {
        let Some(canonical) = canonical_key(key).filter(|k| !reserved_for(scope, k, windows)) else {
            log::warn!("keymap: invalid or reserved saved shortcut ignored");
            continue;
        };
        if !keys.contains(&canonical) {
            keys.push(canonical);
        }
    }
    if keys.is_empty() { None } else { Some(keys) }
}

/// Canonicalize a chord string independent of case and modifier order.
/// Keeps the primary Ctrl/Cmd alias (`Ctrl+`), explicit `Ctrl+Cmd+` when both are held on macOS,
/// `Alt+`, `Shift+`, and normalized modifier-key names.
pub fn canonical_key(text: &str) -> Option<String> {
    chord(text).map(|shortcut| key_name(shortcut.logical_key, shortcut.modifiers))
}

/// Parse a chord string into an `egui::KeyboardShortcut`.
pub fn chord(text: &str) -> Option<egui::KeyboardShortcut> {
    if text.len() > MAX_KEY_BYTES {
        return None;
    }
    let text = text.trim();
    if text.is_empty() || (text.starts_with('+') && text != "+") {
        return None;
    }
    let (prefix, name) = if text == "+" {
        ("", "+")
    } else if let Some(prefix) = text.strip_suffix("++") {
        (prefix, "+")
    } else {
        text.rsplit_once('+').unwrap_or(("", text))
    };
    let mut mods = egui::Modifiers::NONE;
    if !prefix.is_empty() {
        for part in prefix.split('+') {
            match part.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods.ctrl = true,
                "cmd" | "command" => mods.mac_cmd = true,
                "alt" | "option" => mods.alt = true,
                "shift" => mods.shift = true,
                _ => return None,
            }
        }
    }
    mods.command = mods.ctrl || mods.mac_cmd;
    let name = name.trim();
    let key = match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" if !mods.ctrl && !mods.mac_cmd => egui::Key::ControlLeft,
        "cmd" | "command" if !mods.ctrl && !mods.mac_cmd => egui::Key::SuperLeft,
        "alt" | "option" if !mods.alt => egui::Key::AltLeft,
        "shift" if !mods.shift => egui::Key::ShiftLeft,
        "esc" => egui::Key::Escape,
        "return" => egui::Key::Enter,
        _ => egui::Key::ALL.iter().copied().find(|key| key.name().eq_ignore_ascii_case(name)).or_else(|| egui::Key::from_name(name))?,
    };
    Some(egui::KeyboardShortcut::new(mods, key))
}

/// Format a key press as its canonical chord name: `E`, `Shift+E`, `Ctrl+Alt+K`, `F5`, `Delete`.
pub fn key_name(key: egui::Key, mods: egui::Modifiers) -> String {
    let modifier = Modifier::of(key);
    let mut s = modifier_prefix(mods, modifier);
    s.push_str(modifier.map_or_else(|| key.name(), |m| m.name()));
    s
}

/// Format modifier prefixes before a key name, omitting the key's own modifier when the key
/// itself is a modifier.
pub fn modifier_prefix(mods: egui::Modifiers, modifier: Option<Modifier>) -> String {
    let mut s = String::new();
    if (mods.command || mods.ctrl) && modifier != Some(Modifier::Ctrl) {
        s.push_str("Ctrl+");
    }
    // Keep the Ctrl/Cmd alias for primary chords, while preserving physical Ctrl+Cmd on macOS.
    if mods.mac_cmd && mods.ctrl && modifier != Some(Modifier::Ctrl) {
        s.push_str("Cmd+");
    }
    if mods.alt && modifier != Some(Modifier::Alt) {
        s.push_str("Alt+");
    }
    if mods.shift && modifier != Some(Modifier::Shift) {
        s.push_str("Shift+");
    }
    s
}

/// A key event as shortcut dispatch sees it ([`chord_keys`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChordKey {
    pub key: egui::Key,
    pub pressed: bool,
    pub repeat: bool,
    /// Raw modifiers egui reported with the key.
    pub raw: egui::Modifiers,
    /// Normalized modifiers with Windows AltGr mapped to Ctrl+Alt ([`with_altgr`]).
    pub modifiers: egui::Modifiers,
}

impl ChordKey {
    /// Whether `modifiers` was synthesized by Windows AltGr normalization ([`with_altgr`]),
    /// where the raw event lacked `Ctrl`/`Alt`. Such events are text, not shortcuts.
    pub fn from_altgr(self) -> bool {
        self.modifiers != self.raw
    }
}

/// Normalize Windows AltGr (`AltRight` held without explicit `alt`/`ctrl`/`mac_cmd`/`command`
/// flags) to `Ctrl+Alt` for shortcut matching while leaving text input and non-Windows platforms
/// unchanged.
pub fn with_altgr(mods: egui::Modifiers, altgr: bool, windows: bool) -> egui::Modifiers {
    if windows && altgr && !mods.alt && !mods.ctrl && !mods.mac_cmd && !mods.command {
        egui::Modifiers { alt: true, ctrl: true, command: true, ..mods }
    } else {
        mods
    }
}

// Right Alt on a Windows layout without AltGr still runs Leave sheet.
// Backspace cannot produce a layout character; keep printable keys guarded.
fn suppress_altgr_key(key: egui::Key, raw: egui::Modifiers, altgr: bool, windows: bool) -> bool {
    windows && altgr && Modifier::of(key).is_none() && !(key == egui::Key::Backspace && raw.alt)
}

/// Keys that can produce text (including AltGr characters on European layouts).
/// Non-text keys such as function and navigation keys cannot produce AltGr text
/// and remain available as `Ctrl+Alt` commands while typing.
fn is_text_producing_key(key: egui::Key) -> bool {
    matches!(key, egui::Key::Space | egui::Key::IntlBackslash) || (egui::Key::Colon..=egui::Key::Z).contains(&key)
}

/// Remove the key event at `index`. An AltRight transition is kept as a repeat event, as
/// [`Keymap::consume_with`] does, so later scans keep the AltGr history of earlier keys.
fn take_key_event(input: &mut egui::InputState, index: usize) {
    if let Some(egui::Event::Key { key: egui::Key::AltRight, repeat, .. }) = input.events.get_mut(index) {
        *repeat = true;
    } else {
        input.events.remove(index);
    }
}

/// Where the pointer was just before the event at `index`: its last place earlier in this frame,
/// or else where the previous frame left it. `None` when it was outside the window.
fn pointer_before(input: &egui::InputState, index: usize) -> Option<egui::Pos2> {
    let earlier = input.events.iter().take(index).rev().find_map(|event| match event {
        egui::Event::PointerMoved(pos) | egui::Event::PointerButton { pos, .. } => Some(Some(*pos)),
        egui::Event::PointerGone => Some(None),
        _ => None,
    });
    earlier.unwrap_or_else(|| input.pointer.latest_pos().map(|latest| latest - input.pointer.delta()))
}

/// Whether `AltRight` was already down before the frame's first event.
fn altgr_at_start(input: &egui::InputState) -> bool {
    input
        .events
        .iter()
        .find_map(|e| match e {
            egui::Event::Key { key: egui::Key::AltRight, pressed, .. } => Some(!pressed),
            _ => None,
        })
        .unwrap_or_else(|| input.keys_down.contains(&egui::Key::AltRight))
}

/// The frame's key events in order with Windows AltGr normalized to `Ctrl+Alt`.
pub fn chord_keys(input: &egui::InputState) -> Vec<ChordKey> {
    chord_keys_on(input, cfg!(target_os = "windows"))
}

/// Platform-parameterized variant of [`chord_keys`] for deterministic testing.
pub fn chord_keys_on(input: &egui::InputState, windows: bool) -> Vec<ChordKey> {
    let mut altgr = altgr_at_start(input);
    input
        .events
        .iter()
        .filter_map(|e| {
            let egui::Event::Key { key, pressed, repeat, modifiers, .. } = e else {
                return None;
            };
            if *key == egui::Key::AltRight {
                altgr = *pressed;
            }
            let raw = *modifiers;
            let modifiers = if Modifier::of(*key).is_some() { raw } else { with_altgr(raw, altgr, windows) };
            // A consumed AltRight transition is kept as a repeat event only for AltGr history.
            let text = suppress_altgr_key(*key, raw, altgr, windows);
            let pressed = *pressed && !text && !(*repeat && *key == egui::Key::AltRight);
            Some(ChordKey { key: *key, pressed, repeat: *repeat, raw, modifiers })
        })
        .collect()
}

/// Collapsed modifier category for a physical modifier key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
}

impl Modifier {
    pub fn of(key: egui::Key) -> Option<Self> {
        match key {
            egui::Key::ShiftLeft | egui::Key::ShiftRight => Some(Self::Shift),
            egui::Key::ControlLeft | egui::Key::ControlRight => Some(Self::Ctrl),
            egui::Key::AltLeft | egui::Key::AltRight => Some(Self::Alt),
            egui::Key::SuperLeft | egui::Key::SuperRight => Some(Self::Ctrl),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
            Self::Shift => "Shift",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_chord_parsing_and_platform_formatting() {
        assert_eq!(canonical_key("shift+ctrl+z").as_deref(), Some("Ctrl+Shift+Z"));
        assert_eq!(canonical_key("cmd+s").as_deref(), Some("Ctrl+S"));
        assert_eq!(canonical_key("option+alt+k").as_deref(), Some("Alt+K"));
        assert_eq!(canonical_key("ctrl+cmd+k").as_deref(), Some("Ctrl+Cmd+K"));
        assert_eq!(canonical_key("ctrl++").as_deref(), Some("Ctrl+Plus"));
        assert_eq!(canonical_key("+").as_deref(), Some("Plus"));
        assert_eq!(canonical_key("`").as_deref(), Some("Backtick"));
        assert_eq!(canonical_key("esc").as_deref(), Some("Escape"));
        assert_eq!(canonical_key("return").as_deref(), Some("Enter"));
        assert_eq!(canonical_key("ArrowLeft").as_deref(), Some("Left"));

        // Invalid strings are rejected.
        assert_eq!(canonical_key(""), None);
        assert_eq!(canonical_key("   "), None);
        assert_eq!(canonical_key("+A"), None);
        assert_eq!(canonical_key("Hyper+A"), None);
        assert_eq!(canonical_key("Ctrl+NotAKey"), None);
        assert_eq!(canonical_key(&"A".repeat(MAX_KEY_BYTES + 1)), None);

        // Platform chord formatting via pcbcraft_chrome::chord_label_for_platform.
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Ctrl+Shift+S", true), "Cmd+Shift+S");
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Alt+Backspace", true), "Option+Backspace");
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Ctrl+Cmd+K", true), "Ctrl+Cmd+K");
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Ctrl+Shift+S", false), "Ctrl+Shift+S");
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Alt+Backspace", false), "Alt+Backspace");
        // Punctuation keys show their character.
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Ctrl+Slash", false), "Ctrl+/");
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Ctrl+Slash", true), "Cmd+/");
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Period", false), ".");
        assert_eq!(pcbcraft_chrome::chord_label_for_platform("Ctrl+Plus", false), "Ctrl+Plus");
    }

    #[test]
    fn windows_altgr_normalizes_to_ctrl_alt_only_on_windows() {
        let none = egui::Modifiers::NONE;
        let win = with_altgr(none, true, true);
        assert!(win.ctrl && win.alt && win.command);
        assert_eq!(key_name(egui::Key::Q, win), "Ctrl+Alt+Q");
        // Non-Windows platforms and non-AltGr events stay untouched.
        assert_eq!(with_altgr(none, true, false), none);
        assert_eq!(with_altgr(none, false, true), none);
        let alt_only = egui::Modifiers::ALT;
        assert_eq!(with_altgr(alt_only, true, true), alt_only);

        let mut input = egui::InputState::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::AltRight,
            physical_key: Some(egui::Key::AltRight),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::Key {
            key: egui::Key::Q,
            physical_key: Some(egui::Key::Q),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let win_keys = chord_keys_on(&input, true);
        assert_eq!(win_keys.len(), 2);
        // Modifier key itself keeps its raw modifiers; ordinary key gets Ctrl+Alt.
        assert_eq!(key_name(win_keys[0].key, win_keys[0].modifiers), "Alt");
        assert_eq!(key_name(win_keys[1].key, win_keys[1].modifiers), "Ctrl+Alt+Q");

        let linux_keys = chord_keys_on(&input, false);
        assert_eq!(key_name(linux_keys[1].key, linux_keys[1].modifiers), "Q");
    }

    #[test]
    fn windows_right_alt_backspace_leaves_the_sheet() {
        use egui::Key::{AltRight, Backspace};
        let km = Keymap::default();
        let mut input = input_with(vec![
            pressed(AltRight, egui::Modifiers::ALT),
            pressed(Backspace, egui::Modifiers::ALT),
            egui::Event::Key { key: AltRight, physical_key: Some(AltRight), pressed: false, repeat: false, modifiers: egui::Modifiers::NONE },
        ]);
        let keys = chord_keys_on(&input, true);
        assert!(keys[1].pressed && km.matches_chord_key(SCHEMATIC_LEAVE_SHEET, keys[1]));
        assert!(!keys[2].pressed);
        assert!(km.consume_in_input_on(&mut input, SCHEMATIC_LEAVE_SHEET, true, false, &[]));
        assert!(!km.consume_in_input_on(&mut input, SCHEMATIC_LEAVE_SHEET, true, false, &[]));
    }

    #[test]
    fn windows_altgr_never_triggers_ctrl_alt_ctrl_or_plain_commands() {
        let altgr_input = |key: egui::Key, shift: bool, from_keys_down: bool| {
            let mut input = egui::InputState::default();
            if from_keys_down {
                input.keys_down.insert(egui::Key::AltRight);
            } else {
                input.events.push(egui::Event::Key {
                    key: egui::Key::AltRight,
                    physical_key: Some(egui::Key::AltRight),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            input.events.push(egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: if shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE },
            });
            input
        };
        let km = Keymap::default();

        for from_keys_down in [false, true] {
            // German AltGr+Q ("@") must not fire FILE_QUIT (Ctrl+Q); Polish AltGr characters
            // must not fire Undo, Save, Select All, New, Open, Global Label, or Duplicate.
            for (action, key) in [
                (FILE_QUIT, egui::Key::Q),
                (EDIT_UNDO, egui::Key::Z),
                (FILE_SAVE, egui::Key::S),
                (EDIT_SELECT_ALL, egui::Key::A),
                (FILE_NEW, egui::Key::N),
                (FILE_OPEN, egui::Key::O),
                (SCHEMATIC_ADD_GLOBAL_LABEL, egui::Key::L),
                (EDIT_DUPLICATE, egui::Key::D),
            ] {
                let mut input = altgr_input(key, false, from_keys_down);
                let len = input.events.len();
                assert!(!km.consume_in_input_on(&mut input, action, true, false, &[]), "AltGr+{key:?} must not trigger {action}");
                assert_eq!(input.events.len(), len);
            }

            // Shift+AltGr must not trigger Ctrl+Shift or Ctrl chords (including ignored Publish alias).
            let mut input = altgr_input(egui::Key::S, true, from_keys_down);
            assert!(!km.consume_in_input_on(&mut input, FILE_SAVE, true, false, &[FILE_SAVE_AS]));
            assert!(!km.consume_in_input_on(&mut input, FILE_SAVE_AS, true, false, &[]));
            let mut input = altgr_input(egui::Key::Z, true, from_keys_down);
            assert!(!km.consume_in_input_on(&mut input, EDIT_REDO, true, false, &[]));
            let mut input = altgr_input(egui::Key::A, true, from_keys_down);
            assert!(!km.consume_in_input_on(&mut input, ASSISTANT_TOGGLE, true, false, &[]));

            // AnyModifier must not strip AltGr-synthesized Ctrl+Alt down to plain M/E/R.
            for (action, key) in [(LIBRARY_MOVE, egui::Key::M), (LIBRARY_PROPERTIES, egui::Key::E), (LIBRARY_ROTATE_CCW, egui::Key::R)] {
                let input = altgr_input(key, false, from_keys_down);
                assert!(!km.matches_with_mode_on(action, &input, MatchMode::AnyModifier, true), "AltGr+{key:?} must not trigger {action}");
            }

            // Ctrl grid-bypass must not strip AltGr-synthesized Ctrl+Alt.
            let mut input = altgr_input(egui::Key::PageUp, false, from_keys_down);
            assert!(!km.consume_in_input_on(&mut input, BOARD_FRONT_LAYER, true, true, &[]));
            let mut remapped_layer = Keymap::default();
            assert_eq!(remapped_layer.bind(BOARD_FRONT_LAYER, "Q", false), Ok(()));
            let mut input = altgr_input(egui::Key::Q, false, from_keys_down);
            assert!(!remapped_layer.consume_in_input_on(&mut input, BOARD_FRONT_LAYER, true, true, &[]));

            // Even an explicit Ctrl+Alt+Q binding must leave German @ alone.
            let mut explicit = Keymap::default();
            assert_eq!(explicit.bind(SCHEMATIC_DRAW_WIRE, "Ctrl+Alt+Q", false), Ok(()));
            let mut input = altgr_input(egui::Key::Q, false, from_keys_down);
            assert!(!explicit.consume_in_input_on(&mut input, SCHEMATIC_DRAW_WIRE, true, false, &[]));
            let mut shifted = altgr_input(egui::Key::Q, true, from_keys_down);
            assert!(!explicit.consume_in_input_on(&mut shifted, SCHEMATIC_DRAW_WIRE, true, false, &[]));
        }

        // Real Ctrl+Alt+D (raw event already had Ctrl and Alt) still matches EDIT_DUPLICATE logically.
        let mut real_ctrl_alt = egui::InputState::default();
        real_ctrl_alt.events.push(egui::Event::Key {
            key: egui::Key::D,
            physical_key: Some(egui::Key::D),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers { ctrl: true, alt: true, command: true, ..egui::Modifiers::NONE },
        });
        assert!(km.consume_in_input_on(&mut real_ctrl_alt, EDIT_DUPLICATE, true, false, &[]));
    }

    #[test]
    fn board_overlap_gesture_is_reserved_only_where_it_can_run() {
        let key = "Shift+Space";
        for id in [BOARD_MOVE, EDIT_UNDO] {
            let mut km = Keymap::default();
            for replace in [false, true] {
                assert_eq!(km.bind(id, key, replace), Err(BindError::Reserved(key.to_owned())));
                assert!(km.custom.is_empty());
            }
            assert!(Keymap::load(&json!({ id: key })).custom.is_empty());
        }
        let mut km = Keymap::default();
        for id in [SCHEMATIC_MOVE, LIBRARY_MOVE] {
            assert_eq!(km.bind(id, key, false), Ok(()));
            assert_eq!(Keymap::load(&km.prefs()).keys(id), vec![key]);
        }
    }

    #[test]
    fn web_save_still_owns_its_chord_in_library_editors() {
        assert!(entries_in_section_for_browser("File", true).any(|spec| spec.id == FILE_SAVE));
        let key = "Ctrl+S";
        let mut board = Keymap::default();
        assert_eq!(board.bind_at_on(BOARD_MOVE, None, key, false, true), Ok(()));
        assert_eq!(Keymap::load_for_target(&board.prefs(), false, true).prefs(), json!({ BOARD_MOVE: key }));
        for id in [LIBRARY_PLACE_LINE, EDIT_UNDO] {
            let mut web = Keymap::default();
            let conflict = BindError::Conflict { key: key.to_owned(), holders: vec![FILE_SAVE] };
            assert_eq!(web.bind_at_on(id, None, key, false, true), Err(conflict));
            assert!(web.custom.is_empty());
            assert!(Keymap::load_for_target(&json!({ id: key }), false, true).custom.is_empty());
            assert_eq!(web.bind_at_on(id, None, key, true, true), Ok(()));
            let moved = json!({ FILE_SAVE: "", id: key });
            assert_eq!(web.prefs(), moved);
            let mut restored = Keymap::load_for_target(&moved, false, true);
            assert_eq!(restored.prefs(), moved);
            assert_eq!(restored.bind_at_on(FILE_SAVE, None, key, true, true), Ok(()));
            assert_eq!(restored.prefs(), json!({ id: "" }));
        }
    }

    #[test]
    fn web_conflicts_and_reload_ignore_desktop_only_holders() {
        let mut web = Keymap::default();
        let wire = SCHEMATIC_DRAW_WIRE;
        let key = "Ctrl+S";
        assert_eq!(web.bind_at_on(FILE_OPEN, None, "", true, true), Err(BindError::ReadOnly(FILE_OPEN)));
        assert_eq!(web.bind_at_on(wire, None, key, false, true), Ok(()));
        assert_eq!(web.prefs(), json!({ wire: key }));
        assert_eq!(Keymap::load_for_target(&json!({ FILE_OPEN: "", wire: key }), false, true).prefs(), web.prefs());
        assert_eq!(web.bind_at_on(SCHEMATIC_MOVE, None, key, true, true), Ok(()));
        assert_eq!(web.prefs(), json!({ wire: "", SCHEMATIC_MOVE: key }));
        assert_eq!(Keymap::load_for_target(&web.prefs(), false, true).prefs(), web.prefs());

        let mut desktop = Keymap::default();
        let conflict = BindError::Conflict { key: key.to_owned(), holders: vec![FILE_SAVE] };
        assert_eq!(desktop.bind_at_on(wire, None, key, false, false), Err(conflict));
        assert!(Keymap::load_for_target(&json!({ wire: key }), false, false).custom.is_empty());
        assert_eq!(desktop.bind_at_on(wire, None, key, true, false), Ok(()));
        let saved = json!({ FILE_SAVE: "", wire: key });
        assert_eq!(desktop.prefs(), saved);
        assert_eq!(Keymap::load_for_target(&saved, false, false).prefs(), saved);
    }

    #[test]
    fn scope_clash_matrix_and_replace_transfer() {
        // Distinct workspace scopes may share keys.
        assert!(!clash(SCHEMATIC_MIRROR_X, BOARD_ROUTE));
        assert!(!clash(SCHEMATIC_ADD_POWER, LIBRARY_PLACE_PIN_PAD));
        assert!(!clash(BOARD_MOVE, LIBRARY_MOVE));
        assert!(!clash(SCHEMATIC_MOVE, BOARD_MOVE));
        assert!(!clash(SCHEMATIC_DRAW_BUS, BOARD_POUR_COPPER));

        // Same workspace or Everywhere clashes.
        assert!(clash(SCHEMATIC_MOVE, SCHEMATIC_ROTATE));
        assert!(clash(BOARD_MOVE, BOARD_FLIP));
        assert!(clash(LIBRARY_MOVE, LIBRARY_PROPERTIES));
        assert!(clash(EDIT_UNDO, SCHEMATIC_MOVE));
        assert!(clash(EDIT_UNDO, BOARD_MOVE));
        assert!(clash(EDIT_UNDO, LIBRARY_MOVE));
        assert!(clash(FILE_SAVE, EDIT_UNDO));

        let mut km = Keymap::default();
        // Binding a Schematic action onto a key only held by Board succeeds without replace.
        assert_eq!(km.bind(SCHEMATIC_ADD_SYMBOL, "F", false), Ok(()));
        assert_eq!(km.effective(SCHEMATIC_ADD_SYMBOL).as_deref(), Some("F"));
        assert_eq!(km.effective(BOARD_FLIP).as_deref(), Some("F"));

        // Binding onto a same-workspace key fails without replace, then transfers with replace.
        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "R", false), Err(BindError::Conflict { key: "R".to_owned(), holders: vec![SCHEMATIC_ROTATE] }));
        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "R", true), Ok(()));
        assert_eq!(km.effective(SCHEMATIC_DRAW_WIRE).as_deref(), Some("R"));
        assert_eq!(km.effective(SCHEMATIC_ROTATE), None);

        // Binding an Everywhere action onto a key held in multiple workspaces conflicts with all.
        assert_eq!(
            km.bind(VIEW_GRID_FINER, "M", false),
            Err(BindError::Conflict { key: "M".to_owned(), holders: vec![SCHEMATIC_MOVE, BOARD_MOVE, LIBRARY_MOVE] })
        );
        assert_eq!(km.bind(VIEW_GRID_FINER, "M", true), Ok(()));
        assert_eq!(km.effective(SCHEMATIC_MOVE), None);
        assert_eq!(km.effective(BOARD_MOVE), None);
        assert_eq!(km.effective(LIBRARY_MOVE), None);
    }

    #[test]
    fn reserved_and_read_only_bindings_are_rejected() {
        let mut km = Keymap::default();
        for key in RESERVED {
            assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, key, true), Err(BindError::Reserved((*key).to_owned())), "expected reserved: {key}");
        }
        assert_eq!(km.bind(EDIT_COPY, "Ctrl+Shift+C", true), Err(BindError::ReadOnly(EDIT_COPY)));
        assert_eq!(km.bind("nonexistent.action", "J", false), Err(BindError::UnknownAction("nonexistent.action".to_owned())));
    }

    #[test]
    fn multi_key_limit_clear_and_reset() {
        let mut km = Keymap::default();
        assert_eq!(km.bind_at(SCHEMATIC_DRAW_WIRE, Some(1), "F1", false), Ok(()));
        assert_eq!(km.keys(SCHEMATIC_DRAW_WIRE), vec!["W", "F1"]);
        for (slot, key) in [(2, "F2"), (3, "F3"), (4, "F4"), (5, "F5"), (6, "F6"), (7, "F7")] {
            assert_eq!(km.bind_at(SCHEMATIC_DRAW_WIRE, Some(slot), key, false), Ok(()));
        }
        assert_eq!(km.keys(SCHEMATIC_DRAW_WIRE).len(), MAX_KEYS);
        assert_eq!(
            km.bind_at(SCHEMATIC_DRAW_WIRE, Some(MAX_KEYS), "F8", false),
            Err(BindError::TooManyKeys { id: SCHEMATIC_DRAW_WIRE, max: MAX_KEYS })
        );
        // Removing one slot keeps the rest.
        assert_eq!(km.bind_at(SCHEMATIC_DRAW_WIRE, Some(1), "", false), Ok(()));
        assert_eq!(km.keys(SCHEMATIC_DRAW_WIRE).len(), MAX_KEYS - 1);
        // Clear makes it unassigned; reset restores default and removes override.
        assert_eq!(km.clear(SCHEMATIC_DRAW_WIRE), Ok(()));
        assert_eq!(km.keys(SCHEMATIC_DRAW_WIRE), Vec::<String>::new());
        assert!(km.custom.contains_key(SCHEMATIC_DRAW_WIRE));
        assert_eq!(km.reset(SCHEMATIC_DRAW_WIRE), Ok(()));
        assert_eq!(km.keys(SCHEMATIC_DRAW_WIRE), vec!["W"]);
        assert!(!km.custom.contains_key(SCHEMATIC_DRAW_WIRE));

        assert_eq!(km.bind(BOARD_ROUTE, "J", false), Ok(()));
        km.reset_all();
        assert!(km.custom.is_empty());
    }

    #[test]
    fn saved_board_shortcuts_take_priority_over_finding_defaults() {
        let next = Keymap::default().keys(BOARD_NEXT_FINDING);
        let previous = Keymap::default().keys(BOARD_PREVIOUS_FINDING);
        let saved = Keymap::load(&json!({ BOARD_MOVE: next, BOARD_FLIP: previous }));
        assert_eq!(saved.keys(BOARD_MOVE), next);
        assert_eq!(saved.keys(BOARD_FLIP), previous);
        assert!(saved.keys(BOARD_NEXT_FINDING).is_empty());
        assert!(saved.keys(BOARD_PREVIOUS_FINDING).is_empty());
    }

    #[test]
    fn sparse_json_round_trip_and_sanitization() {
        let mut km = Keymap::default();
        // Default keymap serializes as empty object.
        assert_eq!(km.to_text(), "{}");
        assert_eq!(Keymap::parse(&km.to_text()), Keymap::default());

        // Single binding, multi-key array, and cleared ("") binding round-trip sparsely.
        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "J", false), Ok(()));
        assert_eq!(km.bind_at(EDIT_REDO, Some(2), "Ctrl+Shift+Y", false), Ok(()));
        assert_eq!(km.clear(BOARD_FLIP), Ok(()));
        // Binding back to default omits from serialized map.
        assert_eq!(km.bind(SCHEMATIC_ADD_SYMBOL, "A", false), Ok(()));
        assert!(!km.custom.contains_key(SCHEMATIC_ADD_SYMBOL));

        let saved = km.to_text();
        let parsed_val: Value = match serde_json::from_str(&saved) {
            Ok(v) => v,
            Err(err) => {
                assert!(err.to_string().is_empty(), "valid json expected");
                return;
            }
        };
        assert_eq!(parsed_val[SCHEMATIC_DRAW_WIRE], json!("J"));
        assert_eq!(parsed_val[EDIT_REDO], json!(["Ctrl+Y", "Ctrl+Shift+Z", "Ctrl+Shift+Y"]));
        assert_eq!(parsed_val[BOARD_FLIP], json!(""));
        assert!(parsed_val.get(SCHEMATIC_ADD_SYMBOL).is_none());
        assert_eq!(Keymap::parse(&saved), km);

        // Corrupt JSON, unknown actions, reserved keys, read-only overrides, oversized keys,
        // and > MAX_PERSISTED_ENTRIES are safely ignored.
        assert_eq!(Keymap::parse("not json"), Keymap::default());
        assert_eq!(Keymap::parse("[]"), Keymap::default());
        let dirty = json!({
            "unknown.id": "J",
            EDIT_COPY: "Ctrl+Shift+C",
            SCHEMATIC_DRAW_WIRE: "Escape",
            BOARD_ROUTE: "ctrl+shift+j",
            BOARD_MOVE: ["InvalidKey", "Ctrl+C", "F9", "f9"],
            SCHEMATIC_MOVE: "A".repeat(MAX_KEY_BYTES + 1),
        });
        let loaded = Keymap::load(&dirty);
        assert!(!loaded.custom.contains_key("unknown.id"));
        assert!(!loaded.custom.contains_key(EDIT_COPY));
        assert!(!loaded.custom.contains_key(SCHEMATIC_DRAW_WIRE));
        assert!(!loaded.custom.contains_key(SCHEMATIC_MOVE));
        assert_eq!(loaded.effective(BOARD_ROUTE).as_deref(), Some("Ctrl+Shift+J"));
        assert_eq!(loaded.keys(BOARD_MOVE), vec!["F9"]);

        // Entry count cap: 2000th entry is accepted, 2001st entry is dropped.
        let mut at_cap = serde_json::Map::new();
        for i in 0..(MAX_PERSISTED_ENTRIES - 1) {
            at_cap.insert(format!("0_unknown_{i:04}"), json!("J"));
        }
        at_cap.insert(BOARD_ROUTE.to_owned(), json!("J"));
        assert_eq!(Keymap::load(&Value::Object(at_cap)).effective(BOARD_ROUTE).as_deref(), Some("J"));

        let mut over_cap = serde_json::Map::new();
        for i in 0..MAX_PERSISTED_ENTRIES {
            over_cap.insert(format!("0_unknown_{i:04}"), json!("J"));
        }
        over_cap.insert(BOARD_ROUTE.to_owned(), json!("J"));
        let capped = Keymap::load(&Value::Object(over_cap));
        assert!(capped.custom.is_empty());
        assert_eq!(capped.effective(BOARD_ROUTE).as_deref(), Some("X"));
    }

    #[test]
    fn ctrl_bypass_only_yields_to_available_holders() {
        let mut km = Keymap::default();
        assert_eq!(km.bind(BOARD_FRONT_LAYER, "Q", false), Ok(()));
        for web in [false, true] {
            // Quit owns Ctrl+Q only on desktop. Neither the exact nor the logical check
            // should block the Board's plain Q on its behalf on the web.
            assert_eq!(km.commands_for_on("Ctrl+Q", web).contains(&FILE_QUIT), !web);
            assert_eq!(km.claimed_by_other(BOARD_FRONT_LAYER, egui::Key::Q, CTRL, &[], false, web), !web);
            assert!(!km.claimed_by_other(BOARD_FRONT_LAYER, egui::Key::Q, CTRL, &[FILE_QUIT], false, web));
            assert!(km.claimed_by_other(BOARD_FRONT_LAYER, egui::Key::Z, CTRL, &[], false, web));
            assert!(!km.claimed_by_other(EDIT_UNDO, egui::Key::Z, CTRL, &[], false, web));
        }
    }

    #[test]
    fn ctrl_bypass_never_steals_bound_or_reserved_ctrl_chords() {
        let press = |key: egui::Key, modifiers: egui::Modifiers| {
            let mut input = egui::InputState::default();
            input.events.push(egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers });
            input
        };
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE };

        // Default PageUp with unbound Ctrl+PageUp still allows Ctrl grid-bypass.
        let km = Keymap::default();
        let mut input = press(egui::Key::PageUp, ctrl);
        assert!(km.consume_in_input_on(&mut input, BOARD_FRONT_LAYER, false, true, &[]));
        assert!(input.events.is_empty());

        // Remapping BOARD_FRONT_LAYER to S must not let Ctrl+S steal FILE_SAVE.
        let mut remapped = Keymap::default();
        assert_eq!(remapped.bind(BOARD_FRONT_LAYER, "S", false), Ok(()));
        let mut input = press(egui::Key::S, ctrl);
        assert!(!remapped.consume_in_input_on(&mut input, BOARD_FRONT_LAYER, false, true, &[]));
        assert_eq!(input.events.len(), 1);
        assert!(remapped.consume_in_input_on(&mut input, FILE_SAVE, false, false, &[]));

        // Binding another action to Ctrl+PageUp prevents default BOARD_FRONT_LAYER from stealing it.
        let mut bound_ctrl_pgup = Keymap::default();
        assert_eq!(bound_ctrl_pgup.bind(BOARD_VIA, "Ctrl+PageUp", false), Ok(()));
        let mut input = press(egui::Key::PageUp, ctrl);
        assert!(!bound_ctrl_pgup.consume_in_input_on(&mut input, BOARD_FRONT_LAYER, false, true, &[]));
        assert!(bound_ctrl_pgup.consume_in_input_on(&mut input, BOARD_VIA, false, false, &[]));

        // Remapping BOARD_FRONT_LAYER to C must not let Ctrl+C steal reserved native Copy.
        let mut remapped_c = Keymap::default();
        assert_eq!(remapped_c.bind(BOARD_FRONT_LAYER, "C", false), Ok(()));
        let mut input = press(egui::Key::C, ctrl);
        assert!(!remapped_c.consume_in_input_on(&mut input, BOARD_FRONT_LAYER, false, true, &[]));
        assert_eq!(input.events.len(), 1);
    }

    #[test]
    fn match_modes_preserve_modifier_tolerance_without_stealing_exact_or_reserved_chords() {
        let km = Keymap::default();
        let shift = egui::Modifiers::SHIFT;
        let alt = egui::Modifiers::ALT;
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE };
        let ctrl_shift = egui::Modifiers { ctrl: true, command: true, shift: true, ..egui::Modifiers::NONE };
        let ctrl_alt = egui::Modifiers { ctrl: true, command: true, alt: true, ..egui::Modifiers::NONE };
        let ctrl_cmd_shift = egui::Modifiers { ctrl: true, mac_cmd: true, command: true, shift: true, ..egui::Modifiers::NONE };

        // Logical mode ignores extra Shift/Alt when nothing clashing owns the exact chord.
        assert!(km.matches_key_event(SCHEMATIC_MOVE, egui::Key::M, shift));
        assert!(km.matches_key_event(SCHEMATIC_EDIT, egui::Key::E, shift));
        assert!(km.matches_key_event(SCHEMATIC_EDIT, egui::Key::E, alt));
        assert!(km.matches_key_event(EDIT_DUPLICATE, egui::Key::D, ctrl_shift));
        assert!(km.matches_key_event(EDIT_DUPLICATE, egui::Key::D, ctrl_alt));
        assert!(km.matches_key_event(LIBRARY_PLACE_PIN_PAD, egui::Key::P, shift));
        assert!(km.matches_key_event(LIBRARY_PLACE_LINE, egui::Key::L, alt));
        // Logical mode never strips Ctrl/Cmd.
        assert!(!km.matches_key_event(LIBRARY_PLACE_PIN_PAD, egui::Key::P, ctrl));
        assert!(!km.matches_key_event(SCHEMATIC_MOVE, egui::Key::M, ctrl));

        // Clashing exact bindings block logical fallback.
        assert!(!km.matches_key_event(BOARD_ROTATE_CCW, egui::Key::R, shift));
        assert!(!km.matches_key_event(EDIT_UNDO, egui::Key::Z, ctrl_shift));
        assert!(!km.matches_key_event(VIEW_GRID_FINER, egui::Key::N, shift));
        assert!(!km.matches_key_event(FILE_SAVE, egui::Key::S, ctrl_shift));
        assert!(!km.matches_key_event(EDIT_SELECT_ALL, egui::Key::A, ctrl_shift));
        assert!(!km.matches_key_event(SCHEMATIC_ROTATE, egui::Key::R, shift));
        assert!(km.matches_key_event(SCHEMATIC_ROTATE_CW, egui::Key::R, shift));
        // Non-clashing workspace bindings (Board Shift+X) do not block Schematic X.
        assert!(km.matches_key_event(SCHEMATIC_MIRROR_X, egui::Key::X, shift));

        // Ignoring inactive FILE_SAVE_AS preserves the Symbol/Footprint Ctrl+Shift+S Publish alias,
        // while still blocking if another active clashing action is bound to Ctrl+Shift+S.
        assert!(km.matches_key_event_ignoring(FILE_SAVE, egui::Key::S, ctrl_shift, &[FILE_SAVE_AS]));
        assert!(km.matches_key_event_ignoring(EDIT_SELECT_ALL, egui::Key::A, ctrl_shift, &[ASSISTANT_TOGGLE]));
        let mut rebound = Keymap::default();
        assert_eq!(rebound.bind(LIBRARY_MOVE, "Ctrl+Shift+S", true), Ok(()));
        assert!(!rebound.matches_key_event_ignoring(FILE_SAVE, egui::Key::S, ctrl_shift, &[FILE_SAVE_AS]));
        // Remapping a Schematic action onto Shift+M stops SCHEMATIC_MOVE from matching Shift+M.
        assert_eq!(rebound.bind(SCHEMATIC_DRAW_WIRE, "Shift+M", false), Ok(()));
        assert!(!rebound.matches_key_event(SCHEMATIC_MOVE, egui::Key::M, shift));
        assert!(rebound.matches_key_event(SCHEMATIC_DRAW_WIRE, egui::Key::M, shift));

        // Exact mode rejects extra modifiers (e.g. Courtyard Shift+C).
        assert!(km.matches_key_event_with_mode(LIBRARY_PLACE_COURTYARD, egui::Key::C, egui::Modifiers::NONE, MatchMode::Exact));
        assert!(!km.matches_key_event_with_mode(LIBRARY_PLACE_COURTYARD, egui::Key::C, shift, MatchMode::Exact));
        assert!(!km.matches_key_event_with_mode(LIBRARY_PLACE_COURTYARD, egui::Key::C, alt, MatchMode::Exact));

        // AnyModifier mode preserves library M/E/R firing regardless of modifiers while still
        // respecting clashing exact bindings and reserved chords.
        for mods in [egui::Modifiers::NONE, shift, alt, ctrl, ctrl_shift, ctrl_alt, ctrl_cmd_shift] {
            assert!(km.matches_key_event_with_mode(LIBRARY_MOVE, egui::Key::M, mods, MatchMode::AnyModifier));
            assert!(km.matches_key_event_with_mode(LIBRARY_PROPERTIES, egui::Key::E, mods, MatchMode::AnyModifier));
        }
        assert!(km.matches_key_event_with_mode(LIBRARY_ROTATE_CW, egui::Key::R, ctrl_shift, MatchMode::AnyModifier));
        assert!(!km.matches_key_event_with_mode(LIBRARY_ROTATE_CW, egui::Key::R, ctrl, MatchMode::AnyModifier));
        assert!(km.matches_key_event_with_mode(LIBRARY_ROTATE_CCW, egui::Key::R, ctrl, MatchMode::AnyModifier));
        assert!(!km.matches_key_event_with_mode(LIBRARY_ROTATE_CCW, egui::Key::R, shift, MatchMode::AnyModifier));

        let mut move_on_c = Keymap::default();
        assert_eq!(move_on_c.bind(LIBRARY_MOVE, "C", true), Ok(()));
        assert!(!move_on_c.matches_key_event_with_mode(LIBRARY_MOVE, egui::Key::C, ctrl, MatchMode::AnyModifier));
        let mut move_on_a = Keymap::default();
        assert_eq!(move_on_a.bind(LIBRARY_MOVE, "A", false), Ok(()));
        assert!(!move_on_a.matches_key_event_with_mode(LIBRARY_MOVE, egui::Key::A, ctrl, MatchMode::AnyModifier));
    }

    #[test]
    fn platform_defaults_and_browser_policy_agree() {
        use eframe::web_shortcuts::{delivered, prevent_default, reserved, text_input};
        let km = Keymap::default();
        for spec in SHORTCUTS {
            let mut visible = 0;
            for &name in spec.defaults {
                let shortcut = chord(name).unwrap();
                let key = shortcut.logical_key;
                let blocked = matches!(name, "Ctrl+N" | "Ctrl+Q" | "Ctrl+L" | "Ctrl+Shift+M");
                // Ctrl+Alt with a letter is left to AltGr text input in the browser.
                let text = matches!(name, "Ctrl+Alt+F");
                let cancel = matches!(
                    name,
                    "Ctrl+O"
                        | "Ctrl+S"
                        | "Ctrl+Shift+S"
                        | "Ctrl+Comma"
                        | "Ctrl+Z"
                        | "Ctrl+Y"
                        | "Ctrl+Shift+Z"
                        | "Ctrl+D"
                        | "Ctrl+A"
                        | "Ctrl+U"
                        | "Alt+Backspace"
                        | "Ctrl+Shift+X"
                        | "Ctrl+B"
                        | "PageUp"
                        | "PageDown"
                        | "Ctrl+Slash"
                );
                if !blocked && !text && (!spec.desktop_only || spec.id == FILE_SAVE) {
                    visible += 1;
                }
                assert_eq!(slot_label(name, true).ends_with("(unavailable in browser)"), blocked || text, "{name}");
                assert_eq!(slot_label(name, false), shortcuts::chord_label(name), "{name}");
                for mac in [false, true] {
                    let mut mods = shortcut.modifiers;
                    if mac && mods.ctrl {
                        mods.ctrl = false;
                        mods.mac_cmd = true;
                    }
                    let expected = !cfg!(target_arch = "wasm32") || !blocked;
                    assert_eq!(km.matches_key_event_with(spec.id, key, mods, MatchMode::Exact, &[], mac), expected, "{name}");
                    assert_eq!(reserved(key, mods), blocked, "{name}");
                    assert_eq!(delivered(key, mods), !blocked && !text, "{name}");
                    assert_eq!(prevent_default(key, mods, false), cancel, "{name}");
                    if !mac {
                        assert_eq!(text_input(false, mods, &key.name().to_lowercase()), text, "{name}");
                    }
                }
            }
            for mac in [false, true] {
                assert_eq!(km.labels(spec.id, mac, false).count(), spec.defaults.len());
                assert_eq!(km.labels(spec.id, mac, true).count(), visible, "{}", spec.id);
            }
        }
        for key in [egui::Key::T, egui::Key::W, egui::Key::H] {
            assert!(reserved(key, egui::Modifiers::COMMAND));
            assert!(!prevent_default(key, egui::Modifiers::COMMAND, false));
        }
        assert!(!prevent_default(egui::Key::X, CTRL_SHIFT, true));
        for (name, key, cancel) in [("Backspace", egui::Key::Backspace, true), ("Escape", egui::Key::Escape, false)] {
            assert!(!text_input(true, egui::Modifiers::ALT, name));
            assert!(!reserved(key, egui::Modifiers::ALT));
            assert_eq!(prevent_default(key, egui::Modifiers::ALT, false), cancel);
        }
        let ctrl_alt = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
        assert!(!delivered(egui::Key::Space, ctrl_alt) && !delivered(egui::Key::Comma, ctrl_alt));
        assert!(delivered(egui::Key::Backspace, ctrl_alt) && delivered(egui::Key::F1, ctrl_alt));
        for text in ["@", "€", "ł", "ź", "Dead"] {
            assert!(text_input(true, egui::Modifiers::NONE, text));
            assert!(text_input(false, egui::Modifiers::CTRL | egui::Modifiers::ALT, text));
            assert!(!text_input(false, egui::Modifiers::COMMAND, text));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_via_releases_x_before_or_after_shift_and_focus_changes() {
        use winit::event::ElementState::{Pressed, Released};
        use winit::keyboard::{Key as WinitKey, KeyCode, PhysicalKey};
        let physical = PhysicalKey::Code(KeyCode::KeyX);
        let letter = WinitKey::Character("x".into());
        for shift_first in [false, true] {
            for focus_field in [false, true] {
                let ctx = egui::Context::default();
                let mut state = keyboard_state(&ctx);
                state.set_modifiers_for_testing(CTRL_SHIFT);
                state.translate_keyboard_input_for_testing(physical, &letter, None, Pressed);
                let mut transitions = Vec::new();
                let mut text = String::new();
                let mut frame = |state: &mut egui_winit::State| {
                    ctx.run_ui(state.egui_input_mut().take(), |ui| {
                        if focus_field {
                            ui.text_edit_singleline(&mut text).request_focus();
                        }
                        ui.input(|input| {
                            for event in &input.events {
                                if let egui::Event::Key { key: egui::Key::X, pressed, repeat, .. } = event {
                                    transitions.push((*pressed, *repeat));
                                }
                            }
                        });
                    })
                    .textures_delta
                    .clear();
                };
                frame(&mut state);
                assert!(ctx.input(|input| input.key_down(egui::Key::X)));
                assert_eq!(ctx.egui_wants_keyboard_input(), focus_field);
                if shift_first {
                    state.set_modifiers_for_testing(egui::Modifiers::CTRL | egui::Modifiers::COMMAND);
                }
                state.translate_keyboard_input_for_testing(physical, &letter, None, Released);
                state.set_modifiers_for_testing(egui::Modifiers::NONE);
                frame(&mut state);
                assert!(!ctx.input(|input| input.key_down(egui::Key::X)));
                state.translate_keyboard_input_for_testing(physical, &letter, None, Pressed);
                frame(&mut state);
                assert_eq!(transitions, [(true, false), (false, false), (true, false)]);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_alt_graph_balances_releases_across_modifier_changes() {
        use winit::event::ElementState::{Pressed, Released};
        use winit::keyboard::{Key as WinitKey, KeyCode, NamedKey, PhysicalKey};
        let ctx = egui::Context::default();
        let mut state = keyboard_state(&ctx);
        let alt = PhysicalKey::Code(KeyCode::AltRight);
        let graph = WinitKey::Named(NamedKey::AltGraph);
        let physical = PhysicalKey::Code(KeyCode::KeyA);
        let letter = WinitKey::Character("q".into());
        let symbol = WinitKey::Character("@".into());
        state.translate_keyboard_input_for_testing(physical, &letter, None, Pressed);
        state.translate_keyboard_input_for_testing(alt, &graph, None, Pressed);
        state.translate_keyboard_input_for_testing(physical, &symbol, None, Released);
        state.translate_keyboard_input_for_testing(physical, &symbol, None, Pressed);
        state.translate_keyboard_input_for_testing(alt, &graph, None, Released);
        state.translate_keyboard_input_for_testing(physical, &letter, None, Released);
        state.translate_keyboard_input_for_testing(physical, &letter, None, Pressed);
        let mut transitions = Vec::new();
        ctx.run_ui(state.egui_input().clone(), |ui| {
            ui.input(|input| {
                for event in &input.events {
                    if let egui::Event::Key { key, pressed, repeat, physical_key: Some(egui::Key::A), .. } = event {
                        transitions.push((*key, *pressed, *repeat));
                    }
                }
            });
        })
        .textures_delta
        .clear();
        use egui::Key::Q;
        assert_eq!(transitions, [(Q, true, false), (Q, false, false), (Q, true, false)]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_repeats_dispatch_updated_logical_key_and_pair_release() {
        use winit::event::ElementState::{Pressed, Released};
        use winit::keyboard::{Key as WinitKey, KeyCode, PhysicalKey};
        let ctx = egui::Context::default();
        let mut state = keyboard_state(&ctx);
        let physical = PhysicalKey::Code(KeyCode::Equal);
        let equals = WinitKey::Character("=".into());
        let plus = WinitKey::Character("+".into());
        state.translate_keyboard_input_for_testing(physical, &equals, Some("="), Pressed);
        state.translate_keyboard_input_for_testing(physical, &equals, Some("="), Pressed);
        state.set_modifiers_for_testing(egui::Modifiers::SHIFT);
        state.translate_keyboard_input_for_testing(physical, &plus, Some("+"), Pressed);
        state.translate_keyboard_input_for_testing(physical, &plus, Some("+"), Pressed);
        state.set_modifiers_for_testing(egui::Modifiers::NONE);
        state.translate_keyboard_input_for_testing(physical, &equals, None, Released);
        let mut transitions = Vec::new();
        let mut drain = |state: &mut egui_winit::State| {
            ctx.run_ui(state.egui_input_mut().take(), |ui| {
                ui.input(|input| {
                    for event in &input.events {
                        if let egui::Event::Key { key, pressed, repeat, physical_key: Some(egui::Key::Equals), .. } = event {
                            transitions.push((*key, *pressed, *repeat));
                        }
                    }
                });
            })
            .textures_delta
            .clear();
        };
        drain(&mut state);
        assert!(ctx.input(|input| input.keys_down.is_empty()), "previous and updated keys must both be released");
        state.translate_keyboard_input_for_testing(physical, &equals, Some("="), Pressed);
        drain(&mut state);
        use egui::Key::{Equals, Plus};
        assert_eq!(
            transitions,
            [
                (Equals, true, false),
                (Equals, true, true),
                (Equals, false, false),
                (Plus, true, false),
                (Plus, true, true),
                (Plus, false, false),
                (Equals, true, false),
            ]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn keyboard_state(ctx: &egui::Context) -> egui_winit::State {
        use winit::raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle};
        struct NoDisplay;
        impl HasDisplayHandle for NoDisplay {
            fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
                Err(HandleError::NotSupported)
            }
        }
        egui_winit::State::new(ctx.clone(), egui::ViewportId::ROOT, &NoDisplay, None, None, None)
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_alt_graph_text_reaches_the_field_without_physical_shortcuts() {
        use winit::event::ElementState::Pressed;
        use winit::keyboard::{Key as WinitKey, KeyCode, NamedKey, PhysicalKey};
        let ctx = egui::Context::default();
        let mut state = keyboard_state(&ctx);
        state.set_modifiers_for_testing(egui::Modifiers::CTRL | egui::Modifiers::ALT | egui::Modifiers::COMMAND);
        state.translate_keyboard_input_for_testing(PhysicalKey::Code(KeyCode::AltRight), &WinitKey::Named(NamedKey::AltGraph), None, Pressed);
        for (code, text) in [(KeyCode::KeyQ, "@"), (KeyCode::KeyE, "€"), (KeyCode::KeyL, "ł"), (KeyCode::KeyX, "ź")] {
            state.translate_keyboard_input_for_testing(PhysicalKey::Code(code), &WinitKey::Character(text.into()), Some(text), Pressed);
        }
        let mut value = String::new();
        let mut field = |ui: &mut egui::Ui| ui.text_edit_singleline(&mut value).request_focus();
        ctx.run_ui(egui::RawInput::default(), &mut field).textures_delta.clear();
        let input = state.egui_input().clone();
        assert!(input.events.iter().all(|e| matches!(e, egui::Event::Text(_) | egui::Event::Key { key: egui::Key::AltRight, .. })));
        ctx.run_ui(egui::RawInput { focused: true, ..input }, field).textures_delta.clear();
        assert_eq!(value, "@€łź");
    }

    #[test]
    fn catalog_has_no_default_clashes_and_every_default_is_canonical() {
        let mut ids = std::collections::BTreeSet::new();
        for spec in SHORTCUTS {
            assert!(ids.insert(spec.id), "duplicate shortcut id: {}", spec.id);
            assert!(SECTIONS.contains(&spec.section), "unknown section {} for {}", spec.section, spec.id);
            for key in spec.defaults {
                assert_eq!(canonical_key(key).as_deref(), Some(*key), "default key not canonical for {}: {key}", spec.id);
                if spec.editable {
                    assert!(!is_reserved(key), "editable default {} is reserved: {key}", spec.id);
                }
            }
        }
        for (i, a) in SHORTCUTS.iter().enumerate() {
            for b in &SHORTCUTS[i + 1..] {
                if !scopes_clash(a.scope, b.scope) {
                    continue;
                }
                for key in a.defaults {
                    assert!(!b.defaults.contains(key), "default clash on `{key}` between `{}` ({:?}) and `{}` ({:?})", a.id, a.scope, b.id, b.scope);
                }
            }
        }
        // No editable default is a Windows clipboard alias or, for actions that run on a sheet, a
        // fixed schematic zoom chord.
        for spec in SHORTCUTS.iter().filter(|spec| spec.editable) {
            for key in spec.defaults {
                assert!(!reserved_for(spec.scope, key, true), "editable default {} is reserved for it: {key}", spec.id);
            }
        }
        // wasm32 omits desktop-only entries cleanly.
        assert!(entries_in_section_for_browser("File", true).all(|s| !s.desktop_only));
        assert!(entries_in_section_for_browser("Assistant", true).next().is_none());
        assert!(entries_in_section_for_browser("Assistant", false).next().is_some());
    }

    /// Simulate web and desktop assignment policy without sending a browser refresh or paste.
    #[test]
    fn browser_shortcuts_are_refused_only_for_web_assignments() {
        for key in ["F5", "Ctrl+F5", "Shift+F5", "Ctrl+R", "Ctrl+Shift+R", "Ctrl+Shift+C", "Ctrl+C", "Ctrl+X", "Ctrl+V", "Ctrl+Shift+V"] {
            assert!(browser_owned(key, true));
            assert!(!browser_owned(key, false));
        }
        for key in ["Ctrl+Shift+W", "Ctrl+Shift+T", "Ctrl+Tab", "Ctrl+PageDown", "Ctrl+9", "Ctrl+Shift+N", "Ctrl+L", "Alt+D", "Ctrl+Shift+G"] {
            assert!(browser_owned(key, true));
            assert!(!browser_owned(key, false));
        }
        for key in ["Ctrl+H", "Ctrl+J", "Ctrl+M", "Ctrl+Alt+H", "Ctrl+Cmd+F", "F11", "Ctrl+Shift+PageUp", "Ctrl+Shift+PageDown"] {
            assert!(browser_owned(key, true), "expected web refusal for {key}");
            assert!(!browser_owned(key, false), "expected desktop allow for {key}");
        }
        for key in ["Ctrl+Shift+B", "Ctrl+Shift+O", "Ctrl+Alt+B", "Ctrl+Shift+D", "Ctrl+Shift+Delete", "Ctrl+Alt+F", "Ctrl+Plus", "Ctrl+0"] {
            assert!(browser_owned(key, true), "expected web refusal for {key}");
            assert!(!browser_owned(key, false), "expected desktop allow for {key}");
        }
        for key in ["F1", "F7", "F10", "Ctrl+F6", "Shift+Escape", "Alt+F", "Alt+E", "Ctrl+Minus"] {
            assert!(browser_owned(key, true), "expected web refusal for {key}");
            assert!(!browser_owned(key, false), "expected desktop allow for {key}");
        }
        for key in ["R", "Shift+V", "Ctrl+Alt+V", "Ctrl+S"] {
            assert!(!browser_owned(key, true));
        }
    }

    /// Simulate web Command/Option and Shift chords, history, home, hide/minimize and address-bar
    /// focus. Refuse them before conflict resolution, identify the browser, and leave desktop
    /// binding intact.
    #[test]
    fn browser_shortcuts_cover_mac_tab_and_tool_chords_and_address_focus() {
        use egui::{Key, Modifiers};
        let command = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
        let control_command = Modifiers { ctrl: true, ..command };
        let option = Modifiers { alt: true, ..command };
        let shift = Modifiers { shift: true, ..command };
        let mut chords = [Key::C, Key::I, Key::J, Key::K, Key::H, Key::B, Key::F, Key::N, Key::U, Key::P].map(|key| key_name(key, option)).to_vec();
        chords.extend([Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown].map(|key| key_name(key, option)));
        chords.extend([Key::H, Key::J, Key::M, Key::D, Key::Y, Key::OpenBracket, Key::CloseBracket].map(|key| key_name(key, command)));
        chords.push(key_name(Key::M, shift));
        chords.extend([Key::H, Key::B, Key::D, Key::PageUp, Key::PageDown, Key::OpenBracket, Key::CloseBracket].map(|key| key_name(key, shift)));
        chords.extend(["{", "}"].into_iter().filter_map(Key::from_name).map(|key| key_name(key, shift)));
        chords.push(key_name(Key::F, control_command));
        chords.push(key_name(Key::F6, Modifiers::NONE));
        chords.push(key_name(Key::F11, Modifiers::NONE));
        for key in chords {
            let mut km = Keymap::default();
            let error = BindError::BrowserOwned(key.clone());
            assert_eq!(error.to_string(), format!("{key} is reserved by the browser"));
            for replace in [false, true] {
                assert_eq!(km.bind_at_on(SCHEMATIC_DRAW_WIRE, Some(0), &key, replace, true), Err(error.clone()));
                assert!(km.custom.is_empty());
            }
            assert_eq!(km.bind_at_on(SCHEMATIC_DRAW_WIRE, Some(0), &key, true, false), Ok(()));
        }
        // Explicit Command string aliases normalize to canonical Ctrl+ chords before browser checks.
        for (alias, canonical) in [("Cmd+H", "Ctrl+H"), ("Cmd+J", "Ctrl+J"), ("Cmd+M", "Ctrl+M")] {
            let mut km = Keymap::default();
            let error = BindError::BrowserOwned(canonical.to_owned());
            for replace in [false, true] {
                assert_eq!(km.bind_at_on(SCHEMATIC_DRAW_WIRE, Some(0), alias, replace, true), Err(error.clone()));
                assert!(km.custom.is_empty());
            }
            assert_eq!(km.bind_at_on(SCHEMATIC_DRAW_WIRE, Some(0), alias, true, false), Ok(()));
            assert_eq!(km.keys(SCHEMATIC_DRAW_WIRE), vec![canonical]);
        }
        // Ctrl+Shift+Delete is browser-owned on web and reserved as a clipboard alias on Windows.
        let mut km = Keymap::default();
        let del = key_name(Key::Delete, shift);
        for replace in [false, true] {
            assert_eq!(km.bind_at_on(SCHEMATIC_DRAW_WIRE, Some(0), &del, replace, true), Err(BindError::BrowserOwned(del.clone())));
            assert!(km.custom.is_empty());
        }
        let desktop_expected = if WINDOWS { Err(BindError::Reserved(del.clone())) } else { Ok(()) };
        assert_eq!(km.bind_at_on(SCHEMATIC_DRAW_WIRE, Some(0), &del, true, false), desktop_expected);
    }

    /// A letter before Ctrl, Home before Alt, or PageUp/PageDown before Ctrl+Shift can reach the
    /// recorder without triggering the browser. Refuse the settled chord even on a Move retry,
    /// while keeping desktop assignments working.
    #[test]
    fn browser_shortcuts_recorded_key_first_cannot_move_or_override() -> Result<(), String> {
        use egui::{Key, Modifiers};
        let ctrl_shift = Modifiers { shift: true, ..CTRL };
        let cases = [
            (Key::W, CTRL, "Ctrl+W"),
            (Key::K, CTRL, "Ctrl+K"),
            (Key::T, CTRL, "Ctrl+T"),
            (Key::N, CTRL, "Ctrl+N"),
            (Key::Q, CTRL, "Ctrl+Q"),
            (Key::F, CTRL, "Ctrl+F"),
            (Key::H, CTRL, "Ctrl+H"),
            (Key::J, CTRL, "Ctrl+J"),
            (Key::M, CTRL, "Ctrl+M"),
            (Key::U, CTRL, "Ctrl+U"),
            (Key::D, CTRL, "Ctrl+D"),
            (Key::Y, CTRL, "Ctrl+Y"),
            (Key::E, ctrl_shift, "Ctrl+Shift+E"),
            (Key::E, Modifiers { alt: true, mac_cmd: true, command: true, ..Modifiers::NONE }, "Ctrl+Alt+E"),
            (Key::M, ctrl_shift, "Ctrl+Shift+M"),
            (Key::A, ctrl_shift, "Ctrl+Shift+A"),
            (Key::F6, Modifiers::SHIFT, "Shift+F6"),
            (Key::Home, Modifiers::ALT, "Alt+Home"),
            (Key::PageUp, ctrl_shift, "Ctrl+Shift+PageUp"),
            (Key::PageDown, ctrl_shift, "Ctrl+Shift+PageDown"),
            (Key::F11, Modifiers::NONE, "F11"),
        ];
        for (first, mods, expected) in cases {
            let mut rec = Recorder::default();
            let mut input = input_with(vec![pressed(first, Modifiers::NONE)]);
            input.keys_down.insert(first);
            assert_eq!(rec.update_on(&input, false, false), Recording::Waiting);
            if !mods.is_none() {
                input.events = vec![egui::Event::ModifiersChanged(mods)];
                input.modifiers = mods;
                assert_eq!(rec.update_on(&input, false, false), Recording::Waiting);
            }
            let mut released = input_with(Vec::new());
            released.time = 2.0;
            assert_eq!(rec.update_on(&released, false, false), Recording::Waiting);
            released.time += RECORD_SETTLE_SECONDS;
            let Recording::Complete(key) = rec.update_on(&released, false, false) else {
                return Err(format!("expected a settled {expected}"));
            };
            assert_eq!(key, expected);
            let mut km = Keymap::default();
            let owners = [VIEW_SWITCH_UNITS, EDIT_DUPLICATE, EDIT_REDO, BOARD_MEASURE, SCHEMATIC_DRAW_WIRE];
            let before = owners.map(|id| km.keys(id));
            for replace in [false, true] {
                assert_eq!(km.bind_at_on(SCHEMATIC_DRAW_WIRE, Some(0), &key, replace, true), Err(BindError::BrowserOwned(key.clone())));
                assert_eq!(owners.map(|id| km.keys(id)), before);
                assert!(km.custom.is_empty());
            }
            assert_eq!(km.bind_at_on(SCHEMATIC_DRAW_WIRE, Some(0), &key, true, false), Ok(()));
            assert_eq!(km.keys(SCHEMATIC_DRAW_WIRE), vec![key]);
        }
        Ok(())
    }

    #[test]
    fn recorder_modifier_preview_and_settle_complete() {
        let input_at = |time: f64, modifiers: egui::Modifiers| {
            let mut input = egui::InputState::default();
            input.time = time;
            input.modifiers = modifiers;
            input
        };
        let mut rec = Recorder::default();
        assert_eq!(rec.preview(), None);

        // Holding modifiers alone previews them without starting the settle timer.
        let mut input = input_at(1.0, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
        input.events.push(egui::Event::Key {
            key: egui::Key::ControlLeft,
            physical_key: Some(egui::Key::ControlLeft),
            pressed: true,
            repeat: false,
            modifiers: input.modifiers,
        });
        assert_eq!(rec.update_on(&input, false, false), Recording::Waiting);
        assert!(rec.key.is_none());
        assert_eq!(rec.preview().as_deref(), Some(format!("{}…", shortcuts::chord_label("Ctrl+Shift+")).as_str()));

        // Releasing modifiers before an ordinary key clears the preview and never completes.
        let release_mods = input_at(5.0, egui::Modifiers::NONE);
        assert_eq!(rec.update_on(&release_mods, false, false), Recording::Waiting);
        assert_eq!(rec.preview(), None);

        // Pressing an ordinary key with Ctrl+Shift captures the chord without starting settle.
        let mods = egui::Modifiers { ctrl: true, command: true, shift: true, ..egui::Modifiers::NONE };
        let mut press = input_at(10.0, mods);
        press.keys_down.insert(egui::Key::J);
        press.events.push(egui::Event::Key { key: egui::Key::J, physical_key: Some(egui::Key::J), pressed: true, repeat: false, modifiers: mods });
        assert_eq!(rec.update_on(&press, false, false), Recording::Waiting);
        assert_eq!(rec.released_at, None);
        assert_eq!(rec.preview().as_deref(), Some(format!("{}…", shortcuts::chord_label("Ctrl+Shift+J")).as_str()));
        assert_eq!(rec.hint(&press), "Release keys…");

        // Holding J past RECORD_SETTLE_SECONDS keeps Waiting with no release timestamp.
        let mut still_held = input_at(12.0, mods);
        still_held.keys_down.insert(egui::Key::J);
        assert_eq!(rec.update_on(&still_held, false, false), Recording::Waiting);
        assert_eq!(rec.released_at, None);

        // Releasing J while modifiers remain held still does not start the settle timer.
        let mods_still_held = input_at(12.5, mods);
        assert_eq!(rec.update_on(&mods_still_held, false, false), Recording::Waiting);
        assert_eq!(rec.released_at, None);
        assert_eq!(rec.hint(&mods_still_held), "Release keys…");

        // Releasing all keys and modifiers at t=13.0 records released_at=13.0 and does NOT commit
        // immediately even though press was 3.0 s ago.
        let released = input_at(13.0, egui::Modifiers::NONE);
        assert_eq!(rec.update_on(&released, false, false), Recording::Waiting);
        assert_eq!(rec.released_at, Some(13.0));
        assert_eq!(rec.hint(&released), "Saving shortcut…");

        // Before RECORD_SETTLE_SECONDS has elapsed since release, stays Waiting.
        let before_settle = input_at(13.5, egui::Modifiers::NONE);
        assert_eq!(rec.update_on(&before_settle, false, false), Recording::Waiting);
        assert_eq!(rec.released_at, Some(13.0));

        // Once RECORD_SETTLE_SECONDS has elapsed after release -> Complete.
        let settled = input_at(13.0 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE);
        assert_eq!(rec.update_on(&settled, false, false), Recording::Complete("Ctrl+Shift+J".to_owned()));
    }

    #[test]
    fn recorder_rejects_physical_control_only_on_macos_and_keeps_command_chords() {
        let input_at = |time: f64, modifiers: egui::Modifiers| {
            let mut input = egui::InputState::default();
            input.time = time;
            input.modifiers = modifiers;
            input
        };
        let control = egui::Modifiers { ctrl: true, ..egui::Modifiers::NONE };
        let control_shift = egui::Modifiers { ctrl: true, shift: true, ..egui::Modifiers::NONE };
        let command = egui::Modifiers { mac_cmd: true, command: true, ..egui::Modifiers::NONE };
        let control_command = egui::Modifiers { ctrl: true, mac_cmd: true, command: true, ..egui::Modifiers::NONE };

        // Physical Control+J (without Command) is rejected on macOS.
        for mods in [control, control_shift] {
            let mut rec = Recorder::default();
            let mut press = input_at(1.0, mods);
            press.keys_down.insert(egui::Key::J);
            press.events.push(pressed(egui::Key::J, mods));
            assert_eq!(rec.update_on(&press, false, true), Recording::Waiting);
            assert_eq!(rec.update_on(&input_at(1.1, egui::Modifiers::NONE), false, true), Recording::Waiting);
            assert_eq!(rec.update_on(&input_at(1.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, true), Recording::UnsupportedMacControl);
        }

        // Command+J completes as canonical Ctrl+J on macOS and matches dispatch.
        let mut rec = Recorder::default();
        let mut press = input_at(2.0, command);
        press.keys_down.insert(egui::Key::J);
        press.events.push(pressed(egui::Key::J, command));
        assert_eq!(rec.update_on(&press, false, true), Recording::Waiting);
        assert_eq!(rec.update_on(&input_at(2.1, egui::Modifiers::NONE), false, true), Recording::Waiting);
        let cmd_j = rec.update_on(&input_at(2.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, true);
        assert_eq!(cmd_j, Recording::Complete("Ctrl+J".to_owned()));
        let mut km = Keymap::default();
        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "Ctrl+J", false), Ok(()));
        assert!(km.matches_mods(SCHEMATIC_DRAW_WIRE, egui::Key::J, command, true));
        assert!(!km.matches_mods(SCHEMATIC_DRAW_WIRE, egui::Key::J, control, true));

        // Control+Command+J (even when Control arrives before Command) completes as Ctrl+Cmd+J.
        let mut rec = Recorder::default();
        let mut press = input_at(3.0, control);
        press.keys_down.insert(egui::Key::J);
        press.events.push(pressed(egui::Key::J, control));
        assert_eq!(rec.update_on(&press, false, true), Recording::Waiting);
        let mut add_cmd = input_at(3.1, control_command);
        add_cmd.keys_down.insert(egui::Key::J);
        add_cmd.events.push(egui::Event::ModifiersChanged(control_command));
        assert_eq!(rec.update_on(&add_cmd, false, true), Recording::Waiting);
        assert_eq!(rec.update_on(&input_at(3.2, egui::Modifiers::NONE), false, true), Recording::Waiting);
        assert_eq!(
            rec.update_on(&input_at(3.2 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, true),
            Recording::Complete("Ctrl+Cmd+J".to_owned())
        );
        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "Ctrl+Cmd+J", false), Ok(()));
        assert!(km.matches_mods(SCHEMATIC_DRAW_WIRE, egui::Key::J, control_command, true));
        assert!(!km.matches_mods(SCHEMATIC_DRAW_WIRE, egui::Key::J, control, true));

        // Exhaustively verify every macOS (ctrl, mac_cmd, alt, shift) combination: physical
        // Control without Command is rejected, while every accepted chord binds and dispatches
        // through `consume_with` on macOS.
        for ctrl in [false, true] {
            for mac_cmd in [false, true] {
                for alt in [false, true] {
                    for shift in [false, true] {
                        let mods = egui::Modifiers { alt, ctrl, shift, mac_cmd, command: mac_cmd };
                        let mut rec = Recorder::default();
                        let mut press = input_at(5.0, mods);
                        press.keys_down.insert(egui::Key::J);
                        press.events.push(pressed(egui::Key::J, mods));
                        assert_eq!(rec.update_on(&press, false, true), Recording::Waiting);
                        assert_eq!(rec.update_on(&input_at(5.1, egui::Modifiers::NONE), false, true), Recording::Waiting);
                        let outcome = rec.update_on(&input_at(5.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, true);
                        if ctrl && !mac_cmd {
                            assert_eq!(outcome, Recording::UnsupportedMacControl, "mods={mods:?}");
                        } else {
                            let expected = key_name(egui::Key::J, mods);
                            assert_eq!(outcome, Recording::Complete(expected.clone()), "mods={mods:?}");
                            let mut km = Keymap::default();
                            assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, &expected, false), Ok(()), "chord={expected}");
                            let mut dispatch = input_at(6.0, mods);
                            dispatch.events.push(pressed(egui::Key::J, mods));
                            let mac_opts = ConsumeOptions { mac: true, ..ConsumeOptions::new(&[]) };
                            assert!(km.consume_with(&mut dispatch, SCHEMATIC_DRAW_WIRE, mac_opts), "dispatch {expected} ({mods:?})");
                            assert!(dispatch.events.is_empty());
                        }
                    }
                }
            }
        }

        // On non-macOS platforms, Control+J still completes normally.
        let mut rec = Recorder::default();
        let mut press = input_at(4.0, CTRL);
        press.keys_down.insert(egui::Key::J);
        press.events.push(pressed(egui::Key::J, CTRL));
        assert_eq!(rec.update_on(&press, false, false), Recording::Waiting);
        assert_eq!(rec.update_on(&input_at(4.1, egui::Modifiers::NONE), false, false), Recording::Waiting);
        assert_eq!(
            rec.update_on(&input_at(4.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, false),
            Recording::Complete("Ctrl+J".to_owned())
        );
    }

    #[test]
    fn recorder_cancels_on_escape_and_focus_loss_and_rejects_multiple_keys() {
        let input_at = |time: f64| {
            let mut input = egui::InputState::default();
            input.time = time;
            input
        };

        // Escape cancels recording.
        let mut rec = Recorder::default();
        let mut esc = input_at(1.0);
        esc.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        assert_eq!(rec.update_on(&esc, false, false), Recording::Cancelled);

        // Window focus loss cancels recording.
        let mut rec = Recorder::default();
        let mut blur = input_at(1.0);
        blur.events.push(egui::Event::WindowFocused(false));
        assert_eq!(rec.update_on(&blur, false, false), Recording::Cancelled);

        // Two distinct non-modifier keys return MultipleKeys.
        let mut rec = Recorder::default();
        let mut multi = input_at(1.0);
        multi.events.push(egui::Event::Key {
            key: egui::Key::A,
            physical_key: Some(egui::Key::A),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        multi.events.push(egui::Event::Key {
            key: egui::Key::B,
            physical_key: Some(egui::Key::B),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        assert_eq!(rec.update_on(&multi, false, false), Recording::MultipleKeys);
    }

    #[test]
    fn recorder_refuses_translated_clipboard_events_when_idle_and_during_settle() {
        let input_at = |time: f64, modifiers: egui::Modifiers| {
            let mut input = egui::InputState::default();
            input.time = time;
            input.modifiers = modifiers;
            input
        };
        let image = std::sync::Arc::new(egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]));
        let shift = egui::Modifiers { shift: true, ..egui::Modifiers::NONE };
        let mac_cmd = egui::Modifiers { mac_cmd: true, command: true, ..egui::Modifiers::NONE };
        let mac_ctrl = egui::Modifiers { ctrl: true, ..egui::Modifiers::NONE };
        let mac_ctrl_cmd = egui::Modifiers { ctrl: true, mac_cmd: true, command: true, ..egui::Modifiers::NONE };
        let mac_cmd_shift = egui::Modifiers { mac_cmd: true, command: true, shift: true, ..egui::Modifiers::NONE };

        let cases: &[(&str, egui::Event, ClipboardAction, egui::Modifiers, bool, bool)] = &[
            ("linux Ctrl+C", egui::Event::Copy, ClipboardAction::Copy, CTRL, false, false),
            ("linux Ctrl+X", egui::Event::Cut, ClipboardAction::Cut, CTRL, false, false),
            ("linux Ctrl+V text", egui::Event::Paste("never-inspect".to_owned()), ClipboardAction::Paste, CTRL, false, false),
            ("linux Ctrl+V empty", egui::Event::Paste(String::new()), ClipboardAction::Paste, CTRL, false, false),
            ("linux Ctrl+V image", egui::Event::PasteImage(image.clone()), ClipboardAction::Paste, CTRL, false, false),
            ("windows Ctrl+Insert alias", egui::Event::Copy, ClipboardAction::Copy, CTRL, true, false),
            ("windows Shift+Delete alias", egui::Event::Cut, ClipboardAction::Cut, shift, true, false),
            ("windows Shift+Insert text alias", egui::Event::Paste("win-secret".to_owned()), ClipboardAction::Paste, shift, true, false),
            ("windows Shift+Insert image alias", egui::Event::PasteImage(image.clone()), ClipboardAction::Paste, shift, true, false),
            ("macOS Cmd+C", egui::Event::Copy, ClipboardAction::Copy, mac_cmd, false, true),
            ("macOS Cmd+X", egui::Event::Cut, ClipboardAction::Cut, mac_cmd, false, true),
            ("macOS Cmd+V text", egui::Event::Paste("mac-secret".to_owned()), ClipboardAction::Paste, mac_cmd, false, true),
            ("macOS Cmd+V image", egui::Event::PasteImage(image), ClipboardAction::Paste, mac_cmd, false, true),
            ("dedicated Copy key", egui::Event::Copy, ClipboardAction::Copy, egui::Modifiers::NONE, false, false),
        ];

        for (label, event, expected, mods, windows, mac) in cases {
            // 1. Initial/idle capture: clipboard event is refused immediately and never settles.
            let mut rec = Recorder::default();
            if !mods.is_none() {
                let mut mod_down = input_at(1.0, *mods);
                mod_down.events.push(egui::Event::ModifiersChanged(*mods));
                assert_eq!(rec.update_on(&mod_down, *windows, *mac), Recording::Waiting, "{label} idle mod");
            }
            let mut clip = input_at(1.05, *mods);
            clip.events.push(event.clone());
            assert_eq!(rec.update_on(&clip, *windows, *mac), Recording::ReservedClipboard(*expected), "{label} idle");
            assert_eq!(rec.key, None, "{label} idle key cleared");
            assert_eq!(rec.released_at, None, "{label} idle released_at cleared");
            assert_eq!(rec.update_on(&input_at(1.1, egui::Modifiers::NONE), *windows, *mac), Recording::Waiting, "{label} idle release");
            assert_eq!(
                rec.update_on(&input_at(1.1 + RECORD_SETTLE_SECONDS + 0.5, egui::Modifiers::NONE), *windows, *mac),
                Recording::Waiting,
                "{label} idle after settle"
            );

            // 2. During J's post-release settle window: modifier + clipboard event cancels J and
            // prevents J or <mod>+J from committing after the settle deadline.
            let mut rec = Recorder::default();
            let mut press_j = input_at(2.0, egui::Modifiers::NONE);
            press_j.keys_down.insert(egui::Key::J);
            press_j.events.push(pressed(egui::Key::J, egui::Modifiers::NONE));
            assert_eq!(rec.update_on(&press_j, *windows, *mac), Recording::Waiting, "{label} press J");
            assert_eq!(rec.update_on(&input_at(2.1, egui::Modifiers::NONE), *windows, *mac), Recording::Waiting, "{label} release J");
            assert_eq!(rec.released_at, Some(2.1), "{label} J settling");
            if !mods.is_none() {
                let mut mod_down = input_at(2.4, *mods);
                mod_down.events.push(egui::Event::ModifiersChanged(*mods));
                assert_eq!(rec.update_on(&mod_down, *windows, *mac), Recording::Waiting, "{label} settle mod");
            }
            let mut clip = input_at(2.45, *mods);
            clip.events.push(event.clone());
            assert_eq!(rec.update_on(&clip, *windows, *mac), Recording::ReservedClipboard(*expected), "{label} during settle");
            assert_eq!(rec.key, None, "{label} settle key cleared");
            assert_eq!(rec.modifiers, egui::Modifiers::NONE, "{label} settle mods cleared");
            assert_eq!(rec.released_at, None, "{label} settle released_at cleared");
            assert_eq!(rec.update_on(&input_at(2.5, egui::Modifiers::NONE), *windows, *mac), Recording::Waiting, "{label} settle release");
            assert_eq!(
                rec.update_on(&input_at(2.5 + RECORD_SETTLE_SECONDS + 0.5, egui::Modifiers::NONE), *windows, *mac),
                Recording::Waiting,
                "{label} settle after deadline"
            );
        }

        // Windows raw-key clipboard aliases stay reserved on Windows and bindable elsewhere.
        for (mods, key, expected) in [
            (shift, egui::Key::Delete, "Shift+Delete"),
            (CTRL, egui::Key::Insert, "Ctrl+Insert"),
            (shift, egui::Key::Insert, "Shift+Insert"),
            (egui::Modifiers { ctrl: true, command: true, alt: true, ..egui::Modifiers::NONE }, egui::Key::Insert, "Ctrl+Alt+Insert"),
        ] {
            let mut rec = Recorder::default();
            let mut press = input_at(10.0, mods);
            press.keys_down.insert(key);
            press.events.push(pressed(key, mods));
            assert_eq!(rec.update_on(&press, true, false), Recording::Waiting);
            assert_eq!(rec.update_on(&input_at(10.1, egui::Modifiers::NONE), true, false), Recording::Waiting);
            assert_eq!(
                rec.update_on(&input_at(10.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), true, false),
                Recording::Complete(expected.to_owned())
            );
            assert!(is_reserved_on(expected, true), "{expected} reserved on Windows");
            assert!(!is_reserved_on(expected, false), "{expected} bindable off Windows");
        }

        // macOS Command vs physical Control distinctions on clipboard letters C/X/V:
        // - Physical Control alone -> UnsupportedMacControl.
        // - Control+Command -> reserved even if Command arrives after the key press.
        // - Command+Shift+V -> Complete("Ctrl+Shift+V"), not reserved.
        for (key, letter) in [(egui::Key::C, "C"), (egui::Key::X, "X"), (egui::Key::V, "V")] {
            let mut rec = Recorder::default();
            let mut press = input_at(20.0, mac_ctrl);
            press.keys_down.insert(key);
            press.events.push(pressed(key, mac_ctrl));
            assert_eq!(rec.update_on(&press, false, true), Recording::Waiting);
            assert_eq!(rec.update_on(&input_at(20.1, egui::Modifiers::NONE), false, true), Recording::Waiting);
            assert_eq!(
                rec.update_on(&input_at(20.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, true),
                Recording::UnsupportedMacControl,
                "macOS physical Control+{letter}"
            );

            let mut rec = Recorder::default();
            let mut press = input_at(21.0, mac_ctrl);
            press.keys_down.insert(key);
            press.events.push(pressed(key, mac_ctrl));
            assert_eq!(rec.update_on(&press, false, true), Recording::Waiting);
            let mut late_command = input_at(21.05, mac_ctrl_cmd);
            late_command.keys_down.insert(key);
            late_command.events.push(egui::Event::ModifiersChanged(mac_ctrl_cmd));
            assert_eq!(rec.update_on(&late_command, false, true), Recording::Waiting);
            assert_eq!(rec.update_on(&input_at(21.1, egui::Modifiers::NONE), false, true), Recording::Waiting);
            let chord = format!("Ctrl+Cmd+{letter}");
            assert_eq!(
                rec.update_on(&input_at(21.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, true),
                Recording::Complete(chord.clone())
            );
            let mut km = Keymap::default();
            // The page passes the complete candidate to bind_at; no override is accepted.
            assert_eq!(km.bind_at(SCHEMATIC_DRAW_WIRE, Some(0), &chord, false), Err(BindError::Reserved(chord.clone())));
            assert!(km.custom.is_empty());
            assert!(Keymap::load(&json!({ SCHEMATIC_DRAW_WIRE: chord })).custom.is_empty());

            // On non-macOS, untranslated Ctrl+C/X/V still resolves to a reserved chord.
            let mut rec = Recorder::default();
            let mut press = input_at(23.0, CTRL);
            press.keys_down.insert(key);
            press.events.push(pressed(key, CTRL));
            assert_eq!(rec.update_on(&press, false, false), Recording::Waiting);
            assert_eq!(rec.update_on(&input_at(23.1, egui::Modifiers::NONE), false, false), Recording::Waiting);
            let raw = format!("Ctrl+{letter}");
            assert_eq!(rec.update_on(&input_at(23.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, false), Recording::Complete(raw.clone()));
            assert!(is_reserved_on(&raw, false));
        }

        let mut rec = Recorder::default();
        let mut press = input_at(24.0, mac_cmd_shift);
        press.keys_down.insert(egui::Key::V);
        press.events.push(pressed(egui::Key::V, mac_cmd_shift));
        assert_eq!(rec.update_on(&press, false, true), Recording::Waiting);
        assert_eq!(rec.update_on(&input_at(24.1, egui::Modifiers::NONE), false, true), Recording::Waiting);
        assert_eq!(
            rec.update_on(&input_at(24.1 + RECORD_SETTLE_SECONDS, egui::Modifiers::NONE), false, true),
            Recording::Complete("Ctrl+Shift+V".to_owned())
        );
        assert!(!is_reserved_on("Ctrl+Shift+V", false));
    }

    fn pressed(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }
    }

    fn input_with(events: Vec<egui::Event>) -> egui::InputState {
        let mut input = egui::InputState::default();
        input.events = events;
        input
    }

    const CTRL: egui::Modifiers = egui::Modifiers { ctrl: true, command: true, alt: false, shift: false, mac_cmd: false };
    const CTRL_SHIFT: egui::Modifiers = egui::Modifiers { ctrl: true, command: true, alt: false, shift: true, mac_cmd: false };

    #[test]
    fn windows_clipboard_aliases_are_reserved_only_on_windows() {
        for key in WINDOWS_RESERVED {
            assert_eq!(canonical_key(key).as_deref(), Some(*key));
            assert!(is_reserved_on(key, true), "{key} must be reserved on Windows");
            assert!(!is_reserved_on(key, false), "{key} must stay bindable elsewhere");
        }
        // Every modifier combination the adapter's predicates match (`shift && Delete`,
        // `ctrl && Insert`, `shift && Insert`) is an alias, not just the three base chords.
        let aliases = [
            "Shift+Delete",
            "Ctrl+Shift+Delete",
            "Alt+Shift+Delete",
            "Ctrl+Alt+Shift+Delete",
            "Ctrl+Insert",
            "Ctrl+Shift+Insert",
            "Ctrl+Alt+Insert",
            "Ctrl+Alt+Shift+Insert",
            "Shift+Insert",
            "Alt+Shift+Insert",
        ];
        for key in aliases {
            assert_eq!(canonical_key(key).as_deref(), Some(key));
            assert!(is_reserved_on(key, true), "{key} must be reserved on Windows");
            assert!(!is_reserved_on(key, false), "{key} must stay bindable elsewhere");
        }
        // Chords the adapter leaves as key events stay bindable on Windows too.
        for key in ["Insert", "Alt+Insert", "Ctrl+Delete", "Alt+Delete", "Ctrl+Alt+Delete"] {
            assert_eq!(canonical_key(key).as_deref(), Some(key));
            assert!(!is_reserved_on(key, true), "{key} must stay bindable on Windows");
        }
        let saved = json!({ FILE_PREFERENCES: "Shift+Delete", SCHEMATIC_DRAW_WIRE: "Ctrl+Insert", BOARD_ROUTE: "Shift+Insert" });
        let extended = json!({ FILE_PREFERENCES: "Ctrl+Shift+Delete", SCHEMATIC_DRAW_WIRE: "Ctrl+Alt+Insert", BOARD_ROUTE: "Alt+Shift+Insert" });
        assert!(Keymap::load_on(&extended, true).custom.is_empty());
        assert_eq!(Keymap::load_on(&extended, false).keys(FILE_PREFERENCES), vec!["Ctrl+Shift+Delete"]);
        assert!(Keymap::load_on(&saved, true).custom.is_empty());
        let elsewhere = Keymap::load_on(&saved, false);
        assert_eq!(elsewhere.keys(FILE_PREFERENCES), vec!["Shift+Delete"]);
        assert_eq!(elsewhere.keys(SCHEMATIC_DRAW_WIRE), vec!["Ctrl+Insert"]);
        assert_eq!(elsewhere.keys(BOARD_ROUTE), vec!["Shift+Insert"]);
        let mut km = Keymap::default();
        let bound = km.bind(FILE_PREFERENCES, "Shift+Delete", false);
        if cfg!(target_os = "windows") {
            assert_eq!(bound, Err(BindError::Reserved("Shift+Delete".to_owned())));
        } else {
            assert_eq!(bound, Ok(()));
        }
    }

    #[test]
    fn schematic_zoom_chords_are_refused_for_actions_that_run_on_a_sheet() {
        let mut km = Keymap::default();
        for key in SCHEMATIC_ZOOM {
            assert_eq!(canonical_key(key).as_deref(), Some(*key));
            for id in [SCHEMATIC_DRAW_WIRE, VIEW_GRID_FINER, FILE_PREFERENCES] {
                assert_eq!(km.bind(id, key, true), Err(BindError::Reserved((*key).to_owned())), "{id} on {key}");
            }
            assert!(Keymap::load(&json!({ SCHEMATIC_DRAW_WIRE: key })).custom.is_empty(), "saved {key} must be dropped");
        }
        // Board and library editor actions never run on a sheet and may use them.
        assert_eq!(km.bind(LIBRARY_PLACE_LINE, "Equals", false), Ok(()));
        assert_eq!(km.bind(BOARD_MEASURE, "Shift+Equals", false), Ok(()));
        assert_eq!(km.keys(BOARD_PREV_LAYER), vec!["Minus"]);
    }

    /// Existing schematic bindings win over Draw bus without disturbing board shortcuts.
    #[test]
    fn draw_bus_preserves_saved_b_and_respects_workspace_scope() {
        let saved = Keymap::load(&json!({SCHEMATIC_MOVE: "B"}));
        let loaded = Keymap::load(&saved.prefs());
        assert_eq!(loaded.keys(SCHEMATIC_MOVE), ["B"]);
        assert!(loaded.keys(SCHEMATIC_DRAW_BUS).is_empty());
        assert_eq!(loaded.keys(BOARD_POUR_COPPER), ["B"]);
        let defaults = Keymap::load(&json!({}));
        assert_eq!(defaults.keys(SCHEMATIC_DRAW_BUS), ["B"]);
        assert_eq!(defaults.keys(BOARD_POUR_COPPER), ["B"]);
    }

    /// A newly introduced default must yield to saved bindings in overlapping scopes.
    #[test]
    fn loop_toggle_preserves_saved_shortcuts_in_overlapping_scopes() {
        for id in [BOARD_FLIP, FILE_PREFERENCES] {
            let saved = Keymap::load(&json!({(id): "Shift+D"}));
            let loaded = Keymap::load(&saved.prefs());
            assert_eq!(loaded.keys(id), ["Shift+D"]);
            assert!(loaded.display_or_empty(BOARD_TOGGLE_LOOP_REMOVAL).is_empty());
        }
        for saved in [json!({}), json!({SCHEMATIC_MOVE: "Shift+D"})] {
            assert_eq!(Keymap::load(&saved).keys(BOARD_TOGGLE_LOOP_REMOVAL), ["Shift+D"]);
        }
    }

    /// Pair shortcuts leave pre-existing board and schematic assignments intact across reloads.
    #[test]
    fn pair_defaults_preserve_saved_keys() {
        let saved = Keymap::load(&json!({BOARD_MOVE:"6",SCHEMATIC_MOVE:"End"}));
        let loaded = Keymap::load(&saved.prefs());
        assert_eq!(loaded.keys(BOARD_MOVE), ["6"]);
        assert_eq!(loaded.keys(SCHEMATIC_MOVE), ["End"]);
        assert!(loaded.keys(BOARD_ROUTE_PAIR).is_empty());
        let group = Keymap::load(&json!({"board.move":"Shift+X"}));
        assert_eq!(group.keys("board.move"), ["Shift+X"]);
        assert!(group.keys(BOARD_ROUTE_GROUP).is_empty());
        let restored = Keymap::load(&json!({"board.move":["Shift+X","X"]}));
        assert_eq!(restored.keys(BOARD_ROUTE_GROUP), ["Shift+X"]);
        assert_eq!(Keymap::default().keys(BOARD_ROUTE_PAIR), ["6"]);
    }

    #[test]
    fn loading_rejects_exact_conflicts_and_keeps_explicit_transfers() {
        // A saved override duplicating an uncleared binding is dropped, whichever comes first.
        let flip_on_r = Keymap::load(&json!({ BOARD_FLIP: "R" }));
        assert!(flip_on_r.custom.is_empty());
        assert_eq!(flip_on_r.commands_for("R"), vec![SCHEMATIC_ROTATE, BOARD_ROTATE_CCW, LIBRARY_ROTATE_CCW]);
        assert!(Keymap::load(&json!({ BOARD_ROTATE_CCW: "F" })).custom.is_empty());
        // An Everywhere override conflicts with each workspace holder.
        assert!(Keymap::load(&json!({ VIEW_GRID_FINER: "M" })).custom.is_empty());
        // Only the conflicting override goes; a valid one beside it stays.
        let mixed = Keymap::load(&json!({ BOARD_FLIP: "R", BOARD_ROUTE: "J" }));
        assert_eq!(mixed.keys(BOARD_FLIP), vec!["F"]);
        assert_eq!(mixed.keys(BOARD_ROUTE), vec!["J"]);
        // Cleared, swapped, and other-workspace bindings are valid transfers.
        let transfer = Keymap::load(&json!({ BOARD_FLIP: "R", BOARD_ROTATE_CCW: "" }));
        assert_eq!(transfer.keys(BOARD_FLIP), vec!["R"]);
        assert!(transfer.keys(BOARD_ROTATE_CCW).is_empty());
        let swap = Keymap::load(&json!({ BOARD_FLIP: "R", BOARD_ROTATE_CCW: "F" }));
        assert_eq!((swap.keys(BOARD_FLIP), swap.keys(BOARD_ROTATE_CCW)), (vec!["R".to_owned()], vec!["F".to_owned()]));
        assert_eq!(Keymap::load(&json!({ SCHEMATIC_ADD_SYMBOL: "F" })).keys(SCHEMATIC_ADD_SYMBOL), vec!["F"]);
        // A replace transfer made through `bind` survives a save/load round trip.
        let mut km = Keymap::default();
        assert_eq!(km.bind(BOARD_FLIP, "R", true), Ok(()));
        assert_eq!(Keymap::parse(&km.to_text()), km);
    }

    /// A shortcut saved before Find and replace had a default keeps its chord: Save on Ctrl+Alt+F
    /// stays, and Find and replace starts unbound; without that clash it gets its default.
    #[test]
    fn a_saved_shortcut_keeps_the_find_and_replace_chord() {
        let saved = Keymap::load(&json!({ FILE_SAVE: "Ctrl+Alt+F" }));
        assert_eq!(saved.keys(FILE_SAVE), ["Ctrl+Alt+F"]);
        assert!(saved.keys(SCHEMATIC_FIND_REPLACE).is_empty());
        assert_eq!(Keymap::load(&json!({})).keys(SCHEMATIC_FIND_REPLACE), ["Ctrl+Alt+F"]);
        assert_eq!(Keymap::load(&json!({ FILE_SAVE: "Ctrl+Alt+S" })).keys(SCHEMATIC_FIND_REPLACE), ["Ctrl+Alt+F"]);
    }

    /// Simulate desktop and web scope rules for saved overrides on Find and replace's Ctrl+Alt+F.
    #[test]
    fn saved_find_and_replace_override_respects_target_scopes() {
        let mut desktop = Keymap::load_for_target(&json!({ FILE_SAVE: "Ctrl+Alt+F" }), false, false);
        assert_eq!(desktop.keys(FILE_SAVE), ["Ctrl+Alt+F"]);
        assert!(desktop.keys(SCHEMATIC_FIND_REPLACE).is_empty());
        assert_eq!(Keymap::load_for_target(&desktop.prefs(), false, false), desktop);
        assert_eq!(desktop.reset(SCHEMATIC_FIND_REPLACE), Err(BindError::Conflict { key: "Ctrl+Alt+F".to_owned(), holders: vec![FILE_SAVE] }));
        let ctrl_alt = egui::Modifiers { alt: true, ..CTRL };
        let mut input = input_with(vec![pressed(egui::Key::F, ctrl_alt)]);
        assert!(!desktop.consume_in_input_on(&mut input, SCHEMATIC_FIND_REPLACE, false, false, &[]));
        assert!(desktop.consume_in_input_on(&mut input, FILE_SAVE, false, false, &[]));
        assert!(input.events.is_empty());

        // On web, Save is scoped to library editors and does not clash with Schematic.
        let web_save = Keymap::load_for_target(&json!({ FILE_SAVE: "Ctrl+Alt+F" }), false, true);
        assert_eq!(web_save.keys(FILE_SAVE), ["Ctrl+Alt+F"]);
        assert_eq!(web_save.keys(SCHEMATIC_FIND_REPLACE), ["Ctrl+Alt+F"]);

        // Clashing web-available overrides still win over Find and replace's default.
        for holder in [EDIT_UNDO, SCHEMATIC_DRAW_WIRE] {
            let web_clash = Keymap::load_for_target(&json!({ holder: "Ctrl+Alt+F" }), false, true);
            assert_eq!(web_clash.keys(holder), ["Ctrl+Alt+F"]);
            assert!(web_clash.keys(SCHEMATIC_FIND_REPLACE).is_empty());
        }

        // Desktop-only saved overrides are ignored on web and leave Find and replace intact.
        let web_desktop_only = Keymap::load_for_target(&json!({ FILE_NEW: "Ctrl+Alt+F" }), false, true);
        assert!(web_desktop_only.custom.is_empty());
        assert_eq!(web_desktop_only.keys(SCHEMATIC_FIND_REPLACE), ["Ctrl+Alt+F"]);
    }

    #[test]
    fn reset_refuses_a_default_now_held_by_another_action() {
        let mut km = Keymap::default();
        assert_eq!(km.bind(BOARD_FLIP, "R", true), Ok(()));
        let transferred = km.clone();
        assert_eq!(km.reset(BOARD_ROTATE_CCW), Err(BindError::Conflict { key: "R".to_owned(), holders: vec![BOARD_FLIP] }));
        assert_eq!(km, transferred);
        // Free defaults reset normally, which then frees R for Rotate Counterclockwise.
        assert_eq!(km.reset(BOARD_FLIP), Ok(()));
        assert_eq!(km.keys(BOARD_FLIP), vec!["F"]);
        assert_eq!(km.reset(BOARD_ROTATE_CCW), Ok(()));
        assert_eq!(km, Keymap::default());
        assert_eq!(km.reset("nonexistent.action"), Err(BindError::UnknownAction("nonexistent.action".to_owned())));
    }

    #[test]
    fn macos_physical_control_never_matches_command_bindings() {
        let km = Keymap::default();
        let control = egui::Modifiers { ctrl: true, ..egui::Modifiers::NONE };
        let command = egui::Modifiers { mac_cmd: true, command: true, ..egui::Modifiers::NONE };
        let consume = |km: &Keymap, id: &str, key: egui::Key, mods: egui::Modifiers, mac: bool| {
            km.consume_with(&mut input_with(vec![pressed(key, mods)]), id, ConsumeOptions { windows: false, mac, ..ConsumeOptions::new(&[]) })
        };
        assert!(!consume(&km, FILE_QUIT, egui::Key::Q, control, true), "Control+Q must not quit on macOS");
        assert!(consume(&km, FILE_QUIT, egui::Key::Q, command, true), "Command+Q quits on macOS");
        assert!(!consume(&km, EDIT_REDO, egui::Key::Z, egui::Modifiers { shift: true, ..control }, true));
        // Windows and Linux report Control as ctrl + command and keep matching.
        assert!(consume(&km, FILE_QUIT, egui::Key::Q, CTRL, false));
        // Control + Command matches an explicit Ctrl+Cmd binding on macOS.
        let mut both = Keymap::default();
        assert_eq!(both.bind(SCHEMATIC_DRAW_WIRE, "Ctrl+Cmd+K", false), Ok(()));
        assert!(consume(&both, SCHEMATIC_DRAW_WIRE, egui::Key::K, egui::Modifiers { ctrl: true, ..command }, true));
        // Saved spelling stays portable.
        assert_eq!(canonical_key("cmd+q").as_deref(), Some("Ctrl+Q"));
        // Modifier-tolerant library keys still accept an extra physical Control on macOS.
        assert!(km.matches_key_event_with(LIBRARY_MOVE, egui::Key::M, control, MatchMode::AnyModifier, &[], true));
        assert!(!km.matches_key_event_with(LIBRARY_MOVE, egui::Key::M, control, MatchMode::Exact, &[], true));
    }

    #[test]
    fn routing_ctrl_bypass_yields_to_logical_command_bindings() {
        let mut km = Keymap::default();
        assert_eq!(km.bind(BOARD_BACK_LAYER, "J", false), Ok(()));
        assert_eq!(km.bind(VIEW_SWITCH_UNITS, "Ctrl+J", false), Ok(()));
        let mut input = input_with(vec![pressed(egui::Key::J, CTRL_SHIFT)]);
        assert!(!km.consume_in_input_on(&mut input, BOARD_BACK_LAYER, false, true, &[]));
        assert_eq!(input.events.len(), 1);
        assert!(km.consume_in_input_on(&mut input, VIEW_SWITCH_UNITS, false, false, &[]));
        // A chord no action accepts keeps the bypass.
        let mut input = input_with(vec![pressed(egui::Key::J, CTRL_SHIFT)]);
        let mut alone = Keymap::default();
        assert_eq!(alone.bind(BOARD_BACK_LAYER, "J", false), Ok(()));
        assert!(alone.consume_in_input_on(&mut input, BOARD_BACK_LAYER, false, true, &[]), "unclaimed Ctrl+Shift+J still bypasses");
        let mut input = input_with(vec![pressed(egui::Key::PageUp, CTRL)]);
        assert!(Keymap::default().consume_in_input_on(&mut input, BOARD_FRONT_LAYER, false, true, &[]));
        // Preferences on Ctrl+Comma would also accept extra Alt, but Alt+Comma is bound exactly.
        let ctrl_alt = egui::Modifiers { alt: true, ..CTRL };
        let mut input = input_with(vec![pressed(egui::Key::Comma, ctrl_alt)]);
        assert!(Keymap::default().consume_in_input_on(&mut input, BOARD_GAP_DOWN, false, true, &[]));
        let mut input = input_with(vec![pressed(egui::Key::Comma, CTRL)]);
        assert!(!Keymap::default().consume_in_input_on(&mut input, BOARD_RADIUS_DOWN, false, true, &[]), "Ctrl+Comma stays with Preferences");
    }

    #[test]
    fn consuming_altright_keeps_altgr_history_for_earlier_keys() {
        let mut km = Keymap::default();
        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "Alt", false), Ok(()));
        assert_eq!(km.bind(SCHEMATIC_ADD_TEXT, "Ctrl+Alt+Q", false), Ok(()));
        let mut input = input_with(vec![pressed(egui::Key::Q, egui::Modifiers::NONE), pressed(egui::Key::AltRight, egui::Modifiers::NONE)]);
        input.keys_down.insert(egui::Key::AltRight);
        assert!(km.consume_in_input_on(&mut input, SCHEMATIC_DRAW_WIRE, true, false, &[]));
        // The transition stays for history but can never fire again.
        assert!(!km.consume_in_input_on(&mut input, SCHEMATIC_DRAW_WIRE, true, false, &[]));
        let keys = chord_keys_on(&input, true);
        assert_eq!(keys.len(), 2);
        assert_eq!(key_name(keys[0].key, keys[0].modifiers), "Q", "the earlier Q stays plain");
        assert!(!keys[1].pressed);
        assert!(!km.consume_in_input_on(&mut input, SCHEMATIC_ADD_TEXT, true, false, &[]));
        assert!(!km.matches_with_mode_on(SCHEMATIC_DRAW_WIRE, &input, MatchMode::Logical, true));
    }

    #[test]
    fn nav_mode_leaves_windows_altgr_chords_unconsumed_even_with_raw_ctrl_alt() {
        let ids = [VIEW_PAN_MODE, VIEW_ORBIT_MODE, VIEW_ZOOM_MODE];
        let mut km = Keymap::default();
        assert_eq!(km.bind(VIEW_PAN_MODE, "Ctrl+Alt+F9", true), Ok(()));
        let ctrl_alt = egui::Modifiers::CTRL | egui::Modifiers::ALT | egui::Modifiers::COMMAND;
        for already_down in [true, false] {
            let mut input = input_with(vec![pressed(egui::Key::F9, ctrl_alt)]);
            if already_down {
                input.keys_down.insert(egui::Key::AltRight);
            } else {
                input.events.insert(0, pressed(egui::Key::AltRight, egui::Modifiers::NONE));
            }
            let events = input.events.clone();
            assert_eq!(km.consume_any_with_repeat_on(&mut input, &ids, true), None);
            assert_eq!(input.events, events);
        }

        let mut input = input_with(vec![pressed(egui::Key::F9, ctrl_alt)]);
        assert_eq!(km.consume_any_with_repeat_on(&mut input, &ids, true), Some((0, false)));
        assert!(input.events.is_empty());
    }

    #[test]
    fn nav_mode_toggle_on_altright_keeps_altgr_history_and_reports_repeats() {
        let ids = [VIEW_PAN_MODE, VIEW_ORBIT_MODE, VIEW_ZOOM_MODE];
        let mut km = Keymap::default();
        assert_eq!(km.bind(VIEW_ZOOM_MODE, "Alt", true), Ok(()));
        assert_eq!(km.bind(SCHEMATIC_ADD_TEXT, "Ctrl+Alt+Q", false), Ok(()));
        let mut input = input_with(vec![pressed(egui::Key::Q, egui::Modifiers::NONE), pressed(egui::Key::AltRight, egui::Modifiers::NONE)]);
        input.keys_down.insert(egui::Key::AltRight);
        assert_eq!(km.consume_any_with_repeat_on(&mut input, &ids, true), Some((2, false)));
        // The transition stays for history but can never toggle again.
        assert_eq!(km.consume_any_with_repeat_on(&mut input, &ids, true), None);
        let keys = chord_keys_on(&input, true);
        assert_eq!(keys.len(), 2);
        assert_eq!(key_name(keys[0].key, keys[0].modifiers), "Q", "the earlier Q stays plain");
        assert!(!km.consume_in_input_on(&mut input, SCHEMATIC_ADD_TEXT, true, false, &[]));

        assert_eq!(km.bind(VIEW_PAN_MODE, "E", true), Ok(()));
        let repeated =
            egui::Event::Key { key: egui::Key::E, physical_key: Some(egui::Key::E), pressed: true, repeat: true, modifiers: egui::Modifiers::NONE };
        let mut input = input_with(vec![repeated]);
        assert_eq!(km.consume_any_with_repeat_on(&mut input, &ids, false), Some((0, true)));
        assert!(input.events.is_empty(), "a matched non-modifier key is removed");
    }

    #[test]
    fn typing_keeps_text_producing_chords_with_the_editor() {
        let mut km = Keymap::default();
        assert_eq!(km.bind(ASSISTANT_NEW_CHAT, "J", false), Ok(()));
        let typing = |km: &Keymap, mods: egui::Modifiers, key: egui::Key, windows: bool, altgr: bool| {
            let mut events = vec![pressed(key, mods)];
            if altgr {
                events.insert(0, pressed(egui::Key::AltRight, egui::Modifiers::NONE));
            }
            let mut input = input_with(events);
            km.consume_with(&mut input, ASSISTANT_NEW_CHAT, ConsumeOptions { windows, mac: false, command_only: true, ..ConsumeOptions::new(&[]) })
        };
        assert!(!typing(&km, egui::Modifiers::NONE, egui::Key::J, false, false), "plain J stays in the draft");
        assert!(!typing(&km, egui::Modifiers::SHIFT, egui::Key::J, false, false), "Shift+J stays in the draft");
        let mut input = input_with(vec![pressed(egui::Key::J, egui::Modifiers::NONE)]);
        assert!(km.consume_in_input_on(&mut input, ASSISTANT_NEW_CHAT, false, false, &[]), "plain J works when not typing");
        // Command chords still work while typing; AltGr chords produce text and do not.
        let mut command = Keymap::default();
        assert!(typing(&command, CTRL_SHIFT, egui::Key::L, false, false));
        let ctrl_alt = egui::Modifiers::CTRL | egui::Modifiers::ALT | egui::Modifiers::COMMAND;
        for key in [egui::Key::J, egui::Key::Space, egui::Key::IntlBackslash, egui::Key::Num2, egui::Key::Slash] {
            let binding = key_name(key, ctrl_alt);
            assert_eq!(command.bind(ASSISTANT_NEW_CHAT, &binding, false), Ok(()));
            assert!(!typing(&command, egui::Modifiers::NONE, key, true, true), "AltGr+{binding} types text");
            assert!(!typing(&command, ctrl_alt, key, true, false), "{binding} is ambiguous with AltGr text");
            assert!(!typing(&command, ctrl_alt, key, false, false), "{binding} stays guarded while typing");
        }
        // Non-text keys cannot produce AltGr characters, so explicit Ctrl+Alt commands stay
        // available while typing; the preceding Windows AltGr guard still blocks AltRight chords.
        for (binding, key) in [("Ctrl+Alt+F9", egui::Key::F9), ("Ctrl+Alt+PageDown", egui::Key::PageDown)] {
            assert_eq!(command.bind(ASSISTANT_NEW_CHAT, binding, false), Ok(()));
            assert!(typing(&command, ctrl_alt, key, false, false), "{binding} works while typing on non-Windows");
            assert!(typing(&command, ctrl_alt, key, true, false), "{binding} works while typing on Windows");
            assert!(!typing(&command, egui::Modifiers::NONE, key, true, true), "AltGr guard still blocks {binding}");
            assert!(!typing(&command, ctrl_alt, key, true, true), "AltGr guard still blocks {binding} with Ctrl+Alt");
            assert!(!typing(&command, egui::Modifiers::NONE, key, false, false), "plain {key:?} stays with text");
            assert!(!typing(&command, egui::Modifiers::ALT, key, false, false), "Alt+{key:?} stays with text");
        }
    }

    #[test]
    fn definition_editor_publish_alias_ignores_only_inactive_actions() {
        let inactive = inactive_in_definition_editors();
        for id in [FILE_NEW, FILE_OPEN, FILE_SAVE_AS, VIEW_SWITCH_UNITS, VIEW_GRID_FINER, VIEW_GRID_COARSER, SCHEMATIC_MOVE, BOARD_VIA] {
            assert!(inactive.contains(&id), "{id} is inactive in definition editors");
        }
        for id in [
            FILE_SAVE,
            FILE_PREFERENCES,
            FILE_COMMAND_SEARCH,
            FILE_QUIT,
            EDIT_UNDO,
            EDIT_REDO,
            EDIT_DUPLICATE,
            EDIT_SELECT_ALL,
            ASSISTANT_TOGGLE,
            LIBRARY_MOVE,
        ] {
            assert!(!inactive.contains(&id), "{id} runs in definition editors");
        }
        let mut open = Keymap::default();
        assert_eq!(open.bind(FILE_OPEN, "Ctrl+Shift+S", true), Ok(()));
        assert!(open.matches_key_event_ignoring(FILE_SAVE, egui::Key::S, CTRL_SHIFT, &inactive), "inactive Open does not block Publish");
        let mut preferences = Keymap::default();
        assert_eq!(preferences.bind(FILE_PREFERENCES, "Ctrl+Shift+S", true), Ok(()));
        assert!(!preferences.matches_key_event_ignoring(FILE_SAVE, egui::Key::S, CTRL_SHIFT, &inactive), "active Preferences keeps its chord");
    }

    #[test]
    fn library_editor_fallback_ignores_actions_inactive_in_definition_editors() {
        let shift = egui::Modifiers::SHIFT;
        let mut open = Keymap::default();
        assert_eq!(open.bind(FILE_OPEN, "Shift+P", true), Ok(()));
        assert!(open.matches_key_event(LIBRARY_PLACE_PIN_PAD, egui::Key::P, shift), "inactive Open does not block the P fallback");
        let event = ChordKey { key: egui::Key::P, pressed: true, repeat: false, raw: shift, modifiers: shift };
        assert!(open.matches_chord_key(LIBRARY_PLACE_PIN_PAD, event), "canvas dispatch (no ignore list) keeps the fallback");
        let mut preferences = Keymap::default();
        assert_eq!(preferences.bind(FILE_PREFERENCES, "Shift+P", true), Ok(()));
        assert!(!preferences.matches_key_event(LIBRARY_PLACE_PIN_PAD, egui::Key::P, shift), "active Preferences keeps its chord");
        assert!(!preferences.matches_chord_key(LIBRARY_PLACE_PIN_PAD, event));
        let mut move_tool = Keymap::default();
        assert_eq!(move_tool.bind(LIBRARY_MOVE, "Shift+P", true), Ok(()));
        assert!(!move_tool.matches_key_event(LIBRARY_PLACE_PIN_PAD, egui::Key::P, shift), "an active library action keeps its chord");
    }

    #[test]
    fn editorless_workspaces_ignore_editor_actions_for_assistant_toggle() {
        let inactive = inactive_outside_editors();
        assert!(inactive.contains(&SCHEMATIC_DRAW_WIRE) && inactive.contains(&LIBRARY_MOVE) && !inactive.contains(&ASSISTANT_TOGGLE));
        let mut km = Keymap::default();
        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "Ctrl+Alt+Shift+A", false), Ok(()));
        let ctrl_alt_shift = egui::Modifiers { alt: true, ..CTRL_SHIFT };
        // With no ignore list the inactive Draw wire binding blocks the tolerant toggle match.
        let mut input = input_with(vec![pressed(egui::Key::A, ctrl_alt_shift)]);
        assert!(!km.consume_in_input_on(&mut input, ASSISTANT_TOGGLE, false, false, &[]));
        // 3D Render and the Parts Library catalog ignore editor actions, so the toggle fires.
        assert!(km.consume_in_input_on(&mut input, ASSISTANT_TOGGLE, false, false, &inactive));
        assert!(input.events.is_empty());
    }

    #[test]
    fn editorless_workspaces_ignore_editor_actions_for_preferences_and_command_search() {
        let inactive = inactive_outside_editors();
        assert!(!inactive.contains(&FILE_PREFERENCES) && !inactive.contains(&FILE_COMMAND_SEARCH));
        let ctrl_alt = egui::Modifiers { alt: true, ..CTRL };
        let mut km = Keymap::default();
        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "Ctrl+Alt+Comma", false), Ok(()));
        assert_eq!(km.bind(BOARD_ROUTE, "Ctrl+Alt+K", false), Ok(()));
        // With no ignore list the inactive editor bindings block the tolerant fallbacks.
        let mut input = input_with(vec![pressed(egui::Key::Comma, ctrl_alt), pressed(egui::Key::K, ctrl_alt)]);
        assert!(!km.consume_in_input_on(&mut input, FILE_PREFERENCES, false, false, &[]));
        assert!(!km.consume_in_input_on(&mut input, FILE_COMMAND_SEARCH, false, false, &[]));
        // The Parts Library catalog and 3D Render ignore editor actions, so both fire.
        assert!(km.consume_in_input_on(&mut input, FILE_PREFERENCES, false, false, &inactive));
        assert!(km.consume_in_input_on(&mut input, FILE_COMMAND_SEARCH, false, false, &inactive));
        assert!(input.events.is_empty());
        // Plain Ctrl+Comma still opens Preferences.
        let mut input = input_with(vec![pressed(egui::Key::Comma, CTRL)]);
        assert!(km.consume_in_input_on(&mut input, FILE_PREFERENCES, false, false, &inactive));
        // An exact binding on an active application action stays authoritative.
        assert_eq!(km.bind(FILE_COMMAND_SEARCH, "Ctrl+Alt+Comma", true), Ok(()));
        let mut input = input_with(vec![pressed(egui::Key::Comma, ctrl_alt)]);
        assert!(!km.consume_in_input_on(&mut input, FILE_PREFERENCES, false, false, &inactive));
        assert!(km.consume_in_input_on(&mut input, FILE_COMMAND_SEARCH, false, false, &inactive));
    }

    #[test]
    fn definition_editor_everywhere_fallbacks_ignore_inactive_actions() {
        let ctrl_alt = egui::Modifiers { alt: true, ..CTRL };
        let inactive = inactive_in_definition_editors();
        assert!(inactive.contains(&VIEW_SWITCH_UNITS) && inactive.contains(&FILE_OPEN) && !inactive.contains(&EDIT_UNDO));
        let mut units = Keymap::default();
        assert_eq!(units.bind(VIEW_SWITCH_UNITS, "Ctrl+Alt+Z", false), Ok(()));
        // Project workspaces (no ignore list): the exact Switch Units binding wins.
        let mut input = input_with(vec![pressed(egui::Key::Z, ctrl_alt)]);
        assert!(!units.consume_in_input_on(&mut input, EDIT_UNDO, false, false, &[]));
        // Definition editors ignore inactive actions, so Ctrl+Alt+Z still reaches Undo.
        assert!(units.consume_in_input_on(&mut input, EDIT_UNDO, false, false, &inactive));
        assert!(input.events.is_empty());
        let mut open = Keymap::default();
        assert_eq!(open.bind(FILE_OPEN, "Ctrl+Alt+D", false), Ok(()));
        let event = ChordKey { key: egui::Key::D, pressed: true, repeat: false, raw: ctrl_alt, modifiers: ctrl_alt };
        assert!(!open.matches_chord_key(EDIT_DUPLICATE, event));
        assert!(open.matches_chord_key_ignoring(EDIT_DUPLICATE, event, &inactive), "inactive Open does not block Duplicate");
        // Exact bindings on actions active in the definition editors still block the fallback.
        let mut active = Keymap::default();
        assert_eq!(active.bind(LIBRARY_MOVE, "Ctrl+Alt+Z", false), Ok(()));
        let mut input = input_with(vec![pressed(egui::Key::Z, ctrl_alt)]);
        assert!(!active.consume_in_input_on(&mut input, EDIT_UNDO, false, false, &inactive));
        let mut preferences = Keymap::default();
        assert_eq!(preferences.bind(FILE_PREFERENCES, "Ctrl+Alt+D", false), Ok(()));
        assert!(!preferences.matches_chord_key_ignoring(EDIT_DUPLICATE, event, &inactive), "active Preferences keeps its chord");
    }

    /// Only exact bindings active in this workspace block the fallback. Keep the remaining
    /// events (including AltGr history) available for normal keymap dispatch.
    #[test]
    fn clipboard_fallback_yields_per_event_in_the_active_scope() {
        let mut km = Keymap::default();
        let mut input = input_with(vec![pressed(egui::Key::X, CTRL_SHIFT)]);
        assert!(!km.consume_clipboard_key(&mut input, egui::Key::X, Scope::Board));
        assert!(km.consume_clipboard_key(&mut input, egui::Key::X, Scope::Schematic));
        assert!(input.events.is_empty());

        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "Ctrl+Shift+C", false), Ok(()));
        let mut input = input_with(vec![pressed(egui::Key::C, CTRL_SHIFT), pressed(egui::Key::C, CTRL)]);
        assert!(km.consume_clipboard_key(&mut input, egui::Key::C, Scope::Schematic));
        assert!(km.consume_exact_in_input(&mut input, SCHEMATIC_DRAW_WIRE));
        assert!(input.events.is_empty());

        assert_eq!(km.bind(SCHEMATIC_DRAW_WIRE, "Ctrl+Alt+V", false), Ok(()));
        let mut input = input_with(vec![pressed(egui::Key::AltRight, egui::Modifiers::NONE), pressed(egui::Key::V, egui::Modifiers::NONE)]);
        assert!(!km.consume_unbound_key_on(&mut input, egui::Key::V, egui::Modifiers::COMMAND, &active_in(Scope::Schematic), true));
        // Windows AltGr+V is text, so even an explicit Ctrl+Alt+V binding leaves it alone.
        assert!(!km.consume_in_input_on(&mut input, SCHEMATIC_DRAW_WIRE, true, false, &[]));
        assert_eq!(input.events.len(), 2);
    }

    #[test]
    fn unbound_delete_is_consumed_and_bound_delete_chords_yield() {
        let alt = egui::Modifiers::ALT;
        let shift = egui::Modifiers::SHIFT;
        let board = active_in(Scope::Board);
        assert!(board.contains(&FILE_PREFERENCES) && board.contains(&BOARD_VIA) && !board.contains(&SCHEMATIC_MOVE));
        let mut keymap = Keymap::default();
        assert_eq!(keymap.bind(FILE_PREFERENCES, "Alt+Delete", true), Ok(()));

        let mut input = input_with(vec![pressed(egui::Key::Delete, alt)]);
        assert!(!keymap.consume_unbound_key(&mut input, egui::Key::Delete, &board), "bound Alt+Delete is not deleted");
        assert_eq!(input.events.len(), 1);
        assert!(keymap.consume_in_input_on(&mut input, FILE_PREFERENCES, false, false, &[]), "Preferences still receives it");

        for modifiers in [egui::Modifiers::NONE, shift] {
            let mut input = input_with(vec![pressed(egui::Key::Delete, modifiers)]);
            assert!(keymap.consume_unbound_key(&mut input, egui::Key::Delete, &board), "unbound Delete chords delete");
            assert!(input.events.is_empty());
        }
        let mut input = input_with(vec![pressed(egui::Key::Delete, CTRL)]);
        assert!(!keymap.consume_unbound_key(&mut input, egui::Key::Delete, &board), "Ctrl+Delete never deleted");
        // Without action ids the helper behaves like egui's consume_key(Modifiers::NONE, ..).
        let mut input = input_with(vec![pressed(egui::Key::Delete, alt), pressed(egui::Key::Backspace, alt)]);
        assert!(keymap.consume_unbound_key(&mut input, egui::Key::Delete, &[]));
        assert_eq!(input.events.len(), 1);
    }
}
