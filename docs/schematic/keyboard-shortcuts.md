# Schematic keyboard shortcuts

See [platform defaults and delivery limits](../shortcut-platforms.md) for the native and browser keys.

This page inventories the schematic editor's current keyboard bindings and the
application-level shortcuts that apply while a schematic view is focused. It is a
record of observed behavior, not a policy: each entry describes what the key
does today and the conditions that decide whether it fires. The in-app
**Preferences → Shortcuts** page shows a subset of these bindings formatted for
the host platform; this page is the fuller inventory.

**Verification.** Checked against the desktop build on Linux (X11) in the
schematic workspace: each placement key below was pressed in a live session and
the resulting tool, dialog or status-bar hint was observed, and M/G/X/R/E/Q/
Delete/Undo/unit-switching were exercised on a placed symbol. The in-app
Shortcuts page lets you click a key to rebind it (**Esc** cancels recording);
modal, gesture and navigation keys that cannot be rebound are listed below the
editable table as fixed keys.
For command chords, macOS uses **⌘** where **Ctrl** is shown below. Wire grid
bypass still uses physical **Ctrl**, as noted in its row. The browser build omits the
desktop-only project keys noted in the table and has not been separately
verified for this inventory.

## Reading the conditions

Keyboard input reaches a canvas key binding only when all of these hold:

- The view receiving the event is the focused view and no dialog, popup or modal
  parts panel is open.
- No text field owns input (for example a label form, a properties field or the
  parts search box — those take the keys for typing).
- The Assistant panel does not have focus; assistant focus suppresses canvas
  tools.
- For pointer-scoped bindings (**Q**, **G**, and hover-directed uses of
  **M**, **R**, **E**, **X**, **Y**, **D**, **Delete**), the pointer must be over
  the canvas, and the binding acts on what is under the pointer or on the
  current selection.

On an idle sheet, an exact schematic or application shortcut on modified
**Delete** or **Backspace** takes priority over deleting the selection or a
hovered item. For example, if you assign **Shift+Backspace** to Draw wire,
it starts a wire even with a symbol selected. Plain **Delete** and
**Backspace** still delete. On Windows **Shift+Delete** remains Cut.

**Esc** is layered rather than a single cancel. In order, it dismisses any open
popup or card drag, closes the parts chooser or releases its search focus,
cancels the active tool, and finally clears the selection. Pressing it
repeatedly walks down that list. On the **Home** screen it returns to the open
project. While Pan, Orbit or Zoom Mode is on, the first **Esc** only turns that
mode off.

**Pan Mode**, **Orbit Mode** and **Zoom Mode** (`View` section of the Shortcuts
page, also in Command Search) have no default keys. Once bound, pressing the key
with the pointer over a canvas or its navigation bar turns the mode on; plain
pointer motion with no button held then pans, orbits (3D Render only) or zooms
(vertical motion, following Preferences → Navigation) until the same key or
**Esc** turns it off. Another mode's key switches modes directly.

## Application and edit keys

These are processed in both workspaces; the schematic-relevant ones are listed
here.

| Key | Action | Conditions |
| --- | --- | --- |
| Ctrl+N | New project | Desktop only; a save prompt appears first when there are unsaved changes |
| Ctrl+O | Open project | Desktop only; same save prompt |
| Ctrl+S | Save project | Desktop only, with a project open |
| Ctrl+Shift+S | Save project as | Desktop only, with a project open; opens the encoding dialog |
| Ctrl+, | Preferences | Opens the preferences window |
| Ctrl+K | Search commands | Desktop only (in the browser use the ribbon's Search commands control or File → Search Commands…); finds a live command by name or ID and runs it (see the [editor guide](../editor-guide.md#preferences-and-grid)) |
| Ctrl+Q | Quit | Desktop only; asks about unsaved changes |
| Ctrl+Z | Undo | When the undo history has an entry |
| Ctrl+Y | Redo | When the redo history has an entry |
| Ctrl+Shift+Z | Redo | Same as Ctrl+Y; never undoes |
| Ctrl+A | Select all | Idle focused canvas; selects supported items on the current sheet and respects Selection filters |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy / cut / paste | Canvas owns input; uses the OS clipboard, so fields keep normal editing |
| Ctrl+Alt+F (desktop) | Find and replace | Idle focused schematic canvas; opens [Find and Replace](find-and-replace.md). In a browser use Capture → Modify → Find and Replace…; Ctrl+Alt with a letter is kept for AltGr text there |
| Ctrl+Shift+V | Paste with options | Reference, named-net and original-position choices |
| Ctrl+D | Duplicate | Duplicates the selection without replacing the clipboard |
| N / Shift+N | Finer / coarser grid | Applies to the focused pane's snap spacing |
| Ctrl+U | Switch units | Toggles mil and mm; presentation only, no undo step |
| Esc | Back from Home | On the Home screen only; see cancellation order above |

Ctrl+A, Ctrl+C/X/V and Ctrl+D are inactive on the Home screen, while a dialog or popup
is open, while the parts panel is modal, and while a definition editor or text
field owns input.

## Schematic placement keys

These keys are not gated on the canvas being idle: pressing one while a tool is
active replaces that tool (or redirects focus) rather than doing nothing. The
shared focus gates above — no dialog or popup, no text field, no assistant
focus — still apply.

| Key | Action | Conditions |
| --- | --- | --- |
| A | Add symbol | Focuses the parts search (`parts.focus_search`); the catalog offers symbols to place |
| P | Place power/ground | Focuses the power-symbol collection of the parts panel (`parts.focus_power`) — a different target from A |
| W | Draw wire | With no active tool: arms the Wire tool, and with the pointer where a click would start a wire (pin lead, open wire end or label anchor) starts the wire there. While drawing wires, W acts as a left click at the pointer: it starts a wire, places a corner, or ends the wire on a target (pin, wire, label), and after a wire ends it starts the next one. With another tool active, `begin_wire` replaces that tool and arms drawing |
| B | Draw bus | Click to start a bus. End on a bus or bus label, or press Enter after placing the last point. |
| T | Place text | `begin_text` clears the selection and opens the Place text form; **Place** then follows the pointer and a click places the note. See [text notes](sheet-text.md) |
| L | Place local label | `begin_net_label` clears the selection and tool, then opens the net-label form for a wire-local name |
| Ctrl+L (desktop) | Place global label | In a browser use L and set Scope to Global; Ctrl/Cmd+L belongs to the address bar |
| H | Place hierarchical label | `begin_hierarchy` clears the selection and tool, then opens the Hierarchical Label form, as L does; **OK** then follows the pointer (R turns, X/Y mirror) and a click places it. Names a net exported to the parent sheet |
| S | Place hierarchical sheet | `begin_hierarchy` replaces the tool with sheet placement; draws a subsheet symbol on the canvas, then opens its form |

## Schematic editing keys

These are the context-sensitive keys. When several rows share a key, the first
matching condition wins: an active tool keeps its own meaning, then a hovered or
selected net label, text note, hierarchical label, sheet pin or sheet symbol takes the key, then the generic symbol or
selection action.

| Key | Action | Conditions |
| --- | --- | --- |
| M | Move, disconnecting | With several items, or a single wire, drawing, bus or bus entry selected: picks the selection up, leaving attached wiring in place — the pointer must be on the canvas to provide the move origin. With a symbol selected or hovered (selection of at most one): picks that symbol up, leaving its wiring; a selected symbol moves regardless of pointer position and takes priority over a different hovered symbol. No active tool. On a net label, text note or sheet symbol: moves that item. Compare **G**. |
| G | Grab, keeping connections | Picks up a multi-item selection, a selected net label, text note, drawing, bus or bus entry, a hovered or selected hierarchical label, sheet or sheet pin, a hovered wire reshape handle, or a hovered or selected symbol while retaining external wiring; click to place. A sheet pin under the pointer goes first, unless it belongs to a multi-item selection, which then moves whole. A hierarchical label or sheet under the pointer goes next, unless several items are selected; the selection then moves instead. Hierarchical labels need the **Labels** filter on, sheets and sheet pins the **Sheets** filter. Then a selected group, net label, text note, drawing, bus or bus entry goes before a wire handle or symbol under the pointer; a selected symbol gives way to one. Buses and bus entries hold no wiring: a wire at an entry's end stays where it is unless it is selected too. Pointer must be over the canvas; no active tool. A wire tool that has not started also allows it, except for a hierarchical label, sheet or sheet pin that is only hovered or was picked by a plain click. |
| R | Rotate | While placing or moving a symbol, moving a symbol field, or placing a net label, hierarchical label, text note, bus entry or paste: rotates the preview 90°. The preview of a group move does not rotate. Hovering a symbol field: rotates the field about its anchor. Hovering a net label or text note: rotates it. Hovering or selecting a hierarchical label on its own (a plain click, or a box or Ctrl/Command click that selects only it): turns it a quarter turn counterclockwise about its anchor (right, up, left, down). Hovering or selecting a sheet pin on its own: leaves it and says to move it to another edge. A multi-item selection turns as one group 90° counterclockwise about its grid-snapped center, hierarchical labels and sheet pins included, also when the pointer is over one of its members; a selection holding a sheet symbol is refused. Otherwise rotates the hovered or selected symbol 90° counterclockwise. |
| Shift+R | Rotate clockwise | Turns the other way wherever R turns: a preview that R rotates, a hovered field, net label or text note, a hierarchical label, a bus entry, a multi-item selection, or the hovered or selected symbol. A sheet pin gives the same message as for R. |
| X | Mirror horizontally | Mirrors the hovered or selected symbol across its center; wiring stays attached. A multi-item selection mirrors as one group about its grid-snapped center, hierarchical labels and sheet pins included, also when the pointer is over one of its members; a selection holding a sheet symbol is refused. A hovered or selected text note mirrors about its anchor. A hierarchical label hovered or selected on its own mirrors its facing about its anchor; one facing up or down is unchanged. A sheet pin hovered or selected on its own on the left or right edge moves to the opposite edge at the same height; on the top or bottom edge it stays and a message names **Y**. Include the symbol in the selection if a label would move off a pin it directly touches or a selected wire would move away from a stationary power pin. No active tool. |
| Y | Mirror vertically | Same as X, on the other axis: a hierarchical label on its own facing left or right is unchanged, and a sheet pin on its own moves between the top and bottom edges. Note this is mirror, not the board's rotate-clockwise **Shift+R**. |
| E | Edit | Hovering a visible symbol field: opens inline text editing. Hovering or selecting a symbol: opens its fields. On a net label or text note: opens its properties. On a hierarchical label: opens its properties. On a sheet symbol: edits the sheet. Over empty canvas: edits the one symbol, net label, text note, hierarchical label or sheet that is selected. |
| D | Datasheet | Opens the component datasheet for the hovered or selected symbol. |
| Q | No-connect | Pointer over a pin lead or open wire end: marks it no-connect. Elsewhere on the canvas: starts the no-connect tool, which then marks the next clicked target. No active tool; pointer on the canvas. |
| Delete / Backspace | Delete | Removes the selection; on a hovered or selected net label, text note or sheet symbol removes that item instead. With the wire tool active, Backspace removes the last placed vertex (see below). |
| Esc | Cancel | Cancels the active tool first; with no tool, clears the selection. Panels and popups get it first (order above). |
| ← → ↑ ↓ | Nudge selection | No active tool, pointer over the canvas: moves the selection one grid step (the view's current snap spacing) in that direction, **Shift** ten steps. The selection is a symbol, power symbol, net label, hierarchical label, sheet symbol, sheet pin, text note, drawing or a multi-item group. A sheet symbol takes its pins along; a sheet pin slides along the outline of its sheet symbol, by whole 1.27 mm steps, and so does everything selected with it. Wiring stays attached, as with **G**; a move that would break a connection or that the group move refuses is refused with the same message. Holding the key repeats, and one press-and-hold is one undo step. A selected wire segment, a mouse button held down, or a selection the Selection filters only partly allow leave the arrows alone. Alt and ⌘ arrows do nothing. |
| ← → ↑ ↓ | Move the cursor | Nothing selected, or a tool other than a move active, such as placing a label, symbol or sheet, or drawing a wire; pointer over the canvas: the cursor goes to the next grid point in that direction, **Shift** ten steps, and a crosshair shows it. Previews and all canvas keys use it, and it stays after **Enter** places an item, so ↓ ↓ **L** starts a label two steps below. The view pans when the cursor reaches its edge. Moving the mouse takes the cursor back; a mouse button pressed before that acts at the cursor. A selected wire segment or a mouse button held down leaves the arrows alone |
| Alt+Backspace | Leave sheet | Returns from a subsheet to its parent. |

## Keys while a schematic tool is running

| Key | Action | Conditions |
| --- | --- | --- |
| Space | Flip wire bend | While drawing a wire, swaps horizontal-first and vertical-first routing |
| Backspace | Remove last vertex | While drawing a wire; with no vertices, abandons the start point |
| Enter | Finish wire | Commits the wire at the pointer's target. The pointer must be inside the canvas resolving to a wire anchor — Enter alone, with no in-canvas pointer, does nothing |
| Enter | Place | With a symbol, selection, label, sheet, sheet pin, wire handle or text note following the pointer: places it as a click at the pointer would. Repeats of a held key are ignored; held drags still end on release |
| Ctrl (hold) | Bypass grid | While the wire tool is active, holding the physical **Ctrl** key lets vertices land off-grid. On macOS this is still Ctrl, not ⌘ — this row is an exception to the modifier note above |
| ← → ↑ ↓ | Shift the moving item | While moving or grabbing a symbol, a group, a text note, a drawing, a net label, a hierarchical label, a sheet symbol or a sheet pin (**M**, **G** or a held drag): each press, and each repeat of a held key, shifts the item one grid step as if the pointer had moved one step; **Shift** shifts ten. Pointer movement still moves it, keeping the shift. A click, **Enter** or the release of a held drag places it at the shifted position, and **Esc** cancels it. A net label keeps its pin-facing rotation but leaves the pin it snapped to. A wire handle grabbed with **G**, a symbol field and a new item follow the cursor instead, which the arrows move (see above). |
| Esc / right-click | Cancel tool | Right-click cancellation applies to wire, no-connect, move, net-label and text tools |
| Double-click | Enter sheet | On a sheet symbol, descends into the subsheet; on a symbol or field, opens its edit form |

## Where each binding is handled

Every row above is consumed in `PcbApp::shortcuts` (`crates/app/src/lib.rs`) or
in the canvas module named here. Focused tests that exercise a binding are
listed beside it.

| Rows | Consumed by | Focused tests |
| --- | --- | --- |
| Project keys (Ctrl+N/O/S/Shift+S/,,/Q) | `PcbApp::shortcuts` → `new_project`, `open_project_file`, `save_project_file`, `open_preferences`, `request_project_close` | — |
| Command search (Ctrl+K) | `PcbApp::shortcuts` → `open_command_search` in [command_search.rs](../../crates/app/src/command_search.rs) | [tests/command_search.rs](../../crates/app/src/tests/command_search.rs) |
| Undo/Redo (Ctrl+Z/Y, Ctrl+Shift+Z) | `PcbApp::shortcuts` → `session.available` + `run` on `edit.undo`/`edit.redo` | `tests/redo_shortcut.rs` (`ctrl_shift_z_redoes_project_edits`) |
| Clipboard (Ctrl+C/X/V/Shift+V, Ctrl+D) | `clipboard_shortcuts` → `copy_clipboard`, `request_clipboard`, `duplicate_clipboard` in [clipboard.rs](../../crates/app/src/clipboard.rs) | [clipboard/tests.rs](../../crates/app/src/clipboard/tests.rs): `copy_between_independent_instances_uses_system_clipboard_events` and `paste_options_and_duplicate_share_the_validated_path` cover OS events and handlers/options, rather than physical key chords |
| Grid (N, Shift+N) | `PcbApp::shortcuts` → `cycle_grid` | `tests/grid_spacing.rs` (`grid_keys_step_through_the_presets`) |
| Units (Ctrl+U) | `PcbApp::shortcuts` → `preferences.units.toggled` | `tests/display_units.rs` |
| A, P | `PcbApp::shortcuts` → `parts.focus_search` / `parts.focus_power` (`parts_browser.rs`) | — |
| W | `PcbApp::shortcuts` → `draw_wire_shortcut`: from idle `begin_wire` and `Draft::click_requested = KeyClick::Idle` (`schematic_canvas.rs` → `Click::StartWire` over a click-to-wire target); with the Wire tool active no draft reset, `KeyClick::Wire`, which `wires::pick` treats as a primary click at the hovered pointer (`Click::WirePoint`); another tool is replaced by `begin_wire` | `tests/tool_modes.rs` (`wire_mode_stays_armed_for_independent_routes_until_cancelled`, `w_over_a_pin_starts_the_wire_there_and_elsewhere_only_arms`, `w_draws_a_whole_route_like_clicks_and_starts_the_next_one`) |
| B | `PcbApp::shortcuts` → `begin_bus` (schematic only) | `tests/tool_modes.rs` (`bus_shortcut_uses_the_wiring_cursor_and_respects_remapping`) |
| L, Ctrl+L | `PcbApp::shortcuts` → `begin_net_label` (`net_labels.rs`) | `tests/net_labels.rs` |
| H, S | `PcbApp::shortcuts` → `begin_hierarchy` (`hierarchy.rs`) | `tests/hierarchy.rs` |
| M | `PcbApp::shortcuts` → `schematic.move_requested`, applied in the canvas block as `Click::MoveItems`/`SymbolAction::DisconnectMove`; labels and sheets route through `net_labels.rs`/`hierarchy.rs` `Action::Move` | `tests/selection_move.rs` (`group_m_…`, `selected_wire_m_…`) |
| G | `schematic_canvas.rs` → `Click::MoveItems`/`GrabReshape`/`grab_symbol`; a lone hierarchical label or sheet through `hierarchy.rs` `input` | `tests/grab.rs`, `tests/hierarchy.rs` (`g_picks_up_…`) |
| Enter (place) | `PcbApp::shortcuts` → `schematic.place_requested` when `Tool::places_on_click`, joined to `Draft::finish_requested` before the canvas draws | `tests/enter_places.rs` (`enter_places_…`) |
| R | `PcbApp::shortcuts` → `rotate_requested` or the active tool's turns, or `schematic.rotate_items` for a multi-item selection; `net_labels.rs` rotates a placing/hovered label; `Click::RotateField` rotates a field; `hierarchy.rs` `Action::Rotate` turns a hovered/selected hierarchical label (`schematic.edit_hierarchical_label` with `orientation`) | `tests/grab.rs` (pickup rotation), `tests/net_labels.rs`, `tests/hierarchy.rs` (`r_x_and_y_turn_…`), `schematic_canvas/selection/tests.rs` (`box_selected_hierarchical_labels_rotate_and_mirror…`) |
| Shift+R | `Keymap::consume_schematic_turn` returns the direction for both keys; the R paths above take it, and `schematic.rotate_symbol` and `schematic.rotate_items` receive `clockwise` | `tests/grab.rs` (`shift_r_turns_symbols_previews_and_groups_clockwise`), `tests/hierarchy.rs` (`shift_r_turns_a_hierarchical_label_clockwise`) |
| X, Y | `PcbApp::shortcuts` → `mirror_requested` → `SymbolAction::Mirror`, or `schematic.mirror_items` for a multi-item selection; `hierarchy.rs` `Action::Mirror` mirrors a hierarchical label's `orientation` or moves a sheet pin with `schematic.move_sheet_pin` | `tests/mirror.rs` (`x_and_y_mirror_hovered_symbols…`, `box_selected_groups_mirror…`), `tests/hierarchy.rs` (`x_and_y_move_a_sheet_pin_…`) |
| E | `PcbApp::shortcuts` → `edit_requested`; labels/sheets route through `net_labels.rs`/`hierarchy.rs` `Action::Properties`/`Edit` | `tests/net_labels.rs`, `tests/hierarchy.rs` |
| D | `PcbApp::shortcuts` → `datasheet_requested` → `open_datasheet` | — |
| Q | `schematic_canvas.rs` → `Click::BeginNoConnect`/`NoConnect` | `tests/no_connect.rs` |
| Delete/Backspace | `Keymap::consume_schematic_delete` guards selection, bus, net label, text and hierarchy deletion | `clipboard/tests.rs` (recorded shortcuts and unbound deletion) |
| Arrow keys | [schematic_nudge.rs](../../crates/app/src/schematic_nudge.rs) `PcbApp::schematic_nudge`, called by the schematic canvas before it reads the tool: a move tool takes the step through `Tool::nudge` (a group move shifts its origin; symbol, label and hierarchy moves keep a `nudge` offset; a sheet gesture keeps it in its drag); an idle selection runs `schematic.move_items` through `NudgeBurst` (`pcbcraft_engine::board::movement`), which keeps one held key in one undo step; otherwise `PcbApp::move_keyboard_cursor` ([keyboard_cursor.rs](../../crates/app/src/keyboard_cursor.rs)) moves the cursor, which `State::deliver` reports as pointer input in the next `raw_input_hook`. Steps come from `board_nudge::arrow_delta` without Alt | `tests/schematic_nudge.rs`, `board/movement/tests.rs` (`schematic_nudge_burst_is_one_undo_step`) |
| Esc layers | `workspace_panels.rs` `take_panel_escape` → `parts_browser.rs` `take_escape` → `PcbApp::shortcuts` tool cancel → `select` clear | `tests/selection_move.rs` (`group_m_cancels_on_escape_…`) |
| Pan/Orbit/Zoom Mode | `PcbApp::nav_mode_shortcuts` → `NavToggleState` ([nav_mode.rs](../../crates/app/src/nav_mode.rs)), applied by `Camera::interact` and the 3D Render `navigate` | `tests/nav_modes.rs` |
| Alt+Backspace | `PcbApp::shortcuts` → `leave_sheet` (`hierarchy.rs`) | `tests/hierarchy.rs` |
| Wire Space/Backspace/Enter | `PcbApp::shortcuts` toggles `wire_draft.horizontal_first` for Space, calls `Draft::back` for Backspace, and sets `finish_requested` for Enter; [schematic_canvas/wires.rs](../../crates/app/src/schematic_canvas/wires.rs) `pick` consumes the finish request using the pointer's in-canvas target | `tests/tool_modes.rs` (Enter finish, right-click cancel) |
| Ctrl grid bypass | `schematic_canvas/wires.rs` `preview` reads `input.modifiers.ctrl` | — |
| Double-click | `schematic_canvas.rs` (`EditField`/`Edit`), `hierarchy.rs` `Action::Enter` | `tests/hierarchy.rs` |

## Notes for contributors

- The in-app Shortcuts page is driven by the centralized keymap (plus
  navigation and modal gesture rows). Some tool-specific schematic keys are not
  listed there — the wire-drafting keys (`Space`, `Backspace`, `Enter`, and
  holding `Ctrl` to bypass the wire grid) and double-click actions — so this
  page is the fuller inventory.
- Key reuse across workspaces is intentional: **X** routes a track in the board
  editor but mirrors a symbol in the schematic, and **Ctrl+A** selects all in
  the board editor while the schematic offers Select All as a tool action
  instead. The [board keyboard shortcuts](../pcb/board-keyboard-shortcuts.md) page
  inventories that workspace's bindings, and the
  [library editor keyboard shortcuts](../libraries/library-editor-keyboard-shortcuts.md)
  page covers the Symbol Editor, Footprint Editor and Parts Library.
