# Part groups

A part group is a named set of part instances. Groups are project-owned, so the
schematic and the board share one catalog and one set of memberships, and a
group can be authored before any board exists. A part instance can belong to
several groups. This page describes the catalog, explicit membership and their
storage; [net classes](net-classes.md) follow the same identity rules for nets.
Part instances and part definitions are described in [part-schema.md](../libraries/part-schema.md).

## Identity

Each group has a stable UUID, a revision from 1 to 4294967295 and an editable
name. A rename that would take the revision past that range is refused. The UUID
is the only lookup authority: names may repeat and never select membership.
Names are 1–200 trimmed characters without control characters. A project holds
at most 256 part groups.

Membership is stored by part-instance identity, never by designator, so
annotating or renaming a reference keeps every membership. Commands address a
part instance by the ID project inspection reports; the saved record stores its
number, the same number the project's part-instance record and its placed
symbols carry. One accessor pair converts between the two, so a later change of
part-instance identity rewrites membership in one place.

## Legacy names

Two published names keep the older word for compatibility:

| Name | Meaning |
| --- | --- |
| `component-N` | The ID of part instance `N` in commands and reports. `part_instances.set_groups` and `part_instances.inspect_groups` take it in `part_instance`. |
| `components` in `project.json` | The project's part-instance records, keyed by the same number `N` that a membership's `part_instance` stores. |

Both stay as they are on every saved format; renaming either would need a new
project format with a reader for the old one.

## Shared commands

| Command | Parameters and result |
| --- | --- |
| `part_groups.create` | `expected_revision`, `name`; allocates one stable ID at revision 1 |
| `part_groups.update` | `expected_revision`, `group`, `name`; retains ID and membership, increments the revision on an actual change |
| `part_groups.remove` | `expected_revision`, `group`, optional `rebind` and `dry_run`; `dry_run: true` returns `references` and unchanged `revision` without requiring a rebind; real removal refuses a used group with its referencing part instances, or moves every membership to a different existing group in one undo step |
| `part_groups.inspect` | No parameters; returns `part_groups` and the unchanged session `revision` |
| `part_instances.set_groups` | `expected_revision`, `part_instance`, complete `groups` UUID set, optional `dry_run`; an empty set clears that instance |
| `part_instances.set_groups_bulk` | `expected_revision`, `part_instances: [{part_instance, groups}, …]`, optional `dry_run`; one transaction replaces all addressed sets |
| `part_instances.inspect_groups` | Optional `part_instance` (omit it rather than passing null); returns `part_instance_memberships` for that part instance, or for every grouped part instance, and the unchanged `revision` |
| `part_instances.find_group_candidates` | `field` and `pattern`; returns `candidates` whose named part field matches, each with `part_instance`, the matching `value` and its complete explicit `groups`, plus the unchanged `revision`; see [field candidates](#field-candidates) |

These queries return their data through MCP `execute` even with `inspect: false`.
Normal project inspection includes a nonempty `part_groups` catalog. Group sets
must be unique non-nil UUIDs naming existing groups. Unknown part instances or
groups, stale revisions and invalid names refuse the whole request; no-op
updates and unchanged sets keep the snapshot, history and revision. Undo/Redo
restore exact IDs, revisions and memberships. Deleting a part instance removes
its memberships in the same undo step. All commands are available through
headless and live MCP with the live editor's ordinary refusal policy.

For example, after inspecting the current revision:

```json
{"command":"part_groups.create","params":{"expected_revision":1,"name":"Connectors"}}
{"command":"part_instances.set_groups","params":{"expected_revision":2,"part_instance":"component-3","groups":["<group UUID from inspection>"]}}
```

Use fresh inspected revisions for later edits rather than reusing the example's
numbers.

Real removal of a used group without `rebind` is refused with `part_membership`
references naming each referencing `part_instance` once.
MCP keeps the readable message and returns the same references under
`structuredContent.error.details.references` with the existing `code: "invalid_params"` and `isError: true`.
An explicit `rebind` keeps every other group membership and collapses duplicate
memberships in the destination. Undo restores the exact catalog and membership sets.
`dry_run: true` returns `references` and the unchanged `revision`, including with
`inspect: false`. It requires the current `expected_revision` and validates the
group and any replacement without changing the snapshot, saved bytes or either
history stack, on success or refusal. This is a reference
query, not a simulation of the real edit's final validation. There is no cascade
deletion or new saved field or format version. Saves use the current project and
instance formats.

## Field candidates

`part_instances.find_group_candidates` lists the part instances whose optional
part field named exactly `field` (case-sensitive, 1–64 trimmed characters) has a
value matching `pattern`. The pattern is a whole-value, case-sensitive glob of
1–200 characters: `*` matches any run of characters (including none), `?` exactly
one, and every other character only itself. A part instance without that field
never matches; reference and value are not optional fields. Each candidate
carries its `part_instance` address, the matching `value` and its current
complete explicit `groups`, in part-instance order. Live and headless queries
return only complete previews: if the compact JSON result would exceed 256 KiB,
they return `cap_exceeded` rather than truncating rows or group lists. Use a
narrower field value pattern. The live reply, including its envelope, must also
fit the existing 16 MiB transport limit.

The scan covers the full project limit of 4,096 parts. For each part it checks
at most 64 optional field names (up to 256 UTF-8 bytes each) and matches at
most one value (up to 8,192 UTF-8 bytes). The input budget allows one unit per
part, one per inspected name and one per byte of those names and selected
values, even at all these maxima. Narrowing the pattern reduces the number of
rows returned, not the input budget required.

The query is a preview only. It returns the unchanged `revision` and saves no
filter, history step or dirty state. To apply a reviewed match, send its
`part_instance` and its `groups` plus the new group to `part_instances.set_groups`,
with the preview's `revision` as `expected_revision` for the first edit. Each part
instance is a separate edit and undo step; use the revision each edit returns for
the next one. If the revision is stale, refresh the preview and review the selection
again. The result is ordinary explicit membership: later field edits move no part
instance into or out of a group, and nothing is re-evaluated when the project is
edited or reopened.

## Bulk membership

`part_instances.set_groups_bulk` adds bulk membership to command API 4.
`part_instances` contains 1–4096 complete-set entries. Every instance and group
is validated before publication;
duplicate instance addresses refuse the request. A valid-size bulk array reports
one reason and zero-based index per refused row, including malformed rows.
Single-instance errors are not indexed. Malformed envelopes, stale revisions and
final candidate failures are request-level. Runtime checks require a canonical
positive component ID no larger than 9,223,372,036,854,775,807, an existing part
instance, and existing, non-nil group UUIDs that are unique after parsing.
A changed, accepted command creates one revision and one Undo step; an
all-unchanged command creates neither.
Unaddressed sets are untouched and unchanged per-instance sets remain shared in history.
In the live desktop app, bulk membership and bulk preview prepare off the editor
thread and require final commit authorization before publishing an effectful change.

`dry_run: true` on either form returns `revision` and `assignments`, each containing
`part_instance`, `before` and `after` group UUID arrays, without publishing any change.
The open snapshot, revision and history remain unchanged. MCP returns this
preview with either inspection setting, subject to the [live reply limit](../automation/board-commands.md#explicit-net-class-rules).
Complete-set edits use the same semantics as single-instance requests;
a future relative edit can feed this
preparation path without changing the saved membership shape. There is no part-group
multi-select widget yet.

## Storage

The current project format accepts either expanded or compact membership
records alongside the catalog and optional [differential pairs](net-registry-storage.md#differential-pair-records).
The catalog
is stored in `project.json` directly after any net-class catalog, with groups
sorted by UUID and one per line. Readers accept the groups in any order and sort
them by UUID, as for net classes:

```json
"part_groups": {
  "format": "pcbcraft-part-groups/1",
  "groups": [
    {"id":"5d1c…","revision":1,"name":"Connectors"}
  ]
},
```

Memberships live in the project's instance home beside the sheet occurrences and
any net registry: `schematic_instances` in `project.json` when there is no board,
or the board folder's `instances.json`. In board projects the writer uses the
[current instance format](native-project-storage.md#board-instance-records)
for both representations. Expanded records sort by part instance and then group,
unique and one per line:

```json
"part_group_memberships": [
  {"part_instance":3,"group":"5d1c…"}
]
```

Project/24 is a superset of project/23: generated net numbers, net classes and
their assignments, project parameters and no-connect intent are all optional
with their existing rules. Both fields are omitted when empty; explicitly empty
lists, null, unknown fields, unsorted or repeated records, and records naming a
missing part instance or group are refused. Older project and instance headers
refuse these records, and historical instances/5 requires memberships. The
diagnostic single-file encoding refuses part groups.

Inspection leaves the source untouched. The first group edit adopts folder and
occurrence metadata in the same undo step if needed. Removing the last
membership omits its field and keeps the current project and instance headers.

### Rebind copies and history

In the desktop live endpoint, an explicit rebind captures the open snapshot and
prepares its replacement on a background worker. Reconstruction checks for
cancellation between part instances. The editor rechecks the source and request
authority before publishing the prepared edit as a single Undo step. A dry run
lists references without building a replacement. In the desktop Assistant's
**Ask every time** mode, a remembered **Always allow** grant for plain
`part_groups.remove` does not cover an explicit `rebind`: bulk rebind uses its
own remembered approval scope (`part_groups.remove#rebind`), while **Allow**
covers only that held request.

A rebind copies the membership index and only the per-part sets that actually
change; untouched sets stay shared across Undo snapshots. A current maximum of
4,096 instances times 256 groups has 1,048,576 UUID memberships, or **16 MiB of
UUID payload alone** (not total heap/RSS), and one rebind can allocate all of it
again.

Undo therefore keeps a byte budget for memberships as well as its 1,000-step
limit. Each Undo step records the membership bytes it keeps that the next
snapshot toward the current state does not share: its copied index (24 bytes
per allocated index entry) and the UUID payload of each set allocation the next
snapshot does not reuse. A set held by several steps counts once, in the step
nearest the current state. When a new edit takes this sum above **256 MiB**,
the oldest Undo steps are dropped until it fits, so a workflow of dense rebinds
keeps fewer than 1,000 steps. The newest step always stays, so the edit just
made can be undone; one step holds at most about 16.2 MiB (an index of at most
192 KiB after vector growth, plus 16 MiB of sets). A single-part membership
edit keeps at most about 196 KiB (its index plus one 4 KiB set), so 1,000 of
them stay within the budget. Undo and Redo move existing snapshots and allocate
no memberships.

After each new edit, the membership allocations held by Undo, Redo and the
current state together stay below about 273 MiB (256 MiB of history plus one
full current index and set space), instead of the earlier conditional sum of
16,016 MiB for 1,001 full-size set generations. Allocator and reference-count
headers, the group catalog, net registries, other project data and temporary
candidate, validation and encoding allocations are not counted. These are
arithmetic bounds, not measurements. The shared per-part-set representation
predates this removal extension; it avoids copying every untouched dense set on
each single-part membership edit.

### Dense membership

Every supported part instance may belong to all 256 groups: up to 4,096 instances
and 1,048,576 memberships. If the expanded representation exceeds the
18 MiB document or 48 MiB total-document bound, the disposable encoder restarts
once with compact memberships while keeping the same headers. The model
capacity and file-size limits apply to both representations.

The instance home then replaces `part_group_memberships` with
`compact_part_group_memberships`: a sorted, unique, non-nil `groups` UUID
dictionary and `part_instances` rows, each containing the numeric `part_instance`
and a sorted, nonempty `groups` array of zero-based integer dictionary references
(0–255, written as integer JSON literals, not fractional or exponent forms).
The dictionary contains exactly the UUIDs used by the rows. Positions
are local compression references, not object identities or catalog positions;
loading expands them back into ordinary UUID memberships before model validation.
At the supported maximum the compact membership payload is below 4 MiB.

Both storage homes validate the dictionary, row ordering, uniqueness, integer
reference range, bounded expansion and existing part/group identities. Compact
and expanded fields cannot coexist. Older envelopes refuse the compact field,
and project/39 requires compact memberships. Legacy files, including 4,096 and
4,097 memberships, retain the expanded representation while it fits the limits.
Opening a compact file retains its encoding preference. For canonical encoder
output, an unchanged save after reopening is byte-identical in either
representation. Accepted noncanonical input, such as reversed catalog entries,
may normalize when saved.

The [bounded membership-history comparison](../../tools/performance/baselines/part-groups/README.md)
records observed process memory and edit timings before and after per-instance
sharing, with exact Undo/Redo checks and explicit measurement limits.

### Clipboard boundary

Copy and Cut exclude project-owned part-group catalogs and memberships from flat
and hierarchical fragments. Independent pasted parts start ungrouped; existing
source and destination memberships remain attached to their original IDs.
Cut removes membership only when it actually deletes a part instance, in the
same undo step. Relocating retained child sheets keeps their existing identities
and memberships. Incoming fragments carrying part groups are refused rather
than silently transferring or dropping project-owned intent.

## Not yet covered

Membership is explicit only; a part-field filter only previews
[candidates](#field-candidates). Pattern membership by sheet
and rule scopes that consume part groups are later work on the
same catalog and commands. The shared checks for UUID and UUID-set parameters still
word their refusals with "class"; wording them per catalog is a later change.
