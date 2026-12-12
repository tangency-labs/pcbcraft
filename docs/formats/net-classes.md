# Net-class catalog and dimensional resolution

Issue [#300](https://github.com/tangency-labs/pcbcraft/issues/300) supplies a
project-wide catalog and a resolver for explicitly supplied class sets. Classes
can be authored in a schematic-only project without creating a board or a
stackup. [Persistent assignments](net-class-assignments.md) now bind those IDs to
meaningful nets through shared commands. [Routing, clearance queries and DRC](net-class-consumers.md)
consume those assignments; the [shared editor workflow](../pcb/net-class-editor.md) authors
and inspects them from schematic and PCB views.

## Authored definitions

The dimensional catalog has `format: "pcbcraft-net-classes/1"` and a `definitions` array.
A definition may also carry optional [authored electrical intent](electrical-intent.md),
which remains separate from `rules` and does not change the catalog format.
Each definition has a non-nil UUID `id`, positive `revision`, editable `name` and
sparse `rules` object. A class ID also identifies its dimensional rule set;
individual contributions are qualified by that ID, definition revision and
property. Names are 1–200 trimmed characters without controls. Duplicate names
are allowed because names do not select or prioritize rules. The catalog holds
at most 256 definitions with distinct IDs. Unknown properties, duplicate stored
property keys and unsupported versions are refused.

Every dimension is an integer number of nanometres. Omitted properties mean no
class opinion; a supported zero is explicit intent. There are no unit-bearing
strings, layer selectors, expressions, manufacturing profiles or electrical
calculations in this vocabulary. Empty rule sets are valid classifications.

| Property | Valid target / meaning | Combination |
| --- | --- | --- |
| `clearance_nm` | Copper belonging to different intended nets; pairwise minimum spacing | Largest applicable minimum |
| `min_track_width_nm` | Routed tracks; zero disables this minimum | Largest applicable minimum |
| `edge_clearance_nm` | Copper versus the addressed board outline | Largest applicable minimum |
| `min_annular_ring_nm` | Radial copper around a routed via drill | Largest applicable minimum |
| `min_via_diameter_nm` | Routed via outer diameter lower bound | Largest applicable minimum |
| `max_via_diameter_nm` | Routed via outer diameter upper bound | Smallest applicable maximum |
| `min_via_drill_nm` | Routed via drill lower bound | Largest applicable minimum |
| `max_via_drill_nm` | Routed via drill upper bound | Smallest applicable maximum |
| `min_plated_drill_nm` | Plated circular pad drill lower bound; zero disables this minimum | Largest applicable minimum |
| `max_plated_drill_nm` | Plated circular pad drill upper bound | Smallest applicable maximum |
| `min_plated_slot_width_nm` | Plated slot finished width lower bound; zero disables this minimum | Largest applicable minimum |
| `max_plated_slot_width_nm` | Plated slot finished width upper bound | Smallest applicable maximum |
| `preferred_track_width_nm` | Upcoming routed track size, not existing copper | Class preference, otherwise addressed board preference, otherwise built-in |
| `preferred_via_diameter_nm` | Upcoming routed via outer diameter | Same preference precedence |
| `preferred_via_drill_nm` | Upcoming routed via drill diameter | Same preference precedence |

Per-property ranges match `board::rules::Values` and command discovery: track
widths cannot exceed 10 mm, via outer diameters range from 0.050001 to 10 mm,
via drills range from 0.05 to 9.999999 mm, plated pad drills and plated slot
widths range from 0 to 100 mm for minimums and 1 nm to 100 mm for maximums.
Non-plated hole drill limits (`min_non_plated_drill_nm` and
`max_non_plated_drill_nm`) and non-plated slot width limits
(`min_non_plated_slot_width_nm` and `max_non_plated_slot_width_nm`) are
board-level rules only because non-plated openings belong to no electrical net. Preferred track width has the
existing supported geometry minimum, 0.01 mm. Clearance, edge clearance and
annular ring permit zero through the supported coordinate range. Limits describe
supported representation, not fabrication qualification. Class validation refuses
internally reversed bounds or incompatible authored preferences, including via
drill/diameter/ring relationships. It does not populate omitted fields with
policy defaults.

## Resolution contract

`Project::resolve_net_classes(classes, board)` accepts an explicit set of class
UUIDs and an optional typed `BoardTarget`. Without a board, it uses built-ins
even if the project has a physical board. With a board, that exact project's
board defaults replace built-ins as in #242. A foreign or missing board and an
unknown class are errors; no first-board or display-name fallback is used.

Applicable hard limits intersect. Classes cannot weaken the selected baseline,
and board defaults cannot weaken a class's stronger limit. For preferences, an
explicit class opinion takes precedence over board/built-in preferences. Equal
class preferences agree; differing class preferences have equal precedence and
produce a conflict with no winner. Class UUID order, file order and names never
break ties. An inherited or authored preference outside the resulting hard
bounds is also a conflict, with the affected preference returned as null. The
resolver does not silently clamp a value, invent a preference or relax a bound.
For example, raising minimum track width above the default preference requires
an explicit compatible preference to obtain a conflict-free result.

The result includes the sorted class set, addressed board, per-property `values`,
all applicable `contributions`, and structured `conflicts`. Contributions retain
the baseline plus each relevant class, including overridden preferences and
weaker limits, so the decision can be explained. Each class source names its
rule UUID and definition revision; board sources name the saved board-rule UUID,
and built-in sources are explicit. A command response also carries the captured
session revision. Consumers must retain snapshot/revision authority and reject
stale results through their normal publication boundary.

Contradictory hard bounds and impossible drill/ring/diameter combinations remain
visible in the result with conflicts. Such a result must not be consumed as a
valid rule configuration or treated as a successful design check. Resolution
does not change copper, connectivity, assignments, history or saved bytes.

The read-only native `Resolution::contribution_statuses(property)` helper labels
those same contributions Active, Overridden, LessRestrictive or Conflicting without
changing the values, serialized contract or source order. Equal class/baseline
preferences still follow class precedence; equal hard limits jointly define their
bound. Unresolved preferences have no active source. An active hard-bound source
alone does not mean cross-property conflicts permit using the whole configuration.

`Project::resolve_class_clearance(left, right, board)` returns a `PairResolution`
with the larger of the two independently resolved clearances, canonical
clearance contributions, and two object reports sorted by class set. Swapping
sides gives an identical result, including provenance and conflicts. Different
route preferences on different objects are valid; conflicting preferences within
one object's class set remain in that object's report and the pair's deduplicated
conflict list. Each object retains its own dimensions rather than acquiring the
other object's routing preferences. This slice supports board-default overrides
only, not pair-specific exceptions or request-local weakening overrides.

## Shared commands

| Command | Parameters and result |
| --- | --- |
| `net_classes.create` | `expected_revision`, `name`, sparse `rules`; allocates one stable ID at definition revision 1 |
| `net_classes.update` | `expected_revision`, `class`, `name`, complete replacement sparse `rules`; retains ID, increments definition revision on actual changes |
| `net_classes.remove` | `expected_revision`, `class`, optional `rebind`; refuses referenced definitions unless all references are atomically rebound to a different existing class |
| `net_classes.inspect` | No parameters; returns `net_classes` and unchanged session `revision` without preparing connectivity |
| `net_classes.resolve` | Required `classes` UUID array, optional `board` UUID and optional `other_classes`; returns `resolution` and unchanged session `revision` |

Both queries return their data through MCP `execute` even with `inspect: false`.
Normal project inspection includes a nonempty `net_classes` catalog. Commands
accept unique class IDs within the 256-class limit; the native resolver also
deduplicates repeated IDs. Edit failures, stale revisions, exhausted definition
revisions and no-op updates preserve the current snapshot/history. Undo/Redo
restore exact IDs and definition revisions. Read-only commands need no revision
guard. All commands are available through headless and live MCP, with the live
editor's ordinary modal/file-operation refusal policy.

For example, after inspecting the current revision:

```json
{"command":"net_classes.create","params":{"expected_revision":1,"name":"Power","rules":{"min_track_width_nm":400000,"preferred_track_width_nm":500000}}}
```

Inspect the returned catalog to obtain its class UUID, then pass that UUID in
`net_classes.resolve`'s `classes` array. Use fresh inspected revisions for later
edits rather than reusing the example's number.

## Storage and follow-on boundaries

The current project format stores the catalog with optional bindings,
parameters, generated numbers, part groups, profiles, pairs, locks and authored
electrical intent.
Board-owned bindings use the [current instance format](native-project-storage.md#board-instance-records).
The nonempty `net_classes` record is stored in `project.json`, with definitions sorted by UUID
and one definition per line. It extends the existing folder/occurrence vocabulary
and permits the supported optional no-connect and persistent-net records
together. Physical board, sheet, archive and library formats are unchanged.
Older project headers reject class records; formats 20/21 reject missing, null,
empty or invalid catalogs. The historical single-document encoder refuses to
discard classes.

Inspection does not migrate a legacy snapshot. A successful authored class edit
adopts current folder/occurrence metadata atomically when needed; Undo restores
the earlier snapshot. Untouched projects without classes retain their existing
encoding. Removing the last class omits the catalog and selects the format needed
by the remaining data. Canonical folder and `.pc` archive reopen/save preserve
IDs, revisions and bytes.

#301's [assignment contract](net-class-assignments.md) defines removal protection,
origins and topology reconciliation. #302's [routing, query and DRC consumers](net-class-consumers.md)
use this resolver with snapshot validity and explicit conflicts; #303 adds the
[shared editor workflow](../pcb/net-class-editor.md). Definitions alone do not assign
classes to nets: consumers use persistent assignments rather than inferring
bindings from class names.
[Part groups](part-groups.md) use the same identity rules for part
instances, with their own catalog record and membership commands.
