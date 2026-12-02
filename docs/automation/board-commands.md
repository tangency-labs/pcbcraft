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
`nets.find_class_candidates` previews authored names matching a `*`/`?` pattern
and returns typed targets and current classes. It returns data with
`inspect: false` and does not edit the project. See [pattern candidates](../formats/net-class-assignments.md#pattern-candidates)
for applying reviewed choices with `nets.set_properties`.
`part_instances.find_group_candidates` likewise previews part instances whose named
part field matches a value pattern, with their complete group sets, and does not edit
the project. See [field candidates](../formats/part-groups.md#field-candidates) for
applying reviewed choices with `part_instances.set_groups`.
`nets.set_classes` takes `target` and `classes`; only a real single edit can
promote an eligible derived target. `nets.set_classes_bulk` takes
`targets: [{target, classes}, …]` for distinct registered nets. For relative
add/remove edits, use `nets.set_properties`, which accepts up to 64 targets and
can promote eligible derived nets. `part_instances.set_groups` takes
`part_instance` and `groups`; `part_instances.set_groups_bulk` takes
`part_instances: [{part_instance, groups}, …]`. The bulk commands are additive
to command API 1. The engine accepts arrays of 1–4096 rows; transport byte limits may
require fewer rows. An authenticated live request must fit in 64 KiB including
the authentication envelope, and a stdio request must fit in 16 MiB. Both limits
exclude the line terminator. The 1,000 persistent-net engine fixture is not a
single live request. A valid-size bulk array reports one reason and zero-based
index per refused row, including malformed rows. A malformed envelope, stale
revision or failure of final candidate validation is a request-level error. A
changed, accepted request adds one Undo step; an all-unchanged request adds none.
`dry_run: true` returns per-target `assignments` with `before` and `after` sets
and the unchanged `revision`; net entries contain full bindings with origins.
Assignment previews and queries retain their payload with `inspect: false`.
Live assignment previews must fit in the editor's 16 MiB JSON reply, including
its result envelope but excluding the line terminator. If the reply would exceed
that limit, MCP returns a readable tool error with
`structuredContent.error.code` set to `cap_exceeded` and the limit in
`structuredContent.error.details.max_reply_bytes`.
The project is unchanged; preview fewer targets per request. This reply limit
also applies to single-target previews, but does not change engine limits,
headless previews or how edits are applied. In the live desktop app, both bulk
assignment commands prepare off the editor thread with cancellation points and
recheck snapshot currency, modal guards and the final commit grant before
publishing an effectful edit. See the [assignment contract](../formats/net-class-assignments.md) for target shapes
and protected removal/rebind. Removal commands for net classes
and [part groups](../formats/part-groups.md) accept `dry_run: true` to return references
without editing, including with `inspect: false`; the current `expected_revision`
is still required, and a supplied `rebind` must name a different existing destination.
A preview without rebind succeeds. Real class/group removal with authored references
and no rebind is an MCP tool error with readable text and
`structuredContent.error = {code: "invalid_params", message, details: {references}}`;
the code is unchanged from earlier builds and `details.references` is the added key.
Net references are `net_assignment` records with `{project, scope, net}` addresses;
group references are `part_membership` records with `part_instance` addresses.
Only authored assignments/memberships protect removal.
Preview success/refusal preserves the snapshot and both history stacks;
it queries references rather than simulating final edit validation. Both live and
headless calls use the same coded failure contract. Only the engine's typed
refusal supplies references; diagnostic text is never parsed as error data.
These are command-response records, not saved project formats. Live calls additionally obey the
editor's refusal policy; loopback transport coverage does not establish OS-window
or rendered-platform behavior.
`pcb.route_rules` inspects effective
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
