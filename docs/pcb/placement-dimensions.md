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
- An edge-to-edge dimension needs parallel edges. A turn that takes one edge
  out of parallel loses the dimension, and a new one between edges that are not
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
turning a footprint with the native commands keeps every dimension's value;
`pcb.relations` then shows a driving dimension with its `target_nm` beside the
live `measure` until its value is set again. On a board without dimensions,
moves, locks and DRC are unchanged.

## Storage

A board where a dimension stores a slanted edge saves as `pcbcraft-board/87`,
even when it also has a driving dimension, via stitch groups, drawing arcs,
reference intent or exact lineage. Without a slanted edge, via stitch groups save
as `pcbcraft-board/86`, then drawing arcs as `pcbcraft-board/85`, then
reference intent as `pcbcraft-board/83` (or `pcbcraft-board/84` with exact
lineage), ahead of the driving formats. Otherwise a board with a driving dimension
saves as board format `pcbcraft-board/80`, or `pcbcraft-board/82` when a zone
also sets an unconnected-island area limit. Boards with reference dimensions only
and no slanted edge keep their earlier format and bytes. See
[native project storage](../formats/native-project-storage.md#reference-only-board-relations).
