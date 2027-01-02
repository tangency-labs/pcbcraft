# Headless MCP

Each headless process is its own session: the project `revision` its results
report, and that `expected_revision` checks, is that process's own counter and
is not saved with the project, so it cannot be compared across sessions
([command API](command-api.md#error-codes)).

`nets.promote` and `nets.resolve_ambiguity` use the shared revision-checked
transactions in headless and live sessions. Both take `expected_revision` and
an `anchor`, using an existing terminal/label/port endpoint or a complete typed
anchor from `project.net_registry.nets`. Address `sheet` when multiple sheets
exist; an optional `board` must match the current owner. Resolution also takes
the ambiguous source UUID as `net` and assigns it to the selected current
candidate branch. Promotion of an already persistent network is a no-op.
Bare pins and unnamed one-pin stubs cannot be promoted. Inspection reports saved
IDs, anchors, lineage and decisions only when a registry exists, and never
creates records. See the [storage and command contract](../formats/net-registry-storage.md)
for scope and version details. There are no new editor controls in this slice.

`pcb.add_zone`, `pcb.set_zone` and `pcb.delete_zones` edit
[zone outlines](../pcb/copper-zone-outlines.md#shared-commands) through the same revision-checked
transactions as PCB Layout. A derived typed net target is promoted in the same
undo step as creation; inspection reports authored zone records and current net
identity state. These commands do not create conductive fill. `pcb.add_zone`
adds the new zone's UUID to its result as `zone_id`; `pcb.set_zone` and
`pcb.delete_zones` take that ID.
`pcb.split_zone`, `pcb.subtract_from_zone`, `pcb.merge_zones` and `pcb.copy_zone`
change whole outlines and list the `changed`, `created` and `removed` zone UUIDs
under `zones` in their result.

`pcb.inspect_zone_fill` reports the current fill without starting a pour. With
`geometry: true` it also returns each zone's filled copper as outer loops and
holes in board nanometres, with lines and exact arcs. Optional `zones` and
`region` filters and a `max_points` limit bound the vertices, and `truncated`
reports omitted islands. In the live editor a complete reply over the 16 MiB
frame limit is refused as `cap_exceeded`. See [fill geometry](../pcb/copper-zone-outlines.md#fill-geometry).

`pcb.move_items` takes `board`, `expected_revision`, a mixed `items` selection
and integer `dx_nm`/`dy_nm` displacements. It translates the complete selection in
one transaction, preserving identities and carrying unselected track ends on moved
pads. Explicitly selected tracks translate once. Unknown/locked objects, stale
revisions, out-of-range geometry or a new physical short refuse the complete move.

`pcb.delete_items` also accepts zone UUIDs in `items.zones` and deletes mixed
board selections in one transaction. Copy, Cut and Duplicate refuse a selection
containing zones until zone clipboard support is available; they never omit the
zones and operate on a subset.

`pcb.add_drawing`, `pcb.set_drawing` and `pcb.delete_drawing` use the same
transactions as canvas Board Outline editing. Each takes `board` and
`expected_revision`; creation also takes a `layer` UUID, ordered `points`
(`x_nm`, `y_nm` integers) and `closed`. Updating takes `drawing`, `points` and
`closed`; deleting takes `drawing`. Creation adds the new drawing's UUID to its
result as `drawing_id`, the ID updating and deleting take. Inspection exposes layer metadata and drawing
identities at `project.boards[].layers` and `.drawings`. Paths contain 2–256
vertices (at least three when closed), without a repeated closing vertex. Only
Board Outline layers accept these graphics in this slice. Open paths are allowed,
without a manufacturing or clearance claim.

`pcb.set_outline_from_drawings` turns drawn graphics into the board outline. It
takes `board`, `expected_revision` and `drawings`, a list of unique drawing UUIDs on
non-copper layers other than Board Outline, such as a mechanical layer. Open
graphics join end to end where their end points are exactly equal, with no
snapping; closed graphics are loops already. Straight and circular-arc edges
are preserved. The loops must form one simple exterior and zero or more
non-overlapping cut-outs strictly inside it, without touching or nesting.
The command replaces every Board Outline graphic in one undo step. By default
it keeps the layer of the existing closed contours, or uses the first Board
Outline layer if there are none. If closed contours span multiple layers,
specify the destination `layer` UUID. Check saved Gerber recipes before moving
an outline: they select layers by UUID. The sources stay where they are;
the new outline keeps the first source's stroke width. An open chain reports
its unjoined ends and a branch reports its junction. The new outline is also
checked together with the footprint-owned Board Outline cut-outs and paths that
fabrication outputs add to it: a cut-out left outside the board, or footprint
paths beside a curved outline, is refused with the footprint path's location.
Refusals leave the existing outline and undo history untouched. `dry_run: true` performs the same
validation and returns the ordered `loops` of points, parallel `arcs` arrays
(`edge`, `center` and `direction`), and the graphics they would replace.

`pcb.add_tracks` and `pcb.delete_tracks` use the same transactions as the PCB
route tool. Each takes `board` and `expected_revision`. Routing also takes a copper
`layer` UUID from `project.boards[].layers`, optional `width_nm` (10,000 to 10,000,000) and
2–256 ordered `points`; each neighboring pair becomes one straight segment, all in
one undo step. Optional `layer_changes`, a list of `{at, layer}` in increasing
vertex order after the first, places a through via at `points[at]` and continues on
that copper layer; a change at the last vertex ends the route on a via. The route
starts on `layer`, so no change may sit at vertex 0; a refusal names the change,
its vertex and the vertices it could use. Omitted
width, via diameter and drill use the board routing preferences, including layer
changes; explicit drills must be smaller than their pads.
The result adds `track_ids`, the new segments' UUIDs in path order, and
`via_ids`, the layer-change vias' UUIDs in vertex order (empty without layer
changes), to the inspection or, with `inspect: false`, to `revision`. They are the
IDs `project.boards[].tracks` and `.vias` list and `pcb.delete_tracks` accepts.
`track_ids` name only the route itself. When the request also submits a shove
plan's `replacements`, each replaced track keeps its own ID on one leg, and
`replacement_track_ids` lists the new IDs of its other legs, in `replacements`
order and then leg order (empty when no replacement splits a track); `via_moves`
keep their vias' IDs. Those are board track IDs too, accepted by
`pcb.delete_tracks`.

`pcb.unroute_connection` takes `board`, `expected_revision`, and `from` and `to`
addresses such as `{"footprint":"footprint-7","pad":"2"}`. Pick `from` on the
arm to remove and `to` on the retained side. `execute` returns `revision`,
`dry_run`, `removed` (sorted `tracks` and `vias` UUID lists), `requested` (the
input pair), and `unrouted` (new ratsnest edges from the change to authored
copper, as pairs of pad addresses), even with project inspection disabled. An
edge may end at a different pad on the retained side than the requested `to`.
Refilled zones can reconnect the pads and clear those edges. Without accepted
connectivity there are no edges to report. Set `dry_run: true` to get the same
report without changing copper, revision or undo. A stale revision returns `stale_revision` with `current_revision` in
`details`; a missing copper endpoint returns `not_found`. See
[Unroute one connection](../pcb/unroute.md#unroute-one-connection) for the
behavior and other refusal cases.

`pcb.unroute_part` takes `board`, `expected_revision` and one `footprint` ID.
It returns `revision`, `dry_run`, `footprint`, `removed_by_net`, `kept_by_net`,
and `lock_blocked` even with `inspect: false`. Each nonempty net group in
`removed_by_net` and `kept_by_net` has a snapshot-local `net` index, a nullable
display `name`, and sorted `tracks` and `vias` UUID lists for the islands
reached from the footprint's assigned pads (unrelated islands are left
untouched and omitted). Islands with overlapping pads or conflicting net
intent are kept and reported once in `kept_by_net` under the first selected
pad's net. The index is not a saved net identity. When a lock
prevents fully detaching one or more selected pads, `lock_blocked` lists each
affected group with its `net`, nullable `name`, selected `pads`, blocking
`locked_tracks` and `locked_vias`, and any other `connected_pads` still joined
to them. Set `dry_run: true` to preview the same `removed_by_net`, `kept_by_net` and `lock_blocked` without changing copper, revision, or Undo history.
An unknown footprint returns `not_found`. If the compact JSON report with
`dry_run: false` (excluding `revision`) exceeds 15 MiB, both preview and apply
return `cap_exceeded` before any edit, headless or live.
See [Unroute a part](../pcb/unroute.md#unroute-a-part) for preservation rules.

`pcb.escape_pads` takes `board`, `expected_revision` and an ordered list of
`pads`. It returns `escape.escaped` with `exit_layer`, `endpoint` and track
geometry, and `escape.refused` with reasons, even with inspection disabled.
[Preview and apply signal escapes](../pcb/fanout.md#escape-picked-signal-pads)
without targeting a plane.

`pcb.fanout_pads` takes `board`, `expected_revision`, and either `pads` (pad
addresses) or `footprint` with optional `nets`. It adds a stub and a through via
from each pad to its net's inner-layer zone in one undo step. `execute` returns
`revision` and `fanout` with `fanned` rows (via and stub geometry, plus `via_id`
and `track_ids` once applied) and `refused` rows with a `reason`, even with
project inspection disabled. `dry_run` and `all_or_nothing` are supported. See
[Fan out pads to planes](../pcb/fanout.md#fan-out-pads-to-planes).

`pcb.check_design` checks the addressed board without editing it; `execute` returns
`design_check` with the `rules` used, `violations` (each with a `kind`, `message`,
representative `at` point and `items`), `counts` per kind and the `total`.
[Waived findings](../pcb/waivers.md) are listed in `waived` and are not counted.
Optional `severities`, `kinds` and `nets` arrays restrict the report, not the checks.
For example, `{"severities":["error"],"kinds":["clearance"],"nets":["N1"]}` shows
clearances involving N1. `warning` marks incomplete checks (for example, a missing
outline); other findings are `error`. Neither category counts as a pass. An empty or
omitted list allows all values. A finding must match each list, but any one value
within a list suffices. Net names match exactly, including case and sheet qualifiers,
against a finding's named nets, involved copper memberships or active zone net.
Omit all three lists to keep the [v1 report](../schemas/drc-report-v1.schema.json),
where `counts` and `total` cover the board. Supplying any list, even `"nets":[]`,
selects the [v2 report](../schemas/drc-report-v2.schema.json) for both blocking and
job results. Its `filter` gives all three lists without duplicates. `overall` gives the board's
unfiltered `counts`, `total`, `errors`, `warnings` and `passed` (true only at zero
overall findings). Zero matches does not mean the board is clean. Keep the same filters when paging; start again without a cursor
when changing them. `counts`, `total` and `fingerprint` cover all matching findings,
while `violations` lists one page of them in a
deterministic order (kind, then position, then items). `limit` (1–1000, default 1000)
sets the page size. The report gives `next`, an opaque cursor for the last listed finding,
or `null` once the page reaches the last finding. Repeat the request with `after` set to
`next` to read every finding; each such request keeps at most `limit` findings in memory
however late the page is. `offset` (0–9000, default 0) is also accepted and the report
echoes `offset`, the position of its first listed finding, and `limit`, and gives
`next_offset`. An offset page keeps its whole prefix in memory, so offsets above 9000 are
refused and point to `after`; `offset` and `after` cannot be combined. Pages of the same
revision, rules and filters never overlap or skip while the copper pours stay as they are. Each
report also gives `fingerprint`, 32 hex digits that digest every match, listed or not,
so all pages of one finding set share it. `pcb.unfill_zones` and `pcb.refill_zones` keep
the revision but can change the findings: pass the first page's `fingerprint` with each
later page request, and the report adds `stale`, which is `true` when this check's
findings differ from that page's. A solder-mask bridge, jumper-net, matching-group finding, or large item list uses a
compact cursor. A large list can require an extra checker pass to recover the exact
ordering key. If the compact position no longer identifies the same finding, the
report returns `stale: true` even without a requested fingerprint. Discard a stale page and read again from the first page. A `fingerprint`
that is not 32 lowercase hex digits, or an `after` that is not an earlier report's
`next`, is refused as `invalid_params`. Cursor encodings are versioned independently
of the report: after an engine upgrade or rollback restart without `after` or
`fingerprint`, even when reading v1 reports. A page at or past `total` is empty. A
non-integer, negative or out-of-range `offset` or `limit` is
refused as `invalid_params`. For pads, tracks, vias and holes, a `clearance` finding's `at` is the
middle of the gap between the nearest copper of its two objects, an `outside_board`
finding's is a point of the copper that is off the board, and an `edge_clearance`
finding's is the middle of the gap to the nearest board edge, or where the copper crosses
it. Findings about a filled zone use the zone's first outline point, or the other
object's reference point for a zone-to-object clearance. A `zone_fabrication`
finding reports a Gerber conversion refusal in the placement origin's frame.
The location is the offending feature when available or the centre of the
island's bounds. Saved board defaults apply unless a request supplies a
supported hard-limit override; authored minimums can only tighten upward and
maximums downward. The report includes per-property `sources`. Kinds are `short`,
`jumper_nets`, `clearance`, `track_width`, `via_diameter`, `via_drill`, `plated_drill`,
`plated_slot_width`, `non_plated_drill`, `non_plated_slot_width`, `annular_ring`, `hole_to_hole` and
`hole_to_copper` (for the optional [drill-spacing rules](../pcb/board-rules.md#drill-spacing);
with no hole-to-hole rule, `hole_to_hole` still reports drills that overlap or touch), `unconnected`,
`no_outline`, `ambiguous_outline`, `outside_board`, `edge_clearance`, `courtyard_overlap`,
`rule_area`, `zone_fabrication`, `silkscreen_clearance`, `solder_mask_bridge`, `mask_sliver` (only when the optional
[minimum solder mask sliver](../pcb/board-rules.md#solder-mask-sliver) is set), `parallel_run`
(only with a [parallel run limit](../pcb/board-rules.md#parallel-runs)), and `decoupling_distance` and
`decoupling_unavailable` (only with [decoupling ties](../pcb/decoupling.md)), and
`matching_group_length`, `matching_group_pair_skew` and `matching_group_unchecked` (only with
[matching groups](../formats/matching-groups.md#design-check-findings)). A
`silkscreen_unavailable` or `mask_sliver_unavailable` finding indicates that an opening could
not be resolved or measured. An `unconnected_unavailable` finding indicates that unrouted
connections were not checked; its message gives the reason, such as a board with footprints
but no [accepted connectivity](../pcb/board-ratsnest.md) yet (a board imported from KiCad,
say). `short`, `jumper_nets`, `solder_mask_bridge`, `unconnected` and `parallel_run` findings also carry `nets`: each
entry has a snapshot-local `net` index (not a saved ID), a display `name` and the involved
component `terminals`. A `jumper_nets` finding lists all pads in one connected set of internal
jumper groups as `items` and all conflicting nets in `nets`. Each jumper net lists its pad
numbers in `pads`, including board-only pads without terminals, and an opaque 32-byte `network`
digest identifying the checked membership for waiver matching. Pass the complete `nets` list
back when waiving the finding. The check uses accepted connectivity when
available and project connectivity otherwise. An unrouted connection lists its one net and both endpoint terminals,
and its message names the net, such as "Unrouted connection on net GND". When the net has no
resolvable name, its `name` is empty and the message stays "Unrouted connection". An
`unconnected` finding for an assigned via island with no pad connection lists the via's net
without terminals and names it in the message. When the via's net index cannot be resolved,
the finding has no `nets` entry; when the index resolves but its name does not, the `nets`
entry has an empty `name`. In both cases the message names no net.
With a ready zone fill, `thermal_spokes` reports a thermal-relief pad that exactly
one of the two required spokes reaches. Its message gives both counts, its `at` is
the thermal-relief pad's position rather than the zone's first outline point, and its
`items` end with the pad. A pad that no spoke reaches does not get this finding.
Closed Board Outline drawings whose boundaries cross, touch or share an edge are grouped into one
union component and reported as `ambiguous_outline` (listing those drawings' UUIDs), while
disjoint closed outlines still nest by even-odd parity so a cut-out away from an overlap remains
a cut-out. An `outside_board` finding for a copper item or
non-plated hole inside a cut-out also lists the cut-out drawing's UUID after that item. A
`courtyard_overlap` lists both footprints and marks a point inside the overlap; touching
courtyards pass. When unsupported courtyard geometry (circles, arcs, open paths) decided
the finding by bounds, its message says the comparison is conservative.

See [fabrication through MCP](../manufacturing/fabrication-mcp.md) for board output.

`project.export_netlist` generates the project's netlist without editing it;
`execute` returns `netlist.files`, one `<project name>-netlist.json` (the project name made portable as for the
fabrication files) with its `name`
and text `contents`, and `netlist.findings` for unplaced units and nets without a
persistent ID. `dry_run: true` returns only the file name and the findings. The
document lists every component with its logical terminals and every net across all
sheets with its persistent UUID and joined terminals; see the
[netlist format](../formats/netlist-format.md). Exporting an unchanged project gives the same bytes.

`nets.sheet_overview` lists every net that reaches more than one sheet, without
editing anything or changing the revision. Each entry in `sheet_overview.nets` has
the persistent `id` (null before the net has one), a typed `anchor` that
`nets.inspect_classes` and `nets.set_classes` accept as a derived target, the readable `name`, all authored
`names`, and `sheets` in page order. Each sheet gives its `sheet` UUID, sheet
`occurrence`, `name`, `page`, `terminals` (part pins on that sheet, not counting
power symbols) and `via`: only the connection kinds that actually carry the net
across sheets (`global_label`, `power_symbol`, `hierarchical_label`, `sheet_pin`,
`shared_terminal`). An optional `sheet` keeps
the nets that reach that sheet; an unknown sheet is `not_found`. Results are kept
with `inspect: false`. See [hierarchical sheets](../schematic/hierarchical-sheets.md).

`project.page_references` lists, for each global label, hierarchical label and
sheet pin, the pages and frame zones where its signal appears on other sheets.
`project.set_page_references` shows or hides them beside the labels. See
[page references](../schematic/page-references.md).

`pcb.export_netlist` takes `board` and `dry_run` and returns the same shape for
one board: `<project name>-<board name>-netlist.json`, format `pcbcraft-netlist/2` with `basis: accepted`, the
components, packages, terminal pads and nets the board accepted at its last
reviewed update. Findings report nets and components the schematic has changed
since (`pending_net`, `pending_removal`) and a `pending_update` summary matching
`pcb.preview_update` when comparison is available, or `update_unavailable` otherwise.
It fails for a board with footprints but no accepted baseline. `dry_run: true`
returns the filename and findings without rendering the file text. If the full
reply exceeds the live editor's 16 MiB frame limit, save the project and use the
headless command for the full export.

`project.compare_netlist` takes a netlist file's text as `netlist` and compares
it with what the open project exports now, the project netlist or, for a board
file, that board's accepted netlist, without editing anything. `execute` returns
`comparison`: `matches`, `identical`, the counts on both sides, `differences`
such as a terminal on another net (named with its net in the design and the
file's net it is on), `notes` for renamed nets and other changes that leave connectivity
alone, and `net_changes`, the terminals each existing net gained or lost, including
those of added or removed parts. Terminals are matched by part and terminal, never by net name or
position; see [comparing a file with the design](../formats/netlist-format.md#comparing-a-file-with-the-design).
With `inputs` instead of `netlist`, compare 2 to 8 inputs, each `"open"` or
`{"netlist": text}`, against the first. No project need be open if all inputs
are netlist documents. `report: "full"` adds each net and the terminals on that
net, with a `same`, `differs` or `missing` status per input; a terminal that no
input lists on a net, such as one only in `unconnected`, has no terminal row. Pass `pin_map` with two inputs
(or `netlist`) to compare mirrored twin boards by declared `{reference, twin}`
pin pairs and exact net display name. See
[comparing several netlists](../formats/netlist-format.md#comparing-several-netlists)
and [mirrored boards with different pin numbers](../formats/netlist-format.md#mirrored-boards-with-different-pin-numbers).
`pcbcraft-cli compare` runs the same comparison on files and saved projects
without an editor.

`pcb.set_copper_locked` requires an explicit `board` UUID, `expected_revision`,
`locked` boolean and at least one of `tracks`/`vias` (unique UUID arrays). It locks
or unlocks the whole selection in one undo step, with no geometry or connectivity
change. `project.boards[].tracks[]` and `.vias[]` always report `locked`, including
false; the typed board snapshot exposes the same flag. Geometry, size and deletion
commands refuse the whole edit when they would modify existing locked copper,
including indirect footprint/segment transforms. No-op operations remain no-ops.
Copy/paste preserve locks on new identities; Cut of protected copper is refused.
On a board with relations, locking or unlocking tracks or vias is a metadata-only
edit and is never refused as `affected_short`.

`pcb.set_via_protection` requires an explicit `board` UUID, `expected_revision`,
`protection` (`open`, `tented_top`, `tented_bottom`, `tented`, `plugged`, `filled`,
`filled_capped` or `null`) and exactly one of `vias` (a unique UUID array) or
`board_default: true`. It sets the vias, or the board default, in one undo step;
`null` returns vias to the board default or removes the default. Locked vias accept
it. `project.boards[].vias[]` report `protection` and `effective_protection`, and
`project.boards[].via_protection.default` the default. See
[via protection](../pcb/via-protection.md).

`pcb.find_matching_objects` lists the tracks, arcs, vias or footprints that share chosen
properties with one `object`, without changing anything. See
[Select objects that match](../pcb/select-matching.md#from-an-agent).

`pcb.merge_tracks` takes an explicit `board`, `expected_revision` and `tracks` (unique
UUIDs) and merges the listed unlocked segments that share a layer and width and lie on
one line: a segment that lies wholly within another (a stacked duplicate, or a shorter
segment such as `[2,8]` inside `[0,10]`) is absorbed even beside a junction, via or pad,
and two segments join where they meet at an end that no third track end, via or pad
touches; a partial overlap such as `[0,10]` and `[5,15]` alone stays two tracks. The
lowest UUID survives with the merged ends and keeps its direction, even when it is the
shorter segment, and every other merged UUID is deleted and listed in `removed`; the
copper outline and connectivity are unchanged.
The result is `revision` plus `merge_tracks`: `before` and `after` track records,
`removed` and `reshaped` UUIDs, the `locked` segments left alone, `changed` and
`dry_run`. With `dry_run` true, or when nothing merges, revision and history stay
unchanged; otherwise the merge is one undo step. A report that would encode to more
than 15 MiB is refused with `cap_exceeded` before anything changes, dry run or not, so
the reply always fits the live editor's limit; merge fewer tracks at a time.
On a board with relations, an applied merge checks relation references the same way
as other board edits. Deleted duplicates count as removed copper: if a changed island
that holds a relation's footprint is shorted, the merge is refused with
`affected_short` and nothing changes. A merge has no relation review, so a remap or
lost reference would be refused with `remap_required` or `would_lose` and
`details.rows`.

`pcb.gloss_tracks` takes explicit `board`, `expected_revision` and `tracks` (unique
UUIDs). `scope` defaults to `selected`; `strength` is `off` (merge only), `weak`
(local shortcuts), or `strong` (longer shortcuts, the default). Shortcuts keep
45° postures and respect outline, copper clearance and hole-to-copper rules. The
result must also pass the full design check without a new finding, such as a parallel
run over its limit or a thermal pad left with too few spokes, even when another finding of the
same kind goes away; otherwise gloss is refused with the finding and makes no edits. A chain with a
physical attachment away from its retained ends is not shortened, even when
that attachment touches the middle of a segment. A shortcut is also not used if it would
touch a connected track, pad or via that does not touch an end of the chain, or if it would meet
a connected track away from the end that the track touches. Locked tracks, differential
pairs, length-matched nets or paths and chains with conflicting board-local nets
(`local_nets`) are excluded and reported in `skipped`;
an unresolvable matching-group path refuses with `unavailable` without edits.
Strong gloss revisits chains until a full sweep makes no changes, so repeating it
on the surviving selection is a no-op. Boards containing circular arc tracks or
teardrops are refused with `unavailable` without edits.

The result is `revision` plus `gloss_tracks`: `before` and `after` track records,
`removed`, `reshaped` and `locked` UUIDs, `skipped` exclusions (`reason` and
`tracks`), lengths in nm and corner counts before
and after, `scope`, `strength`, `changed` and `dry_run`. A dry run or a no-op
leaves revision and history unchanged; an applied gloss is one undo step. The
15 MiB report cap and the 8,192-entry clearance working overlay are independent.
The overlay counts hidden source and replacement legs plus temporary work for
the current chain; unchanged chains release their slots. If either limit is
exceeded, or strong gloss cannot establish a fixed point within its bounded
search, gloss returns `cap_exceeded` without edits. Gloss fewer tracks at once.

`pcb.retrace_tracks` takes an explicit `board`, `expected_revision`, and one of `tracks`
(straight track UUIDs), `target` (one scoped net), `targets` (a list of scoped nets) or
`all_routes: true`. Select 1–512 segments. Centerlines stay fixed. By default only exact
widening to the effective preferred width is proposed. `match_preferred: true` also permits
narrowing. Independently, `largest_fit: true` accepts partial widths up to the target;
it cannot authorize narrowing by itself. Pair and length-matched tracks are excluded.

Preview with `dry_run: true`. Review `retrace_tracks.segments` (track, layer, endpoints,
old, requested and achieved widths, narrowing flag, steps and stop). Copy the returned
`retrace_tracks.changes` map into `reviewed`, deleting any unwanted track keys. Repeat
the same request with `dry_run: false` and the preview revision as `expected_revision`.
Each selected entry must match the recomputed revision and widths. The command rechecks
the combination with excluded copper restored and refuses an unsafe subset rather than
adjusting it. An empty map commits nothing. Cancel by discarding the preview.

Both retracing and
stepped widening stop at footprint track restrictions and name the blocking area in
`stop.blocker` with `stop.reason: "rule_area"`.
With partial fits enabled, it reports the largest legal width and the blocker.
A track that no width suits keeps its original width and says why, and the others are
planned around it: `clearance`, `outline`, `rule_area` or `hole_to_copper` when the narrowest
allowed width is already blocked, `attachment` when the new width would lose a contact,
`pad_limit` when a joined land is narrower than the minimum, and `minimum_width` when the
preferred width is. With `largest_fit` it is listed in `narrowed` too.

The result must also pass the full design check without a new finding. A parallel run limit
reports `parallel_run` and a track of the other net. Exact retracing keeps the original width
when the target would break the limit. It rules out widths that fail even on their own
before testing the remaining changes together. If two targets fit separately but would
break the limit together, neither wins by selection order. With `largest_fit`, tracks that
share a limiting run start with the same growth allowance, up to their respective targets. An existing overlong
run (including a waived one) does not rule out growth elsewhere that neither lengthens it nor adds contributors.
A track whose new width causes another finding is limited alone, and the others are planned
again. Partial growth is checked against the resulting widths, including space freed by a
narrower neighbour. Without partial fits, or when narrowing causes the finding, the track
keeps its original width. Explicit
steps are undone one at a time. `stop` names the rule and what it is about: `zone_connectivity`
when refilled zones would join or cut pads and vias (the zone), `thermal_spokes` when a pad would
keep too few spokes (the pad), `solder_mask_bridge`, `hole_to_copper`, `zone_fill` or
`design_rule`. Findings are compared one by one: restoring a thermal spoke at one pad cannot
pay for losing one at another, nor may a different track enter an already bridged opening.
If a changed design report exceeds the 10,000 retained findings, retrace and gloss return
`cap_exceeded` rather than relying on totals alone. The request is refused when the board's
zones cannot be filled to begin with, or when a reviewed subset is unsafe on its own. Every selected
track is planned against the same state. Exact retrace retries dependent changes together:
a narrower track can free space for growth that keeps another junction connected. Tracks that
still wait are planned again beside the accepted widths until nothing more changes. When two
selected tracks would both grow into the same gap, `largest_fit` shares the available growth
and reports the limiting clearance.
A discrete widening step that would cause a clash is skipped for both tracks. Locked tracks
are unchanged. Boards containing circular arc tracks or teardrops are refused with `unavailable`
without edits. Optional `widen: {"steps_nm":{"<copper-layer-uuid>":[300000,400000]}}`
must be that object (a positional array is refused), names each layer once (spellings of one
UUID that differ only in case are refused), takes at most 16 distinct sizes per layer and
sorts each list if needed. Steps above the preferred width stop at clearance, outline, or a
joined pad/via width; each step is tried for all tracks at once, and a narrowed track does not
widen. The default `widen_scope: "segment"` keeps partial gains; `"whole_track"` rolls back a
failed step for its complete selected, unbranched endpoint-connected run. A locked segment
splits such a run, so the unlocked parts on each side widen as separate runs. A dry run returns
the same report without changing the revision; apply is one undo step prepared on the copper
worker. Reports exceeding 1 MiB are refused with `cap_exceeded` without edits. The report lists
per-track widths, steps and stop reasons, preferred-width narrowings, and skipped locked tracks.
This base does not supply a maximum-width rule, cleanup exemption flag, or same-net spacing rule.

`pcb.straighten_tracks` takes an explicit `board`, `expected_revision` and either
`tracks` (unique UUIDs) or `target` (a net class target, for every track of that net),
and removes detours and needless corners in one undo step. With `dry_run` true it only
reports. The result is `revision` plus `straighten_tracks`: `nets`, one entry per net
(nets that share a name are listed apart), with `name` and `before` and `after` objects of `length_nm`, `corners` and `segments`, the `removed`, `reshaped` and
`added` UUIDs, `after` track records, `skipped` tracks with a `reason`, `changed` and
`dry_run`. A dry run leaves `added` empty and gives new tracks no `id`. See
[Straighten tracks](../pcb/straighten-tracks.md).

`pcb.widen_necks` takes an optional `board`, `expected_revision`, and at most one of
`tracks` (unique UUIDs) or `target` (a net class target); without either, a preview
covers the whole board. With `dry_run` true it reports which straight segments
narrower than their net's preferred width can take that width. Applying requires
`tracks`, the reviewed sections, and refuses the whole edit with `invalid_params`
when any of them no longer widens. The result is `revision` plus `widen_necks`:
`sections` (each with `track`, `net`, `layer`, `start`, `end`, `length_nm`,
`width_nm`, `preferred_width_nm`, `widens` and `limit`), `widened`, `skipped`
tracks with a `reason`, `changed` and `dry_run`. See
[Widen necked tracks](../pcb/widen-necks.md).

`pcb.set_via_stitch_group` requires an explicit `board` UUID, `expected_revision`
and `vias` (unique UUIDs of existing vias), plus exactly one of `group` (a non-nil
UUID the caller chooses) or `clear: true`. It puts the vias into that stitch group,
or takes them out of any group, in one undo step; an unchanged request is a no-op.
`pcb.remove_stitch_group` takes `board`, `expected_revision` and `group`, and deletes
every via carrying that group in one undo step, leaving other vias, tracks and
footprints unchanged. A group no via carries is `not_found`. Locked vias refuse a
group change and a removal that would delete them. `project.boards[].vias[]` reports
`stitch_group` when a via has one. Copies and pastes leave the group behind, and
`pcb.cut` refuses a selection with a grouped via; use `pcb.move_items`. Both
commands return `unavailable` while the board stores teardrops.
Through live MCP the whole request travels in the editor's first 64 KiB frame,
which holds about 1,600 via UUIDs; a longer `vias` list fails with
`connection_failed` before the editor receives it, and no via changes. To group a
larger selection in one undo step, use headless MCP on the saved project;
splitting the list into several live requests makes each one its own undo step.

`pcb.fence_route` places one or two rows of shielding vias along a selected track chain
(`tracks`, ordered unique UUIDs of straight tracks and/or circular arcs) or an active
differential pair (`pair`, `positive_tracks`, `negative_tracks`) in one stitch group (`group`)
and one undo step. It takes `board`, `expected_revision`, `target` (active shielding net,
different from the fenced signal net(s)), `offset_nm` (centerline-to-via-center distance),
`pitch_nm` (spacing along each fence row, larger than the via diameter), plus optional `sides`
(`both`, `left`, or `right`; default `both`), `via_diameter_nm`, `via_drill_nm`, and `dry_run`.
Corners use exact radius-preserving circular fillets on the outside and analytical curve
trimming on the inside (supporting straight segments and circular arcs); differential pair
fences place rows strictly on the outward sides of the pair and verify every segment's
resolved net identity. Incremental design checking (with zone fill on zoned boards) drops any
site that would add a finding and reports it in `fence.skipped`, while keeping zone fill
consistent and never joining different nets. The result's `fence` object reports `sites`,
`occupied`, `placed`, `vias` (`at` in preview, `id` and `at` on apply), and `skipped` (`at`, `rule`).
`fence.net` is the shielding net UUID, or `null` if the target is an unregistered derived
anchor and the request only previews or places no vias. Preview checks the same document
size limit as apply. Applying the preview at the same revision uses the same coordinates.
Boards with teardrops or unfilled zones return `unavailable`.

`pcb.stitch_zones` takes `board`, `expected_revision`, `zones` (two or more zone
UUIDs of one active net on at least two copper layers), `pitch_nm` (larger than the
via diameter) and `group`, plus optional `via_diameter_nm` and `via_drill_nm`
(default: the board's preferred via) and `dry_run`. It scans a grid at that pitch over
the zones' common retained filled copper and keeps the sites whose whole via disk lies
inside every zone's filled copper. Each via is assigned the zones' net and the group.
Same-net stitched vias do not require copper clearance between each other; only
`pitch_nm > via_diameter_nm` is required so their disks stay apart. The board's design
check is run incrementally against both the baseline board and each surviving batch:
any via named in a finding is dropped and reported in `skipped`, and any new
board-level regression (such as disconnecting a zone or breaking a connection) is
isolated so placed vias never add a design-check finding. The result's `stitching`
object reports `sites`, `placed`, `occupied` (sites that already hold a via), the
placed `vias` (`at` in preview, `at` and `id` on apply) and `skipped` (`at`, `rule`).
Applying the preview at the same revision uses the same coordinates. One undo step; a request that
places nothing does not change the revision. Reusing a `group` UUID already present on the board
appends the new vias to that group while reporting only the newly placed vias, so a later
`pcb.remove_stitch_group` deletes earlier vias carrying that UUID as well; pass a fresh group UUID
for isolated group removal, or use Undo to revert only that placement step. When the board already has more design
findings than the check lists, or when any design check is incomplete (such as
unavailable zone fill, missing outline, unsupported geometry, unrouted connections,
silkscreen clearance, solder-mask slivers, parallel-run limits, decoupling ties, or
net-class conflicts or unsupported net classes), the request is refused as
`unavailable` and nothing changes. When copper pours are removed, stitching returns `unavailable` until pours
are refilled.

`pcb.add_tracks` also accepts optional `remove_loops`, `remove_vias` and `dry_run` booleans.
When `remove_loops` is true, routing a new path that closes a cycle with existing
copper on the same island removes the redundant old span (and redundant
internal vias when `remove_vias` is true or omitted, plus any authored teardrops
attached to removed copper) in the same undo step while keeping pad connectivity
and copper outside the cycle unchanged. When the new route starts or ends at an
interior point on an existing straight segment, that segment is split at the
contact point(s): only the redundant sub-span is removed and the surviving outer
tail(s) keep their layer, width and net with fresh UUIDs; a teardrop on a split
segment moves to the surviving tail that still ends at its via instead of being
removed. A ring that already had two old paths before the route keeps both and
is not listed as kept. Old paths wider than the new route are kept and listed in
`kept_narrower`. Locked copper and vias with an explicit net assignment
(including board-local net assignments) or a test-point mark protect the old
path and are listed in `kept_locked`. So is an old segment whose board-local
net assignment no pad, via or new copper on the same island also carries, so
the island never loses its only board-local net; a segment that is only split
keeps its assignment on the surviving tails and is not protected. So is old copper that touches
the outline of a copper pour (filled or not) whose net is the island's net or
cannot be confirmed to differ, whether it would be deleted whole or only split: the pour may
join that copper to pads the route does not reach, such as a remote pad on the pour's layer.
When `remove_vias` is false, a chain that would require deleting an internal
old via is kept. If the chain contains no locked or protected copper, the
report lists those via IDs in `kept_vias` and, if the chain is wider than the
new route, its track IDs in `kept_narrower`. Locked or protected copper takes
precedence: only those IDs are listed in `kept_locked`, and the chain adds
nothing to `kept_narrower` or `kept_vias`. If
removing the planned paths would disconnect any surviving pad, via or
segment (for example an old spur that touched only a removed end cap), if a
materialized split tail would touch copper outside the island (including a
split tail already accepted on an earlier island), or if that split-tail
external-copper check reaches its narrow-phase pair cap, the island keeps all
its old copper and still lists the reasons above (without returning
`cap_exceeded`). If the island's splits would exceed the 65,536-track board
limit after accounting for whole tracks removed on that island, the new route
stays but none of that island's tracks or vias are removed. The external check
conservatively includes earlier islands' original copper as well as accepted
tails. If a materialized split tail newly violates a footprint rule area,
the entire route is refused in preview and on apply, even when the routed
legs miss the area.
An exact subsegment can keep an existing violation but cannot lose a pad-net
exception where it still overlaps the area. If rounding the cut to whole
nanometres moves the tail off the original segment, the entire tail is
checked like a new track on its layer and net.
Overly dense contact clusters that exceed the loop-removal
contact or expansion bound are refused with `cap_exceeded` without mutating the
board.
When `remove_loops` is true without `dry_run`, the response is `revision`,
`loop_removal` (`board`, `added_tracks`, `added_vias`, `removed_tracks`, `removed_arcs`,
`removed_vias`, `removed_teardrops`, `split_tracks`, `kept_narrower`,
`kept_locked`, `kept_vias`, `changed`, `dry_run`), and the created-copper ID
fields (`track_ids`, `via_ids`, `replacement_track_ids`). A dry run returns
`revision` and `loop_removal` without changing revision or history. It omits
`track_ids`, `via_ids`, `replacement_track_ids`, and `arc_ids`. If you supply
`corner_radius_nm`, the preview also returns `reduced_corners`. Loop removal
follows the realized route, including its rounded corners.
Previewing loop removals requires both
`dry_run: true` and `remove_loops: true` (`dry_run: true` alone skips loop
removal and reports added copper plus any teardrops dropped by regeneration). `removed_tracks` includes the original UUID
of any split old track, while `split_tracks` lists `{original, kept_tracks}` for
each split track and `added_tracks` / `added_vias` list only the newly routed
copper. Newly allocated IDs in a preview are provisional. Use the applied
response for the actual `kept_tracks` IDs. `remove_loops` and `dry_run` also
work alongside `replacements` and `via_moves` (including empty arrays):
displaced neighbor tracks and moved vias are excluded from old-loop removal
and from `added_tracks` / `added_vias`.
When `replacements` is present (even empty) or `via_moves` is nonempty,
compound clearance checks run before cleanup. If rounding any surviving tail
endpoint moves it off the original segment, the island keeps all its old copper
so the split cannot reduce clearance to other copper or the board edge. The
route and displacements still apply. Exact subsegments remain eligible.
Circular tracks participate in cleanup but can only be removed whole;
`removed_arcs` lists their UUIDs.
New arcs are protected and included in `loop_removal.added_tracks`.

`pcb.reshape_tracks` also accepts `remove_loops` and `remove_vias` for cleanup
in the same edit. Shaping an existing ring preserves the opposite branch.
With `remove_loops: true`, the revision and cleanup report replace the requested
project inspection in both live and headless replies. To read the resulting board,
inspect it separately and match the returned revision. A free Highlight drag with
`allow_copper_collisions: true` can change connectivity: the reshape still applies,
but the report includes `"cleanup_skipped": "allow_copper_collisions"` instead of
running cleanup.
The editor's last-route shortcut is not a standalone automation command.

`pcb.replace_track_path` replaces one connected run of track segments with a new
path between the same two ends in one undo step, so a straight run can become a
meander, or a run can be rerouted, without leaving the net open between a delete and
an add. It takes optional `board`, the required `expected_revision`, `tracks` (unique UUIDs of
one run, in any order), 2–256 ordered `points`, and optional `layer`, `width_nm` and
`dry_run`. The run must lie on one copper layer, consecutive segments must share an
exact end point, and it must not branch or close into a loop. The first and last
`points` must be the run's two free ends exactly, in either order; there is no
tolerance, since `pcb.add_tracks` joins its own segments at shared vertices. `layer`
and `width_nm` default to the run's own; a run of mixed widths needs `width_nm`. The
candidate removes the run first and then checks the new path as `pcb.add_tracks`
does: copper that would join two different nets, or enter a footprint rule area that
forbids tracks on that layer, is refused, and so is a locked segment in the run. Each
refusal names the problem and leaves the board, revision and history unchanged. On a
board with arc tracks the new path is checked against the arcs too. The
new path must also keep every contact the run had: each pad, other track or via
that the run's copper touches must still touch the new path, on its layer and at
its width, by the same contact test the connectivity uses. A narrower `width_nm` or
another `layer` that would drop such a contact, leaving an airwire, is refused and the
contact is named. A touched plated pad counts on whichever of its layers the new path
uses, so a path moved to the back may keep the contact through the pad's back land. A
board-authored net assignment (such as on imported routing) shared by every segment of
the run is carried to the new segments; a run whose segments carry different
assignments, or only some of which carry one, is refused. Zone fills are not checked here; refill and run the design check. The result is `revision` plus `replace_track_path`:
`removed` (the run in chain order), `added` (the new track UUIDs in path order),
`segments`, `layer`, `width_nm` and `dry_run`. With `dry_run` true the same checks
run, including the transaction checks an applied edit passes, `added` is empty and
nothing changes. The reply is the same with
`inspect: false`, and an open editor prepares it off the editor thread like the other
track edits.

`pcb.add_via` places one standalone via from `at`, with optional `via_diameter_nm`,
`via_drill_nm` and [`span`](#blind-and-buried-vias), in one undo step, refusing a second via at the same position, a pad
that would join two nets, or a via inside a footprint rule area that forbids vias. Its result adds the new via's UUID as `via_id`. `pcb.move_tracks` moves `tracks` and/or `vias` by `dx_nm` and
`dy_nm`, keeping sizes and layers. It moves only the addressed copper, so a track ending on a moved
via is left behind; use `pcb.move_items` with `preserve_contacts: true` to keep it attached, as the
editor's via drag, M move and arrow nudge do. Such a move of tracks and vias only runs as a
prepared copper edit, like `pcb.move_tracks`, so an open editor validates it on the background
copper worker; a `pcb.move_items` with footprints, graphics, zones or arcs, or without
`preserve_contacts`, runs directly. `pcb.reshape_tracks` sets new `start` and `end` points for each listed `track` at once,
keeping layers and widths; a collapsed segment is refused. `pcb.set_track_width` gives
`tracks` one `width_nm`,
`pcb.set_via_size` gives `vias` one `via_diameter_nm` and `via_drill_nm`, and
`pcb.set_via_span` gives them one [`span`](#blind-and-buried-vias). Each is one
undo step, checks shorts for the copper it changes, and is not an edit when nothing
changes. To change one property on a list of tracks and vias, use
[`pcb.set_property`](#set-one-property-on-many-objects). Deleting takes `tracks` and/or `vias`, unique UUIDs from `project.boards[].tracks`
and `.vias`; at least one item is required, and deleting a via keeps its tracks. A route is refused whole when a point is out of range,
neighbors repeat, the layer is not copper in the board setup, or its copper would
join pads on two different nets (the error names both, and its `details` locate the
join: the route segment or via vertex, the copper it touches and, where they can be
found, the layer and a contact point; `details` stays empty when the join cannot be
traced to one touch or lies in a very large copper island; see
[the error codes](command-api.md#error-codes)). A route is also refused when a
new track or via enters a footprint rule area that forbids it on that layer; the error
names the area and its footprint, such as `(owner footprint-27)`. An area can
[allow the nets of some pads](../libraries/footprint-schema-v14.md#allow-the-nets-of-some-pads). Only copper the new route
touches is checked, so a short left by an earlier edit does not block unrelated routes.
Copper connects where it overlaps on a shared layer, a via joins the copper it overlaps
on every layer, and the board ratsnest drops airwires between terminals already joined
by tracks. Routing does not check clearance; use `pcb.check_design` for that.

`pcb.plan_route` plans a route without editing: `from`, `to` and a copper `layer`, with
optional `width_nm`, `posture` (`diagonal` or `orthogonal`), `flipped`, `previous`,
`trace`, `budget` and `expected_revision`. A `trace` of recorded pointer samples plans in
[trace mode](../pcb/route-planning.md#trace-mode): the generated 45° mitred guide stays
within one track width of the samples, while obstacle walkaround detours can leave that band
before rejoining the guide. `execute` returns `route_plan` with the resolved
width, `points`, an `outcome` (`reached`, `blocked` with `last_legal`, `incomplete`,
`canceled` or `stale`), any `blocker` and the `probes` charged, also with
`inspect: false`. The points go round existing copper with the effective width,
pair clearances and board-edge clearance. Check that there are at least two points
before passing them to `pcb.add_tracks` with the same `layer` and `width_nm`;
`from` equal to `to` produces a one-point `reached` plan with nothing to add.
For track-only shove use `mode: "shove"`. Use `"shove_vias"` to move through
vias and their attached track ends. Submit the reached plan's `replacements`
and `via_moves` together with the route and its captured revision. For a
connected drag, `pcb.reshape_tracks` accepts the same shove modes and computes
the displacements during preparation. A shove drag accepts up to 256 directly
dragged segments. With pours enabled, a via touching a pour of its own net stays fixed.
Connected drags can shove eligible tracks and vias on the same board. See the
[route planning and drag contract](../pcb/route-planning.md#through-vias-and-connected-segment-drags).

Live `view.set_layer` uses the same Layers handler for `active` and `visible` changes on an addressed view; those
presentation changes do not alter project revision or undo.
`view.set_board_flipped` takes `view` and `flipped` and shows that board view from below
or above through the same handler as **Design → Flip view**, keeping the centered point
and zoom; `inspect_editor` reports `board.flipped` per view. It changes no project data.
`view.set_layer_visibility` takes `view` and `mode` (`all` or `active`) through the
same handler as Show all / Isolate active. Isolation reveals the active layer,
hides the others and cancels unfinished drawing in that view.
`view.set_dim_inactive_layers` takes `view` and `dim` and uses the same handler as
**Layers → Dim inactive layers**. It fades copper off the active layer in that view
only, without changing project revision or undo; `inspect_editor` reports the choice in `board.dim_inactive_layers`.
`view.set_force_vectors` takes `view` and `visible` and uses the same handler as
**Layers → Force vectors**. It draws or hides the [force vectors](../pcb/board-ratsnest.md#force-vectors)
in that view only, without changing project revision or undo, and is refused on a board without
accepted connectivity; `inspect_editor` reports the choice in `board.force_vectors_visible`.
`view.apply_preset` takes `view` and `preset`, a built-in or saved
[view preset](../pcb/view-presets.md)'s name in any letter case, and uses the same handler as
**Layers → View presets**. `view.save_preset` takes `view`, `name` and optional `replace`,
`view.rename_preset` takes `preset` and `name`, and `view.delete_preset` takes `preset`.
Presets are the person's settings, so these change no project data, revision or undo;
`inspect_editor` lists the names in `view_presets.built_in` and `view_presets.saved`.
`view.set_relation_visibility` takes `view` and `dimensions`, `relations` or both, and
uses the same handler as **View → Display → Show dimensions / Show relations**. It shows
or hides the board's [placement dimensions](../pcb/placement-dimensions.md#on-the-canvas)
in that view only, without changing project revision or undo; `inspect_editor` reports
`board.dimensions_visible` and `board.relations_visible`.
`view.set_test_point_visibility` takes `view` and `visible` and uses the same handler as
**View → Display → Show test points**. It shows or hides the rings round
[marked test points](../pcb/test-points.md#see-the-marked-points) in that view only;
`inspect_editor` reports `board.test_points_visible`.
`view.set_layer_color` takes `view`, `layer` (a layer UUID) and `color`
(`#RRGGBB`, or null to reset). It uses the swatch form's handler and shares the
personal board/layer palette across all views. `inspect_editor` reports effective
`board.layer_colors` per view, including whether each value is overridden.
The earlier `board.copper_colors` subset remains for compatibility.
`view.set_net_color` takes `view`, an active persistent `net` UUID and `color`
(`#RRGGBB`, or null to use the layer palette). The shared personal color applies
across layers. `view.set_net_colors_visibility` switches the addressed view
between net and layer colors. `inspect_editor` exposes the saved overrides in
`board.net_colors` and the display setting in `board.net_colors_visible`.
Effective net and layer color changes enter the live editor’s Undo and Redo
sequence. They persist locally and leave the project revision and files
unchanged. Physical pad inspection also exposes `pins[].copper_layers`: `resolved` includes the
binding and stack-ordered layer UUIDs; `unconfigured` retains the explicit library
binding without invented layers. Marker-only pins omit physical membership.
`view.navigate_layer` takes `view` and `direction` (`next`, `previous`, `front`,
`back`) through the keyboard's handler. Next/previous wrap in picker order across
technical and hidden layers; front/back resolve physical copper side metadata.
It preserves visibility, project revision and undo, and rejects unknown views or
unavailable copper sides before changing anything.

To start the MCP server from the repository root, run
`cargo run --locked -p pcbcraft-cli -- mcp`. To connect an MCP client, point it
at `pcbcraft-cli mcp`. Pass
`--project path/to/project.json` (or a folder or `.pc`) after `mcp` to start with a saved snapshot.
Pass `--library path/to/library` to load a native library folder beside the
bundled libraries, and repeat it for each folder; see
[library folders](#load-library-folders).
Set `PCBCRAFT_MCP_TIMING=<file>` to record opt-in per-phase call timing as JSON
Lines, and run `pcbcraft-cli timing-summary <file>` to print the per-run
summary ([per-phase call timing](../mcp.md#per-phase-call-timing)). The
headless session is separate from the app window. Send `inspect: false` with
`execute` to omit inspection and return the revision for ordinary edits.
Commands that return their own data, such as exports, clipboard queries, library
search and source lists, template and parameter queries and
[schematic annotation preview](../schematic/annotation.md), retain that data.
Board relation commands also retain their own replies, including query data,
the preview token and disclosure, and the clipboard from a checked Cut only
after successful `pcb.apply_relation_preview`. Suppressing inspection does not
change command permissions or approval requirements.
`schematic.set_symbol_fields` with `dry_run: true` still returns the full
preview, including the changed native documents. Use `annotate.preview` as the
read-only dry run, then `annotate.apply` with its separate session-local token
(not the numeric revision) to commit the reviewed renames. Use `inspect_project` to read
the project, or `cross_probe` to look up a linked terminal or pad. The additive
read-only `resolve_counterparts` tool returns complete pin/pad sets and explicit
unavailable states at a captured revision; see [pin/pad correspondence](../formats/pin-pad-correspondence.md)
for qualified addresses and the versioned response. `cross_probe` retains its
singular compatibility response.

### Load library folders

A headless session starts with the bundled libraries and does not read the
libraries added in the desktop app. Name each native library folder it needs:

```sh
pcbcraft-cli mcp --project path/to/project.pc --library path/to/my-library
```

The folder's items can be searched and placed like those from
`library.load_source`, and `library.list_sources` lists it as `native-1`,
`native-2` and so on, in the order given. Unlike `library.load_source`, which
takes document text, the folder also supplies the 3D model files in its
`models/assets/`, which [`pcb.export_step`](#board-assembly-step) and embedding
need. The option works with `--read-only`, and never writes to the folder. It
cannot be combined with `--connect`, `--connection-file` or `--recovery`: an open
editor uses its own libraries.

A folder that is missing, is not a library or conflicts with another named folder
or a bundled library stops startup with status 1 and the reason on stderr. An item file
that cannot be read is a warning on stderr and a problem in `library.list_sources`.
Library documents are read once at startup; restart the session after changing them.

### Set one property on many objects

`pcb.set_property` sets one `property` to one `value` on every track and via in `ids`,
in one undo step. `ids` lists 1 to 65536 unique UUIDs from
`project.boards[].tracks` and `.vias`.

| `property` | Applies to | `value` |
| --- | --- | --- |
| `width_nm` | Straight tracks | Integer nanometers |
| `diameter_nm` | Vias; the drill stays as it is | Integer nanometers |
| `drill_nm` | Vias; the diameter stays as it is | Integer nanometers |
| `locked` | Straight tracks and vias | `true` or `false` |

```json
{"command": "pcb.set_property", "params": {"ids": ["<track>", "<track>"],
  "property": "width_nm", "value": 400000, "max_objects": 2, "dry_run": true, "expected_revision": 12}}
```

Use `max_objects` (optional, integer 0 to 65536) to limit the **whole selection**,
not just the objects that would change. Omitting it leaves the 65536-ID limit.
Once the IDs and their properties are resolved, exceeding the limit refuses the
edit before resizing or locking anything. For example, a limit of 1 on the two
tracks above returns `cap_exceeded` with these `details`:

```json
{"matched": 2, "changed": 0, "already_ok": 0, "refused": 2, "max_objects": 1}
```

On success, preview and apply return `revision`, `set_property` and `property_edit`,
even with `inspect: false`. `set_property` contains `board`, `property`, `dry_run`
and `changes`, with the `id`, `old` and `new` value of each object that changes.
`property_edit` counts the objects selected (`matched`), those that would change
or did change (`changed`), those already at the value (`already_ok`), and
`refused` (zero). If one track already has that width, the counts are 2, 1, 1
and 0. Repeat the edit at the new revision and `changed` is zero, with no new
revision or undo step.

The edit is refused whole, with nothing changed, if an ID is unknown or repeated, an
object does not have the property, a via's drill would not be smaller than its diameter,
resized copper would join two different nets, or a resized object is locked. With
`dry_run` true the same checks run and nothing changes. Circular arc tracks are not
accepted. On boards with active teardrops, the browser can change `locked` without
regenerating copper, but cannot change widths, diameters or drills. An open editor
prepares the edit off the editor thread, and headless [ordered batches](#ordered-batches)
accept it as a step.

### Blind and buried vias

A via goes through the whole board unless it has a `span`: the UUIDs of the first and last copper
layer it runs between, in either order.

```json
{"at": {"x_nm": 10000000, "y_nm": 5000000}, "span": {"start": "<front copper>", "end": "<inner copper>"}}
```

`pcb.add_via` and `pcb.add_via_array` take it as an option, and `pcb.set_via_span` changes
existing vias; `"span": null` makes them go through again. Two different copper layers of the
board are needed. A span between the outer layers is the same as no span and is stored as none.

Such a via has copper only on the layers it reaches. Tracks, pads, zones and other vias connect to
it there, and only there are its clearance, zone fill and rule areas checked. Its hole keeps its
distance to the holes that share a layer with it. Board Setup refuses to remove a layer that a via starts or
ends on. If removing layers leaves the via's two ends as the outer layers, it goes through the
whole board from then on, also when layers are added again later. Undo brings the span back. [Checking a fabrication profile](../manufacturing/fabrication-profile-check.md) compares
the spans with the ones the fabricator offers; without a profile any two layers are accepted.

Until they support these vias, the following are refused on a board that has one, with the via
named: IPC-2581 export, Specctra export, DXF export of holes,
copying the via or a block's layout, and guided, pair and group routing and length tuning. Fan-out
and signal escape work on such a board: they add through vias, keep clearance to a blind or
buried via's copper on its own layers, and measure hole-to-copper spacing to its hole only on the
layers the hole passes. Fabrication files write each pair of layers such vias join to its own
[plated drill file](../manufacturing/drill-files.md#blind-and-buried-vias), and the fabrication drawing lists them
under those files' tools. The 2D board view draws such a via
like any other. The 3D view shows its copper on the layers it reaches, and its hole with a
copper-coloured wall from its first to its last layer. The exported board model drills the same hole
in the substrate but has no separate plating body. A blind hole opens one face, a buried one is
closed inside the board. Inner layers lie at the middle of their copper by the
stackup's thicknesses, scaled to the finished thickness, or evenly spaced while a thickness is unknown.

### Board views in `inspect_project`

`project.boards[]` is the canonical, board-addressed view: each entry carries its
`id`, layers, drawings, zones, tracks, vias, rules and other board-local objects
([board identity](../design/multiboard-and-sheet-instances.md)). `project.board` is
the compatibility view for existing clients. It keeps the sole board's placed
footprints, assignments, board netlist, setup, footprint definitions and update
baseline. Both views take footprint records from the same inspection, so they never
disagree.

The optional `board_view` argument chooses where placed footprints appear:

- `compatibility` (the default): under `project.board.footprints` only; the reply is
  unchanged from earlier releases.
- `boards`: under each `project.boards[].footprints`, and `project.board` omits its
  copy. Use this for a coherent board view without fetching footprints twice.
- `both`: in both places, for clients migrating between views. This doubles the
  footprint data in the reply.

An unknown `board_view` is refused with `invalid_params`. Every other field is the
same for each choice. For a bounded subset of footprints, pads and copper in an area,
use `pcb.inspect_region`.

The optional `effective_fields: true` adds each schematic symbol's drawn fields
(sheet position, rotation and justification, including fields at the library
default); see [schematic symbol fields](../mcp.md). It is off by default, so the
default reply and its cost stay unchanged.

Board outline geometry is not a footprint field. The board's edge is built from the
Board Outline paths in `project.boards[].drawings` and `project.boards[].footprint_outline`.
A path need not be closed: open paths from both lists join into closed contours, so three
drawn sides and a footprint-owned fourth form one edge. `footprint_outline` lists the Board
Outline paths a footprint owns, such as a connector's cut-out or board-edge segment,
projected into board coordinates at the current placement. `project.board.outline` is
the superseded rectangle record kept for read compatibility and is `null` on boards
drawn with layer drawings. Footprint entries report pads, holes, slots and reference
appearance, not an outline.

### Save a headless session

An editable headless session started with `pcbcraft-cli mcp --project P` can
write its result back to `P` with `file.save`, which takes no parameters:

```json
{"command":"file.save","params":{}}
```

It runs the desktop editor's File › Save through the same storage code, and
returns when the write is done. Documents the session did not change keep their
exact bytes, so saving an unedited project changes nothing and moving one part
changes only that part's lines. Upgrades applied on opening, such as paper for a
sheet without any, are written only with a later edit to that document. A
project saved in an older format is rewritten in the current one by its first
save, as the desktop editor's Save does. The reply gives the written `path`, its `format`
(`folder` or `archive`; Save keeps the opened form) and the session `revision`;
the revision and Undo history are unchanged. A second `file.save` after more
edits writes against what the first one saved.

The session records the project's documents (or archive bytes) when it opens it.
If the project changed on disk since then, or since this session last saved it,
for example because the desktop editor saved it, `file.save` returns `unavailable`
and leaves the files as they were, apart from completing an earlier failed save's
recovery journal (see below); use `file.save_as` to keep the session's
edits elsewhere. The session does not hold the project's save lock while it runs:
it takes the lock only while opening and while each save checks the files and
publishes them, and fails at once rather than waiting when another writer holds
it, even for a save with nothing to write. After `project.new` replaces the opened
project, `file.save` returns `unavailable` instead of writing the new project over
the opened one; use `file.save_as`. A session started without `--project` has no
saved location, so `file.save` returns `unavailable`. `file.save_as` also returns `unavailable` until the session
has a project, for example after `project.new`.

If an in-place folder save fails after publishing its recovery journal,
`file.save` returns `unavailable`. The next `file.save` in the same session
recovers any active journal under the save lock and accepts the exact documents
that write committed, including when it had already completed. It then writes
any newer edits. A folder whose documents match neither the earlier baseline nor
that committed write is refused. Recovery runs before this check, so a refused
retry may still have completed the failed save's journal. A refused save may
also leave recovery partly completed, with some files already written and the
journal still active; a later open or save completes it. The check compares only
the current documents, so a change another program made and then undid is not
detected.

#### Save a headless copy

An editable headless session started by `pcbcraft-cli mcp` can also keep its result
as a new project with `file.save_as`, using the live command's `path` and `format`
parameters:

```json
{"command":"file.save_as","params":{"path":"/absolute/path/board-copy","format":"archive"}}
```

`path` must be absolute. `format` is `folder` for a new project folder or
`archive` for a `.pc` file; an archive name without `.pc` gains it. The session's
current snapshot is written through the same storage path as
`pcbcraft-cli import-kicad`, so opening the copy and saving it unchanged rewrites
nothing. The reply gives the written `path`, its `format` and the session
`revision` that was written; the session, its revision and Undo history are
unchanged. An existing file or folder, a destination inside the project folder
the session opened (including one under folders that don't exist yet), or a
missing or relative path returns `invalid_params` and writes nothing. Other write
failures, such as a missing parent folder elsewhere, return `unavailable`. The
opened project is never written, and `file.save` keeps writing to the opened
project, not to the copy.

#### Restore a version from Git

When the project `P` is in a Git repository, an editable headless session started with
`--project P` can list the commits that changed it and return to one of them:

```json
{"command":"file.versions","params":{"limit":20}}
{"command":"file.restore_version","params":{"commit":"<commit>","expected_revision":7}}
```

`file.versions` lists the checked-out branch, newest first, with the full `commit` ID,
`date`, `author`, `message` (its first line) and `tags` of each commit. `limit` is 50 unless
given and at most 1000; `truncated` says that older commits were left out. Commits that only
changed other files are not listed, including files of your own in the project's folders, such
as a `variants/README.md`. Commits of merged branches are listed even when the merge kept the
other side's project; a merge is listed when it changed the project against its first parent.
Listing needs Git 2.31 or later.

`file.restore_version` replaces the session's project, edits that are not saved included,
with its content in that commit. This is one edit, which `edit.undo` takes back, and no file
changes until `file.save`. Where the project is stored does not change, and later objects get
new numbers even if the version had fewer. The reply has the `commit`, the `revision` and
`changed`, which is false when the content was already the same.

Both commands use the installed `git` to read the local repository. They create no commit, change
no branch or index, and use no network. Git that is not installed, a project outside a
repository, a branch or commit that cannot be read, an ID that is not a commit of the
checked-out branch's history and a commit without the project return `unavailable`. A new
branch without commits lists none. A Git command that runs longer than 60 seconds, for example
on a disk that stopped answering, is killed and returns `unavailable`. A Git process caught in
a disk read that the system cannot interrupt ends only when that read returns, so the session
can wait longer in that case. A commit that holds a different
project in the same place returns `invalid_params`.

#### Restore a version from local history

When a desktop Save replaces a project, it tries to keep the previous version on this computer,
with or without Git. See [when history can be skipped and how long versions are kept](../formats/native-project-storage.md#local-history-of-saved-versions).
An editable headless session started with `--project P` can list those versions of `P` and write
one of them as a separate project:

```json
{"command":"file.local_versions","params":{}}
{"command":"file.restore_local_version","params":{"id":"<id>","destination":"/absolute/path/earlier-board"}}
```

`file.local_versions` returns `versions`, newest first. Each has its `id`, `saved_until` (Unix
milliseconds when a later save replaced it) and stored `format`, `folder` or `archive`. These are
the versions and IDs that `pcbcraft-cli project.list_history` lists; the list is empty when none
are kept. `file.versions` lists Git commits instead. Only desktop saves add versions: `file.save`
in a headless session does not.

`file.restore_local_version` works like the [live command](../mcp.md) and returns when the copy is
written. `destination` must be absolute and unused. An archive version is written as the original
`.pc` bytes and a folder version as a project folder. Set `as_folder` to `true` to export an archive
version as a portable project folder instead; it is `false` by default. The reply gives the `id`,
the written `path` and `format`, and the session `revision`. The session's project, its revision,
its Undo history and its saved files do not change; open the copy in another session to use it.

A destination that exists, is relative, or is inside a project folder or the history store returns
`invalid_params`, as does an `id` that is not 64 lowercase hexadecimal digits. An unknown or expired
version, a store that is busy with another save or restore (try again), a missing parent folder, a
session started without a project file and a session whose project was replaced by `project.new`
return `unavailable`. These refusals write nothing.

#### Compare with an earlier copy

To see what changed on the board since an earlier version, compare it with
another saved copy of the project:

```json
{"command":"file.compare_board","params":{"path":"/absolute/path/earlier-copy"}}
```

The copy is only read. The session's unsaved edits are part of the comparison,
which lists added, removed and changed objects with their old and new values
([what is compared](../pcb/board-object-diff.md)). `limit` takes 0 to 256 changes, 256 by
default, and `counts` is complete either way. Pass `"electrical": true` to also
include an `electrical` section with routed length and connectivity changes per
matched net (off by default, so omitting it or passing `false` leaves the reply
unchanged). A copy that cannot be opened returns `unavailable`; a project
without this board returns `invalid_params`. When `electrical` is `true`, boards
with arc tracks, via teardrops, unsupported post-machining or unresolved pad
geometry also return `unavailable`.

To compare the open board's **accepted schematic baseline** with the schematic
and embedded footprints in a saved copy of this project, use:

```json
{"command":"file.compare_design","params":{"path":"/absolute/path/selected.pc"}}
```

`path` names a folder or archive. Both comparisons take an optional `board` ID
and read without locking, recovering or changing the copy. `file.compare_design`
returns `path`, session `revision` and a [design report](../pcb/board-object-diff.md#accepted-design)
under `comparison`, with fixed row limits instead of a `limit` parameter.
`source` defaults to `saved`. A missing board baseline, unrelated project or conflicting
board returns `unavailable`. Without a shared accepted record, matches are uncertain
or unresolved. Inspect `limitations` even when the change counts are zero.

For **outstanding changes** in the open project instead, omit `path`:

```json
{"command":"file.compare_design","params":{"source":"outstanding"}}
```

`comparison.changes` contains the same component, net and blocker rows as
`pcb.preview_update`, with up to 64 component details under `comparison.details`.
No plan is created or applied. An empty board without a baseline starts from empty
input with a notice; a populated board without one returns `unavailable`.
Neither source measures copper connectivity or routed lengths.

#### Import a KiCad project

An editable session can import KiCad files from disk with `file.import_kicad`, using
the live command's `path` and `board` parameters. The session then holds the imported
project, so the next request can inspect it, check it or edit it. It works with or
without `--project`:

```sh
pcbcraft-cli mcp
```

```json
{"command":"file.import_kicad","params":{"path":"/absolute/path/Amplifier.kicad_pro"}}
{"command":"file.import_kicad","params":{"path":"/absolute/path/Amplifier.kicad_sch"}}
{"command":"file.import_kicad","params":{"path":"/absolute/path/Amplifier.kicad_sch","board":"/absolute/path/layout/Routed.kicad_pcb"}}
{"command":"file.import_kicad","params":{"path":"/absolute/path/Amplifier.kicad_pcb"}}
```

| Input | What is read |
| --- | --- |
| `.kicad_pro` | The project settings, the same-name `.kicad_sch` with its child sheets and, when it exists, the same-name `.kicad_pcb` |
| Root `.kicad_sch` | The schematic and its child sheets |
| Standalone `.kicad_pcb` | The board alone, without a schematic |
| Any other name | The file as a root schematic, with its child sheets |

`path` and `board` must be absolute. `board` pairs a project file or a root schematic
with a `.kicad_pcb` of any name in any folder; a standalone board takes no `board`.

Before a file is read, the session checks only the form of the parameters: `path` is
present, `path` and a given `board` are absolute and at most 4096 characters, and no
other parameter is sent. It does not check a file's name or type first. The suffix of
`path` selects how the file is read, in any letter case: `.kicad_pro` as project
settings, `.kicad_pcb` as a standalone board and every other name, with or without a
suffix, as a root schematic. `board` is read as a board whatever its name.

Each reader then checks the content only as far as it needs it, after the file was
read. A schematic or a board that does not parse as one returns `invalid_params`, and
a board that is not UTF-8 text returns `unavailable`. Project settings need only be a
JSON object: other JSON returns `invalid_params`, but a `.kicad_pro` that holds an
unrelated JSON object is accepted, and the import goes on with the same-name
schematic and the settings the object does not give left at their defaults. So a mistyped
path can make the session read another file the process may read, up to the size
limit of the kind it is read as.

The conversion, its limits and its refusals are the ones of the
[KiCad import](../schematic/kicad-import.md) on the desktop and in
`pcbcraft-cli import-kicad`, and the session holds the same project those write.
The reply is complete when the call returns, also with `inspect: false`:

```json
{"revision":31,"report":[{"what":"other board drawings left out","count":1}]}
```

`report` lists what the import left out or changed, as
`project.import_kicad_schematic` does: the `[{what, count}]` shape is stable and the
descriptions may be reworded. A project file without a same-name board imports the
schematic and reports `matching KiCad board file not found`.

The import is one edit, so `edit.undo` returns to the project that was open. The
session's saved location does not change: write the imported project with
`file.save_as`. `file.save` refuses after an import, also when the import gives
the same document the session opened, so it never writes over the opened
project; after `edit.undo` back to that project it works again. Model files are linked, not embedded, as `import-kicad` does
without `--models`.

Importing the same files again replaces the project with the same document: the
object IDs the session reserved in between stay reserved, so a later save never
gives a retired ID to a new object.

The session finishes an import it has started, also when the client stops waiting
for the reply. If no reply arrives, read `revision` and `project` with
`inspect_project` before sending the import again: a second import is a second
edit and a second Undo step.

The session reads every file with the permissions of the `pcbcraft-cli` process.
It reads the inputs in the table above and, for a board, the 3D model files its
footprints name: files beside the board, and stock models through the KiCad
preferences and `*_3DMODEL_DIR` environment variables of that process, as
[STEP models](../schematic/kicad-import.md#step-models) describes. A linked model
adds its SHA-256 and size to the project, not its bytes. Child sheets must be
regular files inside the root schematic's folder. On Linux and macOS a sheet or a folder that is replaced by a
link while the import runs is refused, not read from outside that folder. Nothing
is written or locked. The import fails as a whole, and
the open project, its revision and its Undo history stay as they were, when:

- `path` is missing, `path` or a given `board` is relative or longer than 4096
  characters, or another parameter is sent: `invalid_params`. `board` is optional.
- The input or the same-name schematic of a project file is missing, or a project
  file or a board may not be read or is not a regular file, such as a folder or a
  pipe: `unavailable`, with the file and the reason. A pipe is refused without
  being read, so it cannot hold up the session.
- The importer refuses the design, a schematic or child sheet may not be read, a
  child sheet is missing or lies outside the root schematic's folder, or the
  project settings are not a JSON object: `invalid_params`, with every reason the
  importer found.
- Project settings are over 4 MiB, a sheet is over 8 MiB, or another schematic or
  conversion limit is exceeded: `cap_exceeded`.
- The board is over a limit of the board reader, such as an ASCII `.kicad_pcb` over
  96 MiB (`the board is larger than 96 MiB`) or one with more footprints, pads or zone
  records than it reads: `invalid_params`, not `cap_exceeded`, with the limit in the
  message. Do not tell a board size limit from a refused board by the code.

Every other `file.` command still returns `needs_live_editor`. `list_commands`,
`describe_command` and `describe_commands` list `file.save`, `file.save_as`, `file.versions`,
`file.restore_version`, `file.local_versions`, `file.restore_local_version`,
`file.compare_board`, `file.compare_design` and `file.import_kicad` with the session's scope; a `--read-only`
session refuses them with `out_of_scope`.

To give a reviewer only command-level read access, start a separate headless process:

```sh
pcbcraft-cli mcp --read-only --project path/to/project.pc
```

The host sets this scope at startup; no MCP request can widen it. `inspect_project`
reports `scope: "read_only"`. `describe_command`, `describe_commands` and
`list_commands` report it
in `structuredContent` and the second text part. The first text part keeps the
catalog's command descriptors, except that every command the session would
refuse with `out_of_scope` carries `"allowed": false`, in the detailed and
compact lists, in `describe_command` and in `describe_commands`. Commands the session admits carry no
`allowed` field, so an edit session's descriptors stay identical to the catalog.
Pass `"allowed_only": true` to `list_commands` to list only the commands this
session can run. The mark comes from the same check `execute` applies, and
`catalog_revision` still covers the unmarked catalog. The result also includes
the descriptor or filtered list in `structuredContent.command` or
`structuredContent.commands`, with the same `allowed` markings.
Queries, data exports and transient previews remain available, including
`pcb.inspect_region` for one board rectangle
([region inspection](board-commands.md#region-inspection)) and
`schematic.inspect_sheet` for one schematic sheet
([sheet inspection](board-commands.md#sheet-inspection)). In a read-only
session, `pcb.export_fabrication` pours a missing zone fill in memory, as
`pcb.check_design` does, so an unpoured board exports without `pcb.refill_zones`
([zone output](../pcb/copper-zone-outlines.md#fabrication-output)). Project edits,
Undo/Redo, Cut, library-source changes and the `file.` commands of an editable session return
`out_of_scope` without changing the snapshot or writing a file. Startup does
not recover an interrupted folder save;
if recovery is needed, have the owner open the project normally first. A command
added to the catalog must be explicitly classified as a read before a read-only
session can run it.

This setting confines the command interface of that process, not the client's
filesystem permissions. It does not grant read-only access to a live editor:
`--read-only` cannot be combined with `--connect`.

An MCP client can use `schematic.connect_pins` to join two terminals from
`inspect_project`. Describe the command for its input shape, and send the current
project revision with the two endpoints. In a project with several sheets,
`sheet` may be omitted: the wire goes on the sheet that holds both symbols. The
command is refused with `invalid_params` naming the cause when a symbol is on no
sheet, a symbol is on more than one sheet (pass `sheet`), or the two symbols are on
different sheets; a given `sheet` must hold both. The wire never touches a pin, label or
wire of another net: when the direct route would, it takes the shortest clear
route with one or two bends on the grid, and when none exists the command is
refused with `unavailable`; draw that wire with `bends` instead. That route can
still pass through a symbol body.

`schematic.route_wire` takes the same `from`, `to`, `sheet` and
`expected_revision` and searches the grid for a route with as many bends as it
needs. The route stays out of symbol bodies, sheet symbols and label text, never
passes over another pin, label anchor or bus entry end, and never touches or runs
along another wire, so it adds no junction and joins no other net. It may cross
a wire at right angles; crossings stay unconnected and cost more than a short
detour. The search covers the box around both pins plus 24 grid steps on each
side and has a fixed work limit. When no clear route exists within it the command
is refused with `unavailable` and nothing changes; pins too far apart for one
search are refused with `cap_exceeded`. The reply's `route` gives the `path`,
`bends` and `length_nm`, each crossing as the crossed `wire`, the point `at` and
its `net`, both terminals' `nets` with their authored names, `already_connected`,
and `joins_named_nets`, which is true when the wire would join two nets with
different authored names. `dry_run: true` returns the same report without
editing; otherwise the reply adds the new `wire` ID and the edit is one undo step.
Project inspection returns the wires,
connected terminal groups and unconnected pins. `schematic.draw_wire` accepts
terminal references, `{"junction":"junction-N"}` references from inspection, or
new free points as `{"x_nm":0,"y_nm":0}`, plus an ordered `bends` array and
`expected_revision`. Every leg must be horizontal or vertical. One complete route
is one undo step; `schematic.delete_wire` removes an inspected wire ID.
The reply, with or without `inspect: false`, carries `wire_changes` for that
sheet: `created` lists the drawn wires that survive, `split` lists each existing
wire the draw cut (for example at a `{"wire":"wire-N","at":...}` T-join) or
healing merged into another as `wire` with the wires that now carry its route
in `into`, and `changed` and `removed` cover any other existing wire that
healing altered or dropped. Pieces are tracked by identity, not geometry: with
healing off, a new branch drawn back along the wire it splits is created, not a
piece. With healing on, a drawn leg that healing keeps in place of an
overlapping run of an older wire takes that wire's place and is listed in its
`split.into`. A piece that healing joins to an older neighbouring wire is
listed under that wire's ID, which is also reported, in `changed` or `split`,
only when its own endpoints or route change. Created, split and changed wires come with
their `route` points, so the next join can target the piece that covers its
point without reading the project back. The first piece of a split wire usually
keeps its ID, but healing can merge it into a neighbouring wire and drop that
ID, so use the IDs the reply returns.
`schematic.inspect_junction` is read-only. Given a `junction`, it returns the
`revision`, the `junction` ID, its point `at`, and `branches`: one entry per wire
end there with its `wire`, which `end` (`from` or `to`), the `heading` from the
junction (`left`, `right`, `up`, `down`, or null), the wire's `far_end` reference,
its point `far_at` and a readable `far_label`. If you also supply `wire` and
another net identity is needed but the net registry is full, inspection returns
an error without `branches`. Retry without `wire` to list the branches.
A successful inspection with `wire` adds
`detach_preview` with that `wire`, the `new_end` junction ID that
`schematic.detach_junction_branch` will create, `still_connected` when another
route still joins the branch to the junction (including authored contact markers,
symbol-declared shared contacts, multi-unit terminal aliases and named or
cross-sheet links), and two sides, `stays` (what remains connected at the
junction) and `separates` (what the branch takes with it). Each side lists this
sheet's `wires`, part-pin `terminals`, `interfaces` (net labels, hierarchical
labels and sheet pins), junction and free-end IDs in `junctions`, and short
`names` of the pins and labels reached.
The edit takes `junction`, `wire` and `expected_revision`, needs two or more wire
ends at the junction, moves nothing and is one undo step. In multi-sheet projects,
pass the junction's `sheet` ID to both commands. Use the inspection's `revision_exact`
decimal string as `expected_revision` to avoid rounding in JSON clients. Both commands
also accept the exact integer `revision`; the check is optional on inspection.
If a save changes resolved electrical names, inspect again before detaching.
`schematic.place_symbol` also accepts an optional `rotation` of 0, 90, 180 or 270
counterclockwise degrees, defaulting to 0.

`schematic.create_sheet`, `schematic.add_hierarchical_label`, `schematic.place_text`
and `schematic.place_symbol` name the object that they create beside `revision`,
with or without `inspect: false`. Use the ID in the next command without searching
an inspection. `schematic.create_sheet` adds two IDs. `sheet_id` is the UUID of the
new sheet, which other commands take as `sheet`. `sheet_symbol_id` is the
`sheet-symbol-N` ID of the sheet symbol that places the new sheet on its parent.
The other three commands add `label_id`, `text_id` and `symbol_id`. These IDs have
the `label-N`, `text-N` and `symbol-N` forms that inspection and the editing commands
use. A refused edit returns its error and creates nothing.

`schematic.move_items` and `schematic.delete_items` perform the same atomic group
edits as the editor. Both accept `items: {"symbols": ["symbol-2"], "wires": []}`
and `expected_revision`; moving also takes `dx_nm` and `dy_nm`. Optional
`net_labels`, `no_connects`, `texts`, `graphics`, `buses` and `bus_entries` lists
add those objects; buses and bus entries move rigidly and are deleted with the rest.
Obtain IDs from inspection. Missing IDs, stale revisions and invalid geometry reject the complete
operation. Selecting a group and the live rectangle remain window state. Moves
report the nets they split, join or rename; see
[net changes from schematic moves](#net-changes-from-schematic-moves).
`schematic.delete_items` and `schematic.delete_symbol` also take an optional
`keep_wires` boolean, default `false`. With `true`, unselected wires attached to a
deleted symbol stay and end at the former pin as a free endpoint; wires that met on
that pin share it, so they stay connected. Selected wires, and wires attached to a
deleted net label, are still removed. The editor passes the person's **Keep wires
on delete** preference, on by default; other clients choose per request, and the
preference itself is `keep_wires_on_delete` in `app.set_preferences`.

`schematic.capture_block` and `schematic.insert_block` are headless-only commands
for standalone [reusable schematic blocks](../schematic/reusable-blocks.md)
(`.pcblock`, `pcbcraft-block/1`). `schematic.capture_block` is read-only
(available with `--read-only`) and returns `block` text with `revision` even
when `inspect: false`; omit `items` to capture the addressed sheet subtree, or
supply `items` and optional `objects` to capture a selection.
`schematic.insert_block` takes `text`, `x_nm`, `y_nm`, `expected_revision` and
optional `sheet` and `dry_run`. With `dry_run: true`, it validates and prepares
the exact candidate without editing and retains `block_preview` even when
`inspect: false`; committing inserts an independent copy with fresh references
and isolated local nets in one undo step. Live editors omit both commands from
their catalogs and refuse them with `unavailable`.

`schematic.align_symbols` and `schematic.distribute_symbols` move `symbols` along one
`axis` so their origins line up or are evenly spaced, with attached wiring kept
orthogonal and connected, as one undo step. Targets snap to `grid_nm` when given, as the
editor passes its active schematic grid, and otherwise to the 1.27 mm grid. `dry_run: true` reports the planned
positions, pins landing on other pins, wires or labels, and nets that would be joined,
split or renamed; a move that changes connectivity is refused unless
`allow_connectivity_change` is true. Before committing, check both `refusal` and
`connectivity_changes`: a plan can list joined, split or renamed nets without a
`refusal`, and the commit still needs the flag. A stretched wire crossing another
net's label reports `refusal` and no `connectivity_changes`; repeat the dry run with
`allow_connectivity_change: true` to see the nets it would change. Other refusals,
such as a pin leaving the sheet or wire healing failing, do not depend on the flag:
change the arrangement instead. See
[align and distribute symbols](../schematic/align-distribute.md#through-mcp).

`schematic.replace_text` replaces text in labels, notes and part fields across sheets and
reports the nets that join or split; see [find and replace text](../schematic/find-and-replace.md).
`schematic.label_pins` labels many pins of one symbol in one step; see
[label pins](../schematic/label-pins.md).
`schematic.swap_units` exchanges two equivalent units of one component; see
[swap units](../schematic/swap-units.md).

`schematic.place_fields` moves overlapping reference and value text to a clear spot; see
[place symbol fields](../schematic/place-fields.md).

Library authoring actions now include atomic `replace_many`, `resize_rectangle`
(resize one rectangle; attached symbol pins follow unless `shape_only`), `edit_pins` (symbol
pins of any unit changed, added and deleted in one step, numbers unchanged), group `transform`,
`duplicate`, typed-primitives `paste`, rectangular `array` and `circular_array` of
footprint pads, alongside the
existing insert/replace/delete/history operations. They all require the current
library document revision. Array row/column vectors and transform pivot/offset
use integer-nanometre `Point` objects; copies allocate unused terminal/pad
numbers. `app.library_view` can set a distinct `selected_objects` ID array instead
of scalar `selected`; per-pane inspection reports `selection`. These are live
editor contracts; headless project sessions do not host authoring documents.

### Net changes from schematic moves

`schematic.move_items`, `schematic.rotate_items`, `schematic.mirror_items`,
`schematic.move_symbol`, `schematic.rotate_symbol` and `schematic.mirror_symbol` add `net_changes` to their
result, also with `inspect: false`. A move keeps its connections by default, but
some edits still change nets: `disconnect: true` leaves unselected wiring behind, so a
label moved that way leaves its net, and a symbol moved onto another pin joins that
net. A connected grab that would pull a selected net label or hierarchical label off an
unselected wire is refused (select the wire too), and so is its dry run. So is one that
takes such a label off a pin it sits on and leaves the two on different nets (select the
part or sheet symbol too). A group rotation or mirror refuses both cases too.
A connected move takes along
an unselected net label or hierarchical label that touches only the moved part's pins. When
something else holds the label, or the part is rotated or mirrored, the label stays and the
pin gains a wire back to it, routed clear of other nets; the edit is refused when there is
no clear route. That wire is removed when the pin returns to the
label, unless its route was changed by hand. The report compares the project before and after the edit:

```json
{"net_changes": {
  "connectivity": {"count": 1, "truncated": false, "changes": [
    {"change": "split", "net": "VCC", "into": ["VCC", "C1 pin 1"], "into_count": 2}
  ]},
  "net_ids": {"count": 1, "truncated": false, "changes": [
    {"id": "<net UUID>", "name": "Net-0003", "change": "added"}
  ]}
}}
```

`connectivity` lists the pins and named anchors of the addressed sheet that were
`joined` (`net` and `from`), `split` (`net` and `into`) or kept together under
another name (`renamed`, `from` and `to`), as `schematic.align_symbols` reports in
`connectivity_changes`. `from_count` and `into_count` give the number of nets in the
join or split. An unnamed group is named after its first pin. `net_ids` lists persistent net IDs that stopped being
active, as `retired` (with `reason`, `successors` and `successors_count`),
`ambiguous` (with `branches` and `branches_count`) or `removed`, then IDs that
became active, as `added`. Each row carries the net `name` it had, or `null`. Both
lists are empty when the move changes no connection.

The whole report is bounded, so an `inspect: false` reply stays small however many
nets an edit touches:

- each list holds at most 256 rows, and `count` is the full number of changes;
- `from`, `into`, `successors` and `branches` hold at most 32 entries, and the
  matching `_count` field is the full number;
- both lists together take at most 64 KiB of compact JSON. `connectivity` takes at
  most half, and `net_ids` uses what is left.

Rows and entries are kept in order and the rest is left out. `truncated` is `true`
on a list when any of its rows or nested entries were left out; compare `count` with
the number of `changes`, and each `_count` with its list, to see which.

With `dry_run: true` these commands plan and validate the move exactly as the edit
would, refuse what it would refuse, and answer `revision`, `"dry_run": true` and
`net_changes` without the project inspection. The project, revision and Undo/Redo
stay unchanged. A dry run allocates IDs only for its plan, so an `added` ID (and a
`successors` entry naming it) differs from the one the edit later allocates. The
live editor answers the same report.

In `items` for `schematic.move_items`, `schematic.rotate_items` and
`schematic.mirror_items`, every list is
optional and defaults to empty, so `{"net_labels": ["net-label-4"]}` moves one label.
Other commands that take `items` still require `symbols` and `wires`.

### Placing an accepted footprint group

`pcb.place_assigned_footprints` places a specified list of assigned, accepted
`components` at `x_nm`/`y_nm`, with optional quarter-turn `rotation`, explicit
`board` and the current `expected_revision`. Packages use pinned definitions and
mappings; initial spacing follows their resolved geometry: the first footprint's
origin sits on the anchor, the group fills a near-square grid in `components`
order, and each column and row is as wide as its own largest footprint plus 2 mm,
so one large part does not widen every cell. A footprint's size covers its pad
copper and the full stroke width of its graphics and user layer artwork, not just their centrelines. A group that would run past the
board coordinate range is refused with its size and the side it crossed. Existing placements
stay fixed, and the entire group is one undo step. Duplicate/unknown, already
placed, excluded or pending assignments refuse the whole command, as does a group
whose new pads would join two nets through existing copper or each other (the
rule `pcb.set_footprint_transform` applies to moves). To place one part in its
final pose, `pcb.place_assigned_footprint` takes `component`, `x_nm`/`y_nm`,
optional whole-degree `rotation` and `side` (`front` or `back`) with the same
short check, in one undo step. The native
Update PCB cursor handoff commits through this same command. Inspect and describe
the command before supplying IDs or coordinates; spacing is not a DRC result.
The reply of both commands and of `pcb.place_footprint` lists the
[courtyard overlaps](board-commands.md#footprint-moves-and-dragged-tracks) of the placed
footprints as warnings.

## Headless recovery

`pcbcraft-cli recovery list [PROJECT_UUID]` prints JSON with entry IDs, project
UUIDs when known and modification times. `pcbcraft-cli recovery accept ENTRY_ID`
opens the selected entry as an unsaved session on stdio MCP; it never changes
its original project. Closing this session keeps the entry. Use
`pcbcraft-cli recovery discard ENTRY_ID` to remove it explicitly.

To make these decisions through MCP, start `pcbcraft-cli mcp --recovery`. This
opts an empty headless session into the local recovery store. Discover and run
`project.recovery_list` (optional `project_id`), `project.recover` (`id`) and
`project.recovery_discard` (`id`) through `list_commands` and `execute`.
The session can edit, so discovery reports `scope: "edit"`; `--recovery` cannot be
combined with `--read-only` or `--project`.
`project.recover` refuses to replace any open project and reports whether it
could only recover part of the journal. By default it includes the recovered
session inspection. Pass `inspect: false` to get the revision and recovery
metadata without inspecting the project. A claimed entry cannot be discarded
while its recovered session is running. Both `pcbcraft-cli recovery accept` and
`pcbcraft-cli mcp --recovery` support `file.save_as` to write a new project
folder or `.pc` archive copy; saving a copy never alters or deletes the source
recovery entry, and refuses existing destinations, relative paths, and
destinations at, inside, or containing the recovery folder. Ordinary headless
and connected MCP sessions do not expose the store. See the
[storage and failure rules][recovery].

[recovery]: ../formats/native-project-storage.md#opening-abandoned-work

## Pictures

`schematic.render_sheet` returns a PNG of one schematic sheet as MCP image
content, drawn by the editor's own painters: the same symbols, text, wires, labels
and frame, without a grid or selection. It works in `--read-only` mode and never
changes the project. All parameters are optional:

| Parameter | Meaning |
| --- | --- |
| `sheet` | Sheet UUID. Required when the project has several sheets. |
| `region` | `{"min": {"x_nm", "y_nm"}, "max": {"x_nm", "y_nm"}}` in sheet coordinates, y downward, at most 1000 mm from the origin. The whole sheet by default. |
| `theme` | `light` (default) or `dark`. |
| `width`, `height` | 1 to 4096 pixels, 1600 × 1131 by default. |

The result also gives the `region` the image covers. It is larger than the
requested one when the proportions differ. To convert a pixel to sheet
coordinates, scale it between the corners of that `region`.

Like the editor, the picture leaves out references, values and other component
text at small scales. `component_text` is then `false`: request a region or a
larger image to read them. The default size shows this text on an A4 sheet.

`pcb.render_layout` does the same for the 2D PCB layout: copper, zone fills,
silkscreen, drawings, net names, airwires and dimensions. It takes `region`,
`theme`, `width` and `height` as above, with the whole board and 1600 × 1200 pixels
by default, and:

| Parameter | Meaning |
| --- | --- |
| `board` | Board UUID. Required when the project has several boards. |
| `layers` | UUIDs of the layers to show. By default all except fabrication and courtyard, as in a new board view. |
| `side` | `top` (default) or `bottom`. From the bottom, x runs from right to left. |
| `compare_to` | Absolute path to an earlier copy of this project (folder or `.pc` archive). Edit scope only, because this opens another file. |

For example, to see changes including unsaved edits, call `execute` with:

```json
{"command":"pcb.render_layout","params":{"compare_to":"/absolute/path/earlier.pc"}}
```

This draws the [board comparison](../pcb/board-object-diff.md) over the current
layout without saving either copy. The view still fits the current board; use
`region` to include old positions outside it. In a comparison, `layers` accepts
UUIDs from either copy. Selecting only a removed layer shows its change marks
but leaves the result's current-board `layers` list empty.
Omit `compare_to` or set it to `null`
for an ordinary layout picture, also available in `--read-only` sessions.

The shown copper layer nearest to the viewer is drawn in front; the result names
it as `active_layer` and lists the shown `layers`. Zones are filled for the
picture when the session has no current fill, and `copper_pours` says whether the
fills are shown: `none` (no zones), `filled`, `hidden` (no shown layer has a filled
zone), `removed` or `unavailable` (the fill failed, or a zone's net no longer
exists). `region` always holds board coordinates, so for the bottom side the left
edge of the image is `region.max.x_nm`.

Personal settings, such as a custom paper colour or layer colours, are not used.
For a board picture in 3D see [`pcb.render_snapshot`](../pcb/board-3d-view.md), and for the
live editor window [`ui.screenshot`](ui-automation.md).

### Board assembly STEP

An edit-scope headless session writes the board and its placed parts as one
STEP assembly with `pcb.export_step`, as **File → Export STEP…** does:

```json
{"command":"pcb.export_step","params":{"path":"/absolute/path/board.step","include_copper":true}}
```

`path` must be absolute and unused, and outside the opened project folder.
For split projects the result names the resolved output directory. On Unix,
keep that directory and its ancestors stable: a concurrent move can put the
file inside the project even if the command fails, or escape the final check.
On Windows, reopen the session after moving the project; export refuses a
missing or replaced project directory.
`include_components` (default `true`), `include_copper` (default `false`) and
`exclude_dnp` (default `false`) choose what the file holds, and `board` names a
board when the project has several. Supply `variant` (exact name or UUID) for
only that build's fitted parts and substituted models; omit it for Base. Unknown
builds are refused by name. `origin_nm` (default `[0, 0, 0]`) gives the
board/1 point `[x, y, z]` in nanometres that maps to STEP zero. Parts are named
by reference designator (disambiguated as occurrence names on collisions or
reserved names). The result lists `components` (each with its generated
occurrence name in `reference` and placement ID in `footprint`), `excluded` and
`unbound` parts, `copper_layers`, `origin_nm`, `thickness_nm`, `bytes` and
`path`. A board without an outline or a declared
finished thickness is refused with `unavailable` and the reason; a read-only
session refuses the command with `out_of_scope`. Parts whose models come from your
own library are `unbound` unless the session was started with that
[library folder](#load-library-folders). See
[Board assembly STEP export](../pcb/step-export.md).

## Ordered batches

`engine.execute_batch` runs an ordered list of allowlisted commands on the open
project inside one shared plugin-host transaction (headless sessions only in
this release; live editor sessions do not list it and return `unavailable`).

- **Input:** `{expected_revision?: integer, dry_run?: boolean, steps: [{command: string, args?: object}]}`
  with 1 to 256 steps. More than 256 steps are refused before any step runs with
  `cap_exceeded` (`details: {limit: 256, steps: N, committed: false}`).
- **Revision and atomicity:** `expected_revision` is checked against the live
  session at transaction begin; if omitted on a step whose command declares
  `expected_revision`, the batch fills in the scratch session's current
  revision. A stale revision at begin or adoption returns `stale_revision` with
  `current_revision` and changes nothing. A refused step rolls back the entire
  batch, reports `failed_step`, and marks later steps `{index, command, ok: false, not_run: true}`.
  Successful edits adopt as one Undo and one Redo step; a reads-only batch
  returns `committed: false` and adds no history.
- **Preview:** `dry_run` defaults to `false`. With `true`, the same steps and
  final revision checks run, but scratch edits and review tokens are discarded.
  The reply adds `dry_run: true` and `changes` with `{created, changed, deleted}`
  counts for `project` (name), `component` (logical part), `symbol` (placed
  unit), `wire`, `junction` (including free ends), `no_connect_end`, `net`
  (persistent registry record), `pair` (differential pair), `track` (straight
  board track) and `via`. Counts compare
  the final scratch state with the starting snapshot by stable ID, including
  wire healing and net reconciliation during placement. A retained net that
  becomes retired or a pair flagged for review counts as changed, not deleted.
  `committed` is false; revision, Undo and Redo stay intact.
- **Cancellation:** Send a JSON-RPC 2.0 `notifications/cancelled` notification
  (`"jsonrpc": "2.0"`, no `id`) on CLI stdio with `params.requestId` matching
  the call ID. Cancellation is cooperative: the current command can finish, but
  cancellation observed before publication discards the batch. The `cancelled`
  error's `details` includes `committed: false`, `steps` with the completed
  results and `not_run` suffix, and `stopped_at` (first unrun zero-based index,
  or the step count at the publication boundary). If another frame arrives while
  all four input queue slots are full, the reader cancels outstanding batches
  before waiting for space, since it cannot read further cancellation notices
  while blocked. Send calls sequentially to avoid this overload cancellation.
  Replies remain in request order.
- **Annotation previews and warnings:** `annotate.apply` is excluded from batch
  execution because steps carry fixed arguments and scratch review tokens do not
  cross sessions. `annotate.preview` runs as a display-only preview inside a
  batch (`display_only: true`, with its scratch-local `token` omitted); run
  `annotate.preview` and `annotate.apply` through ordinary `execute` to review
  and apply annotation changes. When a batch newly pins a 3D model in Embed mode
  whose bytes cannot be embedded, the reply carries the same `model_not_embedded`
  `warnings` second text part and `structuredContent.warnings` as `execute`.
- **Bounded result:** `{revision, committed, steps: [{index, command, ok, result | error | not_run}]}`.
  Each step's `result` (or `error`) is capped at 4 KiB (`4096` bytes) and the
  compact JSON encoding of the MCP tool result at 256 KiB (`262144` bytes), including
  escaped text, warnings and any structured copy, excluding the JSON-RPC wrapper.
  Oversized step results become `{"truncated": true, "bytes": N}`. For
  `pcb.set_property`, the marker also keeps `property_edit` counts even when the
  list of changes does not fit. To fit the total, later results are shortened
  first, without dropping step or commit status. If the
  warnings still do not fit, both warning lists contain one `{"truncated": true,
  "count": N}` entry giving the original warning count. If non-step fields, error
  messages, error details or step lists still exceed 256 KiB (for example from a
  custom backend), MCP bounds those fields within the same 256 KiB limit. If MCP
  must also compact individual steps to fit, retained step objects keep integer
  `index` and boolean `ok`/`not_run` fields (other types become truncation
  markers), shorten `command` strings exceeding 128 JSON bytes (ending with
  `...`), and replace non-string `command` values with truncation markers; if
  the step list itself must be shortened, MCP retains a prefix and the
  highlighted `failed_step` or `stopped_at` entry (when space allows) and
  summarizes the omitted steps in a trailing `{"truncated": true,
  "omitted_steps": M, "total_steps": N}` entry.
- **Timing:** When `PCBCRAFT_MCP_TIMING` is set, the record adds
  `batch_begin_ns`, `batch_steps_ns` and `batch_commit_ns` (and separate
  `stdio_queue_wait_ns` for queued frames on the cancellable transport) under
  `details`, plus per-step `{index, command, ns, ok}` entries under `steps`,
  without altering any reply byte.
