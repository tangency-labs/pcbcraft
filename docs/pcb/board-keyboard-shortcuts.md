# Board keyboard shortcuts

See [platform defaults and delivery limits](../shortcut-platforms.md) for the native and browser keys.

This page inventories the board (PCB) editor's current keyboard bindings and the
application-level shortcuts that apply while a board view is focused. It is the
board-workspace sibling of the [schematic inventory](../schematic/keyboard-shortcuts.md) and
uses the same convention: a record of observed behavior, not a policy. The
in-app **Preferences → Shortcuts** page shows a subset of these bindings
formatted for the host platform; this page is the fuller inventory.

**Verification.** Checked against the desktop build on Linux (X11) in the board
workspace of a copied fixture: X armed the route tool, Ctrl+Shift+X the via
tool and Ctrl+Shift+M the ruler; PageDown/− switched the active layer Top↔
Bottom; M picked up a hovered reference designator and a footprint body, R
rotated the draft and F flipped it (the designator rendered mirrored); Ctrl+A
selected all 15 footprints; ` highlighted the net under the pointer and U
expanded the seed to its connected set; D selected a segment for dragging;
Enter attempted a route finish with the pointer off the copper (the commit ran
and was rejected for connecting two nets — Enter reached the handler without a
pointer target); Ctrl+D opened the PCB Paste Options dialog; Ctrl+U toggled
units and N stepped the grid finer. The armed clipboard preview's own
Esc/R/Shift+R handling is code-cited, not exercised live. For command chords,
macOS uses **⌘** where **Ctrl** is shown below. The routing grid bypass and
the route-time layer keys read the physical **Ctrl** key, as noted in their
rows. The browser build omits the desktop-only project keys and has not been
separately verified for this inventory. macOS and Windows have not been tested
for this inventory either; the macOS modifier notation describes the bindings,
not a verified platform run.

## Reading the conditions

The shared gates from the schematic page apply unchanged: the focused view
receives the event, no dialog, popup or modal panel is open, no text field or
the Assistant owns input. Board-specific additions:

- The layer keys (**PageUp**, **PageDown**, **+**, **−**) run ahead of the other
  board-key checks, with their own text-field, Assistant, dialog and popup gates.
  They can still change the active layer while a paste or duplicate preview is
  armed, because they run before the clipboard-preview guard. That guard blocks
  the remaining board-key dispatch; the preview handles Esc and R/Shift+R itself.
- A footprint transform in progress (move draft, reference drag or the movement
  tool) blocks **X**, **Ctrl+Shift+X** and **Ctrl+Shift+M**.
- Hover-directed actions (**`**, **D**, and hover-directed uses of **U**, **M**,
  **R**, **F**) need the pointer over the canvas. **U** can instead use selected
  copper, and **M**, **R**, **F** can act on a single selected footprint when
  the pointer is outside the canvas; the shared input gates still apply.
- Arrow nudges require the pointer over the focused, idle board canvas. Text fields,
  panel controls, dialogs and active tools retain their own keys.

## Application and edit keys

The shared chords from the schematic inventory's
[application table](../schematic/keyboard-shortcuts.md#application-and-edit-keys) apply to a
focused board view: New/Open/Save/Preferences/Quit, **Ctrl+K** command search, Undo/Redo, the clipboard
chords, **N**/**Shift+N** grid stepping, **Ctrl+U** units and **Esc** on Home.
Board differences:

- **Ctrl+A** selects visible board items enabled by the selection filters — the
  schematic has no Select All binding.
- The clipboard chords operate on board selections (footprints, tracks, vias,
  drawings). Copy, cut and duplicate reject the entire selection if it includes
  a zone; deselect zones before using those operations. Duplicating linked
  footprints goes through the **PCB Paste Options** dialog first; paste and
  duplicate then arm a placement preview that owns input until it is placed or
  cancelled — while armed, **R**/**Shift+R** rotate the ghost and **Esc** drops it,
  while the layer keys remain available as described above.

## Board tool keys

These keys arm or replace a tool rather than requiring an idle canvas; the
shared focus gates still apply.

| Key | Action | Conditions |
| --- | --- | --- |
| X | Route tracks | Over a pad, a track or a via, the route starts there at once, as with a click; elsewhere the key only arms the tool. Over a pad with copper only on another layer, that layer becomes active, as with a click. Active layer must be visible copper; no footprint transform in progress. Drops drawing, zone and measure tools first. This is routing, not the schematic's mirror |
| 6 | Route differential pair | Same conditions as X. Over a pad of a saved pair with copper on the active layer, the pair starts there at once. The start is refused with the reason when the pad’s partner is missing or could be one of several. Arms **Route › Pair**, which starts on a pad of a saved differential pair; see [Interactive pair routing](route-planning.md#interactive-pair-routing) |
| Shift+X | Route track group | Same conditions as X. Over a pad with a net and copper on the active layer, that pad is picked at once, and a click on it straight after keeps it. Arms **Route › Track group**, which routes several nets side by side; see [Interactive group routing](route-planning.md#interactive-group-routing) |
| 7 | Tune length | Same conditions as X. Arms **Route › Tune length** on the selected straight track or, without one, on the track under the pointer; elsewhere the tool waits for a click on a track. See [Tune length tool](length-tuning.md#tune-length-tool) |
| Ctrl+Shift+X | Place via | Board must have two copper layers and no footprint transform in progress; places vias at clicks until Esc |
| G | Next matching group | Only while **Route › Tune length** is armed, for a track or pair in several matching groups; see [Tune length tool](length-tuning.md#tune-length-tool). Esc lets the track go; a second Esc leaves the tool |
| Ctrl+Shift+M (desktop) | Measure | Same transform gate; starts the distance ruler and drops other gestures. In a browser use Analyze → Measure |
| PageUp / PageDown | Front / back layer | Switches the active layer. Mid-route, with the pointer on the canvas, they instead drop a via and continue on that side. Physical Ctrl still counts while routing — Ctrl+PageUp/PageDown work then |
| + / − | Next / previous layer | Shift+= also counts as +. These two use unmodified keys only — Ctrl+= does nothing even while routing |
| Unassigned | View presets | Applies a built-in or one of the first four saved [view presets](view-presets.md) once a key is assigned in Preferences. Ignored while routing or drawing |
| Backtick | Highlight net | Hover a visible pad, track or via to highlight the net in PCB and schematic panes. Press Escape while idle or Backtick over empty canvas to clear. |

## Selection and editing keys

| Key | Action | Conditions |
| --- | --- | --- |
| Ctrl+A | Select all | Selects visible board items enabled by the selection filters; hidden-layer items are excluded. Suppressed while a tool or clipboard preview owns input |
| Delete / Backspace | Delete selection | Removes the selection. Delete routes to the track, zone or drawing tool when it owns a selection. While routing or drawing a line outline, Backspace removes the last draft point |
| M | Move | Hovered or single-selected footprint (or a selected reference designator): picks it up for click placement. A multi-item selection containing footprints, zones or drawings: picks the group up. A copper-only selection: the track module's own move. When an unselected track ends exactly at a moved via's centre, attached track ends follow and a move that would detach copper or join nets is refused, as with arrow nudges; otherwise the move is rigid. A primary drag on a via behaves the same. A selected item also responds when the pointer is elsewhere |
| Arrows / Ctrl+Arrows | Nudge one grid step | Physical Ctrl is an alias on every platform. Moves footprints, tracks, vias, reference text and board selections in screen direction |
| Shift+Arrows / Ctrl+Shift+Arrows | Nudge ten grid steps | Same canvas and selection rules |
| Alt+Arrows | Nudge one tenth of a grid step | Rounds the displacement to the nearest whole nanometre; does not resnap an off-grid item |
| R / Shift+R | Rotate 90° | Rotates the hovered or single-selected footprint, or the active move/placement preview, counterclockwise and clockwise. The board has no mirror keys |
| F | Flip side | Moves the hovered or single-selected footprint (or move draft) to the opposite board side |
| U | Select connected copper | Seeds from copper under the pointer, or selected copper when no copper is hovered, including when the pointer is outside the canvas; expands to the connected set allowed by visibility and selection filters |
| D | Drag track segment | Picks up a segment or its selected connected group on one layer and stretches the attached legs. Click to place. Choose a policy under **Dragging existing tracks** in Router Settings |
| Shift+D | Toggle automatic loop removal | While routing or shaping a track (Drag track); loops closed while it is off stay intact when it is turned back on |
| ` (backtick) | Highlight net | Highlights the net under the pointer, respecting copper-layer visibility; over empty space it clears the highlight |
| Esc | Cancel | Order: a pending DRC job first, then movement, measure, tracks, zones, drawing, a move draft, reference drag, placement preview, box selection, then the selection itself; panels, popups and dialogs come earlier still |
| Right-click | Cancel / menu | Cancels an in-progress gesture; on an idle canvas opens the clipboard context menu |

Hold an arrow to repeat; all repeats up to key release or loss of focus undo
and redo together. An empty selection creates no edit. If any selected member
or an affected leg is locked, the whole step is refused. Track neighbors stretch
or pivot as needed; if a fixed pad, via or other contact cannot stay attached,
the step is refused rather than detaching copper. A selected track whose ends both
meet the middle of unselected copper cannot move, so the whole step is refused,
including any other selected objects. Only direct pad, track and via contacts are
checked: zone fills are not, so a nudge can move a zone off a pad, or a pad off its
zone. The next refill, the ratsnest and DRC show any connection lost that way.

## Keys while a board tool is running

| Key | Action | Conditions |
| --- | --- | --- |
| Enter | Finish | While routing: commits the route draft as drawn — unlike the schematic wire tool, no pointer target is needed. While routing a differential pair: commits both tracks along the fixed centerline vertices, without end pads. While drawing a zone or graphic-line outline: closes the shape |
| End | Finish pair | While routing a differential pair, the same as Enter |
| Backspace | Undo last step | While routing: undoes a via at the last corner first, then the corner itself; with no draft, does nothing. While routing a differential pair: removes one step per press, the last fixed centerline vertex together with any via pair on it, then the join together with its stub, then the start. In zone/drawing outlines: removes the last point |
| Slash | Flip track posture | While the route or pair tool is armed, swaps the bend direction of future corners. While a differential pair has no join yet: switches whether its tracks converge next to the pads or next to the pair |
| Ctrl+/ | Switch 45° and 90° corners | While the route, pair or track group tool is armed, for the sections that follow. The key can be changed in the keyboard preferences |
| Shift+Click | Place next section | While routing, places only the first previewed track section and keeps routing from its end (with one previewed section, matches a click). Holding **Shift** (or hovering the **Place next section** button) dims preview sections 2+ and their clearance bands to ~32% opacity; keeping **Shift** held steps section-by-section without double-click finish. Physical Ctrl still counts — **Ctrl+Shift+Click** bypasses the grid while placing only the first section |
| Alt+Click | Continue routing past same-net contact | While routing, places all previewed sections onto a same-net contact and keeps routing even when **Automatically finish on contact** is on. The modifier is chosen in **Preferences → PCB Editor**; a click whose modifiers match it is not treated as **Shift+Click** |
| V | Place via mid-route | While routing with the pointer on the canvas, drops a via at the pointer and switches to the paired layer. While routing a differential pair, places a via pair at the pointer's centerline point instead |
| O | Turn or step sideways while routing | While the pair or track group tool is active. Switches the next leg between an angle towards the pointer and a sideways offset that keeps the route's direction |
| . and , | Larger and smaller corner radius while routing | While the route, pair or track group tool is armed; each keeps its own radius. Steps the **Corner radius** in round numbers; the wheel with Alt held does the same. Both keys can be changed in the keyboard preferences |
| Alt+. and Alt+, | Larger and smaller track gap while routing a group | While the track group tool is armed. Steps the **Track gap** in round numbers, down to the clearance of the picked nets, and never the gap within a differential pair; the wheel with Alt and Shift held does the same. Both keys can be changed in the keyboard preferences |
| Ctrl (hold) | Bypass grid | While routing, holding the physical **Ctrl** key lets corners land off-grid; copper contacts still snap. With **Snap to grid** off it changes nothing. Physical Ctrl on macOS too — an exception to the modifier note above |
| Esc / right-click | Cancel | Follows the layered order above; right-click cancels the gesture directly |
| Double-click | Finish | During a route or a drawing-line outline: commits the current shape |

## Where each binding is handled

Every row is consumed in `PcbApp::shortcuts` (`crates/app/src/lib.rs`) or in the
board module named here. Focused tests that exercise a binding are listed beside
it.

| Rows | Consumed by | Focused tests |
| --- | --- | --- |
| Layer keys (PageUp/PageDown/+/−) | `PcbApp::shortcuts` → `navigate_board_layer`; mid-route they set `tracks.via_side_requested` | `tests/board_layers.rs` (`keyboard_layer_navigation_matches_the_picker_and_preserves_history`) |
| Clipboard chords | Shared `clipboard_shortcuts`; board items via `board_clipboard.rs`, including the armed preview's own Esc and R/Shift+R | — (board clipboard paths are covered in `tests/board_tracks.rs`; the chords themselves have no focused test) |
| Ctrl+A | `PcbApp::shortcuts` → `select_all_board` (`board_clipboard.rs`) | `tests/board_zones.rs` exercises `select_all_board` |
| X | `PcbApp::shortcuts` → `start_route` (`board_workspace.rs`) | `tests/board_tracks.rs` (`x_routes_between_pads_in_one_undoable_command`, `routing_requires_a_visible_copper_layer`) |
| 6 | `PcbApp::shortcuts` → `start_route_pair` (`board_workspace.rs`); the tool is `board_tracks/pair.rs` | `tests/board_pair_route.rs` (`pair_preview_tracks_match_the_command_dry_run`, `escape_drops_the_pair_route_without_editing`) |
| 7 | `PcbApp::shortcuts` → `start_route_tune` (`board_workspace.rs`); the tool is `board_tracks/tune.rs` | `tests/board_tune.rs` |
| End | `PcbApp::shortcuts` → `finish_requested` → `pair::interact` | `tests/board_pair_route.rs` (`end_finishes_the_fixed_pair`) |
| V while routing a pair | `pair::interact` → `via_pair` (`board_tracks/pair.rs`) | `tests/board_pair_route.rs` (`v_switches_the_pair_through_via_pairs_like_the_command`) |
| O while routing a pair | `PcbApp::shortcuts` and `PairTool::toggle_offset` (`board_tracks/pair.rs`); the command's part is `pair_route/sideways.rs` | `board_tracks/course.rs` (`a_step_sideways_keeps_the_direction_of_the_route`), `pair_route/tests.rs` (`a_sideways_step_keeps_the_direction_and_the_radius`) |
| . and , while routing a pair | `PcbApp::shortcuts` and `PairTool::step_radius` (`board_tracks/pair.rs`); the steps are `board_tracks/radius_step.rs` | `tests/board_pair_route.rs` (`the_corner_radius_steps_while_the_preview_is_live`) |
| Ctrl+Shift+X | `PcbApp::shortcuts` → `start_via` (`board_workspace.rs`, `board_tracks.rs`) | `tests/board_tracks.rs` (`place_via_tool_drops_vias_until_escape`) |
| Ctrl+Shift+M | `PcbApp::shortcuts` → `start_measure` (`board_workspace.rs`) | `tests/board_tracks.rs` (`measure_reports_the_distance_between_snapped_points`) |
| M | `board.move_requested` → `board_move.rs` `MovePlan` for mixed groups, `board_canvas.rs` draft for a single footprint, `board_tracks.rs` `move_requested` for copper-only selections (`pcb.move_tracks`, or `pcb.move_items` with `preserve_contacts` when an unselected track ends exactly at a moved via's centre) | `tests/board_tracks.rs` (`m_and_drag_move_selected_copper`), `tests/board_views.rs` (`pcb_reference_can_move_with_m_or_primary_drag`), `tests/board_zones.rs` (`selected_zone_moves_deletes_and_respects_filters`) |
| Arrow nudges | `board_nudge.rs` → `pcb.move_items` with `preserve_contacts`, or the reference offset command | `tests/board_nudge.rs`; engine `board/movement/nudge/tests.rs` |
| R, Shift+R | `board.rotate_requested` (90/270) → `board_canvas.rs` footprint draft/edit | `tests/board_tracks.rs` (`f_flips_footprints_between_sides` shares the draft path) |
| F | `board.flip_requested` → `board_canvas.rs` `Draft.bottom` toggle | `tests/board_tracks.rs` (`f_flips_footprints_between_sides`) |
| U | `tracks.connected_requested` → `board_tracks.rs` connected-copper selection | `tests/board_tracks.rs` (`u_selects_connected_copper`) |
| D | `tracks.drag_segment_requested` → `board_tracks.rs` `SegmentDrag` | — |
| ` (backtick) | `board.net_highlight_requested` → `board_canvas.rs` `highlight_net` | `tests/board_tracks.rs` (`backtick_highlights_the_net_under_the_pointer`) |
| Delete / Backspace | `PcbApp::shortcuts` → `delete_board_items`, or the owning tool's `delete_requested`. Active route and line tools retain Backspace for draft editing | `tests/board_views.rs` (`backspace_deletes_the_board_selection_like_delete`), `tests/board_tracks.rs` (`backspace_keeps_removing_the_last_vertex_while_items_are_selected`, `a_delete_pressed_while_track_input_is_disabled_never_deletes_later`) |
| Esc layers | `PcbApp::shortcuts` → `drc.cancel` → `movement`/`measure`/`tracks`/`zones`/`drawing` `escape()` → draft and gesture `take()` → `select_board_items` clear; armed clipboard previews consume it in `board_clipboard.rs` | `tests/board_tracks.rs` (`unfinished_routes_cancel_and_finish_from_the_keyboard`) |
| Route Enter/Backspace/Slash/V & Shift+Click | `tracks.finish_requested`/`backspace_requested`/`posture_requested`/`via_requested` and `Shift` release modifier → `board_tracks.rs` (`diagonal_first`, `Draft`, `Action::NextSection`, dimmed-tail preview) | `tests/board_tracks.rs` (`unfinished_routes_cancel_and_finish_from_the_keyboard`, `place_next_section_commits_one_section_and_continues_routing`, `shift_click_places_one_section_dims_tail_and_ctrl_shift_bypasses_grid`, `v_places_vias_and_switches_layers_mid_route`, `backspace_undoes_a_via_and_vias_select_and_delete`) |
| Ctrl+/ while routing | `tracks.corners_requested` → `board_tracks.rs` `switch_corners`, `planning::Bend` | `tests/board_tracks.rs` (`right_angle_corners_are_a_choice_while_routing`) |
| . and , and Alt+wheel while routing a track | `tracks.corner_radius.steps` → `board_tracks.rs` `step_corner_radius`, `radius_step::CornerRadius` | `tests/board_tracks.rs` (`a_track_rounds_its_corners_while_routing`) |
| Alt+. and Alt+, and Alt+Shift+wheel while routing a group | `tracks.bundle.gap.steps` → `board_tracks/bundle.rs` `step_sizes`, `radius_step::GapSteps` | `tests/board_track_group.rs` (`the_track_gap_steps_while_the_preview_is_live`) |
| Zone/drawing Enter/Backspace | `zones.finish_requested`/`backspace_requested`, `drawing.finish_requested`/`backspace_requested` → `board_zones.rs`, `board_drawing.rs` | `tests/board_zones.rs` (`real_zone_rectangle_and_polygon_are_single_edits`), `tests/board_drawing.rs` (`rectangle_canvas_create_cancel_delete_and_undo`) |
| Ctrl grid bypass | `board_tracks.rs` `snap_to_grid` reads `input.modifiers.ctrl` | `tests/board_tracks.rs` (`ctrl_bypasses_the_routing_grid_but_keeps_copper_contacts`) |
| Double-click | `board_tracks.rs` and `board_drawing.rs` (`double_clicked` finishes the draft) | — |

## Notes for contributors

The board/schematic differences and input exceptions below and in this inventory
are [reported to #168](https://github.com/tangency-labs/pcbcraft/issues/168#issuecomment-6967295238)
for later shortcut consolidation. This page records existing behavior without
choosing new bindings or defaults.

- Board keys deliberately reuse letters the schematic gives other meanings:
  **X** routes instead of mirroring, **R**/**Shift+R** rotate both directions
  (the schematic mirrors on **X**/**Y** instead), **Ctrl+A** exists here but not
  there, and **U** selects connected copper rather than switching units. The
  unit toggle is **Ctrl+U** on both canvases.
- Schematic-only keys that do nothing on the board include **W**, **Q**, **E**,
  **G**, **L**, **H**, **S**, **P** and **A**. Footprint properties are edited
  through the Properties panel or context menu, not a key.
- Enter is intentionally asymmetric between workspaces: a route finishes on the
  draft alone, while a schematic wire needs the pointer's in-canvas target.
