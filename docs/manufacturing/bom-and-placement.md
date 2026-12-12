# BOM and placement files

**Analyze → Reports → BOM**, in the schematic and in PCB Layout, opens the
**Bill of materials** table. It is built from the schematic, so it works before
the project has a board.

| Control | Does |
| --- | --- |
| **Build** | Base, or one [assembly variant](#assembly-variants) |
| **Rows** | **Per part** (one row per physical part) or **Grouped** (equal fitted parts share a row with their quantity) |
| Column headers | Sort the rows, as in the component fields table; sorting never changes the files |
| **Format** and **Export file** | Save the table as CSV, TSV, Excel (XLSX) or HTML |
| **Recipe** | **None (default / custom)**, or a saved output recipe for the board supplying its placement columns, origin, file stem and adopted profile; shown when the project has a board |
| **Profile** | **None (generic rows)**, or an [assembly profile](#assembly-profiles) the board adopts, for the placement file; shown when the project has a board |
| **Placement columns** and **Placement preview** | Toggle, reorder and retitle placement CSV columns (with **Reset columns** and **Save to recipe**), with a live monospace preview of the header and first 5 placed parts rendered by the exact placement CSV serializer |
| **Export assembly ZIP** | Save the BOM and placement ZIP of the chosen build; needs a board |

Every column keeps room for its heading, so the table fits the dialog by shortening
long cells (hover shows the full text). Closed and opened again in the same session,
the table keeps its build, rows, format, recipe, profile, placement columns and sort;
a build whose variant was deleted goes back to Base, a deleted recipe goes back to
None, and a profile the board no longer adopts goes back to None.

**Export file** suggests `<project>-BOM.<format>` (`<project>-BOM_Grouped.<format>`
when grouped, with `-<variant>` after the project name for a variant). In file names
and ZIP members every character other than an ASCII letter, digit or hyphen becomes
`_`, so the project `My board` and the variant `Lite build` give
`My_board-Lite_build-BOM.csv`, and a name with nothing else left becomes `board`. The CSV is
byte for byte the BOM file of the assembly ZIP. The TSV uses the same cells and
formula guard, separated by tabs. The XLSX has one sheet named `BOM` with a bold,
frozen header row, text cells and the quantities as numbers; its creation time is
fixed, so the same table always gives the same bytes. The HTML file is one page
with the table.

**Export assembly ZIP** saves the bill of materials and placement files of the
board in one ZIP. The desktop asks where to save it and suggests
`<project>-assembly.zip` (`<project>-<variant>-assembly.zip` for a variant); the
browser requests one download. Agents call `pcb.export_assembly`, which returns the
same files. The ZIP also holds `manifest.json`, with the size and SHA-256 of each
file, as the fabrication ZIP does. Viewing or exporting changes nothing in the
project, its revision or its undo history.

| File | Rows |
| --- | --- |
| `<project>-BOM.csv` | One per physical part, placed or not |
| `<project>-BOM_Grouped.csv` | One per set of populated parts with equal cells |
| `<project>-Placement.csv` | One per placed, populated part |

A variant export names its files `<project>-<variant>-BOM.csv` and so on.

## Which parts are listed

A multi-unit part is one part. A part assigned a package but not yet placed on the
board is in the BOM, and with no board so is every schematic part not excluded from
the board. The component attributes decide the rest:

| Attribute | Per-part BOM | Grouped BOM | Placement file |
| --- | --- | --- | --- |
| Do not populate | Listed, `DNP` column set | Left out | Left out |
| Exclude from bill of materials | Left out | Left out | Listed |
| Exclude from pick-and-place files | Listed | Listed | Left out |
| Exclude from board | Left out | Left out | Left out |

Board-only placements, which have no schematic part, are not listed.

## Columns

The per-part BOM has `Reference`, `Value`, `Footprint`, `Manufacturer`, `MPN`,
`Datasheet`, `Description`, `Tolerance` when any listed part states one,
`Required Tolerance` when a part with a selected orderable has a tolerance
requirement, one column per custom field name, then `DNP`, `Component ID` and
`Quantity` (always 1). `Tolerance` shows the
[`pcbcraft:tolerance`](../libraries/part-schema.md#standard-tolerance-field) of
the part to order as a percentage: the selected orderable's specification (empty
when it states none), or for a part without a selected orderable its requirement
(`1%` for an exact or at-most value, `>= 1%`, `0.5% to 1%` or `1% or 5%` for
the other operators). `Required Tolerance` shows the requirement in the same
form, so a selected 1% part under a 0.5% requirement lists `1%` and `0.5%`.
A BOM with no stated tolerance has neither column, so its files are unchanged. `Manufacturer` and `MPN` are the
component's **Manufacturer** and **Manufacturer part number** fields. `Footprint`
is the assigned package's name; a placed part with no package assignment, as in an
older project, shows its placed footprint's name instead, and a part with no package has
it empty. Custom field columns are matched and sorted
without regard to case and use the first spelling met in reference order; a
custom field named like a fixed column, such as `Manufacturer` (or `Tolerance`
or `Required Tolerance` when that column is present), is headed `Manufacturer (custom field)`. An empty cell means the part has no such value. A BOM that would need more than
4,194,304 custom field cells (BOM parts times distinct custom field names) is refused.

The grouped BOM has `References`, the same columns from `Value` through the custom
fields, and `Quantity`. Parts share a row only when all those cells are equal, so
two parts with the same value but different MPNs are two rows. `References` lists
the parts of the row separated by commas.

The placement file defaults to `Reference`, `Value`, `Footprint`, `X (mm)`, `Y (mm)`,
`Rotation (deg)`, `Side` (`top` or `bottom`) and `Component ID`. A saved output recipe
(or `placement_columns` in `pcb.export_assembly`) can select any nonempty subset of those
fields (`reference`, `value`, `footprint`, `x_mm`, `y_mm`, `rotation_deg`, `side`,
`component_id`) in any order, each with an optional custom header `title` (1–64 trimmed,
non-control characters; written CSV headers must be distinct). For example, a JLC recipe
can select `reference` (`Designator`), `x_mm` (`Mid X`), `y_mm` (`Mid Y`), `side`
(`Layer`) and `rotation_deg` (`Rotation`). Coordinates use the
[placement output conventions](../libraries/footprint-schema.md#placement-output-conventions):
the footprint origin measured from the board's
[placement origin](../automation/board-commands.md#placement-origin) (or the recipe's
`origin` when set), X right and Y up, in millimeters with four decimals. Bottom-side rows
are read from the top (`viewed_from_top`): X is not mirrored and the rotation is the board
rotation, counterclockwise. These are the generic rows; an
[assembly profile](#assembly-profiles) changes them only when the export or recipe names it.

## Assembly profiles

An [assembly output profile](../automation/board-commands.md#assembly-output-profiles)
corrects the rotation and centroid of chosen packages for an assembler, and can read
bottom-side rows from below. The board must adopt it first. Choose it as the BOM
table's **Profile**, or name it as `assembly_profile` in `pcb.export_assembly`, and
the placement file uses the revision the board adopts: each row has the values
`pcb.preview_assembly_profile` showed as `after` for that footprint, written in
millimeters with four decimals like the generic rows. Packages the profile does not
correct keep the generic values, apart from bottom-side rows when the profile reads
them from below. The BOM files, file names and manifest format are the same with or
without a profile. Adopting a profile alone changes no export: without a chosen
profile the placement file has the generic rows. A profile the board has not adopted
is refused.

## File format

Rows are in natural reference order: every number in a reference compares as a
number, so `R2` comes before `R10`, `R1A` sits between `R1` and `R2`, and `R1A2`
comes before `R1A10`. Each format writes its cells this way:

| Format | Encoding and line ends | Quoting | Formula guard |
| --- | --- | --- | --- |
| CSV (the ZIP's files and **Export file**) | UTF-8 without a byte-order mark, CRLF | A cell with a comma, a double quote or a line break is quoted and its quotes doubled (RFC 4180) | Yes |
| TSV | UTF-8 without a byte-order mark, CRLF; no cell holds a tab or a line break | A cell with a double quote is quoted and its quotes doubled, as Excel writes TSV | Yes |
| HTML | UTF-8, LF | `&`, `<`, `>` and `"` are escaped | No: a browser runs no formulas |
| XLSX | Binary workbook | Cells are text, quantities are numbers | No: a text cell is never a formula |

The formula guard gives a cell that starts with `=`, `+`, `-`, `@`, a tab or a
carriage return a leading single quote, so a spreadsheet shows it as text instead of
running it as a formula (CWE-1236): an authored value `=1+1` is written `'=1+1`. A
plain decimal number, such as the coordinate `-5.0000` or `-.5`, keeps its sign and is not
prefixed.

## Assembly variants

A variant is a named build of the project, such as a Lite build without the radio.
Variants belong to the project, not to a board, so they work on a schematic with no
board yet, and the BOM table and the board's assembly ZIP read the same ones.
It records, part by part, whether that build fits the part. A part the variant
does not name follows Base, its **Do not populate** attribute. A variant never
changes the Base attributes: Base stays the default, and exporting Base gives the
same files with or without variants. A project keeps at most 128 variants, and their
names are unique without regard to case; `Base` is reserved.

**Analyze → Reports → Variants**, in both design workspaces, opens a table with one
row per part: its reference, value, Base population and the choice of the selected
variant (`Fitted`, `Not fitted` or `Base`). Type a name and choose **Create
variant** or **Rename variant**, or **Delete variant**. Select rows (Shift and
Ctrl/Command select several) and choose **Mark fitted**, **Mark not fitted** or
**Follow Base**. Each of these that changes the project is one undo step.

In the BOM table, choose the variant as the **Build**. Base is chosen the first time the
table opens; reopened in the same session, the table keeps the build chosen last. In a variant's table and files, a part the variant does not fit is handled as a
do-not-populate part in the table above: marked in the per-part BOM, left out of
the grouped BOM and the placement file. A part it fits is exported as fitted, even
when Base marks it do not populate.

A variant keeps its choices when a part is renamed or re-annotated, because it
names parts by component ID. When a part is deleted, its choice is kept and
reported instead of dropped, and exporting that variant is refused until the
choice is cleared: the Variants table lists the removed parts and **Clear removed
parts** clears them.

## When the export is refused

The BOM table and its file exports never need the board. For the assembly ZIP, the
export checks these pending Update PCB changes and is refused, naming the
references, while any is left: a part to remove because it was removed from the
schematic or excluded from the board, placed or not; a placed part whose package or
pad map was changed in the schematic; or an unplaced part whose package or pad map
differs from the one Update PCB last accepted, or whose package was cleared. Nothing
is saved. Other pending changes, such as net changes, are not checked. Apply
**Update PCB**, then export again.

## MCP

`project.bom` returns the BOM table: `columns` (the headers) and `rows` (each a list
of cell text, as described above), with `grouped` and `variant` (`{id, name}` or
`null` for Base). It takes an optional `grouped` (`true` for the grouped BOM) and an
optional `variant`. `project.export_bom` takes a required `format` (`csv`, `tsv`,
`xlsx` or `html`) and the same `grouped` and `variant`, and returns `file`: the
suggested `name`, its `encoding` (`utf-8`, or `base64` for `xlsx`) and its
`contents`. The caller writes the file. Neither needs a board; both are read
commands, so read-only sessions may run them and `inspect: false` keeps the result.

`pcb.export_assembly` takes an optional `board`, an optional `variant` (the variant ID;
absent or `null` exports Base), an optional `recipe` (UUID of a saved output recipe for
the board supplying `file_stem`, `origin`, adopted `assembly_profile` and
`placement_columns`), an optional `assembly_profile` (UUID of a profile the board adopts,
overriding any recipe profile), an optional `placement_columns` array of
`{"field", "title"?}` objects (overriding any recipe layout), and an optional `dry_run`
boolean. An unknown variant, unknown recipe, unadopted profile or invalid column layout
is refused as `invalid_params`, and a variant with choices for deleted parts as
unavailable, naming them. The BOM table publishes `dialog:bom:recipe` (and
`dialog:bom:recipe:<UUID>`), `dialog:bom:profile` (and `dialog:bom:profile:<UUID>`),
`dialog:bom:column:<field>:enabled|up|down|title`, `dialog:bom:columns:reset`,
`dialog:bom:columns:save` and `dialog:bom:placement_preview` for live UI automation.
`execute` returns `assembly.files` (each with `name` and `contents`), `assembly.origin`
(the placement origin used, as in
[fabrication through MCP](fabrication-mcp.md#generate-fabrication-files)),
`assembly.manifest` (the records of the ZIP's `manifest.json`) and
`assembly.placement_preview` (`name`, `columns`, `contents` holding the exact CRLF CSV
header and first 5 placed parts produced by the placement file serializer, `shown_rows`,
`total_rows` and `truncated`). With `dry_run: true`, `execute` returns `dry_run: true`,
`files` (file names only, without full file `contents`), `findings`, `origin` and
`placement_preview` without rendering the full export files; the preview bytes are a
byte-for-byte prefix of the written placement CSV. It is a read command: read-only
sessions may run it, and `inspect: false` keeps the result.

| Command | Does |
| --- | --- |
| `project.create_variant` | Adds an empty variant with the given `variant` ID and `name` to the project |
| `project.rename_variant` | Renames `variant` to `name` |
| `project.set_variant_population` | Sets `population`, an object of component ID to `true` (fitted), `false` (not fitted) or `null` (follow Base); other parts keep their choice |
| `project.delete_variant` | Deletes `variant` |
| `project.inspect_variants` | Lists the project's variants with their explicit choices only, each with the part's reference (null for a deleted part, whose choice is also listed in `stale`); parts that follow Base are not listed, so a new variant has an empty `population` |

The four edits take `expected_revision`; none needs a board. Each edit that changes
the project is one undo step; renaming a variant to its own name, or setting the
choices it already has, changes nothing and adds no step.
`project.inspect_variants` is a read command. A choice can only be set for a part that
exists; a stale one can only be cleared with `null`.
