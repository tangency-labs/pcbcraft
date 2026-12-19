# Design rules

A design rule sets one dimension for the objects its scope selects. Rules
belong to the project and are saved in `project.json` beside the
[net classes](../formats/net-classes.md), so class rules can be written before a board
exists. A `boards` scope term limits a rule to chosen boards. Rules do not
change the [board defaults](board-rules.md) or the classes.

Copy and Cut leave design rules in the source project. Schematic fragments,
board circuits and reusable blocks do not carry them. A project created from
a template keeps its rules, with board selectors pointing to the copied boards.

Use `rules.inspect` to find the winning rule for one dimension on one board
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
- `electrical_intent` includes working voltage on a net or net class.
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
| `kind` | The dimension the rule sets, from the net-class property list: `clearance_nm`, `min_track_width_nm`, `edge_clearance_nm`, `min_annular_ring_nm`, `min_via_diameter_nm`, `max_via_diameter_nm`, `min_via_drill_nm`, `max_via_drill_nm`, `preferred_track_width_nm`, `preferred_via_diameter_nm` or `preferred_via_drill_nm`. |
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

## Finding the winner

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
additional terms. Within a level, the highest priority wins, then the lowest
rule UUID. The result contains `revision`, the complete `winner` rule and its
`level`. With no match, `winner` and `level` are both null.

## Named sets and class-pair cells

Create a set once, then reuse its UUID from `rules.inspect` in place of
`value_nm` on any number of rules. A set has a name and a nonempty `values`
map using the same dimensions, ranges and consistency checks as a net class.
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

For each matching pair, a board-specific cell beats a project cell; ties
use highest priority, then lowest rule UUID. To override one pair, create a
cell for that pair with `boards` and an inline `value_nm` or another set.
`net_classes.resolve` with two class sets reports the selected `cells`,
including each authored rule, effective value and any source set. The
strictest selected value, existing `clearance_to` minima and both objects'
own clearance requirements all contribute to the final maximum.

To change a shared value, use `rules.update` with the set UUID as `rule` and
the complete replacement `name` and `values` as `definition`. All references
see the change together, in one undo step. The set's revision changes, not
the references' revisions. Remove references first before deleting the set
or dropping a dimension they use. Set and rule identities are not interchangeable.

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

Such a build refuses the whole project, or a recovery entry, once it holds a
net-scoped rule. Nothing is lost: open the project or recover the entry in a
build that reads `/2`, and use Save As to make a separate copy. In the copy,
remove each rule with a `nets` term, or replace its `nets` term with a board or
class term, and save. The copy then uses `/1`. Removing only the `nets` term can
make a rule apply to more objects, so check each replacement before saving.
Keep the original project, which still holds the latest work.

A build that reads `/1` or `/2` but not `/3` likewise refuses a project that
holds a named set or a class-pair cell. Make the copy the same way in a build
that reads `/3`: give each rule that references a set an inline `value_nm`,
remove the class-pair cells, then remove the sets, and save. The copy then
uses `/2` if a rule keeps a `nets` term, and `/1` otherwise. Removing a cell
can change the clearance between its two classes, so check the affected pairs
with `net_classes.resolve` before saving.
