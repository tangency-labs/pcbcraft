# Native symbol schema

Symbols own schematic drawings, logical terminals, electrical types and units.
They do not own footprints, package mappings or manufacturer identities. A
[part definition](part-schema.md) references an exact symbol revision and its
package choices; a placed part instance owns the reference and value.

The machine-readable schemas describe canonical standalone library files:

| Format | Schema | Additional fields |
| --- | --- | --- |
| `pcbcraft-symbol/1` | [Version 1](../schemas/symbol-v1.schema.json) | Existing drawings, terminals and one schematic unit |
| `pcbcraft-symbol/2` | [Version 2](../schemas/symbol-v2.schema.json) | Optional explicit electrical behavior and instance defaults |
| `pcbcraft-symbol/3` | [Version 3](../schemas/symbol-v3.schema.json) | An explicit default category binding |
| `pcbcraft-symbol/4` | [Version 4](../schemas/symbol-v4.schema.json) | Up to 32 independently placed units sharing logical terminals; category remains optional |
| `pcbcraft-symbol/5` | [Version 5](../schemas/symbol-v5.schema.json) | Optional alternate functions on logical terminals |
| `pcbcraft-symbol/6` | [Version 6](../schemas/symbol-v6.schema.json) | Exact pin coordinates and units that may have no terminals |
| `pcbcraft-symbol/7` | [Version 7](../schemas/symbol-v7.schema.json) | Distinct terminals can share an electrical contact within a unit |
| `pcbcraft-symbol/8` | [Version 8](../schemas/symbol-v8.schema.json) | Pin positions, pin lead ends and drawings up to 500 mm from the origin |
| `pcbcraft-symbol/9` | [Version 9](../schemas/symbol-v9.schema.json) | An optional `source` provenance record, as footprints and parts carry |
| `pcbcraft-symbol/10` | [Version 10](../schemas/symbol-v10.schema.json) | An optional `simulation` model and ordered terminal mapping |
| `pcbcraft-symbol/11` | [Version 11](../schemas/symbol-v11.schema.json) | Diode and bipolar transistor models with SPICE parameters |
| `pcbcraft-symbol/12` | [Version 12](../schemas/symbol-v12.schema.json) | At least one explicit pin or gate swap group; optional alternate functions |

[The standalone dispatcher](../schemas/symbol.schema.json) accepts these versions.
A separate [version 13 schema](../schemas/symbol-v13.schema.json) describes saved
Project-only variants carrying `provenance.origin`. It is not a publication
format. All schemas
use JSON Schema Draft 2020-12 and registered URNs; validation needs no network
retrieval. Their common vocabulary is in
[library-common-v1.schema.json](../schemas/library-common-v1.schema.json).
Run `python3 scripts/check-library-schemas.py` from the repository root to check
the schemas, bundled definitions and original examples. Additional arguments
accept native record files. Python 3.10+ and `jsonschema` 4.18+ are required.

## Identity and ownership

A standalone symbol has `format`, `id`, positive 32-bit `revision`, `name`,
`reference_prefix`, `default_value`, `terminals` and `units`. Its library identity
and license come from `library.json`. A version-9 symbol may also record where it
came from in [`source`](#source-provenance). A project's pinned copy additionally
carries its `library` and optional portable provenance; it is not the standalone
schema envelope. File paths, source registration IDs and the latest installed
library revision do not determine the pinned identity.

`format` versions the readable contract. `revision` versions immutable content.
The symbol editor's native export and publication write `pcbcraft-symbol/5`
for new definitions, with either one or several units. Editing or copying a
version-6, version-7, version-8 or version-9 definition retains its format. When an edit
puts a pin, lead end or drawing beyond what the draft's format allows, the
draft moves to the smallest format that holds it, in the same Undo step:
version 6 for a pin off the 1.27 mm grid or beyond 12.7 mm, or for more
primitives than version 5 allows, and version 8 for anything beyond 100 mm. The
move never adds version 7's shared contacts: a draft moved to version 8 from
version 5 or 6 keeps refusing coincident pins for the rest of the editing
session, and reopening it applies version 8's rules. A version-7 draft moves to
version 8 with its shared contacts. A draft that still fits keeps its format,
and anything beyond 500 mm is refused. The schema supports optional category,
electrical behavior, instance defaults and alternate pin functions. Published
files stay byte-for-byte intact, and project pins retain the original schema and
revision address.

Version 1 refuses electrical behavior/default fields, and versions 1–2 refuse
`category`. A version-3 symbol requires a non-null category binding.

The [symbol guide](symbol-library.md) defines the existing geometry, pin
appearance, defaults and power behavior. A unit can contain at most 441 pins on
the 1.27 mm grid. Formats 1–3 have one unit and therefore accept at most 441
terminals. Formats 4–13 allow up to 1,024 logical terminals across multiple units.

In version 6, the wire end of each pin is an exact integer nanometer coordinate
within ±100 mm of the symbol origin on each axis. A unit may have no pins,
including in a symbol with no terminals such as a fiducial. The schematic editing
grid does not round stored pin positions.

Version 7 lets distinct terminals in one unit share a pin position. They form a
single electrical contact and keep their own terminal IDs for footprint mapping.
The contact moves with the unit, and its terminals are connected even without an
attached wire. Coincidence between different placed symbols alone leaves their
terminals separate. `library.check` warns when a shared position joins terminals
with different names or different electrical types; terminals with the same name and
type, such as GND pins 1, 2 and 3, stay silent
([Check library items](native-library-sources.md#check-library-items)).

Version 8 keeps version 7 and widens the reach of a symbol from ±100 mm to
±500 mm of its origin on each axis. The wider range applies to pin positions,
the body end of each integrated pin lead and every drawing coordinate and
radius. Lead length, text sizes and stroke widths keep their existing limits.
Versions 1–7 keep the 100 mm reach, and builds that predate version 8 refuse
version-8 files. The KiCad import writes version 8 only for a
symbol with a pin beyond 100 mm, such as a tall single-unit microcontroller.

## Source provenance

Version 9 keeps version 8 and adds one optional field, with the same shape and
rules as a [footprint's](footprint-schema.md) or [part's](part-schema.md) `source`:

```json
"source": {
  "kind": "datasheet",
  "reference": "Example LDO datasheet, revision C, figure 2",
  "locator": "https://example.com/ldo.pdf"
}
```

`kind`, `reference` and `locator` are all required. Each is nonempty, trimmed and
free of control characters, within 64, 2,048 and 1,024 UTF-8 bytes. The shared
JSON Schema checks character counts. The native parser also checks byte limits,
so a value with multibyte characters can satisfy the schema and still exceed
the parser's limit. Omit `source` when there is no provenance record. The record
is descriptive: loading a symbol never fetches the locator, and the license
still comes from `library.json`. Versions 1–8 refuse the field. Builds that
predate version 9 refuse a version-9 symbol rather than drop its record, and
report a project that pins one as saved by a newer PCBCraft. A symbol without a
source keeps its existing format and bytes.

The native parser, the project's pinned copy, `library.read_symbol`, resolved
part inspection, library copies and publication retain the record exactly, and
the Parts Library preview shows its reference, kind and locator. Opening a
version-9 symbol in the symbol editor uses `pcbcraft-library-item/12`, which keeps the record across
edits and **Edit copy**, and shows it under **Original source**. The editor's
`metadata` operation sets it through `symbol_settings.source`: a record moves
the draft to `pcbcraft-library-item/12` and exports version 9, an explicit
`null` removes it while keeping version 9, and omitting the field leaves it
unchanged. A new revision that changes the record is a structural change for
project symbol updates, like a change of library attribution.

Saved Project-only version 13 retains the version 11 geometry, optional `source`
record, optional `simulation` binding and optional version 12 `swap_groups`, and
requires `provenance.origin`. An independent copy made for standalone
publication uses its ordinary version without the Project-only provenance
envelope.

A placed part instance also owns `designator_locked`, independently of its
symbol definition and unit drawings. All placed units share that flag; unit
letters have no separate lock. Inspection includes false explicitly, and
`schematic.set_symbol_fields` edits it through an existing placed symbol.
[Project/51](../formats/native-project-storage.md#designator-locks) stores active locks
without changing any library symbol schema. Manual reference edits remain
available; automatic annotation itself is not implemented.

## Pull resistors

In symbol formats 1–13, put pull settings on a logical terminal, not on a
unit's drawing of that pin. For example:

```json
{
  "id": "1",
  "electrical_type": "open_collector",
  "internal_pull": "up",
  "pull_resistance_range": {"min_ohms": 1000, "max_ohms": 10000}
}
```

`internal_pull` can be `up`, `down` or `none` (the default). An active pull
satisfies the `missing_pull` ERC check on the net. Independently, an optional
`pull_resistance_range` checks recognized **external** pulls. Supply one or
both inclusive bounds as positive integers in ohms. The native reader also
checks that the minimum does not exceed the maximum. In the example, a
47 kOhm external pull warns and a 4.7 kOhm pull passes. A missing or unreadable
value warns when a range is present. Omit the range to skip value checks.

## Alternate pin functions

A logical terminal may declare `"alternates": [{"name":"ADC_IN","electrical_type":"input"}]`
alongside its primary `name` and `electrical_type`. Each present list contains one
through sixteen alternate functions. Names are case-sensitive, trimmed, single-line,
1–32 characters, unique within the terminal and distinct from its primary name.
Types use the existing terminal vocabulary. Every appearance of that terminal must
have an integrated pin lead; the choice does not override the lead's name visibility.
Alternates and their order belong to the shared terminal, not its individual unit drawings.
Formats 1–4 refuse the field. Adding an alternate adopts the
`pcbcraft-library-item/5` draft envelope, which that editor item retains after
the last alternate is removed. Editing a version-6 definition uses
`pcbcraft-library-item/6`. Editing versions 7, 8, 9, and 10 uses draft formats
7, 8, 12, and 14 respectively. Each retains alternate functions.
Editing a definition with swap groups uses `pcbcraft-library-item/20`, which
also retains alternate functions. Native export and publication use version 12
whenever groups are declared.

A placed part can select one alternate per terminal. Selection does not renumber,
swap or move terminals or change connectivity. See [placed-part storage](../formats/native-project-storage.md#alternate-pin-function-records).
The current project format stores alternate choices and designator locks
independently. Project/56 remains readable for older projects that combine them.

## Pin and gate swap groups

Version 12 extends version 11 and requires `swap_groups`, with `pins`, `gates`, or both. For example:

```json
"swap_groups": {
  "pins": [["2", "3"]],
  "gates": [[
    {"unit": "a", "terminals": ["1", "2", "3", "7"]},
    {"unit": "b", "terminals": ["4", "5", "6", "7"]}
  ]]
}
```

A pin group declares at least two logical terminal IDs of the same primary
 electrical type and with the same unit appearances. Each terminal belongs to at
most one pin group. A gate group declares at least two unit IDs, and each unit
belongs to at most one gate group. Each unit row lists every terminal of that
unit exactly once, in corresponding electrical role order. Matching roles
need the same primary type. Shared terminals stay mapped to themselves in the
same role, as terminal `7` does above. There can be up to 512 pin groups and
16 gate groups, with at most 32 units in a gate group and up to 1,024 terminals in
each unit row.

Eligibility uses only the authored declarations. It does not rewire nets or
confirm package mappings. Pinned copies and clipboards carry the declarations;
editing or forking an existing grouped symbol preserves them using
`pcbcraft-library-item/20`. There is no group editor or board swap action.
[Swap units](../schematic/swap-units.md) uses the gate groups to exchange two placed units on the schematic.

## Explicit category defaults

The version-3 field has this shape:

```json
"category": {
  "definition": {"library": "parts-demo", "id": "resistor", "revision": 1},
  "primary_value": "pcbcraft:resistance"
}
```

`definition` names one exact category revision. The optional `primary_value`
names a quantity field in that category. A name such as Resistor, a reference
prefix R or a resistor-shaped drawing never supplies this binding implicitly.
An explicit part definition owns its own binding. The symbol's binding is the
default for a symbol-only workflow, not an override of a selected part definition.

The native parser, source diagnostics, project pinned-symbol codec and authoring
copy/export path retain this binding. Source inspection reports a missing or
conflicting category; it never fetches or substitutes one. Resolving a part
checks that part's exact category and field binding. Native part placement uses its own explicit part/category binding and typed
requirements, including canonical primary Value editing. Symbol-only placement
retains free text; synthesizing a project-local part definition from a bare
symbol remains separate authoring work. See [part-schema.md](part-schema.md).

## Validation beyond JSON Schema

The engine also checks relationships: terminal IDs are unique; every terminal
appears in at least one unit and every pin names a terminal. A terminal can appear
only once per unit in every format. Pin positions must also be distinct within each
unit in formats 1–6. Unit IDs are unique;
integrated leads and parameterized drawing extents remain within bounds; power
behavior names an existing terminal; and default field appearances reference
valid metadata. Filled polygons must be convex and nonintersecting. Category
resolution checks the exact referenced identity, field existence and quantity
type. Schema validation alone cannot establish these cross-record relationships.

The canonical schemas omit absent optional fields. Some retained Rust decoders
also accept null or empty optional compatibility inputs and canonicalize them on
export; those inputs are not additional canonical spellings. No project format
or existing footprint/pad geometry is changed by publishing these symbol schemas.

## Multiple schematic units

A part can optionally reference one symbol definition, which can contain several
units. Each unit has a stable `id`, its own drawing and a subset of the global
`terminals` table. A terminal may appear once in each of several units, as with
shared supplies. Those appearances refer to one logical terminal; they cannot
have different names or electrical types. Every declared terminal must appear
somewhere in the definition, though a project may place only some units.
The [original dual-amplifier example](../../examples/native-parts/symbols/dual-amplifier.json)
shows two units with shared supplies and one complete six-terminal package map.

`schematic.place_symbol` creates a new part and places its first unit, or the
explicit optional `unit`. `schematic.place_unit` places another unit of an
existing `component-…` instance from its pinned definition. It requires `unit`,
position, `expected_revision` and an explicit `sheet` in a multi-sheet project.
A unit can be placed only once per part, across all sheets. Inspection reports
its unit, part ID, base reference, display reference and remaining available units.
The inspector's **Place unit** actions and the Parts Catalog's **Existing part
units** menu use that same command; the catalog menu can place units on another
sheet without requiring a unit to be present there already.

U1 A and U1 B have independent symbol IDs and positions but share U1's reference,
Value, metadata, package assignment and physical footprint. The space separating
the base reference and unit cannot occur in either identity, so `U1 A` cannot
alias another part's base reference `U1A`. Renaming through
either unit updates that part. Repeated appearances of a terminal join the
project-wide electrical graph by part/terminal identity, including across sheets;
board updates collapse those appearances into one physical terminal. Deleting a
unit, cutting it, or deleting its sheet preserves the part while another unit
remains. Removing the last unit follows the existing reviewed board-removal rule.
Ordinary copy allocates a new part; copying several units together, including in
a hierarchy subtree, allocates that part only once.

The symbol editor can add and select units through the shared authoring actions.
It retains source unit order, inactive drawings and globally unique primitive IDs in
the editable library item. Shared terminal name, type and alternate-list edits
propagate to other appearances. Native export uses `pcbcraft-symbol/12` with swap
groups, `pcbcraft-symbol/5` for new definitions without them, and preserves format
6 through 11 when editing an existing definition in that format without swap groups.
Explicit [reviewed pin renumbering](properties-and-library-editors.md#review-pin-renumbering)
changes only the authored definition: shared terminal appearances and swap-group
terminal IDs follow the same renumbering. It adds no saved fields. It does not swap terminals/gates in placed instances or
update their native package mappings. Alternative symbol definitions for a part,
repeated circuit occurrences, high-pin-count geometry and a new BOM/ERC subsystem
remain separate work. Existing single-unit files keep their original
symbol formats and no-op serialization.

### Complete loose packages

Package completion is an explicit command, not a placement or annotation default.
With sheet scope, it only uses owners whose placed units are all on that sheet.
Project scope can combine placements across sheets. It first fills equivalent
slots in existing multi-unit packages, then combines remaining loose units in
stable part order. It never moves a part that already holds several units.

The pinned symbol, Value, reusable part/manufacturer selection, package
assignment, authored fields and part groups must match. A spare slot needs
the same drawing and an unambiguous match for each pin's role, position and
alternate functions. Shared pins keep their terminal numbers. Completion refuses the whole edit if
reassignment changes which pins are connected or joins or splits a net.
If a transfer would change net anchors, every meaningful net in the project
must already have an active identity record with a saved net number. This
includes nets on other sheets, even when completion is scoped to one sheet.
Preview and Apply both refuse the entire operation if any such record or number
is missing; neither changes the project or its Undo history.
Completion skips designator-locked owners, owners with authored terminal
no-connect intent or selected alternate functions, and placed packages without
an accepted board counterpart.

The command keeps placement IDs, positions, orientations and wire geometry.
The surviving owner keeps its ID and reference. Removed owners are retired;
accepted board footprints and copper are unchanged until reviewed through
[Update PCB](../pcb/single-board-update.md#preview-and-apply). The operation adds no
saved format and Undo restores the previous grouping in one step. See the
[MCP parameters and report](../automation/part-commands.md#native-part-definitions-and-quantities).


## Simulation bindings

A symbol can declare a primitive model in its native file. For
example, a symbol with logical terminals `HI` and `LO` can use:

```json
{"simulation": {"model": "voltage_source", "terminals": ["HI", "LO"]}}
```

The first terminal is the positive voltage or the input for positive model
current. The second is the return. Both terminal IDs must exist on the symbol
and be distinct. The two-terminal models are `voltage_source`, `current_source`,
`resistor`, and `capacitor`. Source values are edited on placed components.
Resistors and capacitors use the schematic component's Value.

Version 11 adds `diode` with anode and cathode in that order, and `npn` and
`pnp` with collector, base and emitter in that order. This example maps a
three-pin package and gives the model its ideal forward current gain and
transport saturation current:

```json
{"simulation": {"model": "npn", "terminals": ["3", "1", "2"], "parameters": {"BF": "100", "IS": "10f"}}}
```

A semiconductor binding can use the normal symbol and package of a physical
part. Its `parameters` map accepts finite SPICE scalars as strings. PCBcraft
pins the model along with the symbol and keeps it in Symbol Editor drafts
(`pcbcraft-library-item/14` for version 10 and `/15` for version 11). **Library → Simulation model** in the
Symbol Editor edits the parameter set of an existing semiconductor binding in
one Undo step. For a BJT, the current probe on the
symbol body reads collector current. Click a pin to measure its current or use
an expression such as `I(Q1.1)` with the symbol's logical terminal ID. Positive
pin current enters the device.
