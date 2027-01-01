# Design rules

A design rule sets one dimension for the objects its scope selects. Rules
belong to the project and are saved in `project.json` beside the
[net classes](../formats/net-classes.md), so class rules can be written before a board
exists. A `boards` scope term limits a rule to chosen boards. Rules do not
change the [board defaults](board-rules.md) or the classes.

Copy and Cut leave design rules in the source project. Schematic fragments,
board circuits and reusable blocks do not carry them. A project created from
a template keeps its rules, with board selectors pointing to the copied boards.

Use `rules.inspect` to resolve one dimension on one board
object. This lookup does not combine rules for pairs of objects or change
routing and design checks; those consumers still use their existing defaults
and class resolution.

## Find the owner of a rule kind

Run `rules.kinds` with `{}` in an open project, including a schematic without
boards. This read-only command returns `revision`, `format` (`pcbcraft-rule-kinds/1`),
`evaluation` (`not_evaluated`) and a stable list `kinds`. Look up the `kind`
key, not its position. Each entry names one `owner` (the record family for
this kind), its `targets`, `unit` (null for references and sets) and the
`authoring_command` to use. A null command reserves vocabulary only: the kind
cannot be authored through the catalogue or passed to `rules.create`.

- `design_rule` lists the dimensions below with inclusive `minimum` and
  `maximum` input bounds and a `role` of minimum, maximum or preference.
  It describes scoped rules, not the source of a resolved value. Existing net
  classes and board defaults still have their own commands.
- `electrical_intent` includes working voltage, maximum continuous current and
  allowed temperature rise on a net or net class.
  Impedance, length and delay targets are reserved.
- `matching_group` points to [board matching groups](../formats/matching-groups.md)
  for length tolerance and intra-pair skew. These limits are not pair-class defaults.
- `pair_class` reserves pair targets, and `routing_policy` reserves layer,
  via and reference-net requirements. A logical reference requirement is
  distinct from [board reference planes](reference-planes.md).

Discovery does not inspect assignments, resolve conflicts or verify physical
support. Neither a width nor a layer name establishes impedance, delay or
reference coverage. Use the owner's inspection command for actual records.

## The rule record

| Field | Meaning |
| --- | --- |
| `id` | Stable UUID. It never changes when the rule or the objects it names are edited. |
| `revision` | 1 when created; increased by each update that changes a field. |
| `name` | Display name, 1–200 characters. Names need not be unique; the UUID identifies the rule. |
| `kind` | The dimension the rule sets, from the net-class property list: `clearance_nm`, `min_track_width_nm`, `edge_clearance_nm`, `min_annular_ring_nm`, `min_via_diameter_nm`, `max_via_diameter_nm`, `min_via_drill_nm`, `max_via_drill_nm`, `preferred_track_width_nm`, `preferred_via_diameter_nm` or `preferred_via_drill_nm`. The plated drill and slot limits of the net-class list are not rule kinds; set them as [board rules](board-rules.md) or net-class overrides. |
| `scope` | The objects the rule applies to (below). |
| `value_nm` or `rule_set` | Exactly one: an inline integer nanometre value in the kind's range, or the UUID of a named set supplying this kind. |
| `priority` | An integer from 0 to 4,294,967,295. Among rules of equal specificity a larger priority wins; priority never beats a more specific scope. |
| `enabled` | `{"live": bool, "full": bool}`: whether the rule is checked while editing, and in a full design check. The two are independent. |

### Scope

A scope is the AND of its present terms. Each set term is an OR of its ids.

| Term | Selects | Specificity |
| --- | --- | --- |
| (none: `{}`) | Every object in the project | project |
| `boards` | Objects on any listed board | board |
| `net_classes` | Objects whose net belongs to any listed class | class |
| `nets` | Objects on any listed persistent net | net |

Each list holds 1–256 distinct UUIDs from the corresponding project catalog.
Commands sort them; saved files keep them in ascending order. A scope with
all three terms selects objects on a listed board whose persistent net is
listed and belongs to a listed class. A retired net's saved UUID stays in
the scope; the rule does not silently transfer to its successors.

## Resolving a dimension

```json
{"command":"rules.inspect","params":{"resolve":{"board":"<board UUID>",
 "net":"<persistent net UUID>","kind":"clearance_nm","mode":"live"}}}
```

Use `live` or `full` to choose the enable flag. The board must exist. If you
supply a net it must be active; the lookup reads its current class bindings.
Omit `net` for an object without a persistent net: only project and board
rules can match. Of the enabled matches of the requested kind, the highest
level wins: net beats class, class beats board, and board beats project.
The most specific term determines the level, regardless of list length or
additional terms. Within a level, the highest priority wins. For each kind,
combine the rules tied at that level and priority:

- Take the largest minimum (including clearance and edge clearance). For
  example, 0.20 mm and 0.30 mm clearances together require 0.30 mm.
- Take the smallest maximum for via diameter and drill.
- Preferences must agree. A preference cannot relax a hard bound.

The result contains `revision`, the requested `level` and the complete `winner`
rule. Only when several rules supply the same effective value does the lowest
UUID choose which one to display. `contributors` lists the top-ranked inputs
(`kind`, `id`, `revision`, `value_nm`), grouped by kind and ordered by UUID
within each kind. It includes related inputs for reported conflicts.

Check `conflicts` for incompatible requirements involving this dimension.
Each entry names the `properties` and gives a `message`. For example, a via
minimum above its maximum leaves both unresolved. Conflicting preferences
are unresolved too, but a preference outside a hard limit leaves the hard
limit in force. An unresolved dimension has a null `winner` and retains its
`level`. With no match, both are null and both lists are empty.

## Named sets and class-pair cells

Create a set once, then reuse its UUID from `rules.inspect` in place of
`value_nm` on any number of rules. A set has a name and a nonempty `values`
map of the eleven rule kinds above, with net-class ranges and consistency checks.
Plated drill and slot limits cannot be stored in a named set.
It has no scope and never applies by itself. For example:

```json
{"command":"rules.create","params":{"expected_revision":5,
 "definition":{"name":"Isolation","values":{"clearance_nm":300000,"min_track_width_nm":250000}}}}
```

A unary scope reads the dimension named by `kind`. When it wins, `rules.inspect`
returns its `winner` with the effective `value_nm` and reference UUID, and the
source set as `rule_set` alongside it. Use the authored record from the list,
not the expanded winner, as the starting point for edits.

To assign a clearance to a matrix cell, use a `class_pair` of two distinct
class UUIDs. Their order does not matter. The only other selector allowed is
`boards`. The pair resolver has no mode switch, so use `clearance_nm` with
both checks enabled. These cells do not participate in unary lookup.

```json
{"command":"rules.create","params":{"expected_revision":6,
 "definition":{"name":"Power to logic","kind":"clearance_nm",
  "scope":{"class_pair":["<power UUID>","<logic UUID>"]},"rule_set":"<set UUID>",
  "priority":0,"enabled":{"live":true,"full":true}}}}
```

For each matching pair, a board-specific cell beats a project cell, and higher
priority wins next; equal-priority ties tighten to the strictest (largest)
clearance, with lowest rule UUID breaking ties only among equal clearances. To
override one pair, create a cell for that pair with `boards` and an inline
`value_nm` or another set.
`net_classes.resolve` with two class sets reports the selected `cells`,
including each authored rule, effective value and any source set. The
strictest selected value, existing `clearance_to` minima and both objects'
own clearance requirements all contribute to the final maximum.

To change a shared value, use `rules.update` with the set UUID as `rule` and
the complete replacement `name` and `values` as `definition`. All references
see the change together, in one undo step. The set's revision changes, not
the references' revisions. Remove references first before deleting the set
or dropping a dimension they use. Set and rule identities are not interchangeable.

## Current-based minimum width

```json
{"command":"rules.inspect","params":{"resolve":{"board":"<board UUID>",
 "net":"<active net UUID>","layer":"<copper layer UUID>","kind":"min_track_width_nm","mode":"full"}}}
```

`winner` and `level` still describe the saved rule. Use `value_nm` for the
resolved minimum: the larger of that winner and the calculated floor, or the
only available bound. If a saved preference falls below this floor, the
minimum-width query reports the conflict and lists the preference as a
contributor even when there is no saved minimum. The floor stays in force.
The `derived` report is null without a current or rise
target. A [net declaration](../formats/electrical-intent.md) of either input
takes precedence over class targets. Otherwise, classes that declare either
input must agree on both. Values from different owners are never combined.

For example, `derived.current_a` and `derived.rise_k` are exact decimal strings.
`source` names the net or classes. `layer`, `copper_class`, `thickness_nm`,
`thickness_basis` and `thickness_source` identify the stack inputs. Prefer
finished copper (including plating); if absent, use only explicitly stated
base foil thickness (`stated_base`), not weight or assumed plating. Nominal
values are estimates, not guaranteed minima. `method` and `constants` identify
IPC-2221A Figure 6-4: solve `A = (I / (k × ΔT^0.44))^(1/0.725)` in square
mils with `k` = 0.048 for outer or 0.024 for inner copper. Divide by thickness
in mils and round up to whole nanometres for `derived.value_nm`.

For 3 A and a 10 K rise on outer copper, the required area is about 74.2
square mils. With 35 µm stated base foil the estimate is 1.367 mm. For a
fictional stack with 46 µm minimum finished copper, the estimate is
1.040 mm (40.95 mil).

A computed estimate has `status: unverified`; it does not prove ampacity,
thermal performance, IPC-2152 compliance or isolation. `needs_review` (a split),
`conflicting_classes`, `incomplete_intent`, `layer_required`, `unknown_thickness`
or `out_of_range` leaves the resolved value null even with a saved winner.
A supplied layer must be copper on this board and is valid only for minimum
track width on an active net. The calculation does not edit the saved rules.
## Commands

Edits name boards only in a scope. Each edit
takes `expected_revision` and is one undo step. A refused edit changes nothing.

- `rules.create` takes `definition`: an object with `name`, `kind`, `scope`,
  `value_nm` or `rule_set`, `priority` and `enabled`; or `name` and `values`
  for a set. Each gets a fresh UUID and revision 1. A project can hold up to
  1,024 rules and sets combined, including disabled rules. At the limit, update an existing rule or remove one before creating another.
- `rules.update` takes the `rule` UUID and a complete replacement
  `definition`. An update that changes nothing adds no history.
- `rules.remove` takes the `rule` UUID.
- `rules.inspect` without `resolve` returns `revision`, `rules` and `sets`,
  each list in ascending UUID order. Both forms work in read-only sessions.
  Project inspection also lists `design_rules` and `rule_sets`.

```json
{"command":"rules.create","params":{"expected_revision":4,
 "definition":{"name":"Power clearance","kind":"clearance_nm",
  "scope":{"net_classes":["<class UUID>"]},"value_nm":400000,"priority":0,
  "enabled":{"live":true,"full":true}}}}
```

To turn off live checking only, update the rule with `"enabled":{"live":false,"full":true}`.

### Reusing rules on another project

`rules.export_set` packages inline unary rules with board rules and net classes for
`rules.import_set`, `rules.export_csv` / `rules.preview_csv_import` / `rules.import_csv` exchange
rules together with active class memberships in versioned CSV, and `rules.diff` compares two rule
set files. The portable formats, including the templates of `rules.export_template` and versioned
CSV, cannot represent named sets or class-pair cells, so these exports refuse projects containing
either. See [Rule sets](../formats/rule-sets.md).

### Removing a class that a rule names

`net_classes.remove` refuses a class that any rule scope names, even with
`rebind`, and lists the ids of those rules. Change or remove the rules first.
A rebind never rewrites a rule's scope.

## Storage

Rules are an optional `design_rules` record in `project.json` after the net
classes. They use `pcbcraft-project/68` or the format already required by other
features, such as `/69` for assembly variants. They add no format number.
Earlier project headers refuse the record, and builds that do
not know it refuse it as an unknown field. The record uses the oldest format
that expresses its content: `pcbcraft-design-rules/1` for inline rules
without a `nets` term, `pcbcraft-design-rules/2` when a rule has a `nets`
term, and `pcbcraft-design-rules/3` when the record holds a named set or a
class-pair cell, with or without `nets` terms. Each label must match the
content. Builds that read only `/1` refuse `/2` and `/3` records, and builds
that read only `/2` refuse `/3` records, but each still opens projects whose
record needs no newer format:

```json
  "design_rules": {"format":"pcbcraft-design-rules/1","rules":[
    {"id":"…","revision":1,"name":"Power clearance","kind":"clearance_nm","scope":{"net_classes":["…"]},"value_nm":400000,"priority":0,"enabled":{"live":true,"full":true}}
  ]},
```

Each rule is on its own line, in ascending UUID order. Named sets and class-pair
cells select `pcbcraft-design-rules/3`, the only format that stores a `sets` array.
A project without rules or sets omits the record, so its bytes are unchanged. Board documents do not change. See
[project storage](../formats/native-project-storage.md#design-rule-records).

### Opening a project in a build that reads only `/1`

Such a build refuses a project once it holds a net-scoped rule, and refuses a
recovery entry if either its recovery snapshot or its final replayed state holds
one (even if a later journaled edit removed the last net-scoped rule). A refused
open does not delete the project or recovery entry.

- **From a saved project:** Open the project in a build that reads `/2`, use
  Save As to write a separate compatibility copy at a new destination, and
  confirm that the save succeeded before editing so ordinary Save writes only to
  the compatibility copy while keeping the original untouched.
- **From a recovery entry:** Recover the entry in a build that reads `/2`. On
  desktop, completing a first Save As of the current recovered state adopts that
  destination and starts removing the source recovery entry
  ([opening abandoned work](../formats/native-project-storage.md#opening-abandoned-work));
  [headless recovery](../automation/headless-mcp.md#headless-recovery)
  `file.save_as` writes a copy without deleting the source entry.
  - **If replay stopped early (partial recovery, such as at a damaged journal
    record):** The desktop reports partial recovery, and the export contains
    only the last readable state, not necessarily the latest work. A successful
    desktop Save As still starts deleting the source recovery entry, so do not
    complete desktop Save As until you have preserved the source entry (for
    example, by closing without saving and backing up its files from the
    [recovery store](../formats/native-project-storage.md#unsaved-work-recovery-store),
    or by exporting with headless recovery) if you need to inspect its
    remaining journal.
  - **If the recovered final state still holds net-scoped rules:** Before
    editing any rules, use Save As to write a first, unchanged recovery export
    holding the recovered final state. On desktop, once that Save As completes
    and removes the source entry, this first export becomes the only durable
    copy of those recovered net-scoped definitions. Confirm that the save
    succeeded and verify that this unchanged export opens intact in a `/2`
    build matching the recovered final state before converting anything. Then
    use Save As again to write a separate compatibility copy at a second
    destination, confirm that the second save succeeded, and convert only that
    second copy—do not edit the first export in place and overwrite it with
    Save.
  - **If a later journaled edit removed the last net-scoped rule:** Recovery
    replays the journal and returns the final replayed state, so the recovered
    project and its export contain no net-scoped rules and do not preserve the
    earlier snapshot's removed net-scoped definitions. On desktop, completing
    that first Save As still starts removing the source recovery entry. Do not
    complete that Save As if you still need the earlier snapshot definitions
    (preserve the source entry first, or export with headless recovery).
    Otherwise, use Save As to save the recovered final state, confirm that the
    save succeeded, and verify that the export matches the recovered final
    state and opens in the `/1` build; because no net-scoped rules remain, it
    already writes `/1` (or omits `design_rules` if no rules remain) and needs
    no second compatibility copy.

When converting a compatibility copy that holds net-scoped rules, remove each
rule with a `nets` term, or replace its `nets` term with a board or class term,
and save that copy. It then uses `/1` (or omits `design_rules` if no rules
remain); verify that it opens in the `/1` build. Removing only the `nets` term
can make a rule apply to more objects, so check each replacement before saving.
Keep the original project (or, when the recovered final state held net-scoped
rules, the verified first recovery export) untouched.

A build that reads `/1` or `/2` but not `/3` likewise refuses a project once it
holds a named set or a class-pair cell, and refuses a recovery entry if either
its recovery snapshot or its final replayed state holds one (even if a later
journaled edit removed the last named set and class-pair cell). Follow the same
saved-project or recovery-entry steps above in a build that reads `/3`: preserve
the source recovery entry before desktop Save As on partial recovery or if you
still need earlier snapshot definitions, write and verify a first unchanged
recovery export in a `/3` build whenever the recovered final state still holds a
named set or class-pair cell (or still needs net-scoped rules converted for a
`/1` build), then make and convert only a separate compatibility copy. To convert that
copy, remove the class-pair cells, give each remaining rule that references a
set an inline `value_nm`, then remove the sets (and, for a `/1` build, also
convert any remaining `nets` terms as above), and save. The copy then uses `/2`
if a rule keeps a `nets` term, `/1` if only inline rules without `nets` remain,
or omits `design_rules` if no rules remain; verify that it opens in the target
build. Removing a cell can change the clearance between its two classes, so
check the affected pairs with `net_classes.resolve` before saving. Keep the
original project (or verified first recovery export) untouched.
