# MCP board and connectivity commands

## Placement origin

`pcb.set_placement_origin` requires an explicit `board`, `expected_revision` and
`origin`: `{"kind":"board_zero"}`, `{"kind":"outline_lower_left"}` (the lower-left
corner of the Board Outline's bounds, following later outline edits), or
`{"kind":"point","x_nm":...,"y_nm":...}` in board coordinates. `null` removes the saved
origin. It is one undo step, keeps the origin's UUID while its anchor changes, and
ignores a repeat of the current value. Board inspection reports `placement_origin`
with the `authored` record and the `effective` origin outputs use, which is null when
an outline-attached origin has no outline yet.

Fabrication outputs shift every coordinate to this origin and write Y up, as seen
from the top; rotations are unchanged. The export result's `fabrication.origin` names
the `anchor`, its `source` (`{"kind":"builtin"}` without a saved origin, otherwise
`{"kind":"board","origin":"<uuid>"}`), the resolved `at` point in board coordinates, and `axes: "x_right_y_up"`. Without a saved origin, outputs
are measured from board zero. Gerber writes exact nanometres; Excellon rounds each
millimetre value to three decimals from integer nanometres with halves going up, so
moving the origin by whole micrometres shifts every written value by exactly that amount.

## Assembly output profiles

`pcb.set_assembly_profile` pins immutable project-owned content. It requires
`expected_revision` and `content`. Omit `profile` to create a UUID, or supply an
existing or portable profile UUID. Content has a positive 32-bit `revision`, a
`name`, and `provenance: {"kind":"authored"}` or
`{"kind":"imported","source":"<human source hint>"}`. The optional `vendor` is
metadata, never a behaviour selector. Names, source hints and vendor metadata
have 1–64 characters without surrounding whitespace or controls; available
profiles have unique names. `bottom_side` defaults to `viewed_from_top`, or is
`viewed_from_bottom`. The schema version (`pcbcraft-assembly-profile/1`) is
independent of content revisions. The command currently requires a project with a
board; it is unavailable in schematic-only projects even though the catalog is
project-owned.

Optional `corrections` has one entry per `library` and footprint `definition`,
with a `rotation` (0–359 whole degrees, counterclockwise from the component side)
and/or a nonzero `centroid` (`x_nm`, `y_nm` in library footprint coordinates, Y
down, each within 100 mm). Each entry must change something. Commands sort entries
and omit zero rotation; an empty array is refused. Integer-valued numbers already
parsed by serde_json are accepted without further rounding. Digits beyond what
the JSON parser keeps are not preserved. Corrections apply across definition revisions; legacy
markers never match. See [placement conventions](../libraries/footprint-schema.md#placement-output-conventions).

An existing ID and content revision is a no-op only for identical content;
different content is a conflict. New content must exceed that identity's revision
watermark. `content: null` retires the named identity without changing existing
adoptions. Reusing an already cleaned revision is refused, even with identical
content; choose a greater revision instead. Undo/Redo also retain issued revision watermarks. An undone pin whose payload is no longer present cannot reuse that revision, even after Save/Open; a higher revision is required. This reservation is local to the saved project lineage, not a global registry across independently edited copies.

`pcb.preview_assembly_profile` requires `board`, `expected_revision`, `profile`
and `revision` (a pinned content revision, or null to clear that board's adoption).
It returns the old/new adoption, changed corrections, bottom convention and actual
affected placement rows before and after, plus an `acceptance` digest. It edits
nothing. `pcb.adopt_assembly_profile` accepts the same parameters and that digest,
recomputing the preview atomically. A stale revision or altered review is refused.
Pinning is not adoption; only explicit adoption changes which profile revision the
board's rows use.
Each edit is one undo step and repeated unchanged adoptions are no-ops. Pinning on
a supported older project adopts the folder, occurrence and allocation metadata
required by the catalog's saved format in that same undo step; existing project,
board and object identities and registered storage roots are preserved. Undo restores profile choices but keeps revision reservations and the storage metadata needed to save them.

Inspection exposes project `assembly_profiles` (identity watermarks and pinned
revisions) and board `assembly_profiles` (explicit revision adoptions), sorted by
identity. Limits are 64 identities including retired and watermark-only ones, 128 retained revisions
and 4096 corrections across retained revisions. Cleanup on edits releases only
unadopted superseded or retired payloads; adopted revisions survive retirement,
offline save/reopen and Undo/Redo. Undo shares immutable payloads. Profiles change
no board geometry or fabrication output. No placement exporter, import/export
wrapper or profile-management UI is provided here.

## Assembly orientation check

`pcb.check_assembly` checks the addressed board, or the only board when `board` is
omitted, without editing it; `execute` returns `assembly_check` with the `board`
target and `findings`. It is a query, so a read-only [headless session](headless-mcp.md)
can run it. There is one warning per polarized package revision placed on
the board that shows no pin 1 or polarity mark and states no zero orientation (see
[assembly orientation](../libraries/footprint-schema.md#assembly-orientation)). Packages without an
orientation statement, unpolarized ones and legacy marker footprints are not reported.
The check is about the library package; adopting an [assembly output profile](#assembly-output-profiles)
can change output coordinates and rotation but does not declare or prove package orientation.
Each finding has a `key` that depends only on the check and the package identity, a
`fingerprint` of the definition and placement IDs and references, `check_kind`
(`assembly.orientation`), `rule_id`, `rule_source` (IPC-7351 sections 7.3.1 and 16),
`severity` (`warning`), `objects` (each placement as `{"id","kind":"footprint","role":"placement","reference"}`
in board order), the `package` (`library`, `id`, `revision`, `name`), `locations`
(one `point` per placement and one `bounds` box) and a `message`. Keys and
fingerprints are the first 128 bits of a SHA-256 digest, in hex. These findings are
not part of `pcb.check_design` yet and cannot be waived.

## Test-point marks

Use `pcb.set_test_point` with the board UUID and `expected_revision` from
inspection. Set `target` to `{"kind":"pad","footprint":"footprint-7","pad":"1"}`
or `{"kind":"via","via":"<via-uuid>"}` using IDs from that board. Set `purpose`
to `assembly` or `fabrication` and `sides` to `top`, `bottom`, `both`, or `null`
to clear that purpose. A pad or via can carry both purposes. The face is relative
to the board, not the footprint's orientation.

Each change is one undo step, and repeating the same mark does not advance the
revision. A marked pad must be a real land, not a legacy placeholder. Like other
`pcb.*` edits, `pcb.set_test_point` is currently refused on boards with stored
circular copper (`arcs`) or stored straight via teardrops (`teardrops`). Inspection
includes `test_point` on marked pads and vias, and native save/reopen preserves
it. To relocate a marked object, use Move, not Cut. This records intent only: it does not check probe access
or generate a fixture report. [Native storage](../formats/native-project-storage.md#test-point-records)
describes the saved records and compatibility.

## Impedance profiles

Use `pcb.set_impedance_profiles` with the `board` UUID and `expected_revision`
from project inspection and a complete `profiles` array. Each record supplies a
stable UUID, name, target, and optional layer details as described in the
[native storage contract](../formats/native-project-storage.md#impedance-profile-records).
`dry_run: true` returns `revision`, `changed`, `before`, and `after` without
editing. Apply replaces the catalog in one undo step; passing `[]` removes it.
Inspect the addressed board's `impedance_profiles` for authored records. A layer
row may bind `reference_above_net` or `reference_below_net` to a current net's
UUID from the project's net registry; renaming the net keeps the binding.
Setting the profile itself does not run an analysis or change routing rules.

### Geometric reference coverage

After pouring copper, call `pcb.inspect_reference_coverage` with `board`,
`track` (one straight track UUID) and `profile` (the selected impedance profile
UUID). The command checks each reference side declared for the track's signal
layer independently. It subtracts actual retained zone material on the expected
layer **and** net from the conductor footprint. A gap covers the lengths where
any of the track width lacks that material; a wrong-net pour does not fill the
gap. Measurements are projected along the centerline between the track endpoints
(excluding length beyond them) and rounded to nanometres. Each gap has a start
offset, length and start/end coordinates in board space.

Optionally pass `minimum_edge_margin_nm` (a nonnegative, request-local rule).
For a measured side without a coverage gap, `edge_margin` records the rule as
`minimum_nm` and returns a finding if the rounded conductor-to-copper distance
is strictly less than the rule. The distance is measured from the track edge,
including its round ends, to the nearest outer or void edge in the union of
expected copper. A shared same-net seam is not an edge. The finding includes
`measured_nm`, `centerline_offset_nm` and `centerline_point` to locate the closest
part of the track. At or above the minimum, `finding` is `null`. An existing gap
instead gives `edge_margin.state: "coverage_gap"`; an unsupported margin query
returns `"unavailable"` without discarding the gap result. Omitting the minimum
leaves the gap-only response unchanged. The rule is not stored on the board.

Optionally pass `maximum_return_via_distance_nm` (a nonnegative, request-local
limit) to include `return_via_distance`. It checks a centered through via at
an endpoint where straight tracks on different layers meet. For each shared
reference net whose declared planes change, it looks for a separate through
via that directly contacts the current fill on all of that net's involved
planes. The nearest qualifying via is reported by ID and position, with its
center-to-center distance rounded to nanometres. The exact distance is compared
to the limit: equality passes. Findings are `beyond_limit` or `no_return_via`.
If the same planes continue, the transition reports `no_plane_change`. Different
reference-net sets give `unsupported_model`; stitching-capacitor paths are not
modeled. Missing or inactive bindings or a refused scan give `unavailable`.
An empty transition list means no centered straight-route transition was found;
it does not qualify off-center or non-straight junctions. Omitting the option
leaves the previous response unchanged.

The reply includes the board revision and an `evaluated` result with the per-side
reports, or an `unavailable` result if there is no current fill or usable mapping.
A declared side with no bound active reference net or an over-budget geometry
query is individually `unavailable`, not a pass. A `measured` side with no gaps
has geometric coverage only: even copper on the expected net may be a disconnected
island. Neither check qualifies the full return network or numerical impedance.
The command does not start a refill, edit native files, or change undo history.

## Saved board defaults

`pcb.set_rules` requires an explicit `board`, `expected_revision` and complete
`rules` values, or `rules: null` to restore built-in defaults. Board inspection
reports authored records and effective values with stable rule IDs and per-field
provenance. DRC resolves saved limits; request overrides can tighten authored
minimums/maximums but cannot weaken them or persist a change. It also reports via
diameter and drill bounds. Omitted dimensions on track/via creation use the same
preferred sizes as the GUI. See [board-rules.md](../pcb/board-rules.md) for the full
property, precedence, compatibility and undo contract.

## Intentional no-connect targets

`schematic.set_no_connect` uses `target: {"part":"component-N","terminal":"1"}`
for a logical pin, or `target: {"junction":"junction-N"}` for a physical open
wire end, plus `marked` and `expected_revision`. Both forms use the same edits
as Q and the Capture tool. `schematic.check_no_connects` returns a read-only,
revision-qualified report even with `inspect:false`; its `markers`/`findings`
arrays describe pins and `wire_markers`/`wire_findings` describe wire ends.
Totals and truncation cover both. These markers record intent without changing
the real netlist or physical DRC. See the [contract](../schematic/no-connect-markers.md).

Schematic selections may include an optional `no_connects` array of the same
pin/wire target objects. `view.select` exposes marker selection and
`view.set_selection_filters` accepts `no_connects`. Passing these targets to
`schematic.delete_items` removes only the selected markers, or combines them
with ordinary owner deletion in one undoable transaction. Target validation is
sheet-scoped and revision-checked. Copy/group-move selections must include each selected marker's owner; standalone
marker geometry is not persisted. A direct wire-end X drag uses the existing
`schematic.move_junction` command and preserves marker identity.

A placed no-connect mark blocks new wire attachments at that point. Shared
wire drawing, pin connection and endpoint attachment commands reject the edit
atomically with “Remove the no-connect marker before connecting a wire.” This
also covers coordinate and wire/at aliases. Remove the mark through the same
commands or Delete before connecting; saved conflicts from older projects are
preserved and remain reportable.


## Explicit net-class rules

`net_classes.create`, `net_classes.update` and `net_classes.remove` author the
project catalog with `expected_revision`, without creating a physical board.
`net_classes.inspect` reads that catalog, while `net_classes.resolve` combines
explicit `classes` and optional `other_classes` UUID sets with built-ins or an
explicitly addressed `board`. Both queries return their data with `inspect: false`.
See the [property, conflict and storage contract](../formats/net-classes.md) for examples
and precedence. `nets.inspect_classes` discovers current typed targets without
promotion; with a target it returns bindings, origins and conflicts.
`nets.set_classes` replaces the full class set with revision checking and promotes
an eligible derived target in the same history step. The assignment query retains
its payload with `inspect: false`. See the [assignment contract](../formats/net-class-assignments.md)
for target shapes and protected removal/rebind. `pcb.route_rules` inspects effective
sizes, clearance and conflicts at an addressed copper contact without mutation,
including with `inspect: false`. Omitted routing sizes use that contact's class
preferences; explicit changed copper must satisfy applicable hard dimensions.
Queries and DRC retain per-object class IDs, revisions and assignment origins.
See the [consumer contract](../formats/net-class-consumers.md) for parameters, provenance,
stale authority and operation-specific conflict behavior.

Standalone via net intent uses `pcb.add_via` with optional `target`, or
`pcb.set_via_net` with `vias` and either `target` or `automatic: true`. Both share
revision-checked GUI transactions. See [via net assignments](../pcb/via-net-assignments.md)
for target qualification, inspection and unresolved-state behavior.

## Route planning and connected drags

`pcb.plan_route` reads the current board and returns points, a planning outcome,
and any proposed copper displacements. In `highlight` mode it tests the preferred
path and returns blocked geometry for display. `shove` can move eligible tracks,
and `shove_vias` can move eligible through vias with their attached track ends.
Submit a reached plan's `replacements` and `via_moves` with the route and its
captured revision.

`pcb.reshape_tracks` accepts the same explicit modes and `expected_revision` for
up to 256 directly dragged segments. Highlight validates the requested geometry,
Walkaround can add detour legs, and Shove can also move eligible neighboring copper.
When a board has an authored zone, `pcb.plan_route` keeps vias fixed and
`pcb.reshape_tracks` refuses policy-driven drags. See the
[route planning and drag contract](../pcb/route-planning.md#through-vias-and-connected-segment-drags).
