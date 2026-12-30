# Placement dimensions

A placement dimension (a board relation) measures between two picked features:
the board origin or a feature of one footprint first, a feature of another
footprint second. `pcb.add_relation` adds it as a reference, which only
measures, or with `"driving": true` as a [driving dimension](#adding-a-driving-dimension).
`pcb.relations` lists each one with its live measure.

## Dimension tool

On the PCB Layout tab, Dimension in the Place group's menu adds a dimension on the canvas. Click
the board origin or a feature of a part, then a feature of another part. A
click on a part picks the feature nearest the pointer, with no snapping, from
`pcb.feature_catalog`: the part origin, a pad centre, corner or edge, or a
courtyard edge. A click within a few screen pixels of the board origin picks
the origin. Two edges give an edge-to-edge (`gap`) dimension and one edge a
point-to-edge one. Between two points the dimension is vertical when the picks
are further apart along y than along x, otherwise horizontal (also when the
offsets are equal), measured from
where the first pick is at the second click. A first pick that an edit removed
before the second click must be picked again.

The status bar names the first pick while it is kept, for example
`First pick: R1 pad 1 center`, and the canvas labels it. When the engine
refuses the pair, the status bar names the refused feature and the reason, for
example both picks on the same part, and the first pick stays: click another
second feature to try again. An added dimension is confirmed in the status bar
with both features, its kind and its value, for example
`Added reference dimension: R1 pad 1 center to R2 pad 1 center, horizontal 10.16 mm`,
until the next edit or undo.

The tool sends `pcb.add_relation`, the command MCP clients use, and each added
dimension is one undo step. With Driving on in the same menu, it asks
for a driving dimension and gets the same outcomes as an MCP client. When the
axis is already set, or the dimension cannot place a part (an edge dimension),
the status bar shows the refusal with its reason, and Add as reference adds the
same picks as a reference. A refused pair the engine cannot measure says what
to pick instead: a feature of a different part, the board origin only as the
first pick, or an edge parallel to the first one. Esc
drops the first pick, then leaves the tool; right-click leaves it at once.
Added dimensions are not drawn on the canvas yet: `pcb.relations` lists them.

## On the canvas

PCB Layout draws every live dimension between its two picks: an extension line from
each pick, the value line with end ticks, and the value in the display units. A
driving dimension is drawn at full strength with its plain value. A reference
dimension is thinner and dimmer, with its value in brackets, for example `(10 mm)`.
A horizontal or vertical dimension runs along its axis, a dimension to a slanted
edge runs along the edge normal, and an aligned distance joins the picks. The value
line goes through the stored label position, or sits a little above the picks when
the relation has none. An alignment relation (`align_h` or `align_v`) is a thin
dashed line between its picks. A lost dimension, or one whose picks no longer
resolve, is not drawn; `pcb.relations` still lists it.
While a footprint is being moved, its dimensions and relations follow the pose the
canvas shows; the design changes only when the move is placed.

**View → Display → Show dimensions** and **Show relations** turn the two kinds on or
off in the focused view. Both are on by default. Each view keeps its own choice with
its other display settings, so it is saved, restored and copied with the view and
never enters the project or undo. Live MCP sets the same choice with
`view.set_relation_visibility` (`view`, and `dimensions`, `relations` or both), and
`inspect_editor` reports `board.dimensions_visible` and `board.relations_visible`.

## Slanted edges

A footprint or pad turned by any whole degree offers its pad and courtyard
edges, not only at quarter turns. Pad edges come from rectangle and rounded
rectangle pads (a rounded pad offers the straight part of each side, and none
when a side has no straight part). Round, oval and polygon pads offer none.
Courtyard edges come from a courtyard drawn as one rectangle with no courtyard
artwork. On a pad or courtyard turned off the axes, a side whose straight part is
under a micrometre offers no edge (axis-aligned edges have no minimum), because one degree more or less would give nearly the
same whole-nanometre ends. A point-to-edge (`point_edge`) or edge-to-edge (`gap`) dimension on a
slanted edge measures the signed perpendicular distance, rounded to whole
nanometres. `pcb.relations` reports it
as `{"kind": "perpendicular", "signed_nm": N, "witnesses": [...]}`. On an edge
along a board axis the measure stays a `projection` on `x` or `y`.

- The sign is second pick minus first along the edge normal whose x + y is
  positive (on a 45-degree tie, the one with a positive y). An edge whose
  whole-nanometre ends put it within a few nanometres of 45 degrees counts as a
  tie, so rounding never reverses the sign. A near-vertical edge therefore
  measures along +x and a near-horizontal edge along +y, as the axis edges do.
  An edge-to-edge dimension uses the normal of its first edge.
- An edge-to-edge dimension needs parallel edges. Turning one of its parts
  turns the other with it (see [turn and move](#turn-and-move-that-keep-dimensions)),
  so the edges stay parallel.
  A flip that takes one edge out of parallel loses the dimension, and a new one between edges that are not
  parallel is refused (`lost_reference`).
- Turning a part keeps its point-to-edge dimensions, and its edge-to-edge
  dimensions whose edges stay parallel, while the edge stays available (a turned
  side under a micrometre offers none): they measure across the slanted edge
  and move nothing.
- A dimension on a slanted edge only measures. Making it driving is refused
  (`not_driving`) with the reason.

## Driving dimensions

A horizontal or vertical dimension can be driving. Its value then places the
second pick along that axis, in closed form, with no solver:

- `pcb.edit_relation` with `"edit": {"driving": true}` makes a reference
  driving. Its value becomes the current measure, so nothing moves.
- `"edit": {"value_nm": N}` sets the distance of a driving dimension, a whole
  number of nanometres from 1. The second pick's footprint moves along the
  axis until the measure is `N` on its current side. The first pick never
  moves. Footprints placed from the moved one by other driving dimensions on
  the same axis move with it, so their dimensions keep their values.
- Both fields can be sent in one edit. If the picks have the same coordinate
  along the driving axis, a positive value places the second pick on the stored side.
  `"driving": false` makes the dimension a reference again without moving the part.
- A reference dimension only measures: `value_nm` on it is refused.
- A `repick` makes the dimension a reference again.

The reply adds `driving`, the dimension's state after the edit, and `moved`,
the footprint IDs that moved, in ID order. `"dry_run": true` returns the same
reply and changes nothing. Attached track ends follow the moved footprints, as
in a [footprint move](../automation/board-commands.md#footprint-moves-and-dragged-tracks).
The edit, its moves and its track ends are one undo step.

The second pick moves because a dimension always measures from its first pick,
and the board origin can only be a first pick. A dimension from the board
origin therefore always moves the footprint.

### Adding a driving dimension

`pcb.add_relation` with `"driving": true` adds the dimension and makes it
driving in one command, as `"edit": {"driving": true}` does. Its
value is the current measure, so nothing moves. One the existing dimensions
already imply is added as a reference. A second setter on a set axis, and a
slanted, alignment, point-to-edge or gap dimension, are refused with nothing
added. The reply has `driving`, the added dimension's state. A dimension that
would close a loop always measures what the loop implies when it is added, so it
is added as a reference; a different value is then refused by `pcb.edit_relation`.

## One driving dimension per axis

Each footprint axis takes at most one driving dimension, the one whose second
pick is on that footprint. The driving dimensions of an axis form a tree: from
the board origin, or from a footprint that no dimension places, to the
footprints placed from it. A driving dimension with a lost reference places
nothing, so it does not count for these rules.

- A second driving dimension on an axis that is already set is refused, and
  the refusal names the first dimension (`axis_already_set`).
- When the existing dimensions already imply the new one, because both
  footprints hang from the same root, and its value is the current measure,
  the dimension stays a reference and the reply has `"driving": false`.
- A dimension that would close a loop is handled the same way: kept as a
  reference when its value is the current measure, otherwise refused with the
  dimension that places its first pick named.
- Slanted (`aligned`) distances only measure and cannot drive. Alignment,
  point-to-edge and gap dimensions also stay reference only.
- A locked footprint that would move refuses the edit, with the dimension and
  the [locked footprint](locks.md) named. Nothing changes.

## What does not re-place parts

Nothing is re-solved on undo, save or open, or by another edit. Moving or
turning a footprint keeps its dimensions, as the next section says. In Least
movement it never changes a dimension's value; [Keep layout](#keep-layout) turns a
driving dimension with its parts, so a quarter turn swaps horizontal and vertical
and a turn can reverse the sign of its value. A driving dimension whose live measure differs from its value
(on a board edited before this rule) shows its `target_nm` beside the live
`measure` until its value is set again; a move keeps that measure as it is. On a board without dimensions,
moves, locks and DRC are unchanged.

## Turn and move that keep dimensions

`pcb.move_items`, `pcb.set_footprint_transform` and `pcb.align_footprints`
keep the dimensions of the parts they move or turn by any whole degree, in
closed form, with no solver (Least movement):

- The parts the command places end exactly where it puts them.
- A turned part turns each edge-to-edge (`gap`) partner with it by the same
  angle about the turned part's origin, so the edges stay parallel; the
  partner's partners turn too. A flip to the other side turns no partner.
- Then, on each axis, the parts tied to those parts by driving dimensions
  follow along that axis, out through the axis tree, each by the distance that
  gives its dimension back the measure it had before the edit. Nothing else
  moves. A move by `dx` therefore carries every part on the same x tree by
  `dx`; a turn carries the parts placed from a pad by that pad's movement.
- Attached track ends follow every moved part, and the edit is one undo step.
  An end follows the part it sat on before the edit; an end the selection
  already moved is not moved again. With `preserve_contacts`, a follower's
  tracks are checked for lost contacts like the selection's own.
- Moving a selection of several items with Move shows the followers and
  their track ends where the move will place them, before release.
- A part cannot follow when a dimension holds it to the board origin: the edit
  is refused with that dimension named (`held_by_origin`) and nothing changes.
  A part placed from the origin by its own origin can still turn, and can move
  along the other axis.
- A dimension between two parts the command places differently, such as an
  alignment of both, is refused with that dimension named
  (`held_by_dimension`).
- A locked part that would follow refuses the edit, with the dimension and
  the locked part named.

Reference dimensions only measure: they move nothing and refuse nothing.

## Drag that moves the whole group

Dragging a part on the PCB Layout canvas moves its whole dimension-connected
group as one body: the part, every part tied to it by a driving or
edge-to-edge (`gap`) dimension, and the parts tied to those in turn. The
group is selected and dragged as one selection, with its track ends, and
every dimension inside it keeps its value. The drag is one `pcb.move_items`
of the whole group, so a client gets the same edit by moving the same parts.

- The preview shows the whole group where the drop will place it.
- A drag that would change a dimension from the board origin to the group is
  refused with that dimension named (`held_by_origin`) and nothing moves. A
  drag along the other axis is free.
- A locked part in the group refuses the drag.
- A part without driving or edge-to-edge dimensions to other parts drags
  alone, as on a board without dimensions.

### Keep layout

A board setting chooses how a turn keeps the dimensions: Least movement (the
default, above) or Keep layout. **Place › Keep layout** in the Place group's
menu turns it on or off for the board, through `pcb.set_dimension_follow` with
`"mode": "least_movement"` or `"keep_layout"`, the command MCP clients use. The
change is one undo step, and `inspect` reports `"dimension_follow": "keep_layout"`
on a board that keeps the layout.

With Keep layout, a turn of a part by 90, 180 or 270 degrees turns its whole
dimension-connected group as one rigid body:

- The group is every part tied to the turned part through driving or
  edge-to-edge dimensions, and their own such partners. Each part of the group
  turns by the same angle about the turned part, as if it were one part.
- Each driving dimension in the group turns with it and keeps measuring the
  same pair: on a quarter turn a horizontal dimension becomes vertical and a
  vertical one horizontal, and its signed value follows the new direction. A
  half turn keeps the kind and reverses the sign. A label turns with the parts.
- The turn, the moved parts, their track ends and the dimensions are one undo
  step.
- Another angle is refused with a driving dimension of the group named
  (`quarter_turns_only`), and nothing changes. A group with no driving dimension
  turns as in Least movement, by any angle.
- A dimension from the board origin does not turn. When the turn would change
  it, the turn is refused with that dimension named (`held_by_origin`). A turn
  about the picked feature itself, such as a part's origin, keeps it. A turn
  that keeps its value is refused the same way when a turned dimension would set
  the same axis of the same part, because each placement axis keeps one driving
  dimension.
- Reference dimensions in the group only measure: they keep their kind.
- Moves, alignments and flips are the same in both modes.

## Storage

For boards with dimensions, the first applicable feature in this list selects
the board format:

- A metal base (103), a non-default Update PCB removal limit (102), an outline-tied plane (101), a jumper waiver (100), a blind or buried via (99), drill or slot limits or their waivers (98), a waiver (97), a hatched copper zone (95), non-default readable reference text (94), pair
  members or pair skew limits in matching groups (93), parallel run rules (92),
  or code drawings (91).
- [Keep layout](#keep-layout) (90) or path members in matching groups (89).
  Least movement does not store a setting or change the format or bytes.
- A minimum solder mask sliver (88), a dimension on a slanted edge (87),
  via stitch groups (86), or drawing arcs (85).
- Reference intent with exact lineage (84) or other reference intent (83).

Otherwise, boards with only reference dimensions save as `pcbcraft-board/96`.
Boards with a driving dimension save as `pcbcraft-board/80`, or
`pcbcraft-board/82` when a zone also sets an unconnected-island area limit.
Boards without dimensions keep their earlier format and bytes.

If a board with reference dimensions predates format 59, save a copy in a
release with reference dimensions but without format 96 before upgrading.
If a format 96 folder save was interrupted, keep the journal and reopen with
a build that reads format 96, even if the board file still looks older.

If desktop **Recovery snapshots** recorded a format 96 board before Save, an
older build cannot replay the entry. Choose **Keep for later** rather than
**Discard**: a project backup does not include those unsaved edits.
Before opening another project, recover the entry with a build that reads
format 96 or copy the recovery files to a separate location. Even after
**Keep for later**, opening another project with recovery enabled can delete
an unlocked entry without asking if it is more than 14 days old or falls
outside the newest 16 entries. See
[native project storage](../formats/native-project-storage.md#reference-only-board-relations).
