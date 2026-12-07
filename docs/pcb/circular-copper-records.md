# Exact circular copper records

Part of [#259](https://github.com/tangency-labs/pcbcraft/issues/259). Native
storage, validation and shared circular arc contact geometry for copper
connectivity, ratsnest, via inspection, shared clearance queries and DRC
are available. Curved routing and native Gerber arcs remain follow-up work.

`pcb.set_arc_tracks` replaces the complete arc list of the addressed board.
Supply `board`, `expected_revision` and `arcs`; `dry_run: true` validates and
returns the full `before` and `after` lists without changing the project,
revision or undo history. Apply is one undo step, and an equal list is a no-op.
Caller-supplied UUIDs make replay and external parametric updates explicit;
inspect the current revision before retrying a stale request. An empty list
removes all arcs. The engine command is shared by live and headless MCP; there
is no interactive curved-route tool yet.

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

PCB Layout draws circular tracks with bounded screen-space sampling and supports
pan, zoom, Fit, and layer visibility. If the board also contains saved teardrop
intents, PCB Layout shows an unsupported-geometry notice in place of the canvas.
**Pour copper** can refill authored zones on an arc-bearing board. Fill clears
foreign and unassigned arcs on their own copper layer and includes same-net
arc contacts in the derived connectivity. It uses curved geometry and round
end caps.

Canvas picking and editing remain unavailable while any arc exists. Shared
[clearance queries](copper-clearance-query.md) and both DRC paths check arc
spacing on common copper layers and electrical shorts. Only the two DRC paths
also check arc track width and arc spacing to Board Outline edges (straight
and circular-arc); clearance queries check copper spacing and shorts only,
not track width or the outline. When a current zone fill cannot be computed,
DRC reports the affected zones as unavailable. Route-rule contact queries,
route planning, copper preparation, group transforms, and clipboard capture
and paste still refuse arc boards. Default fabrication exports and recipes
that select copper layers also refuse arc boards. Recipes that omit copper
layers can export the other supported outputs. Board inspection exposes the
exact `arcs` list and `geometry_supported: false` for these editing and output
operations. Logical schematic inspection remains independent of physical geometry.

Saving, reopening, undo/redo and `pcb.set_arc_tracks` remain available.
Folder and archive saves preserve authored arcs in the
[current board format](../formats/native-project-storage.md#current-board-records),
alongside locks, profiles, setup and via intent. Clearing the last arc
omits the array and keeps the board header. The diagnostic single-document
writer refuses arcs.

Hit testing, snapping, transforms, clipboard and native Gerber arcs remain
follow-up work. The screen approximation is used for drawing. Electrical
checks use the saved geometry.

## External updates

These are ordinary board-owned records under the existing immutable project
snapshot and shared revision-checked command path, not a second geometry store.
An external caller can retain UUIDs, inspect and dry-run an exact replacement,
and submit only against the revision it read. SolidCraft/FieldCraft exchange
must use the same board identity and snapshot authority. A future externally
driven outline update remains an outline edit, not an implicit change to these
arc records. No plugin protocol or simulation bridge is introduced here.
