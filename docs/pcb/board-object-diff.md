# Compare two versions of a board

## In PCB Layout

Open **Analyze → Reports → Compare** and select a source. **Outstanding schematic changes**
needs no file. **Saved schematic** compares against a project copy. Both show category
counts and selected details [without applying changes](#accepted-design).

For **Board revision**, choose an earlier copy of the project: the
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
`removal_limit` (the [Update PCB limit](single-board-update.md#confirming-removals)),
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

## Accepted design

**Outstanding schematic changes** uses the same accepted input, proposed packages,
net reconciliation and placement checks as Update PCB. After selective updates, it
shows deferred and new changes, not a diff from the last schematic file. Missing
packages and incompatible overrides appear as blockers. Live reference and value
edits alone are not Update PCB actions. A new empty board can start from empty
input; an existing populated board without a baseline cannot be compared this way.

**Saved schematic** in the card or [`file.compare_design`](../automation/headless-mcp.md)
compares what the open board last accepted (`before`) with board-eligible parts
and package intent in a selected save of the same project (`after`). The save
may have no board, but not a different board. Neither copy is updated.

Neither source measures routed length or copper connectivity, including zones
and via barrels. See `limitations` for gaps. Missing input is not a clean result.

`matching.shared_history` requires the same accepted record in both copies:
project and board, capture UUID and source digest, format, parts and nets after
bundled library normalization. Only then do accepted component numbers anchor
matches. Otherwise same-number candidates go to `uncertain` even if identical;
one-sided numbers go to `unresolved_board_part_instances` or
`unresolved_selected_parts`. This includes schematic-only copies and different
accepted captures, even if related. Footprint definitions remain comparable.

`matching` gives the matching basis, both saved number watermarks,
the divergence signal (null if either watermark is missing) and whether typed
quantities can be compared. A part, symbol or wire present only on one side at
or below the other save's watermark, **in both directions** across the two live
schematics, suggests separate edits. Undo can also trigger this; identical
allocations can hide divergence. Numbers are not permanent identities.

- `components` lists additions, removals and edits. Designators never pair parts.
  Removed and added numbers with the same reference and versioned symbol give
  reciprocal `possible_matches` only. An absent accepted number above the
  selected watermark, or without one, goes in `unresolved_board_part_instances`.
- `uncertain` shows both candidates and their groups if symbol and reference
  both changed, or if the divergence signal accompanies any compared difference.
  These groups are not counted as ordinary connection changes. For example,
  two copies can independently allocate the same component number to an `R3`
  with the same resistor symbol but different values. With evidence of separate
  edits, the board report lists both candidates as `uncertain`, even if only
  the value differs. With shared history but no such signal, a value edit appears in
  `components`. This conservative check can flag genuine edits too.
- The baseline supports reference, text value, primary quantity in newer formats,
  symbol library/ID/revision, terminal numbers, footprint and mapping. It does
  not capture unit locations, part kind or arbitrary component metadata.
- `connections` compares whole sets of two or more logical terminals, not names,
  single pins, copper or overlap-based net guesses. Groups containing unresolved
  numbers are omitted. `library` checks each accepted footprint at its exact
  library, ID and revision. Component comparisons apply the editor's bundled
  library migration checks to both inputs, so saving an upgraded copy does not
  turn a reference edit into a symbol change. For the library check the session
  retains the original accepted pins until the next board acceptance. The exact
  saved address takes precedence, even if the content changed. Only when absent
  can the matching `starter` or `basic-components` counterpart count as present,
  and only if both definitions match the bundled migration pair at that revision.
  A row for such a match names the address in the selected file.
  The search includes unselected part packages, variant substitutes and saved
  project-local footprints. Missing or changed content is reported; a newer
  embedded revision is information only, never a replacement.

Each `rows` list shows up to 64 entries with a full `total`; groups show up to
16 terminals with a full `terminal_count`. Limits apply after comparison.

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
