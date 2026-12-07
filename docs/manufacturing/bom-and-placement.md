# BOM and placement files

**Analyze → Reports → BOM**, in the schematic and in PCB Layout, saves one ZIP with
the Base bill of materials and placement files of the board. The desktop asks
where to save it and suggests `<project>-assembly.zip`; the browser requests one
download. Agents call `pcb.export_assembly`, which returns the same files. The ZIP
also holds `manifest.json`, with the size and SHA-256 of each file, as the
fabrication ZIP does. Exporting changes nothing in the project, its revision or
its undo history.

| File | Rows |
| --- | --- |
| `<project>-BOM.csv` | One per physical part, placed or not |
| `<project>-BOM_Grouped.csv` | One per set of populated parts with equal cells |
| `<project>-Placement.csv` | One per placed, populated part |

## Which parts are listed

A multi-unit part is one part. A part assigned a package but not yet placed on the
board is in the BOM. The component attributes decide the rest:

| Attribute | Per-part BOM | Grouped BOM | Placement file |
| --- | --- | --- | --- |
| Do not populate | Listed, `DNP` column set | Left out | Left out |
| Exclude from bill of materials | Left out | Left out | Listed |
| Exclude from pick-and-place files | Listed | Listed | Left out |
| Exclude from board | Left out | Left out | Left out |

Board-only placements, which have no schematic part, are not listed.

## Columns

The per-part BOM has `Reference`, `Value`, `Footprint`, `Manufacturer`, `MPN`,
`Datasheet`, `Description`, one column per custom field name, then `DNP`,
`Component ID` and `Quantity` (always 1). `Manufacturer` and `MPN` are the
component's **Manufacturer** and **Manufacturer part number** fields. `Footprint`
is the assigned package's name; a placed part with no package assignment, as in an
older project, shows its placed footprint's name instead. Custom field columns are matched and sorted
without regard to case and use the first spelling met in reference order; a
custom field named like a fixed column, such as `Manufacturer`, is headed
`Manufacturer (custom field)`. An empty cell means the part has no such value. A BOM that would need more than
4,194,304 custom field cells (BOM parts times distinct custom field names) is refused.

The grouped BOM has `References`, the same columns from `Value` through the custom
fields, and `Quantity`. Parts share a row only when all those cells are equal, so
two parts with the same value but different MPNs are two rows. `References` lists
the parts of the row separated by commas.

The placement file has `Reference`, `Value`, `Footprint`, `X (mm)`, `Y (mm)`,
`Rotation (deg)`, `Side` (`top` or `bottom`) and `Component ID`. Coordinates use the
[placement output conventions](../libraries/footprint-schema.md#placement-output-conventions):
the footprint origin measured from the board's
[placement origin](../automation/board-commands.md#placement-origin), X right and
Y up, in millimeters with four decimals. Bottom-side rows are read from the top
(`viewed_from_top`): X is not mirrored and the rotation is the board rotation,
counterclockwise. Assembly profiles are not applied.

## File format

Files are UTF-8 without a byte-order mark, with CRLF line ends. A cell that holds a
comma, a double quote or a line break is quoted, and its quotes are doubled (RFC 4180).
Rows are in natural reference order: every number in a reference compares as a
number, so `R2` comes before `R10`, `R1A` sits between `R1` and `R2`, and `R1A2`
comes before `R1A10`. A cell that starts
with `=`, `+`, `-`, `@`, a tab or a carriage return gets a leading single quote, so a
spreadsheet shows it as text instead of running it as a formula (CWE-1236): an
authored value `=1+1` is written `'=1+1`. A plain decimal number, such as the
coordinate `-5.0000` or `-.5`, keeps its sign and is not prefixed.

## When the export is refused

The export checks these pending Update PCB changes and is refused, naming the
references, while any is left: a part to remove because it was removed from the
schematic or excluded from the board, placed or not; a placed part whose package or
pad map was changed in the schematic; or an unplaced part whose package or pad map
differs from the one Update PCB last accepted, or whose package was cleared. Nothing
is saved. Other pending changes, such as net changes, are not checked. Apply
**Update PCB**, then export again.

## MCP

`pcb.export_assembly` takes an optional `board`. `execute` returns
`assembly.files` (each with `name` and `contents`), `assembly.origin` (the
placement origin used, as in
[fabrication through MCP](fabrication-mcp.md#generate-fabrication-files)) and
`assembly.manifest`, the records of the ZIP's `manifest.json`. It is a read command:
read-only sessions may run it, and `inspect: false` keeps the result.
