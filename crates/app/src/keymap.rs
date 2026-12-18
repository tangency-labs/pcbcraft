//! Centralized keyboard shortcut registry, workspace-scoped conflict rules, and sparse JSON
//! persistence.
//!
//! The non-UI keymap core (canonical chord normalization, AltGr handling, sparse persistence,
//! conflict checking, and binding mutations) is ported from SolidCraft's
//! `crates/ui-egui/src/keymap.rs` (see `ATTRIBUTION.md`).

use std::collections::BTreeMap;
use std::fmt;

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

// Schematic
pub const SCHEMATIC_ADD_SYMBOL: &str = "schematic.add_symbol";
pub const SCHEMATIC_ADD_POWER: &str = "schematic.add_power";
pub const SCHEMATIC_DRAW_WIRE: &str = "schematic.draw_wire";
pub const SCHEMATIC_ADD_TEXT: &str = "schematic.add_text";
pub const SCHEMATIC_ADD_LOCAL_LABEL: &str = "schematic.add_local_label";
pub const SCHEMATIC_ADD_GLOBAL_LABEL: &str = "schematic.add_global_label";
pub const SCHEMATIC_ADD_HIERARCHICAL_LABEL: &str = "schematic.add_hierarchical_label";
pub const SCHEMATIC_ADD_SHEET: &str = "schematic.add_sheet";
pub const SCHEMATIC_MOVE: &str = "schematic.move";
pub const SCHEMATIC_GRAB: &str = "schematic.grab";
pub const SCHEMATIC_ROTATE: &str = "schematic.rotate";
pub const SCHEMATIC_MIRROR_X: &str = "schematic.mirror_x";
pub const SCHEMATIC_MIRROR_Y: &str = "schematic.mirror_y";
pub const SCHEMATIC_EDIT: &str = "schematic.edit";
pub const SCHEMATIC_DATASHEET: &str = "schematic.datasheet";
pub const SCHEMATIC_NO_CONNECT: &str = "schematic.no_connect";
pub const SCHEMATIC_LEAVE_SHEET: &str = "schematic.leave_sheet";

// Board
pub const BOARD_ROUTE: &str = "board.route";
/// Start Route › Pair, which routes both tracks of a differential pair together.
pub const BOARD_ROUTE_PAIR: &str = "board.route_pair";
/// Start Route › Track group, which routes several nets side by side.
pub const BOARD_ROUTE_GROUP: &str = "board.route_group";
pub const BOARD_VIA: &str = "board.via";
pub const BOARD_MEASURE: &str = "board.measure";
pub const BOARD_POUR_COPPER: &str = "board.pour_copper";
pub const BOARD_REMOVE_POURS: &str = "board.remove_pours";
pub const BOARD_FRONT_LAYER: &str = "board.front_layer";
pub const BOARD_BACK_LAYER: &str = "board.back_layer";
pub const BOARD_NEXT_LAYER: &str = "board.next_layer";
pub const BOARD_PREV_LAYER: &str = "board.prev_layer";
pub const BOARD_MOVE: &str = "board.move";
pub const BOARD_ROTATE_CCW: &str = "board.rotate_ccw";
pub const BOARD_ROTATE_CW: &str = "board.rotate_cw";
pub const BOARD_FLIP: &str = "board.flip";
pub const BOARD_SELECT_CONNECTED: &str = "board.select_connected";
pub const BOARD_DRAG_TRACK: &str = "board.drag_track";
/// Switch between an angle and a step sideways while routing a differential pair.
pub const BOARD_ROUTE_OFFSET: &str = "board.route_offset";
/// Make the corner radius larger while routing.
pub const BOARD_RADIUS_UP: &str = "board.corner_radius_up";
/// Make the corner radius smaller while routing; below half the track width the corners are sharp.
pub const BOARD_RADIUS_DOWN: &str = "board.corner_radius_down";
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
    SHORTCUTS.iter().filter(|spec| spec.scope != Scope::Everywhere).map(|spec| spec.id).collect()
}

/// Editable action ids that a Symbol/Footprint definition editor can run.
pub fn active_in_definition_editors() -> Vec<&'static str> {
    let inactive = inactive_in_definition_editors();
    SHORTCUTS.iter().filter(|spec| spec.editable && !inactive.contains(&spec.id)).map(|spec| spec.id).collect()
}

/// Editable action ids that can run in a workspace of `scope` (that scope and `Everywhere`).
pub fn active_in(scope: Scope) -> Vec<&'static str> {
    SHORTCUTS.iter().filter(|spec| spec.editable && scopes_clash(spec.scope, scope)).map(|spec| spec.id).collect()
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
pub const SHORTCUTS: &[ShortcutSpec] = &[
    // File
    desktop(FILE_NEW, "File", "New project", &["Ctrl+N"], Scope::Everywhere),
    desktop(FILE_OPEN, "File", "Open project", &["Ctrl+O"], Scope::Everywhere),
    desktop(FILE_SAVE, "File", "Save / Publish", &["Ctrl+S"], Scope::Everywhere),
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
    // Schematic
    spec(SCHEMATIC_ADD_SYMBOL, "Schematic", "Add symbol", &["A"], Scope::Schematic),
    spec(SCHEMATIC_ADD_POWER, "Schematic", "Place power/ground", &["P"], Scope::Schematic),
    spec(SCHEMATIC_DRAW_WIRE, "Schematic", "Draw wire", &["W"], Scope::Schematic),
    spec(SCHEMATIC_ADD_TEXT, "Schematic", "Place text", &["T"], Scope::Schematic),
    spec(SCHEMATIC_ADD_LOCAL_LABEL, "Schematic", "Place local label", &["L"], Scope::Schematic),
    spec(SCHEMATIC_ADD_GLOBAL_LABEL, "Schematic", "Place global label", &["Ctrl+L"], Scope::Schematic),
    spec(SCHEMATIC_ADD_HIERARCHICAL_LABEL, "Schematic", "Place hierarchical label", &["H"], Scope::Schematic),
    spec(SCHEMATIC_ADD_SHEET, "Schematic", "Place hierarchical sheet", &["S"], Scope::Schematic),
    spec(SCHEMATIC_MOVE, "Schematic", "Move", &["M"], Scope::Schematic),
    spec(SCHEMATIC_GRAB, "Schematic", "Grab", &["G"], Scope::Schematic),
    spec(SCHEMATIC_ROTATE, "Schematic", "Rotate", &["R"], Scope::Schematic),
    spec(SCHEMATIC_MIRROR_X, "Schematic", "Mirror X", &["X"], Scope::Schematic),
    spec(SCHEMATIC_MIRROR_Y, "Schematic", "Mirror Y", &["Y"], Scope::Schematic),
    spec(SCHEMATIC_EDIT, "Schematic", "Edit fields", &["E"], Scope::Schematic),
    spec(SCHEMATIC_DATASHEET, "Schematic", "Open component datasheet", &["D"], Scope::Schematic),
    spec(SCHEMATIC_NO_CONNECT, "Schematic", "Mark no connect", &["Q"], Scope::Schematic),
    spec(SCHEMATIC_LEAVE_SHEET, "Schematic", "Leave sheet", &["Alt+Backspace"], Scope::Schematic),
    // Board
    spec(BOARD_ROUTE, "Board", "Route track", &["X"], Scope::Board),
    spec(BOARD_ROUTE_PAIR, "Board", "Route differential pair", &["6"], Scope::Board),
    spec(BOARD_ROUTE_GROUP, "Board", "Route track group", &["Shift+X"], Scope::Board),
    spec(BOARD_VIA, "Board", "Place via", &["Ctrl+Shift+X"], Scope::Board),
    spec(BOARD_MEASURE, "Board", "Measure distance", &["Ctrl+Shift+M"], Scope::Board),
    spec(BOARD_POUR_COPPER, "Board", "Pour copper", &["B"], Scope::Board),
    spec(BOARD_REMOVE_POURS, "Board", "Remove pours", &["Ctrl+B"], Scope::Board),
    spec(BOARD_FRONT_LAYER, "Board", "Front copper layer", &["PageUp"], Scope::Board),
    spec(BOARD_BACK_LAYER, "Board", "Back copper layer", &["PageDown"], Scope::Board),
    spec(BOARD_NEXT_LAYER, "Board", "Next layer", &["Plus"], Scope::Board),
    spec(BOARD_PREV_LAYER, "Board", "Previous layer", &["Minus"], Scope::Board),
    spec(BOARD_MOVE, "Board", "Move", &["M"], Scope::Board),
    spec(BOARD_ROTATE_CCW, "Board", "Rotate counterclockwise", &["R"], Scope::Board),
    spec(BOARD_ROTATE_CW, "Board", "Rotate clockwise", &["Shift+R"], Scope::Board),
    spec(BOARD_FLIP, "Board", "Flip", &["F"], Scope::Board),
    spec(BOARD_SELECT_CONNECTED, "Board", "Select connected copper", &["U"], Scope::Board),
    spec(BOARD_DRAG_TRACK, "Board", "Drag track segment", &["D"], Scope::Board),
    spec(BOARD_ROUTE_OFFSET, "Board", "Turn or step sideways while routing", &["O"], Scope::Board),
    spec(BOARD_RADIUS_UP, "Board", "Larger corner radius while routing", &["Period"], Scope::Board),
    spec(BOARD_RADIUS_DOWN, "Board", "Smaller corner radius while routing", &["Comma"], Scope::Board),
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
    SHORTCUTS.iter().filter(move |spec| spec.section == section && (!in_browser || !spec.desktop_only))
}

/// Workspace scope of `id`, defaulting to `Scope::Everywhere` for unknown ids.
pub fn scope(id: &str) -> Scope {
    find_spec(id).map_or(Scope::Everywhere, |spec| spec.scope)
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
            Self::TooManyKeys { id, max } => write!(f, "`{id}` already has the maximum of {max} shortcuts"),
            Self::Conflict { key, holders } => {
                let names: Vec<&str> = holders.iter().map(|id| find_spec(id).map_or(*id, |spec| spec.label)).collect();
                write!(f, "{key} is already used by {}", names.join(", "))
            }
        }
    }
}

impl std::error::Error for BindError {}

/// Sparse shortcut override table. Only actions whose bindings differ from their defaults are
/// stored; an empty `Vec` represents an explicitly unassigned action.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap {
    pub custom: BTreeMap<String, Vec<String>>,
}

impl Keymap {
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
        let mut keymap = Self::default();
        let Some(object) = value.as_object() else {
            return keymap;
        };
        for (id, entry) in object.iter().take(MAX_PERSISTED_ENTRIES) {
            let Some(spec) = find_spec(id) else {
                continue;
            };
            if !spec.editable {
                continue;
            }
            let Some(keys) = saved_keys(spec, entry, windows) else {
                continue;
            };
            keymap.set_keys(spec, keys);
        }
        // Saved shortcuts take priority over newly introduced routing defaults.
        let mut suppressed = Vec::new();
        for id in [BOARD_ROUTE_PAIR, BOARD_ROUTE_GROUP, BOARD_ROUTE_OFFSET, BOARD_RADIUS_UP, BOARD_RADIUS_DOWN, BOARD_ROUTE_CORNERS] {
            let defaults = keymap.keys(id);
            if !keymap.custom.contains_key(id)
                && SHORTCUTS.iter().any(|spec| {
                    scopes_clash(spec.scope, Scope::Board)
                        && keymap.custom.get(spec.id).is_some_and(|keys| keys.iter().any(|key| defaults.contains(key)))
                })
            {
                suppressed.push(id);
                keymap.custom.insert(id.to_owned(), Vec::new());
            }
        }
        keymap.drop_conflicting_overrides();
        for id in suppressed {
            keymap.custom.remove(id);
            if keymap.first_conflict().is_some() {
                keymap.custom.insert(id.to_owned(), Vec::new());
            }
        }
        keymap
    }

    /// The first pair of clashing actions (catalog order) sharing an exact chord, if any.
    fn first_conflict(&self) -> Option<(&'static str, &'static str)> {
        for (i, a) in SHORTCUTS.iter().enumerate() {
            let a_keys = self.keys_slice(a);
            if a_keys.is_empty() {
                continue;
            }
            for b in &SHORTCUTS[i + 1..] {
                if scopes_clash(a.scope, b.scope) && self.keys_slice(b).iter().any(|key| a_keys.contains(key)) {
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
    fn drop_conflicting_overrides(&mut self) {
        while let Some((a, b)) = self.first_conflict() {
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
            .filter(move |key| !browser || (!desktop && chord(key).is_some_and(|c| !eframe::web_shortcuts::reserved(c.logical_key, c.modifiers))))
            .map(move |key| pcbcraft_chrome::chord_label_for_platform(&key, mac))
    }

    /// Action IDs currently bound to canonical chord `key`.
    pub fn commands_for(&self, key: &str) -> Vec<&'static str> {
        SHORTCUTS
            .iter()
            .filter(|spec| {
                let effective = self.keys_slice(spec);
                effective.contains(&key)
            })
            .map(|spec| spec.id)
            .collect()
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
    fn claimed_by_other(&self, id: &str, key: egui::Key, modifiers: egui::Modifiers, ignore: &[&str], mac: bool) -> bool {
        SHORTCUTS.iter().any(|other| {
            other.id != id
                && !ignore.contains(&other.id)
                && clash(other.id, id)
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
    /// action ([`Self::claimed_by_other`]). Only the matched event is touched: an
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
            if command_only && (!(normalized.ctrl || normalized.command || normalized.mac_cmd) || (normalized.ctrl && normalized.alt)) {
                continue;
            }
            if self.matches_key_event_with(id, *key, normalized, mode, ignore, mac) {
                matched_index = Some(index);
                break;
            }
            if ctrl_bypass && normalized.ctrl && !normalized.mac_cmd {
                let full_chord = key_name(*key, normalized);
                if !is_reserved(&full_chord)
                    && !self.has_clashing_exact_binding(id, &full_chord, ignore)
                    && !self.claimed_by_other(id, *key, normalized, ignore, mac)
                {
                    let stripped = egui::Modifiers { ctrl: false, command: false, ..normalized };
                    if self.matches_key_event_with(id, *key, stripped, MatchMode::Logical, ignore, mac) {
                        matched_index = Some(index);
                        break;
                    }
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
        self.consume_unbound_key_on(input, key, ids, WINDOWS)
    }

    /// Platform-parameterized [`Self::consume_unbound_key`] (`windows` selects AltGr normalization).
    fn consume_unbound_key_on(&self, input: &mut egui::InputState, key: egui::Key, ids: &[&str], windows: bool) -> bool {
        // `chord_keys_on` yields exactly one entry per key event, in order.
        let mut chords = chord_keys_on(input, windows).into_iter();
        let mut consumed = false;
        input.events.retain(|event| {
            let egui::Event::Key { key: event_key, pressed, modifiers, .. } = event else {
                return true;
            };
            let chord = chords.next();
            let take = *pressed
                && *event_key == key
                && modifiers.matches_logically(egui::Modifiers::NONE)
                && !chord.is_some_and(|chord| self.any_exact(ids, chord));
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
        let spec = find_spec(id).ok_or_else(|| BindError::UnknownAction(id.to_owned()))?;
        if !spec.editable {
            return Err(BindError::ReadOnly(spec.id));
        }
        let canonical = if key.is_empty() { String::new() } else { canonical_key(key).ok_or_else(|| BindError::InvalidKey(key.to_owned()))? };
        let key = canonical.as_str();
        if !key.is_empty() && reserved_for(spec, key, WINDOWS) {
            return Err(BindError::Reserved(canonical));
        }
        let mut list = self.keys(spec.id);
        if slot.is_some_and(|n| n >= list.len()) && list.len() >= MAX_KEYS {
            return Err(BindError::TooManyKeys { id: spec.id, max: MAX_KEYS });
        }
        if !key.is_empty() {
            let holders: Vec<&'static str> = self.commands_for(key).into_iter().filter(|other| *other != spec.id && clash(other, spec.id)).collect();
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
}

/// Whether `key` (in canonical form) is reserved and cannot be bound on this platform.
pub fn is_reserved(key: &str) -> bool {
    is_reserved_on(key, WINDOWS)
}

/// Platform-parameterized variant of [`is_reserved`]: [`WINDOWS_RESERVED`] applies on Windows only.
pub fn is_reserved_on(key: &str, windows: bool) -> bool {
    RESERVED.contains(&key) || (windows && (WINDOWS_RESERVED.contains(&key) || is_windows_clipboard_alias(key)))
}

/// Whether `spec` cannot be bound to `key`: a reserved chord, or a fixed schematic zoom chord
/// for an action that can run on a schematic sheet.
fn reserved_for(spec: &ShortcutSpec, key: &str, windows: bool) -> bool {
    is_reserved_on(key, windows) || (matches!(spec.scope, Scope::Schematic | Scope::Everywhere) && SCHEMATIC_ZOOM.contains(&key))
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
fn saved_keys(spec: &ShortcutSpec, v: &Value, windows: bool) -> Option<Vec<String>> {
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
        let Some(canonical) = canonical_key(key).filter(|k| !reserved_for(spec, k, windows)) else {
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
    fn scope_clash_matrix_and_replace_transfer() {
        // Distinct workspace scopes may share keys.
        assert!(!clash(SCHEMATIC_MIRROR_X, BOARD_ROUTE));
        assert!(!clash(SCHEMATIC_ADD_POWER, LIBRARY_PLACE_PIN_PAD));
        assert!(!clash(BOARD_MOVE, LIBRARY_MOVE));
        assert!(!clash(SCHEMATIC_MOVE, BOARD_MOVE));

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
        // Non-clashing workspace bindings (Board Shift+R) do not block Schematic R.
        assert!(km.matches_key_event(SCHEMATIC_ROTATE, egui::Key::R, shift));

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
        use eframe::web_shortcuts::{prevent_default, reserved, text_input};
        let km = Keymap::default();
        for spec in SHORTCUTS {
            let mut visible = 0;
            for &name in spec.defaults {
                let shortcut = chord(name).unwrap();
                let key = shortcut.logical_key;
                let blocked = matches!(name, "Ctrl+N" | "Ctrl+Q" | "Ctrl+L" | "Ctrl+Shift+M");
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
                if !blocked && (!spec.desktop_only || spec.id == FILE_SAVE) {
                    visible += 1;
                }
                for mac in [false, true] {
                    let mut mods = shortcut.modifiers;
                    if mac && mods.ctrl {
                        mods.ctrl = false;
                        mods.mac_cmd = true;
                    }
                    let expected = !cfg!(target_arch = "wasm32") || !blocked;
                    assert_eq!(km.matches_key_event_with(spec.id, key, mods, MatchMode::Exact, &[], mac), expected, "{name}");
                    assert_eq!(reserved(key, mods), blocked, "{name}");
                    assert_eq!(prevent_default(key, mods, false), cancel, "{name}");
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
                assert!(!reserved_for(spec, key, true), "editable default {} is reserved for it: {key}", spec.id);
            }
        }
        // wasm32 omits desktop-only entries cleanly.
        assert!(entries_in_section_for_browser("File", true).all(|s| !s.desktop_only));
        assert!(entries_in_section_for_browser("Assistant", true).next().is_none());
        assert!(entries_in_section_for_browser("Assistant", false).next().is_some());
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
        assert_eq!(command.bind(ASSISTANT_NEW_CHAT, "Ctrl+Alt+J", false), Ok(()));
        assert!(!typing(&command, egui::Modifiers::NONE, egui::Key::J, true, true), "AltGr+J types text");
        assert!(!typing(&command, egui::Modifiers::CTRL | egui::Modifiers::ALT, egui::Key::J, true, false));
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

    #[test]
    fn unbound_delete_is_consumed_and_bound_delete_chords_yield() {
        let alt = egui::Modifiers::ALT;
        let shift = egui::Modifiers::SHIFT;
        let board = active_in(Scope::Board);
        assert!(board.contains(&FILE_PREFERENCES) && board.contains(&BOARD_VIA) && !board.contains(&SCHEMATIC_MOVE));
        let mut keymap = Keymap::default();
        assert_eq!(keymap.bind(FILE_PREFERENCES, "Alt+Delete", true), Ok(()));

        let mut input = input_with(vec![pressed(egui::Key::Delete, alt)]);
        assert!(!keymap.consume_unbound_key_on(&mut input, egui::Key::Delete, &board, false), "bound Alt+Delete is not deleted");
        assert_eq!(input.events.len(), 1);
        assert!(keymap.consume_in_input_on(&mut input, FILE_PREFERENCES, false, false, &[]), "Preferences still receives it");

        for modifiers in [egui::Modifiers::NONE, shift] {
            let mut input = input_with(vec![pressed(egui::Key::Delete, modifiers)]);
            assert!(keymap.consume_unbound_key_on(&mut input, egui::Key::Delete, &board, false), "unbound Delete chords delete");
            assert!(input.events.is_empty());
        }
        let mut input = input_with(vec![pressed(egui::Key::Delete, CTRL)]);
        assert!(!keymap.consume_unbound_key_on(&mut input, egui::Key::Delete, &board, false), "Ctrl+Delete never deleted");
        // Without action ids the helper behaves like egui's consume_key(Modifiers::NONE, ..).
        let mut input = input_with(vec![pressed(egui::Key::Delete, alt), pressed(egui::Key::Backspace, alt)]);
        assert!(keymap.consume_unbound_key_on(&mut input, egui::Key::Delete, &[], false));
        assert_eq!(input.events.len(), 1);
    }
}
