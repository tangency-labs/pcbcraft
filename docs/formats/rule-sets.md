# Rule sets

A rule set is one JSON file with the rules of a board: its limits, the net
classes and the scoped design rules. Export it from one project and import it into another, or keep
it as a company standard. Export and import are available on the command line and
[through MCP](../mcp.md); there is no window for them yet.

Export uses `pcbcraft-rule-set/3` if any rule has `scope.nets`, whether or not the file also
has drill or slot limits. Without net scopes, export uses `pcbcraft-rule-set/2` when
`board.values` has a non-default minimum or maximum
for a plated or non-plated drill diameter or slot width, or a net class sets a plated drill or
slot limit (even a zero minimum). Otherwise export uses `pcbcraft-rule-set/1`. Via limits and
hole spacing alone do not require `/2`. Reset the board limits to their defaults (0 and 100 mm)
and remove the class overrides and net scopes to export `/1` again.

On import the tag must match the contents. Omit the eight board drill and slot fields when
all are at their defaults. A `/1` file cannot include even a default-valued one. A `/2` file
must contain a non-default board limit or a class override for these openings.

## Reuse rules on another project

On the command line:

```sh
pcbcraft-cli rules export source.pc rules.json
pcbcraft-cli rules preview target.pc rules.json
pcbcraft-cli rules import target.pc rules.json target-with-rules.pc
pcbcraft-cli rules diff before.json after.json [--json]
pcbcraft-cli rules export source.pc rules.csv --csv
pcbcraft-cli rules preview target.pc rules.csv --csv [--remove-missing] [--looser]
pcbcraft-cli rules import target.pc rules.csv target-with-rules.pc --csv [--remove-missing] [--looser]
pcbcraft-cli rules export source.pc template.json --template
pcbcraft-cli rules preview target.pc template.json --template [--bindings bindings.json] [--remove-missing] [--looser]
pcbcraft-cli rules import target.pc template.json target-with-rules.pc --template [--bindings bindings.json] [--remove-missing] [--looser]
```

`import` writes a new project and never changes the one it reads. `preview` and `import` list every
difference, and exit with 3 when the import is refused. Add `--remove-missing` or `--looser` for the
options below (`remove_missing` and `apply_looser_limits`), `--csv` for the versioned CSV format
below, or `--template` (with optional `--bindings FILE`) to apply a rule template by explicit
reference. `diff` compares two rule set files
without opening a project and lists each changed rule once; add `--json` for the structured output.

Through MCP, as one Undo step in the open project:

1. Open the project that has the rules and run `rules.export_set`. Save the returned `rule_set`
   object as a JSON file.
2. Open the other project and run `rules.preview_set_import` with that object as `document`. Read
   `rows`, `unresolved` and `errors`. Nothing changes yet.
3. Run `rules.import_set` with the same `document` and options, the preview's `acceptance` and
   `revision` (as `expected_revision`).

```json
{"command":"rules.preview_set_import","params":{"document":{"format":"pcbcraft-rule-set/1","…":"…"}}}
{"command":"rules.import_set","params":{"document":{"format":"pcbcraft-rule-set/1","…":"…"},
  "expected_revision":12,"acceptance":"<64 characters from the preview>"}}
```

The import is one Undo step. If anything is wrong, nothing changes. Importing the same file again
changes nothing and adds no Undo step.

## Templates without object names

To share the engineering rules without the project's names or UUIDs, write a **template**:

```sh
pcbcraft-cli rules export source.pc template.json --template
```

Over MCP, run `rules.export_template` with an optional `board` and save the returned `template`
object. Both exports are read-only. A template is **not** a bound rule set: its local slots have
no destination until you bind them explicitly when applying the template.

### Applying a template by reference

A template is applied only by explicit reference — never by name or position matching:

```sh
pcbcraft-cli rules preview target.pc template.json --template --bindings bindings.json
pcbcraft-cli rules import target.pc template.json target-with-rules.pc --template --bindings bindings.json
```

Over MCP:

1. Run `rules.preview_template_apply` with `template`, optional `bindings` (needed whenever the
   template has net classes, scoped rules, active net slots, or extra board slots), and optional
   `remove_missing` / `apply_looser_limits`. Nothing changes yet. The preview returns:
   - `mapping`: resolved destination references for `boards`, `net_classes`, `nets` and `scoped_rules`;
   - `rows`: flat change rows (including `kept` tighter limits and their `reason`);
   - `diff`: structured per-rule net change diff (`entries` listing each added, changed or removed
     board, net class and scoped rule once with `fields`, plus `summary`);
   - `unresolved` and `errors`: every missing, inactive, out-of-range or duplicate binding or
     validation error;
   - `acceptance`: SHA-256 digest bound to this template, bindings, options and board state, or
     `null` when refused.
2. Run `rules.apply_template` with the same `template`, `bindings`, options, `expected_revision`
   and `acceptance`. All accepted changes commit in one Undo step. A `{"create": "<Name>"}` target
   requests a fresh record ID on every apply rather than matching an existing record by name. To
   re-apply as a no-op on an unchanged project (empty diff, no Undo step), replace any `create`
   targets with the resulting destination UUIDs and request a fresh preview first.

`bindings` maps canonical zero-based slot keys to destination references:

```json
{
  "boards": {"0": "<target board UUID>"},
  "net_classes": {
    "0": "<existing class UUID>",
    "1": {"create": "High speed"}
  },
  "nets": {"0": "<active persistent net UUID>"},
  "scoped_rules": {
    "0": {"create": "High-speed width"}
  }
}
```

- Board slot `0` defaults to the addressed board when omitted; if supplied, it must match the
  addressed board. Any higher board slot referenced by a scoped rule must bind to an existing
  board UUID.
- Net class and scoped rule slots bind to an existing UUID (preserving the destination record's
  display name and electrical intent) or `{"create": "<Name>"}` to allocate a fresh UUID on apply.
- Net slots bind only to active persistent net UUIDs.
- Duplicate target UUIDs across slots in the same section, unbound slots, extra unused slots,
  missing/inactive targets, contradictory combined limits, or in-use class removals are refused
  without changing the project.

### Template document format

An exported template (`pcbcraft-rule-template/1`) looks like this:

```json
{
  "format": "pcbcraft-rule-template/1",
  "net_classes": [
    {"rules": {"clearance_nm": 200000}, "clearance_to": {"1": 400000}},
    {"rules": {"min_track_width_nm": 120000}}
  ],
  "scoped_rules": [
    {
      "kind": "min_track_width_nm", "scope": {"boards": [0], "net_classes": [1], "nets": [0]},
      "value_nm": 300000, "priority": 1, "enabled": {"live": true, "full": true}
    }
  ]
}
```

The first class requires 400000 nm clearance to the second. The width rule only selects net slot 0
on the exported board and in the second class. Removing any of those terms would widen its scope.

- `net_classes` and `scoped_rules` are required arrays, possibly empty, ordered by source ID on
  export. Positions count from zero. Class references in scopes, `clearance_to` keys and parallel
  runs point into `net_classes`. A null in a parallel run still means any net.
- Board and net slots are separate sequences without gaps. Board 0 is reserved for the exported
  board. Other boards and nets get slots in order of first use. A repeated slot of the same kind
  refers to the same object throughout this file, not across independent exports. Present scope
  lists are nonempty, ascending and free of duplicates.
- The optional `board` section and rule values use the same fields, integer nanometres and checks
  as a rule set, including drill and slot limits. A board without saved rules has no `board`
  section. Otherwise all 11 base values are written, even those equal to the built-in defaults.
  Neither the rule set nor the template includes fabrication profiles or class memberships.

The [template schema](../schemas/rule-template-v1.schema.json) uses the dimension definitions in
[the rule set schema](../schemas/rule-set.schema.json); register both by `$id`. The engine's
`RuleTemplate::decode` also checks slot references, value ranges and the 1 MiB size limit.

## CSV export and import (rules and class membership)

To edit or exchange a board's rules alongside its active net-class memberships in spreadsheet or
tabular tooling, use the versioned CSV format `pcbcraft-rules-csv/1`:

```sh
pcbcraft-cli rules export source.pc rules.csv --csv
pcbcraft-cli rules preview target.pc rules.csv --csv
pcbcraft-cli rules import target.pc rules.csv target-with-rules.pc --csv
```

Over MCP:

1. Run `rules.export_csv` to get `csv` (`pcbcraft-rules-csv/1` UTF-8 text).
2. Run `rules.preview_csv_import` with `csv` (and optional `remove_missing` /
   `apply_looser_limits`). Nothing changes yet; unresolved net or class references are listed under
   `unresolved` and set `acceptance` to null.
3. Run `rules.import_csv` with the same `csv`, options, `expected_revision` and `acceptance` to
   apply all rule and class-membership changes in one Undo step.

The CSV uses RFC 4180 quoting, CRLF line endings (both LF and CRLF, with optional UTF-8 BOM, are
accepted on import), CWE-1236 formula guarding on text cells (losslessly reversed on import), and
a 1 MiB size limit. All lengths are integer nanometres using the exact same field names and
validators as the JSON rule set.

Fixed 12-column header:

`record_type,id,name,field,value,length_nm,priority,enabled_live,enabled_full,scope_boards,scope_net_classes,scope_nets`

| `record_type` | Columns used | Meaning |
| --- | --- | --- |
| `meta` | `id`, `name`, `field="format"`, `value="pcbcraft-rules-csv/1"` | Required version header, `source_board` UUID and rule-set name |
| `meta` | `field="sections"`, `value` (`;`-separated subset of `board;net_classes;scoped_rules;class_memberships`) | Optional explicit list of present sections (allows empty sections with `remove_missing`) |
| `board_value` | `field`, `value` | One board default dimension (all 11 base fields required when `board` is present; non-default drill/slot limits included) |
| `board_hole_spacing` | `field`, `value` | Optional `hole_to_hole_nm` or `hole_to_copper_nm` |
| `board_solder_mask` | `field`, `value` | Optional `min_mask_sliver_nm` |
| `board_parallel_run` | `field` (`same`\|`neighboring`), `value` (`gap_nm`), `length_nm`, `scope_net_classes` (`<class_a>;<class_b>`, `*` for any net) | Board parallel-run limit |
| `net_class` | `id`, `name` | Declares a net class (even when it has no dimension overrides) |
| `net_class_rule` | `id`, `field`, `value` | One dimensional property on a declared class |
| `net_class_clearance` | `id`, `field` (other class UUID), `value` | Pairwise minimum clearance to another class |
| `net_class_thermal` | `id`, `field` (`connection`\|`thermal_gap_nm`\|`spoke_width_nm`), `value` | Class thermal setting |
| `scoped_rule` | `id`, `name`, `field` (`kind`), `value` (`value_nm`), `priority`, `enabled_live`, `enabled_full`, `scope_boards`, `scope_net_classes`, `scope_nets` | One scoped design rule (`;`-separated UUID lists in scope columns) |
| `class_membership` | `id` (active net UUID), `value` (class UUID) | Assigns an active persistent net to a net class |

Class-membership import rules:

- Net IDs are persistent active net UUIDs and are never matched by display name; missing or
  inactive destination nets are listed under `unresolved` (`section: "class_memberships"`) and
  stop the import.
- Class IDs follow the same ID-or-unique-name matching as rule sets.
- Omitting the `class_memberships` section leaves existing memberships untouched.
- Without `remove_missing`, existing memberships stay and CSV entries are added while preserving
  inherited binding origins. With `remove_missing`, removing a membership from a class that
  enforces hard limits (directly, via a pairwise clearance in either direction, via an active
  limiting scoped rule, or via a parallel-run limit) is listed as `kept` unless
  `apply_looser_limits` is also set.
- Fabrication profiles, stackups, and electrical intent remain outside the CSV: fabrication
  profiles and stackups are never modified by import, surviving classes and nets retain their
  authored electrical intent, and removing a class with `remove_missing` also removes its
  class-level intent.

## The file

```json
{
  "format": "pcbcraft-rule-set/1",
  "name": "Four-layer defaults",
  "source_board": "<board ID>",
  "board": {
    "values": {"clearance_nm": 150000, "min_track_width_nm": 120000, "…": "all 11 base fields"},
    "hole_spacing": {"hole_to_hole_nm": 250000},
    "solder_mask": {"min_mask_sliver_nm": 100000},
    "parallel_runs": [
      {"classes": ["<class ID>", null], "layers": "same", "gap_nm": 300000, "length_nm": 20000000}
    ]
  },
  "net_classes": [
    {
      "id": "<class ID>",
      "name": "High speed",
      "rules": {"clearance_nm": 200000},
      "clearance_to": {"<other class ID>": 400000},
      "thermal": {"connection": "solid"}
    }
  ],
  "scoped_rules": [
    {
      "id": "<rule ID>",
      "name": "Wide tracks",
      "kind": "min_track_width_nm",
      "scope": {"boards": ["<board ID>"], "net_classes": ["<class ID>"]},
      "value_nm": 300000,
      "priority": 1,
      "enabled": {"live": true, "full": true}
    }
  ]
}
```

| Part | Contents |
| --- | --- |
| `source_board` | The board the file came from. In a rule's `scope.boards` it stands for the board you import into |
| `board` | The [board rules](../pcb/board-rules.md), with the fields `pcb.set_rules` takes. `null` in a parallel run limit means any net |
| `net_classes` | The [net classes](net-classes.md), with the fields `net_classes.create` takes |
| `scoped_rules` | The [design rules](../pcb/design-rules.md), with the fields `rules.create` takes |

Readers that only support `/1` or `/2` cannot import `/3` files. Net IDs are kept exactly,
not mapped by name. If any ID
is missing or inactive in the destination, preview lists it under `unresolved` with the rule name
and `scope.nets`, and import is refused without changing the project.

`board`, `net_classes` and `scoped_rules` are optional. A missing section says nothing about its
rules, and an import leaves that part of the project alone. An empty list says there are none. A
board without rules of its own is exported without `board`. A `board` section is complete: leaving
out `hole_spacing`, for example, means the board has no such limit.

Lengths are whole nanometres. The values are checked as the commands above check them. A file over
1 MiB, repeated keys, unknown fields, unknown scope terms and other format versions are refused.

The standalone [JSON Schema](../schemas/rule-set.schema.json) covers `/1` and `/2` only, not `/3`. The reader
also checks what a schema cannot: IDs that repeat, limits that contradict each other, the size, and
that numbers are written without a decimal point (`150000`, not `150000.0`).
It covers both formats. Readers that only support `pcbcraft-rule-set/1` refuse `/2` files. IDs are
lowercase with hyphens in the schema, as the program writes them.

The file does not have:

- which nets are in a class, differential pairs, matching groups, zones, keepouts, decoupling and
  waivers, because they belong to one design;
- electrical intent such as a class's working voltage or per-net electrical length bounds. An
  import keeps what the project has;
- [fabrication profiles](fabrication-profiles.md), the stackup and other board setup.

## How records are matched

| Record | Match |
| --- | --- |
| Board | The file's `source_board` is the board you import into. Any other board ID has no match |
| Net class | By ID. Otherwise by name, if the file and the project each have exactly one class with it |
| Design rule | By ID only |

A class or rule without a match is added and keeps the ID from the file, so the next import finds it
again. References to a class in `clearance_to`, parallel run limits and scopes follow it. If a class
name could mean more than one class, or a reference has no match, it is listed as unresolved and the
import is refused.

## Limits are not loosened

By default, the import keeps a limit that the file would make less strict:

- a minimum the file lowers or leaves out, such as clearance, annular ring, hole spacing or mask
  sliver;
- a maximum the file raises, such as the largest via drill;
- a parallel run limit, unless the file has one for the same or more nets with at least the same
  gap and at most the same length;
- a [design rule](../pcb/design-rules.md), where the file has a looser value, leaves out some of the
  boards, net classes or nets it applies to, switches off one of its checks, or changes its kind.
  The rest of the file's version is taken, except when the kind differs: then the whole rule stays.

For each scope term, an omitted list covers every ID. Changing nets A and B to A alone, or adding
an A-only filter where there was none, keeps the original scope unless `apply_looser_limits` is on.
The preview explains the loss of coverage in either case. The reverse changes widen coverage and
need no override.

This covers the board's saved rules, the limits of a class the project already has, with its
spacing to other classes, and the design rules the project already has. A board that still uses the
built-in defaults has no limits of its own to keep, so it takes the file's. The preview then lists
each limit that gets looser than its default as `changed`, next to the `added` board rules.
Preferred sizes, thermal settings and design rules with both checks off are not limits and take the
file's value.

Each design rule is compared with its own earlier version. The import does not work out which rule
wins for each object, so a new priority, a wider scope or an added rule can still give some objects
a looser limit. Those are listed as `changed` or `added`.

The preview lists each such limit as `kept`. Set `apply_looser_limits` to take the file's values;
they are then listed as `changed` or `removed`, and `reason` says what gets looser. If
a kept limit contradicts another value of the file, such as a preferred width below the kept minimum,
the import is refused with the reason.

## Remove what the file does not have

Classes and design rules that only the project has stay. Set `remove_missing` to remove them, in the
sections the file has. A design rule that limits something is listed as `kept` and stays, unless
`apply_looser_limits` is set too. A class that still has nets, or that a remaining rule, class or
parallel run limit names, is never removed: the import is refused, and the message names the class
and what uses it. Parallel run limits do not depend on this option.

## Commands

`rules.export_set`, `rules.export_template`, `rules.preview_template_apply`, `rules.apply_template`,
`rules.preview_set_import`, `rules.import_set`, `rules.export_csv`, `rules.preview_csv_import` and
`rules.import_csv` take an optional `board`, and need a project with a board. `rules.diff` compares
two documents directly and needs no open project.

| Command | Parameters | Returns |
| --- | --- | --- |
| `rules.export_set` | `name`, the project's name when omitted | `revision` and `rule_set` |
| `rules.export_template` | No extra parameters | `revision` and `template` |
| `rules.preview_template_apply` | `template`, `bindings`, `remove_missing`, `apply_looser_limits` | Slot `mapping`, `rows`, structured `diff` (`entries` and `summary`), `unresolved`, `errors` and `acceptance`. Edits nothing |
| `rules.apply_template` | The same, with `acceptance` and `expected_revision` | The project, as other edits do |
| `rules.preview_set_import` | `document`, `remove_missing`, `apply_looser_limits` | The preview below. Edits nothing |
| `rules.import_set` | The same, with `acceptance` and `expected_revision` | The project, as other edits do |
| `rules.diff` | `before` and `after` documents | `revision`, `mapping`, `entries` (each changed rule once, with `fields`) and `summary` (`added`, `changed`, `removed`) |
| `rules.export_csv` | `name`, the project's name when omitted | `revision` and `csv` (`pcbcraft-rules-csv/1`) |
| `rules.preview_csv_import` | `csv`, `remove_missing`, `apply_looser_limits` | The preview below (including `class_memberships` rows). Edits nothing |
| `rules.import_csv` | The same, with `acceptance` and `expected_revision` | The project, as other edits do |

Read-only sessions can export and preview JSON, template and CSV imports, and diff JSON rule sets.

| Field of the preview | Meaning |
| --- | --- |
| `mapping` | What each ID in the file stands for: `name`, `file`, `project`, and `by`, which is `board`, `id`, `name` or `added` |
| `rows` | Each difference: `section`, `name`, `id`, `change` (`added`, `changed`, `removed` or `kept`), `field`, `before`, `after` and `reason`. `field` is null when the row is about the whole record |
| `unresolved` | Classes and references without a match: `section`, `name`, `field`, `reference` and `message` |
| `errors` | Why the combined rules cannot be used, or why the project refuses the edit, such as a size limit or stored teardrops |
| `acceptance` | The code `rules.import_set` needs, or null when the import would be refused |

The acceptance code fits only this document, these options and this state of the project. After any
edit, preview again.
