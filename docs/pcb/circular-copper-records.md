# Exact circular copper records

Part of [#259](https://github.com/tangency-labs/pcbcraft/issues/259). Native
storage, validation, shared circular arc contact geometry (copper connectivity,
ratsnest, via inspection, short detection, shared clearance queries and DRC),
exact integer transforms (`pcb.transform_arc_tracks`, `pcb.move_items`), board
clipboard (`pcb.copy`, `pcb.cut`, `pcb.paste`, `pcb.delete_items` using
`pcbcraft-clipboard/14`), arc-aware zone refill and native Gerber fabrication
export are available. [`pcb.round_track_corners`](round-corners.md) creates
tangent arcs at corners of selected tracks. Curved routing remains follow-up work.

`pcb.set_arc_tracks` replaces the complete arc list of the addressed board.
Supply `board`, `expected_revision` and `arcs`; `dry_run: true` validates and
returns the full `before` and `after` lists without changing the project,
revision or undo history. Apply is one undo step, and an equal list is a no-op.
Caller-supplied UUIDs make replay and external parametric updates explicit;
inspect the current revision before retrying a stale request. An empty list
removes all arcs. The engine command is shared by live and headless MCP; the
[guide and numeric-radius tools](radius-routing.md) add clearance-checked circular copper interactively.

Each record has these fields:

- `id`: non-nil UUID, unique across arcs, straight tracks and vias on this board.
- `layer`: an existing copper-layer UUID in this board's setup.
- `width_nm`: integer nanometres, from 10,000 through 10,000,000 inclusive.
- `center`, `start`, `end`: bounded integer-nanometre points, each with `x_nm`
  and `y_nm`, using the existing board coordinate range.
- `direction`: `clockwise` or `counterclockwise`, from start to end in board
  coordinates (X right, Y down). The direction chooses between complementary
  sweeps; opposite endpoints describe a semicircle in either direction.

All nanometre fields require JSON integer tokens. Fractional, exponent and
negative-zero spellings (for example `250000.0`, `2.5e5` or `-0`) are refused by
commands and native storage, even if their mathematical value is integral.
This preserves the existing point parser; JSON Schema's `type: integer` alone
cannot express that lexical restriction and is not complete numeric equivalence.

The circle is defined by center and start. Its radius is the exact square root
of their squared integer distance, not an independently editable saved value.
The end's radial distance may differ by at most 1 nm, inclusive, to accommodate
integer endpoints. Validation compares squared integer expressions, not rounded
radii or trigonometry; accepted coordinates are never snapped or rewritten.
Equal endpoints, either endpoint at the center, and distinct endpoints on the
same positive radial ray are rejected. Full circles are unsupported, rather
than interpreting equal endpoints as either zero or a complete turn.

A board holds at most 4,096 arcs, in UUID order. The derived inspection fields
`net`, `net_id`, `net_status`, `connected_to_pad` and `geometry_error` are
accepted and ignored, so inspected arcs can be sent back unchanged. Other unknown fields, explicit null,
invalid directions, duplicate identities, foreign/non-copper layers and invalid
dimensions fail before any project or history change. This is geometric record
validation, not a manufacturing tolerance or a claim that a route is safe.

## Exact integer transforms and clipboard

`pcb.transform_arc_tracks` transforms selected circular arcs on a board using
exact integer nanometre arithmetic without trigonometric rounding or endpoint
snapping. Supply `board`, `expected_revision`, `arcs` (non-empty array of
unique non-nil arc UUIDs in lowercase hyphenated form), and optional `anchor` (defaults to `(0, 0)`), `mirror`
(`"horizontal"` flips X left-to-right about the anchor; `"vertical"`
flips Y top-to-bottom about it), `rotation` (`0`, `90`, `180`
or `270` degrees counterclockwise about `anchor`), `dx_nm`/`dy_nm` translation,
and `dry_run`. Transforms apply in fixed order: mirror across `anchor`,
quarter-turn rotate about `anchor`, then translate. Every step preserves the
exact squared integer radius (0 nm drift); a single mirror flips `direction`
(`clockwise` ↔ `counterclockwise`), while quarter-turn rotation preserves it.
Four 90° rotations or two identical mirrors return the exact original arc.
`dry_run: true` runs the same validation and native board size check as apply
and returns the `before` and `after` lists without changing revision or undo
history; apply publishes the validated change in one undo step.

`pcb.move_items`, `pcb.copy`, `pcb.cut` and `pcb.delete_items` select arcs via
`items.arcs` (unique non-nil arc UUIDs in lowercase hyphenated form). Move translates the selection without rotating it. It refuses
a footprint when an arc ends on one of its pads, and names the part, because an
arc cannot stretch to follow a pad. This also applies when the arc itself is
selected. It also refuses `preserve_contacts: true`
on arc boards: that mode only checks contacts between pads, straight tracks and
vias. `pcb.paste` takes the clipboard `text` and a destination, with optional quarter-turn
`rotation`; it has no `items` argument. Board clipboard fragments with circular
arcs use `pcbcraft-clipboard/14`, which can also carry filled silkscreen
drawings, editable silkscreen text and board drawings with circular-arc edges.
Combining arcs with pinned non-plated holes, plated slots or device
supply ranges in one fragment is refused. Fragments without arcs omit `arcs`;
those with curved drawings still use `/14`, and the rest keep their
existing clipboard format (including `pcbcraft-clipboard/13` for text or `/12`
for filled silkscreen without text).

## Supported and unsupported consumers

Board copper connectivity (`copper`, `copper_nets`, `copper_with_nets`),
ratsnest (`ratsnest`), via inspection (`inspect_vias`) and the engine short
detection primitive (`copper_shorts`) evaluate exact circular arc contact
geometry without chord substitution. Contact tests and spatial bounds include
the end projected onto the start circle as well as the authored round end.
Via inspection resolves derived `net` and
`connected_to_pad` across arcs while retaining authored `net_assignment`,
`assignment_mode` and registry `net_state`. Each inspected arc reports the same
derived `net`, `net_id`, `net_status` and `connected_to_pad` as straight tracks (see
[resolved nets of routed copper](../automation/board-commands.md#resolved-nets-of-routed-copper)).
`pcb.transform_arc_tracks`, `pcb.move_items` and board clipboard commands
(`pcb.copy`, `pcb.cut`, `pcb.paste`, `pcb.delete_items`) also support circular
arcs directly while enforcing coordinate and size bounds. `pcb.transform_arc_tracks`
and `pcb.move_items` check edited copper for shorts, and `pcb.transform_arc_tracks`
also rejects newly unauthorized net-tie bridge contacts. `pcb.paste` checks the
added copper for shorts separately. `pcb.copy` captures and serializes the
selection without a copper short check; `pcb.cut` and `pcb.delete_items` remove
the selected items and check affected relation islands on relation-bearing boards.

PCB Layout draws circular tracks with bounded screen-space sampling and supports
pan, zoom, Fit, and layer visibility. A saved board containing both circular
arcs and teardrop intents is rejected during native decoding when opening the
project.
**Pour copper** can refill authored zones on an arc-bearing board. Fill clears
foreign and unassigned arcs on their own copper layer and includes same-net
arc contacts in the derived connectivity. It uses curved geometry and round
end caps.

The PCB Layout Track tool can route around arcs with Walkaround or Shove.
Ordinary straight-track and via edits remain available beside arcs, and the canvas
selects and edits existing arcs as described in
[Editing circular tracks in PCB Layout](#editing-circular-tracks-in-pcb-layout). Shared
[clearance queries](copper-clearance-query.md) and both DRC paths check arc
spacing on common copper layers and electrical shorts. Only the two DRC paths
also check arc track width and arc spacing to Board Outline edges (straight
and circular-arc); clearance queries check copper spacing, shorts and
clearance to through-hole obstacles, including non-plated holes, but not
track width or the outline. When a current zone fill cannot be computed,
DRC reports the affected zones as unavailable. Route-rule contact queries
(`pcb.route_rules`), [route planning](route-planning.md) (`pcb.plan_route`,
walkaround and shove) and `pcb.add_tracks` treat each arc as fixed copper and
check routes against its exact sweep. Ordinary track/via movement, reshaping,
size and net edits, via insertion and copper deletion use mixed-copper validation;
unsupported commands keep their own refusal rather than omitting arcs or treating
them as straight chords. Board inspection exposes the exact `arcs` list and retains
`geometry_supported: false` for consumers that still require straight-only
geometry. Logical schematic inspection remains independent of physical geometry.

Saving, reopening, undo/redo and `pcb.set_arc_tracks` remain available.
Folder and archive saves preserve authored arcs in the
[current board format](../formats/native-project-storage.md#current-board-records),
alongside locks, profiles, setup and via intent. Clearing the last arc
omits the array and keeps the board header. The diagnostic single-document
writer refuses arcs.

The screen approximation is used for drawing and box selection and never
changes the saved geometry or drives connectivity; electrical checks use the
saved geometry, and there is no flattening or polyline conversion in this
contract.

## Editing circular tracks in PCB Layout

Part of [#779](https://github.com/tangency-labs/pcbcraft/issues/779). Existing
arcs are selected and edited on the canvas through the same commands as MCP:

- **Selection.** A click on an arc's copper selects it; the pick follows the
  swept centerline at the arc's width, with the same minimum pick width as a
  straight track, so a click inside the curve selects nothing. Shift adds and
  Ctrl/Command toggles. A left-to-right window box selects arcs it fully
  contains; a right-to-left crossing box selects arcs whose copper it touches.
  Arcs follow the **Tracks** selection filter, take the selection tint and are
  included by Select all, **U** (connected copper) and Shift+Space cycling.
- **Move.** **M**, a held drag on an arc, and the arrow-key nudge move the
  copper selection (arcs, straight tracks and vias, with any graphics or zones
  selected alongside them) rigidly in one
  `pcb.move_items` edit. On a board with arcs, moving a via without the track or arc
  attached to it is refused, because contact-preserving moves cover straight
  copper only; select what is attached as well. That covers copper ending on
  the via and copper it touches along the way. An arrow key may still shift a
  via that only touches a track or arc, as long as they keep touching.
- **Rotate.** **R** and **Shift+R** (or Layout › Modify › Rotate) turn a
  selection of arcs alone a quarter turn about the centre of their bounds in
  one `pcb.transform_arc_tracks` edit.
- **Delete and clipboard.** Delete, Copy, Cut, Paste and Duplicate use
  `pcb.delete_items`, `pcb.copy`, `pcb.cut` and `pcb.paste`; each edit is one
  undo step, and pasted arcs are selected.
- **Snapping.** The Track tool, Place › Via and the ruler snap to an arc's two
  ends and its centerline midpoint on the same terms as straight track ends.
- **Properties.** One or more selected arcs show their count, layer and width.
  Layer (any copper layer) and width are editable; each change replaces the
  board's arc list through `pcb.set_arc_tracks` as one undo step. That storage
  command does not run conductive validation, so run DRC after moving an arc to
  another layer or widening it. A single arc also shows its radius, centre,
  start, end, direction and length read-only: no command derives a new arc
  from a changed radius or end point. The net is shown in the **Nets** row,
  derived from connectivity. Named targets are `{scope}:arc_width`,
  `{scope}:arc_layer` and `{scope}:arc_layer:{layer id}` under
  `copper_properties:{view}:`.

Other board edits work beside arcs: footprints, graphics, zones, rules, board
setup, locks, via protection, reference text, board relations and Update PCB.
Straight tracks and vias keep their ordinary edits too.

When a footprint moves, its attached straight tracks follow and arcs that are
not selected with it stay.
The move is refused, with the name of the part, when an arc ends on one of its
pads. Replace that arc with straight tracks or delete it, then move the part. A
move that would bring a pad or a carried track onto an arc of another net is
refused as a short. Update PCB accepts the schematic's parts and nets without
checking them against routed copper, straight or curved, so run DRC after it.

These edits are still refused on a board with arcs:

- merging tracks (`pcb.merge_tracks`) and unrouting a connection
  (`pcb.unroute_connection`);
- routing a differential pair (`pcb.route_pair`);
- the voltage-drop context (`pcb.voltage_drop_context`), which is a query;
- teardrops, because a board cannot hold arcs and teardrops together;
- `pcb.move_items` with `preserve_contacts: true`;
- Flip of arcs, and Rotate of a selection that mixes arcs with anything
  else.

## Gerber export

Fabrication (`pcb.export_fabrication` and Output Setup) strokes each circular
track on its copper layer at its authored width using multi-quadrant `G75`
with `G02` (clockwise in Gerber Y-up) and `G03` (counterclockwise) in the
resolved placement-origin frame. Boards without circular tracks keep their
existing fabrication bytes. On a board with circular tracks, copper files for
layers without circular tracks omit the circular-track `G75` command, though
their routed `.N` net attributes are still omitted board-wide as noted below.

Sweeps greater than 270° split at the exact antipode of the start point so
each plotted arc stays away from the near-full ambiguity described in Ucamco
Gerber 2026.05 §4.7.2. If any plotted segment's endpoints are less than 2 µm
apart, export refuses the whole package naming the arc UUID rather than
flattening the curve. Arc edits, board setup edits and project open check each
arc's copper layer, so a setup edit cannot remove a layer that holds an arc; as a
further safeguard, copper export refuses, naming the arc UUID, any circular
track whose layer is not a copper layer of the board setup rather than
omitting that copper.

On boards with circular tracks, fabrication omits routed X2 `.N` net
attributes across the board (for straight tracks, vias and arcs) rather than
emitting incomplete or shorted labels. Pads and poured copper zones keep their
authored intended `.N` attributes, and outer-layer pads keep their `.P` pin
attributes.

Copper export with poured zones requires current arc-aware zone fills. If a
fill is pending, `pcb.export_fabrication` calculates it in memory in a
read-only session. Edit sessions and archive export require the fill to be
ready before exporting. Removed or failed fills prevent copper export, and
recipes without copper layers can still export their selected outputs. Boards
with saved teardrop intents remain refused for copper export. Export does not
run DRC.

Manufacturing review reads the same native Gerber arcs and approximates each
arc with display chords only, charging every chord against the viewer's shared
1,000,000-mark review budget. Because bare-board exports without Gerber X3
assembly layers do not run `Package::read` during export, an archive with very
many large arcs can succeed at export while Manufacturing refuses to open it;
packages with assembly layers run that review before saving.

## External updates

These are ordinary board-owned records under the existing immutable project
snapshot and shared revision-checked command path, not a second geometry store.
An external caller can retain UUIDs, inspect and dry-run an exact replacement,
and submit only against the revision it read. SolidCraft/FieldCraft exchange
must use the same board identity and snapshot authority. A future externally
driven outline update remains an outline edit, not an implicit change to these
arc records. No plugin protocol or simulation bridge is introduced here.
