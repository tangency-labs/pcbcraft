# Design rules

A design rule sets one dimension for the objects its scope selects. Rules
belong to a board and are saved in its board document. They sit beside the
[board defaults](board-rules.md) and the project's
[net classes](net-classes.md); they do not change either one.

This page describes the rule record, its commands and its storage. Choosing a
winner among rules that match the same object, explaining that choice, and
reporting rule ids on check results are separate work under #77. Until that
work lands, routing and checks do not read these rules.

## The rule record

| Field | Meaning |
| --- | --- |
| `id` | Stable UUID. It never changes when the rule or the objects it names are edited. |
| `revision` | 1 when created; increased by each update that changes a field. |
| `name` | Display name, 1–200 characters. Names need not be unique; the UUID identifies the rule. |
| `kind` | The dimension the rule sets, from the net-class property list: `clearance_nm`, `min_track_width_nm`, `edge_clearance_nm`, `min_annular_ring_nm`, `min_via_diameter_nm`, `max_via_diameter_nm`, `min_via_drill_nm`, `max_via_drill_nm`, `preferred_track_width_nm`, `preferred_via_diameter_nm` or `preferred_via_drill_nm`. |
| `scope` | The objects the rule applies to (below). |
| `value_nm` | The value in integer nanometres, within the range command discovery lists for the kind. |
| `priority` | A non-negative integer. Among rules of equal specificity a larger priority wins; priority never beats a more specific scope. |
| `enabled` | `{"live": bool, "full": bool}`: whether the rule is checked while editing, and in a full design check. The two are independent. |

### Scope

A scope is the AND of its present terms. Each set term is an OR of its ids.

| Term | Selects | Specificity |
| --- | --- | --- |
| (none: `{}`) | Every object on the board | board |
| `net_classes` | Objects whose net belongs to any listed class | class |

A `net_classes` list holds 1–256 existing class UUIDs, each once. Commands sort
it; saved files keep it in ascending order. Later terms (layers and layer
groups, nets and other objects, part groups, regions) are added as further
optional fields, so a saved rule keeps its meaning when they arrive.

## Commands

All four commands take the board UUID from inspection as `board`. Each edit
takes `expected_revision` and is one undo step. A refused edit changes nothing.

- `rules.create` takes `definition`: an object with `name`, `kind`, `scope`,
  `value_nm`, `priority` and `enabled`, all required. The rule gets a fresh
  UUID and revision 1.
- `rules.update` takes the `rule` UUID and a complete replacement
  `definition`. An update that changes nothing adds no history.
- `rules.remove` takes the `rule` UUID.
- `rules.inspect` returns `revision`, `board` and `rules`, in ascending UUID
  order. Read-only sessions can run it. Project inspection also lists each
  board's `design_rules`.

```json
{"command":"rules.create","params":{"board":"<board UUID>","expected_revision":4,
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

A board with rules is saved with board format `pcbcraft-board/42` and a
`design_rules` record after the board defaults:

```json
  "design_rules": {"format":"pcbcraft-design-rules/1","rules":[
    {"id":"…","revision":1,"name":"Power clearance","kind":"clearance_nm","scope":{"net_classes":["…"]},"value_nm":400000,"priority":0,"enabled":{"live":true,"full":true}}
  ]},
```

Each rule is on its own line, in ascending UUID order. A board without rules
omits the record and keeps the format its other data needs, so its bytes are
unchanged. See [project storage](native-project-storage.md#design-rules).
