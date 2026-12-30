# Net-class catalog and dimensional resolution

Issue [#300](https://github.com/tangency-labs/pcbcraft/issues/300) supplies a
project-wide catalog and a resolver for explicitly supplied class sets. Classes
can be authored in a schematic-only project without creating a board or a
stackup. [Persistent assignments](net-class-assignments.md) now bind those IDs to
meaningful nets through shared commands. [Routing, clearance queries and DRC](net-class-consumers.md)
consume those assignments; the [shared editor workflow](../pcb/net-class-editor.md) authors
and inspects them from schematic and PCB views.

## Authored definitions

The catalog has a `format` and a `definitions` array. It uses
`pcbcraft-net-classes/7` for plated drill or slot width overrides, or
`pcbcraft-net-classes/6` for class-to-class clearances without those overrides.
Otherwise it uses `pcbcraft-net-classes/2` with [thermal settings](#class-thermal-settings)
and `pcbcraft-net-classes/1` without them. A definition may also carry
optional [authored electrical intent](electrical-intent.md), which remains
separate from `rules` and does not change the catalog format.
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
| `edge_clearance_nm` | Copper versus the addressed board outline, including the fill of zones on the net | Largest applicable minimum |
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

## Class thermal settings

A definition's optional `thermal` object sets how pads of the class's nets join
copper zones of the same net, so one class edit replaces adjusting each zone or
pad. It mirrors the zone's own settings, with the same names, values and range:

| Field | Values | Replaces the zone's |
| --- | --- | --- |
| `connection` | `thermal`, `solid` or `none` | `connection` |
| `thermal_gap_nm` | 10000–10000000 nm | `thermal_gap_nm` |
| `spoke_width_nm` | 10000–10000000 nm | `spoke_width_nm` |

Each field is optional; an omitted field has no class opinion, and an empty
object is not stored. Spoke angle is pad-relative and stays a pad or footprint
setting. Required and prohibited pour policy and its checks are a follow-up in
[#304](https://github.com/tangency-labs/pcbcraft/issues/304); class thermal
settings never create zones or change zone outlines.

For a pad joining a zone, each setting is taken from the first of these that
sets it:

1. The pad's own override.
2. Its footprint's override.
3. The classes bound to the zone's net.
4. The zone's own setting.

Classes have equal precedence among themselves. A setting on which every
authoring class agrees resolves to that value. A setting on which they disagree
has no class value, so the zone's own setting applies; the disagreement is
reported, not broken by class UUID order, file order or name. Thermal settings
apply only to the pad's relief to same-net fill. Clearance from fill to other
nets still uses the larger of the board, object class and zone clearance, and a
`none` connection still isolates the pad by at least the board clearance, so
class thermal settings never weaken a hard clearance limit.

Class intent follows the zone net's saved identity and its class bindings, so a
class or assignment edit from the schematic reaches the board without an Update
PCB step. The edit replaces only the project catalog or net registry: zone records
and the board document are unchanged, and any completed fill becomes pending until
the next refill, as for other class edits.

## Maximum via count

A class definition may also set an optional `max_via_count` (integer `0` to `1000`,
where `0` forbids vias on the net). Omission means no class limit.

When a net belongs to several classes, hard maximums intersect by taking the
smallest applicable `max_via_count`, matching `max_via_diameter_nm` and
`max_via_drill_nm`. Design rule checks (`pcb.check_design`) evaluate each net's
own classes without leaking limits across shorted islands; see
[Maximum via count](../pcb/board-rules.md#maximum-via-count).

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
all applicable `contributions`, and structured `conflicts`. When a class in the
set has thermal settings, `thermal` adds the agreed `values`, each authoring
class's `contributions` (`rule`, `revision` and its `thermal` object) and the
`conflicts` list of contested settings (`connection`, `thermal_gap_nm`,
`spoke_width_nm`); it is omitted otherwise. When a class in the set has a
`max_via_count`, `max_via_count` adds the effective minimum `max_via_count` and
each authoring class's `contributions` (`rule`, `revision` and `max_via_count`);
it is omitted otherwise. Contributions retain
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
and the class-to-class minimums below, not request-local weakening overrides.

### Class-to-class clearance

A class can name another class and the minimum copper spacing between them, in
its optional sparse `clearance_to` object (other class UUID to integer
nanometres). For example, Mains needs 1.5 mm and SELV 0.2 mm on their own, but
Mains copper must stay 6 mm from SELV copper. Before this, the only way to say so
was to give Mains a 6 mm clearance, which also forced 6 mm between two Mains nets.

`resolve_class_clearance` applies an entry when a class of one object names a
class of the other object, in either direction. The pair clearance is the largest
of both objects' own clearances and every applicable entry, so an entry only
tightens; an entry smaller than either own clearance has no effect. Applicable
entries are returned in `class_pairs` (holder `rule`, its `revision`, the `other`
class and `value_nm`); the field is omitted when no entry applies, so other
results are unchanged. Single-object resolution never uses entries.

An entry must name a different existing class with a clearance in the
`clearance_nm` range. `net_classes.create` accepts `clearance_to`;
`net_classes.update` replaces it when given and keeps the current entries when it
is omitted, and `{}` clears them. `net_classes.remove` refuses a class that
another class's entry names, even with `rebind`, and lists those classes; change
or clear those entries first. Routing, clearance queries, DRC and zone refill apply the same symmetric minimum
for copper spacing. A stricter board, pad or zone clearance still wins. Refill
zones after changing or removing an entry to see the updated copper.

## Shared commands

| Command | Parameters and result |
| --- | --- |
| `net_classes.create` | `expected_revision`, `name`, sparse `rules`, optional `clearance_to` and `thermal`, optional `max_via_count` (`0`–`1000` or `null`); allocates one stable ID at definition revision 1 |
| `net_classes.update` | `expected_revision`, `class`, `name`, complete replacement sparse `rules`, optional complete replacements `clearance_to` and `thermal`; omitting either keeps its settings and `{}` clears them; optional `max_via_count` (omitting keeps, `null` clears); retains ID, increments definition revision on actual changes |
| `net_classes.remove` | `expected_revision`, `class`, optional `rebind` and `dry_run`; a preview lists net assignments without editing. Real removal refuses a class referenced by net assignments or parallel run limits unless those references are atomically rebound to a different existing class. Refuses a class named by another class's `clearance_to`, or by a [design rule](../pcb/design-rules.md) scope, even with `rebind`. |
| `net_classes.inspect` | No parameters; returns `net_classes` and unchanged session `revision` without preparing connectivity |
| `net_classes.resolve` | Required `classes` UUID array, optional `board` UUID and optional `other_classes`; returns `resolution` and unchanged session `revision` |

The command API version does not change: `clearance_to` is optional and `class_pairs`
is omitted when no entry applies. Even with `rebind`, removal is refused if another
class's `clearance_to` or a design rule's scope names the class.

Both queries return their data through MCP `execute` even with `inspect: false`.
Normal project inspection includes a nonempty `net_classes` catalog. Commands
accept unique class IDs within the 256-class limit; the native resolver also
deduplicates repeated IDs. Edit failures, stale revisions, exhausted definition
revisions and no-op updates preserve the current snapshot/history. Undo/Redo
restore exact IDs and definition revisions. The `inspect` and `resolve` queries
need no revision guard. A removal preview is the exception: `dry_run: true` still
requires the current `expected_revision`, an existing source and, if supplied, a
different existing replacement. It returns `references` and the unchanged
`revision`, including with MCP `inspect: false`, preserving the snapshot and
both history stacks. This is a reference query, not a
simulation of final edit validation. All commands are available through headless
and live MCP, with the live editor's ordinary modal/file-operation refusal policy.
See [removal and assignment semantics](net-class-assignments.md) for the typed
refusal payload.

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
The nonempty `net_classes` record is stored in `project.json`, with definitions
sorted by UUID and one definition per line. Its format is `pcbcraft-net-classes/6`
when at least one class has a `clearance_to` entry and none has a drill or slot override.
Readers that know only formats 1 or 2 refuse format 6 rather than drop the entries,
and a catalog whose format does not match its entries is refused.
The catalog extends the existing folder/occurrence vocabulary
and permits the supported optional no-connect and persistent-net records
together. Physical board, sheet, archive and library formats are unchanged.
Older project headers reject class records; formats 20/21 reject missing, null,
empty or invalid catalogs. The historical single-document encoder refuses to
discard classes.

A plated drill or slot width override on any class selects `pcbcraft-project/84` (`/85` while a
project without a board has [matching groups](matching-groups.md#groups-before-there-is-a-board), `/86` while a net or class has a
[current or temperature-rise target](native-project-storage.md#authored-electrical-intent), `/87` while an output recipe contains a panel, or `/88` while a component carries BOM-only parts)
and `pcbcraft-net-classes/7`, unless a via limit selects the newer formats below. Project format 84 and catalog format 7 require
at least one such override, and earlier versions reject these properties. Under
`pcbcraft-project/84`, projects that own review comments carry `"comments": true`.
Decoupling, voltage rating rules, ERC waivers and custom placement columns are optional in format 84.
Removing the last override restores the formats required by the remaining data.

Thermal settings require at least `pcbcraft-project/75` and `pcbcraft-net-classes/2`.
Catalog formats 6 and 7 can also carry them. Without class-to-class clearances,
drill or slot overrides, the catalog uses format 2 for thermal settings and format 1
otherwise. An older build reports that the project was saved by a newer version.

A maximum via count on any class selects `pcbcraft-project/89` and `pcbcraft-net-classes/8`.
Both formats require at least one such limit, and earlier versions reject the field.
Every earlier record is optional under them: thermal settings, class-to-class clearances,
drill or slot overrides, decoupling, voltage rating rules, ERC waivers, custom placement
columns, the matching groups of a project without a board, current or temperature-rise
targets, panel recipes and BOM-only parts. Clearing the last limit
restores the formats required by the remaining data.

An older build reports a `/89` project as saved by a newer version. This also applies to the
[unsaved-work recovery store](native-project-storage.md#unsaved-work-recovery-store). With desktop
**Recovery snapshots** on, an edit that sets a via limit can record a `/89` snapshot or edit
before the first Save, and an older build refuses to replay that entry. The refusal leaves the
entry intact. Recover it with a build that reads `/89`, or copy the recovery files to a separate
location first: **Keep for later** does not prevent automatic cleanup.

Inspection does not migrate a legacy snapshot. A successful authored class edit
adopts current folder/occurrence metadata atomically when needed; Undo restores
the earlier snapshot. Untouched projects without classes retain their existing
encoding. Removing the last class omits the catalog and selects the format
needed by the remaining data.
Canonical folder and `.pc` archive reopen/save preserve IDs, revisions and bytes.

#301's [assignment contract](net-class-assignments.md) defines removal protection,
origins and topology reconciliation. #302's [routing, query and DRC consumers](net-class-consumers.md)
use this resolver with snapshot validity and explicit conflicts; #303 adds the
[shared editor workflow](../pcb/net-class-editor.md). Definitions alone do not assign
classes to nets: consumers use persistent assignments rather than inferring
bindings from class names.
[Part groups](part-groups.md) use the same identity rules for part
instances, with their own catalog record and membership commands.
