# Compare two versions of a board

## In PCB Layout

Open **Analyze → Reports → Compare** and choose an earlier copy of the project: the
entry file of a project folder, or a `.pc` archive. The copy is only read. The card
lists what changed on the board since then and updates after every edit, including
edits that are not saved yet.

- **Show** chooses what the canvas draws. *Both versions* draws the current board
  with the old and new place of each change. *Current version* leaves out the old
  places. *Earlier version* draws the earlier board itself, which cannot be edited;
  starting a tool returns to the current board, and it cannot be chosen while a tool is
  active. Copper fill and teardrops of the earlier board are not drawn.
- New objects are green, removed ones red and changed ones in the highlight colour.
  Places that the current board no longer has are dashed. Marks follow the layer
  visibility of the pane, except vias and the box around a changed part.
- Choosing a row moves the view to the object and lists its old and new values.
- **Also changed** names other board data that differs, such as rules or the stackup.

A live MCP session starts the same comparison with `app.compare_board`, which takes
the pane and the path, and reads the result from `inspect_editor` under
`board.compare`. It lists at most 256 changes; the card lists them all.

## Over headless MCP

A headless MCP session compares its board with an earlier copy of the project
through [`file.compare_board`](../automation/headless-mcp.md). It opens the
earlier copy read-only and changes neither version.

For a PNG, pass the same absolute path as `compare_to` to `pcb.render_layout`
in an edit-scope session. This shows *Both versions* marks, including zone
cutout edges, on the current layout. The picture uses the requested region and
layer visibility, not the report's row limit. Use `file.compare_board` for
values and changes with no location to mark.

The engine function behind it, `board::diff::compare`, takes two immutable
project revisions and an explicit board address. The address must identify the
same project and physical board in both revisions.

## What is compared

Track segments, arcs, vias, teardrops, drawings, zone outlines and placements are
matched by ID within their kind, never by geometry. Deleting and redrawing a
track at the same coordinates reports one removal and one addition. Comparing a
version with itself reports no changes.

Placements are matched by their `footprint-N` counter, the only identity they
have in the [current format](../formats/object-identity.md). If two copies of a
project were edited separately, each may have given the same counter to another
part. The report then shows one changed placement with another `component`,
rather than a removal and an addition.

A saved legacy rectangular outline is compared using the same drawing ID and
properties it gets when an edit converts it to a layer-addressed drawing.

## The report

The report gives the board address and complete `added`, `removed` and `changed`
counts. Each change names the object's kind and ID, and a placement its
designator. Added and removed objects include their stored properties. A changed
object includes only the top-level properties that differ, with their values
before and after; a missing side means the property was absent. For example,
moving a via reports its `at` point, with coordinates in nanometres. Turning a
part that was not turned before reports `rotation` with only `after`.

`also_changed` names other board data that differs, without details: `setup`
(layers and stackup), `rules`, `matching_groups`, `waivers`, `pour_keepouts`,
`via_protection`, `silkscreen_style`, `placement_origin`, `placement_dimensions`,
`reference_intent`, `assembly_profiles`, `board_nets`, `accepted_connections`,
`package_choices`, `footprint_definitions`, `drawing_layers` and `board_name`. An
empty list means that all of it is equal. A package choice that came or went with
its part's placement is left out, as is a footprint definition that only one
version has.

Callers can request 0 to 256 changes. The report keeps the first in ID order,
placements last, and sets `truncated` if any were left out. A limit of zero asks
for counts only. Larger limits are refused.

The object comparison does not resolve geometry or connectivity, so it does not say
which net a track belongs to. It does not compute copper fill or routed length, or
compare the schematic. It cannot open a Git commit yet
([#1457](https://github.com/tangency-labs/pcbcraft/issues/1457)).

## Routed length and connectivity

`board::diff::electrical::compare(before, after, board)` takes the same two
project revisions and board address. It pairs nets by persistent net ID, not
by name or pad overlap. When a baseline exists, accepted schematic terminal
groups must still match current board-eligible intent. Pad-only and unknown
baseline rows cannot establish a match. See `unmatched` for the reasons.

In a headless MCP session, pass `"electrical": true` to
[`file.compare_board`](../automation/headless-mcp.md) to include this report
under `electrical` (off by default, so omitting it or passing `false` leaves the
reply unchanged). It enforces the same edit-scope check and read-only copy
access as `file.compare_board`, and reports `board`, `changes` (`net`,
`before_length_mm`, `after_length_mm`, `length_delta_mm`, `split_islands`,
`joined_islands`), `unmatched` and `physical_only`.

For each changed net the report gives lengths in millimetres and counts
islands that split or joined among pads present in both revisions. Pads are
tracked by component counter, terminal and pad name; divergent copies can
reuse counters. Direct pad contacts count except for declared net ties.
Each stored straight segment contributes its full centreline length, even if
stacked on another segment. Net totals are rounded to the nearest nanometre.
Detached or ambiguously assigned copper appears separately in `physical_only`.
An unmapped pad in a verified internal jumper set inherits the net of the set's
mapped pads for length attribution, only when they all share that net.
Board-local pad, track and via assignments can conflict with schematic intent
but never establish a match across revisions.
The comparison excludes zone fill and via barrel length. It refuses arc tracks,
via teardrops, unsupported post-machining, unresolved pad artwork and unresolved
compound lands in either revision.
