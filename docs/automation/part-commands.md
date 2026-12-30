# Native part definitions and quantities

`library.search` accepts `kind: "part"` or `"category"` alongside symbols and
footprints. `library.resolve_part` takes an exact `library`, `definition` and
`definition_revision`, validates category values and every package map, and
returns native dependency documents. It never fetches or substitutes definitions.
`library.parse_quantity` takes a declared `quantity` and input `value`; for
example, resistance `100 mΩ` produces
`{"type":"quantity","value":"0.1","unit":"Ohm"}`. Both operations are read-only
and work without an open project. `library.compare_parts` shows two loaded
candidates side by side, of one category or of different ones, against optional typed `requirements`
and `present` fields that must have a value;
see [native library sources](../libraries/native-library-sources.md#part-definitions-and-categories).
[The native contracts](../libraries/part-schema.md)
distinguish part definitions from placed part instances. `schematic.place_part`
pins the full native dependency set; `part.set_selection` edits package, MPN and
typed requirements through the same revision-checked command path as the GUI.
Both fill the instance's standard and custom fields from the pinned records when
the orderable is set or changed. A field follows the new record only while it
is empty or still holds the previous record's value, so typed text that matches
that value follows too, and other text stays; read them back with
`part.inspect_fields`. See
[library data in instance fields](../libraries/part-schema.md#library-data-in-instance-fields).

`library.check` takes transported `documents` with an optional footprint `item`
or generic part `record` and returns typed findings for repeated pad numbers,
incomplete or inconsistent package maps, annular rings, exposed-pad paste
coverage, paste area ratios,
courtyards, silkscreen overlaps and pin-1 markers, each with its severity,
plus counts per severity, totals per rule and
`blocks_publish`, even with `inspect: false`. A
report lists at most 4 MiB of findings, the first in report order; `truncated`
and `omitted` say how many more it counted. Optional `stage` and
per-rule `severity` parameters choose which rules run and how much their
findings matter. The optional `paste` object sets the coverage band, exposed
pads, stencil thickness and area-ratio threshold for one run. Use headless MCP: the live editor does not dispatch this
synchronous command. It needs no open project, runs in a `--read-only` session
and changes nothing. The same checker is available through **Check library** for
registered native folders in the desktop Parts Library. A malformed or
unresolvable capture is `invalid_params`, never a clean report. The schema
checks path shape and requires `library.json` for nonempty document maps. Use
`"documents": {}` for drafts alone. The command enforces UTF-8 byte limits. See
[check library items](../libraries/native-library-sources.md#check-library-items).

`schematic.place_symbol` accepts an optional `unit` for a new part, while
`schematic.place_unit` adds an unplaced unit to an existing `component-…` part
using its project-pinned definition. Supply `component`, `unit`, `x_nm`, `y_nm`,
`expected_revision` and `sheet` when the project contains multiple sheets.
Schematic inspection reports `available_units` and `display_reference`; the
base `reference` stays shared by the part. Symbols, components and board
footprints report `display_value`, the value text as drawn, such as `1 µF` for
a stored `0.000001 F` (see [canonical quantities](../libraries/part-schema.md#canonical-quantities)). The library authoring transaction
accepts `select_unit` and `add_unit` actions. See the
[multi-unit contract](../libraries/symbol-schema.md#multiple-schematic-units).

`schematic.place_part` places the definition's first unit, or the one named by
`unit`. To place more units of the new part in the same undo step, pass
`units`: `"all"` for every unit in definition order, or a list of unit IDs in
the order to place them. Don't pass `unit` with it. The first unit goes at
`x_nm`/`y_nm`. The rest fill rows of `columns` cells (default 1, a single
column) left to right, then downward. Each cell is sized from its units'
bodies and pin ends, and `spacing_nm` sets the clear gap between cells
(default 5.08 mm, four grid steps). Each unit is offset from the first by
whole 1.27 mm grid steps, and `rotation` applies to every unit. An unknown unit, a repeated one, or a layout
that would put a unit past the schematic coordinate bounds is refused, and
nothing changes. A layout can still extend past the drawing frame, as a single
placement can.

The reply adds `placed_part`, with or without `inspect: false`:
`{component, reference, units: [{unit, symbol, display_reference, x_nm, y_nm}]}`,
one row per placed unit in placement order. `schematic.place_part` always
creates a new part, so units left out of `units` stay unplaced. Add them later
with `schematic.place_unit`, one unit per call.

`display_reference` is display text, not an identity. For a part with one unit
it equals `reference`, such as `R1`. For a multi-unit part it is the reference,
a space and the unit ID in upper case, such as `U10 A` or `U10 PWR`, while
`project.export_netlist` lists `U10`. Clients should match placed units on
`reference` plus `unit`, or on `component_id` plus `unit`, which also survives
re-annotation. Schematic inspection reports all three next to
`display_reference` for each placed symbol.

`schematic.complete_packages` requires `expected_revision`. Set `scope` to
`"sheet"` (include the addressed `sheet` UUID when several sheets exist) or
`"project"` to opt in; omission or `"none"` does nothing. Set `dry_run: true` to
validate the same plan without editing. Both modes return `{revision, changes,
skipped}`, even with `inspect: false`. Each change names `sheet`, `symbol`,
`from_part`, `from_unit`, `to_part`, `to_unit` and `remapped_terminals` (changed
pin numbers as an old-to-new map). A source part in `changes` is retired; its
symbol is retained. Skipped entries name `part` and `reason`. Authored
no-connect markers or selected alternate pin functions report `terminal_intent`.
A read-only session refuses the command with `out_of_scope`, even for a dry run, because the
same command applies the transfer. In the live editor, Preview and Apply prepare
the plan off the editor thread, so the canvas stays responsive; just before
publishing, the editor re-checks the revision, open dialogs, the request deadline
and the connection. If the report would exceed the 16 MiB live reply limit,
Preview and Apply both return `cap_exceeded` and nothing is edited; use `"sheet"`
scope or headless MCP for very large projects. For a live Apply, the editor
checks its request deadline after preparing the transfer and does not publish if
the deadline or an observed disconnect wins. Once publication is authorized, that server
deadline no longer ends the reply wait. A client timeout or transport failure can
still lose the reply to a committed edit; inspect before retrying. See [package
completion](../libraries/symbol-schema.md#complete-loose-packages) for the matching and
electrical restrictions.

On a board with relations, Preview and Apply check relation references the same
way as other board edits, after the nets are reconciled. Package completion has
no relation review, so a relation that would need a remap or would lose a
reference refuses the command with `unavailable` and `details.reason`
`remap_required` or `would_lose`; `details.rows` lists the relations. Nothing
is edited. For these two reasons, delete the listed relations, complete the
packages, then add the relations again.

A short in a changed copper island that holds a relation's footprint refuses
the command with `details.reason` `affected_short`. Here `details.rows` is
`{"nets": [a, b]}`, the two nets that would be shorted, not relations, and
nothing is edited. Resolve the short (for example, reroute or remove the copper
that joins those nets), then retry package completion.

`part.set_fields` edits several physical components as one revision-checked undo
step, for a component table or an agent. `edits` holds one row per
`component-…` ID, so a multi-unit part is one row and all its units show the
result. Each row takes optional `reference`, `value`, `tolerance`, `fields`,
`alternates`, `bom_parts` and `footprint`; what a row omits is kept. `tolerance` is percent text such as
`1%`, `0.1 %` or `±5%` for a library part whose category declares
[`pcbcraft:tolerance`](../libraries/part-schema.md#standard-tolerance-field).
It is stored as an at-most requirement (`1%` as the ratio `0.01`), so an
orderable with a tighter tolerance still meets it. The text must end in `%` and
be above 0% and at most 100%. An empty string removes the instance requirement;
the removal is listed as a `pcbcraft:tolerance` change even when the selected
orderable states the same tolerance, so `old` and `new` can match. Text equal to
the current tolerance, or any spelling of a tolerance the part fixes (such as
`±1%` for a fixed `1%`), changes nothing. A part without the field, or one whose
part fixes a different tolerance, refuses the row. Percent text in
`value`, as in `11k 1%`, is refused, and the message names `pcbcraft:tolerance`. `fields` maps a field ID (`datasheet`, `description`,
`manufacturer`, `manufacturer_part_number` or a UUID) to `{name, value}`, or to
`null` to remove that field and its saved appearance on every placed unit.
Fields a row does not name keep their content.
`alternates` is the whole ranked list of [alternate parts](#alternate-parts) and
replaces the stored one; an empty list clears it.
`bom_parts` replaces the component's list of up to 32 BOM-only parts; `[]` clears it.
For example, `"bom_parts":[{"value":"M3 screw","quantity":4}]` adds one row of four
screws to the BOM without placing them on the board. Quantities are integers from
1 to 10,000. Deleting the component removes its attached parts. Attached parts stay
in the BOM even when their owner is marked `exclude_from_bom` or `exclude_from_board`,
and follow their owner's DNP and variant fitted state. In a saved BOM,
`BOM Only (attachment)` before `Datasheet` marks attached rows with `Yes`.
Custom fields follow `Description`. When the marker is present, a custom field
matching its name (including names with repeated ` (custom field)` suffixes)
gains one ` (custom field)` suffix. Without the marker these names are literal.
A custom field named `BOM Only` remains ordinary metadata. Its presence adds
an empty attachment marker column even when there are no attached parts, so
comparison can distinguish the field from older files' plain `BOM Only` marker.
Projects carrying BOM-only parts save under
[`pcbcraft-project/88`](../formats/native-project-storage.md#bom-only-part-records)
(and desktop Recovery snapshots can record a `/88` state before Save).
`footprint` takes the `library`, `definition`, `definition_revision`, `mapping`
and optional `unconnected_pads` of `pcb.assign_footprint` and follows its rules,
so changing a placed package still needs a reviewed board update. Reference,
value and field text follow `schematic.set_symbol_fields`. References must be
unique in the complete result, so two parts can swap references in one edit. A
refused row refuses the whole edit; its message starts with the row's component
ID. The reply is `{revision, changes}`: each change names `component`, its
`reference` before the edit, `field` (`reference`, `value`,
`pcbcraft:tolerance` with percent text, a field ID, `alternates`, `bom_parts` or `footprint`) and `old` and `new`, null when absent
(`alternates` and `bom_parts` lists are `[]` when empty). `dry_run: true` validates the
same edit and returns the same list without changing the revision, history or
saved files. Both modes check the native save limits. If the change report would
exceed the 16 MiB live reply limit, the editor refuses the request before
applying any edits. Use fewer rows or a headless session for a large report.
A request that changes nothing adds no undo step. A read-only session refuses
both modes. Rows address the project's single circuit use;
references per repeated sheet occurrence are not part of this command.

`part.inspect_fields` reads the same rows without changing anything, also in a
read-only session. The reply is `{revision, components}` in project order, one entry
per physical component: `component`, `reference`, `value` (as the symbol inspector
shows it), `tolerance` (percent text, only when the part states one), `units` (placed schematic units), `fields` (field ID to `{name, value}`),
`alternates` and `bom_parts` (only when the respective list is nonempty)
and `footprint` (`library`, `definition`, `definition_revision` and the definition's
`name`, or null when no package is assigned). The editor's component table shows these
rows.

### Alternate parts

A component's first choice is its **Manufacturer** and **Manufacturer part number**
fields. The symbol, footprint and every output other than the BOM use only that
choice. `alternates` adds approved substitutes in order of preference, so a buyer
can order the next one when the first is out of stock. Each entry is
`{manufacturer, mpn, note}`: `manufacturer` and `mpn` are required, `note` is
optional. Text is trimmed, and a blank note is left out. A list holds at most 16
entries. A blank manufacturer or part number, a control character, text over 2048
characters or the same manufacturer and part number twice (compared without case)
refuses the row. To give a group of components the same list, send one row per
component in the same edit: it is one undo step. Reordering the list changes the
[BOM columns](../manufacturing/bom-and-placement.md#columns) and nothing on the
board. Project inspection lists `alternates` on each component that has them.
Saves keep the order and notes, under
[`pcbcraft-project/76`](../formats/native-project-storage.md#alternate-part-records).
This command does not check that an alternate fits the same footprint and pin map.
