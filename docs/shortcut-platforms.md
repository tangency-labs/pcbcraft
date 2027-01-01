# Shortcut delivery by platform

These are the defaults in `crates/app/src/keymap.rs` (`SHORTCUTS`), not a list of
all gesture keys. **S** on each row means simulated key matching and browser policy
(`platform_defaults_and_browser_policy_agree`), not a live browser, OS delivery
or an end-to-end action test. The action and context notes are code-derived.
**All rows still need hardware confirmation.** Read the [schematic](schematic/keyboard-shortcuts.md),
[PCB](pcb/board-keyboard-shortcuts.md) and [library](libraries/library-editor-keyboard-shortcuts.md)
inventories for action-specific gates, gestures and prior desktop observations.

The focused editor owns reused letters, not another pane. Text fields, modal UI
and active tools can take a key first. An exact active binding takes precedence
before extra modifiers can be ignored; for example Shift+R turns clockwise in the
schematic, on PCB and in both definition editors. Project commands do not automatically apply
to library documents: Save means Publish there; New, Open, Save As, Paste Options
and View commands are inactive there. Assistant commands require desktop Assistant.

## Reading the table

- Windows and Linux use Ctrl; macOS uses Command, **not** physical Control.
  Alt is Option on Mac. Cmd+Q can go to system Quit before the app handles it;
  Cmd+H hides the app (not a default). Windows Ctrl+Insert, Shift+Insert and
  Shift+Delete are clipboard aliases. Window manager and accessibility overrides
  are not detectable from the registry. Punctuation and number keys name logical
  keys; a layout may need Shift, a keypad or a different physical position.
- Web uses the same keys as desktop, accepting Ctrl or Meta (Cmd) as command.
  The last column gives the focused canvas policy in `vendor/eframe/src/web/events.rs`
  and `web_shortcuts.rs`: **cancel** calls `preventDefault` on delivered keydown,
  **text** cancels via the printable Text event when the text agent is not focused,
  **pass** does not cancel. Clipboard events need the browser default; Shift+X is
  cancelled for Via only outside text input. Even cancellation cannot reclaim a
  key intercepted before DOM delivery. **Off** means no app shortcut in that
  context, regardless of cancellation. Ctrl/Cmd+T and W are browser tabs, not
  defaults. For global labels use L then Scope → Global; for Measure use Analyze → Measure;
  for Find and replace use Capture → Modify → Find and Replace…. Preferences → Shortcuts
  marks a chord the page cannot receive as unavailable in browser; click it to record another.
- **AltGr for every row:** only Find and replace (Ctrl+Alt+F) uses Ctrl+Alt by default.
  F has no AltGr character on German, French or Polish Programmers layouts; on Windows
  press left Ctrl+Alt+F, since Right Alt (AltGr) is text input. A browser on Windows or
  Linux leaves every Ctrl+Alt letter, digit, punctuation or Space chord to text input.
  Mac browsers can report Option as AltGraph, so no browser hint offers Cmd+Option with
  such a key either (whether a Mac browser delivers it is unchecked). Do not substitute Right Alt
  for Ctrl or Alt. German Q → @ and E → €, French E → € and 0 → @, and Polish
  Programmers A/C/E/L/N/O/S/X/Z → ą/ć/ę/ł/ń/ó/ś/ź/ż can share physical keys with
  commands below. AltGraph text bypasses physical shortcut fallback, even for an
  explicit Ctrl+Alt binding. Native detection uses named AltGraph or Windows Right
  Alt; browsers use AltGraph or ambiguous printable Ctrl+Alt. Ordinary Windows
  Right Alt+Backspace still leaves a sheet, as does Option+Backspace in a browser
  that reports Option as AltGraph. An adapter reporting
  neither the modifier nor the intended character cannot be inferred from a bare key.

## Application

| Action | Windows / Linux | macOS | Web policy (S) |
|---|---|---|---|
| New project | Ctrl+N | Cmd+N | pass · Off · new window |
| Open project | Ctrl+O | Cmd+O | cancel · Off · open file |
| Save / Publish | Ctrl+S | Cmd+S | cancel · library export only |
| Save project as | Ctrl+Shift+S | Cmd+Shift+S | cancel · Off · save as |
| Preferences | Ctrl+Comma | Cmd+Comma | cancel · preferences |
| Search commands | Ctrl+K | Cmd+K | pass · Off · search |
| Quit | Ctrl+Q | Cmd+Q | pass · Off · quit |
| Undo | Ctrl+Z | Cmd+Z | cancel |
| Redo | Ctrl+Y | Cmd+Y | cancel · history / redo |
| Redo | Ctrl+Shift+Z | Cmd+Shift+Z | cancel |
| Copy | Ctrl+C | Cmd+C | pass |
| Cut | Ctrl+X | Cmd+X | pass |
| Paste | Ctrl+V | Cmd+V | pass |
| Paste options | Ctrl+Shift+V | Cmd+Shift+V | pass · paste as plain text |
| Duplicate | Ctrl+D | Cmd+D | cancel · bookmark |
| Select all | Ctrl+A | Cmd+A | cancel |
| Delete | Delete | Delete | pass |
| Switch units | Ctrl+U | Cmd+U | cancel · view source |
| Finer grid | N | N | text |
| Coarser grid | Shift+N | Shift+N | text |
| Highlight net | Backtick | Backtick | text |
| Toggle Assistant | Ctrl+Shift+A | Cmd+Shift+A | pass · Off · tab search |
| New Assistant chat | Ctrl+Shift+L | Cmd+Shift+L | pass · Off · Assistant |

## Schematic

| Action | Windows / Linux | macOS | Web policy (S) |
|---|---|---|---|
| Add symbol | A | A | text |
| Place power/ground | P | P | text |
| Draw wire | W | W | text |
| Draw bus | B | B | text |
| Place text | T | T | text |
| Place local label | L | L | text |
| Place global label | Ctrl+L | Cmd+L | pass · Off · address bar |
| Place hierarchical label | H | H | text |
| Place hierarchical sheet | S | S | text |
| Move | M | M | text |
| Grab | G | G | text |
| Rotate | R | R | text |
| Rotate clockwise | Shift+R | Shift+R | text |
| Mirror X | X | X | text |
| Mirror Y | Y | Y | text |
| Edit fields | E | E | text |
| Open component datasheet | D | D | text |
| Mark no connect | Q | Q | text |
| Leave sheet | Alt+Backspace | Option+Backspace | cancel |
| Find and replace | Ctrl+Alt+F | Cmd+Option+F | pass · Off · AltGr text input |

## PCB layout

| Action | Windows / Linux | macOS | Web policy (S) |
|---|---|---|---|
| Route track | X | X | text |
| Route differential pair | 6 | 6 | text |
| Route track group | Shift+X | Shift+X | text |
| Tune length | 7 | 7 | text |
| Place via | Ctrl+Shift+X | Cmd+Shift+X | cancel · canvas only |
| Measure distance | Ctrl+Shift+M | Cmd+Shift+M | pass · Off · profile / responsive mode |
| Pour copper | B | B | text |
| Remove pours | Ctrl+B | Cmd+B | cancel · bookmarks |
| Front copper layer | PageUp | PageUp | cancel |
| Back copper layer | PageDown | PageDown | cancel |
| Next layer | Plus | Plus | text |
| Previous layer | Minus | Minus | text |
| Move | M | M | text |
| Rotate counterclockwise | R | R | text |
| Rotate clockwise | Shift+R | Shift+R | text |
| Flip | F | F | text |
| Select connected copper | U | U | text |
| Drag track segment | D | D | text |
| Turn or step sideways while routing | O | O | text |
| Larger corner radius while routing | Period | Period | text |
| Smaller corner radius while routing | Comma | Comma | text |
| Switch 45° and 90° corners while routing | Ctrl+Slash | Cmd+Slash | cancel |

## Symbol and footprint editors

| Action | Windows / Linux | macOS | Web policy (S) |
|---|---|---|---|
| Place pin (symbol) / pad (footprint) | P | P | text |
| Draw line | L | L | text |
| Place text | T | T | text |
| Draw courtyard (footprint only) | C | C | text |
| Move | M | M | text |
| Rotate counterclockwise | R | R | text |
| Rotate clockwise | Shift+R | Shift+R | text |
| Properties | E | E | text |

The ten PCB layer-view presets (all, top, bottom, inner, top/bottom assembly and saved 1–4) have no default key on any platform.
