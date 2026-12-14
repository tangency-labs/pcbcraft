# Compare two versions of a board

A headless MCP session compares its board with an earlier copy of the project
through [`file.compare_board`](../automation/headless-mcp.md). It opens the
earlier copy read-only and changes neither version. The desktop app has no view
for it yet ([#1457](https://github.com/tangency-labs/pcbcraft/issues/1457)).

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
(layers and stackup), `rules`, `matching_groups`, `pour_keepouts`,
`via_protection`, `silkscreen_style`, `placement_origin`, `placement_dimensions`,
`reference_intent`, `assembly_profiles`, `board_nets`, `accepted_connections`,
`package_choices`, `footprint_definitions`, `drawing_layers` and `board_name`. An
empty list means that all of it is equal. A package choice that came or went with
its part's placement is left out, as is a footprint definition that only one
version has.

Callers can request 0 to 256 changes. The report keeps the first in ID order,
placements last, and sets `truncated` if any were left out. A limit of zero asks
for counts only. Larger limits are refused.

The comparison does not resolve geometry or connectivity, so it does not say
which net a track belongs to. It does not compute copper fill or routed length,
draw an overlay, or compare the schematic.
