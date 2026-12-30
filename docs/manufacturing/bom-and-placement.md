# BOM and placement files

**Analyze → Reports → BOM**, in the schematic and in PCB Layout, opens the
**Bill of materials** table. It is built live from the schematic, so it works before
the project has a board and reflects schematic edits immediately without reopening.

| Control | Does |
| --- | --- |
| **Build** | Base, or one [assembly variant](#assembly-variants) |
| **Rows** | **Per part** (one row per physical part and one per attached [BOM-only part](#bom-only-parts)) or **Grouped** (equal fitted parts share a row with their quantity) |
| **Categories** | **By prefix** (rows grouped under designator-prefix headings such as `R`, `C`, `U` and a catch-all `Other` category, with counts and numeric sub-totals) or **Flat** |
| Column headers | Sort the rows (within each category in **By prefix** mode), as in the component fields table; sorting never changes the files |
| **Format** and **Export file** | Save the table as CSV, TSV, Excel (XLSX) or HTML |
| **Recipe** | **None (default / custom)**, or a saved output recipe for the board supplying its placement columns, origin, file stem and adopted profile; shown when the project has a board |
| **Profile** | **Recipe default (name, revision)** when the recipe specifies a profile, otherwise **None (generic rows)**. Select an [adopted profile](#assembly-profiles) to override it. Changing recipes clears the override. |
| **Placement columns** and **Placement preview** | Toggle, reorder and retitle placement CSV columns (with **Reset columns** and **Save to recipe**), with a live monospace preview of the header and first 5 placed parts rendered by the exact placement CSV serializer |
| **Export assembly ZIP** | Save the BOM and placement ZIP of the chosen build; needs a board |

Every column keeps room for its heading, so the table fits the dialog by shortening
long cells (hover shows the full text). In **By prefix** mode, each category heading
shows its prefix, row count, quantity and per-category sub-totals for numeric custom
fields (such as `Cost`, multiplied by quantity across fitted parts and keeping a
shared currency symbol). Click a heading to collapse or expand its rows. When at
least one custom field is numeric, the summary below the table shows grand totals
in both layouts, and **By prefix** also includes a **Total** row. Categories apply
only to **Per part** and **Grouped** rows, not to problems or comparisons.
Reopening the table in the same project keeps its build, rows, categories,
format, recipe, profile, placement columns and sort. Creating or opening a
project starts **Build** at **Base** and discards unsaved placement edits.
The table loads the selected recipe’s saved columns or the standard columns
if no layout is saved. If the selected variant was deleted, **Build** shows **Missing variant**. Choose **Base** or
another variant to preview and export again. Likewise, if the selected recipe was
deleted, **Recipe** shows **Missing recipe**, and the placement preview and
**Export assembly ZIP** show the engine's refusal until you choose
**None (default / custom)** or another recipe. **Save to recipe** is hidden
meanwhile. A profile the board no longer adopts goes back to None.

**Export file** suggests `<project>-BOM.<format>` (`<project>-BOM_Grouped.<format>`
when grouped, with `-<variant>` after the project name for a variant). In file names
and ZIP members every character other than an ASCII letter, digit or hyphen becomes
`_`, so the project `My board` and the variant `Lite build` give
`My_board-Lite_build-BOM.csv`, and a name with nothing else left becomes `board`.
If two variants would have the same filename even when ignoring case, as with
`Rev A` and `Rev.A`, each gets a suffix such as `~a12b34cd` from its variant ID.
If those last eight digits also match, the export uses the full ID.

The CSV is
byte for byte the BOM file of the assembly ZIP. The TSV uses the same cells and
formula guard, separated by tabs. The XLSX has one sheet named `BOM` with a bold,
frozen header row, text cells and the quantities as numbers; its creation time is
fixed, so the same table always gives the same bytes. The HTML file is one page
with the table.

**Export assembly ZIP** saves the bill of materials and placement files of the
board in one ZIP. The desktop asks where to save it and suggests
`<project>-assembly.zip` (`<project>-<variant>-assembly.zip` for a variant); the
browser requests one download. Agents call `pcb.export_assembly`, which returns the
same files. The ZIP also holds `manifest.json`, with the size, SHA-256 of each file, and the
canonical `origin_record` (`kind`, `at`, `units`, `axes` and the profile’s `bottom_side`) used for the placement coordinates, as the
fabrication ZIP does. Viewing or exporting changes nothing in the
project, its revision or its undo history.

| File | Rows |
| --- | --- |
| `<project>-BOM.csv` | One per physical part, placed or not, and one per attached [BOM-only part](#bom-only-parts) |
| `<project>-BOM_Grouped.csv` | One per set of populated parts, including attached BOM-only parts, with equal cells |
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

The table is about the component itself. Its attached [BOM-only parts](#bom-only-parts)
stay in both BOMs when it is excluded from the bill of materials or the board.
Board-only placements, which have no schematic part, are not listed.

### BOM-only parts

Screws, standoffs and other hardware without a footprint can be attached to a component
in the [**BOM-only parts** tab](../editor-guide.md#bom-only-parts) of its Symbol
Properties, or with `bom_parts` in
[`part.set_fields`](../automation/part-commands.md). Four M3
screws on J1 add one row with quantity 4. They never enter the netlist or the placement
file, and deleting J1 removes them.

In the per-part BOM each attached part has its own row, after its component's row if that
is listed, with the component's reference and component ID. Attached parts follow the
component's fitted state in the chosen build: when it is not fitted, their rows are marked
`DNP` and the grouped BOM leaves them out.

Projects with attached BOM-only parts save as `pcbcraft-project/88` unless a class via limit
requires `pcbcraft-project/89`. Desktop **Recovery snapshots** use the same format
before Save. Builds limited to `/87` cannot recover entries with BOM-only parts.
Recovering an entry with both features requires a build that supports
`/89`. A build limited to `/88` cannot recover even unrelated edits from that entry. See
[BOM-only part records](../formats/native-project-storage.md#bom-only-part-records)
for format compatibility and recovery guidance.

## Columns

The per-part BOM has `Reference`, `Value`, `Footprint`, `Manufacturer`, `MPN`,
`Alternate 1 Manufacturer`, `Alternate 1 MPN`, `Alternate 1 Note` and the same three
for each further rank when any listed part has [alternate parts](../automation/part-commands.md#alternate-parts),
`Datasheet`, `Description`, `Tolerance` when any listed part states one,
`Required Tolerance` when a part with a selected orderable has a tolerance
requirement, one column per custom field name, then `DNP`, `Component ID` and
`Quantity` (1 for a component, the stored quantity for an attached
[BOM-only part](#bom-only-parts)). `Tolerance` shows the
[`pcbcraft:tolerance`](../libraries/part-schema.md#standard-tolerance-field) of
the part to order as a percentage: the selected orderable's specification (empty
when it states none), or for a part without a selected orderable its requirement
(`1%` for an exact or at-most value, `>= 1%`, `0.5% to 1%` or `1% or 5%` for
the other operators). `Required Tolerance` shows the requirement in the same
form, so a selected 1% part under a 0.5% requirement lists `1%` and `0.5%`.
A BOM with no stated tolerance has neither column, so its files are unchanged. `Manufacturer` and `MPN` are the
component's **Manufacturer** and **Manufacturer part number** fields, its first
choice. The alternate columns follow in the component's order; a BOM has as many
ranks as the part with the most alternates, and a part with fewer has empty cells.
A BOM with no alternates has no such columns, so its files are unchanged. A part an
assembly variant substitutes lists no alternates in that variant's BOM, since they
were approved for the Base part. `Footprint`
is the assigned package's name; a placed part with no package assignment, as in an
older project, shows its placed footprint's name instead, and a part with no package has
it empty. Custom field columns are matched and sorted
without regard to case and use the first spelling met in reference order; a
custom field named like a fixed column, such as `Manufacturer` (or `Tolerance`,
`Required Tolerance` or an alternate column when that column is present), is headed `Manufacturer (custom field)`. An empty cell means the part has no such value. A BOM that would need more than
4,194,304 custom field cells (BOM parts times distinct custom field names) is refused.

`BOM Only (attachment)` appears just before `Datasheet` when a component carries attached
BOM-only parts, or when a custom field is named `BOM Only`. It says `Yes` on the rows of
attached parts and is empty on component rows. Attached parts have no `Footprint`,
alternate, tolerance or substitution cells.

The grouped BOM has `References`, the same columns from `Value` through the custom
fields, and `Quantity`. Parts share a row only when all those cells are equal, so
parts with the same value get separate rows if their MPNs or alternates differ.
`References` lists the parts of the row separated by commas. A part whose own reference
has a comma gets a row of its own. `Quantity` is the number of components, or for attached
BOM-only parts the sum of their quantities, with the components that carry them under
`References`. An attached part whose component's reference has a comma or starts with a
backslash also gets a row of its own, with one backslash added before the reference.

The placement file defaults to `Reference`, `Value`, `Footprint`, `X (mm)`, `Y (mm)`,
`Rotation (deg)`, `Side` (`top` or `bottom`) and `Component ID`. A saved output recipe
(or `placement_columns` in `pcb.export_assembly`) can select any nonempty subset of those
fields (`reference`, `value`, `footprint`, `x_mm`, `y_mm`, `rotation_deg`, `side`,
`component_id`) in any order, each with an optional custom header `title` (1–64 trimmed,
non-control characters; written CSV headers must be distinct). Saving a custom layout
in a recipe requires at least `pcbcraft-project/83`. Older editors can open the project again
once you reset the last custom layout and save, provided they support the other project
features. Previewing or overriding columns for one export does not change the format.
For example, a JLC recipe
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
profile in either the recipe or the Profile choice, the placement file has generic rows. A profile the board has not adopted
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
running it as a formula (CWE-1236): an authored value `=1+1` is written `'=1+1`. Text that
already looks guarded gets one more quote, so an authored `'=1+1` is written `''=1+1`. A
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
row per part: its reference, value, Base population and a column for each variant.
The rows are the parts the BOM or the placement file can list, including parts that
carry attached BOM-only parts (whose attachments follow the owner's fitted state in
the BOM). Power symbols and other parts excluded from the board, or from both the BOM
and position files, have no row unless they carry attached BOM-only parts. A part a
build does not fit keeps its row and reads **Not fitted**.
Each build shows effective population (including when inherited from Base), field
overrides and any substitute with its mapping check and electrical suitability.
A value override reads as in that build's BOM, such as `Value=4.7 kΩ`.
Hover over a shortened cell to see its full text. Click a row to locate its units
and footprints in open views. **Export matrix CSV** writes all columns and rows in
the BOM's natural reference order (R2 before R10), regardless of table sorting, using
the BOM's CSV quoting rules.

Drag the left, right or bottom edge of the dialog, or a bottom corner, to resize it;
the title bar moves it. The table takes the room the dialog gains, and the size is kept
for the session. When the matrix still has more rows or builds than fit, the
headings stay above the scrolling rows and **Reference** stays at the left edge while
the other columns scroll sideways.

The dialog has two separate build choices, and the table puts a badge beside the
heading of the column each one names. The badge is apart from the build's name, so a
build called `Lite (editing)` still reads as its own name:

- **Edit variant** is the variant your edits go to. Its column has the **editing** badge
  and scrolls into view when you choose it. Type a name and choose **Create variant** or
  **Rename variant**, or **Delete variant**. Select rows (Shift and Ctrl/Command select
  several) and choose **Mark fitted**, **Mark not fitted** or **Follow Base**. Each of
  these that changes the project is one undo step.
- **Preview on schematic**, in the schematic, marks not-fitted parts and substitutes of
  one build on that canvas. Its column has the **preview** badge (**editing, preview**
  when it is also the variant you edit). The build name stays on the
  canvas until you choose **Base**. Preview is not saved.

Neither choice sets the other, and neither changes the BOM table's **Build**, its
placement columns or any export.

For live UI automation the dialog publishes `dialog:variants:variant` (and
`dialog:variants:variant:<UUID>`), `dialog:variants:preview` (and
`dialog:variants:preview:<UUID>`), the resize grips
`dialog:variants:resize:left|right|bottom|bottom_left|bottom_right` (drag them with
`ui.drag`) and `dialog:variants:close`.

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

### Field overrides and substituted parts

Through MCP, a variant can also list a part differently in its own files. A **field
override** replaces the part's value, manufacturer, MPN, datasheet, description or
one of its existing custom fields in that build's BOM, and a value override also in
its placement file; the value takes the same check as editing the part's value, and is refused with the
same error. The reference and the footprint assignment always stay those of Base.
Overridden cells decide which parts share a grouped BOM row. A part the variant
does not fit keeps its overrides, which its per-part BOM row shows, but stays out
of the grouped BOM and the placement file.

A **substituted part** names another orderable part for the build: another
manufacturer record of the same library part, or another pinned library part. It
is accepted only when its package uses the same footprint, its terminal functions
are the same (each terminal's name and electrical type, and any alternate pin
function selected on the part, which the substitute must declare with the same
type), and each terminal lands on the same pads as the part's accepted package;
matching the footprint alone is not enough. The substitute's footprint must also have
the same content as the footprint pinned in the project, not only the same name and
revision. On a board with reviewed updates, the accepted package is the one Update PCB
last accepted: while a package change of the part waits for Update PCB, every
substitute is refused, and a variant that already substitutes the part cannot be
exported, until the change is applied or undone. A part added after the last update,
which Update PCB has not yet placed, is compared with its current package. A refused
substitution names the first difference (package, terminal function or pad) and
changes nothing, as does choosing the part itself (the same library part and
manufacturer record). The BOM lists the substitute's manufacturer, MPN and other library
fields; the manufacturer and MPN are always the substitute's (empty when it names no
manufacturer record), even where the part's own were edited. Explicit overrides take
precedence over them. A substitution, or an override, is refused when the part the
build lists would break the rules of editing the part's fields, for example more than
64 component fields, including when the part has no room for one of the substitute's
library fields; such a field is never left out of the BOM. If a later edit of the part
leaves no room for it, the variant's exports are refused until you clear the
substitution or remove fields. A variant with
substituted parts adds two columns before **DNP**: **Substitution**, which says
`mapping-compatible`, and **Electrical suitability**, which says `not verified`.
They follow the field columns, so a variant BOM keeps `Tolerance` and
`Required Tolerance` when a listed part states a tolerance: a substituted row
shows the substitute's own tolerance under `Tolerance`, and a manufacturer
alternative of the same library part keeps the part's tolerance requirement
under `Required Tolerance`. Another library part brings only its own
tolerance data. The check covers the package and pin mapping only; whether the substitute is
electrically suitable for the circuit is for you to verify.

An overridden value is checked against the part the build lists: the substitute
while one is set, otherwise the part itself. It is checked as a typed value even
when it equals the value the part already shows. Setting another substitute, or
clearing the substitution, is refused while the value override does not fit the
part that would be listed; change or clear the override first. A variant whose
overridden value no longer fits its part is refused for export, naming the
override, until it is changed or cleared. When a custom field a variant overrides is
removed from the part, inspection lists it in the override's `missing_fields` and the
variant's export is refused, naming the field, until the override is cleared with
`null`.

Overrides and substitutions of a deleted part are kept and reported like its
choice, and refuse that variant's export until cleared. The Variants table lists them
apart from removed parts' choices, because **Clear removed parts** clears choices only;
clear them with `project.set_variant_overrides` and `project.set_variant_substitution`
(`null`). A request that only clears overrides always succeeds, even while the part's
substitute no longer fits it.

Save keeps a variant's overrides and substitutions in its variant document, and
stores each substitute's pinned library records (part, symbol, footprints, category,
manufacturer record and any pinned 3D model record) in the project, as it does for
the parts placed in the design. A reopened project lists and exports the variant
without the source library. Desktop recovery keeps them the same way.

## Compare two BOMs

**Compare** in the BOM table lists what changed instead of the BOM itself, so a buyer sees
what a new build needs that the last one did not. Choose the new build as the **Build**,
then compare it with:

- **Base** or another variant of the project; or
- **Saved BOM file**: a CSV or TSV file saved from the BOM table or the assembly ZIP earlier,
  per part or grouped, read with **Choose file**. Save a BOM with each order and it can be
  compared with any later state of the project. A file that a spreadsheet saved again, with
  semicolons or a byte order mark, is read too. Choosing a file needs the desktop app.

Both sides are read as the grouped BOM lists them: only fitted parts, with equal parts on
one line, including attached [BOM-only parts](#bom-only-parts). If a fitted BOM part, or a
fitted component with attached BOM-only parts, in either project build shares its reference
with another part in the project, Compare names the reference and refuses the comparison. Duplicates
left out of both builds do not block it. Each row is one difference:

| Change | Meaning |
| --- | --- |
| **Added**, **Removed** | A line only one side has |
| **Part changed** | The parts of a line now have other values; **What changed** names each field with its old and new text. The quantity may differ as well |
| **Quantity changed** | The same part, another count, with the designators added and removed |
| **Designators changed** | The same part and count, used in other places of the design |
| **Renumbered** | The same parts of the design under new designators; nothing else about them changed |

When the parts of one line went to several new lines, the line that took most of them is the
changed one and the others are added. Parts are matched by their component ID and then by
designator. A grouped file has no component IDs, so compare with a per-part file to have
renumbered designators told apart.

The columns after that are the part's cells and the two quantities with their difference.
Substitution notes are not compared; a substitute shows through its value, package and part
number. **Export file** saves the shown list in the chosen format as
`<project>[-<variant>]-BOM_Changes`.

## Check the BOM

The BOM table says next to its row count when the BOM has problems. Set **Rows** to **Problems**
to list them, most serious first, and click one to select its parts in the schematic. Only
fitted parts of the chosen build count: do-not-populate parts and parts excluded from the BOM
or the board are left out. Attached [BOM-only parts](#bom-only-parts) are checked too, except
for **Wrong footprint**, and are reported under their component's reference. They are left out
when the component is not fitted, but not when it is only excluded from the BOM or the board.

| Check | Level | Finds |
| --- | --- | --- |
| **No part number** | Warning | Parts without a manufacturer part number |
| **Conflicting data** | Error | One part number used with different values, footprints or manufacturers. An empty cell is unknown, not different |
| **Wrong footprint** | Error | A part whose footprint on the board is not the one assigned to it, because the choice changed and **Update PCB** has not run since. Another revision of the same footprint is accepted |
| **Empty field** | Error | Parts that leave one of the **Required fields** empty |

Each check can be **Error**, **Warning** or **Off**. **Required fields** takes BOM column names
separated by commas, such as `Datasheet, LCSC`, in upper or lower case. Put a name that has a
comma in double quotes: `"Value, tolerance"`. A name that no part has is reported for every part. The levels and names last until the editor closes; they are not
saved in the project yet.

Parts that share a line of the grouped BOM share their problems. Parts without an
assigned footprint or not yet placed on the board cannot be compared, and the table says how
many there are. The checks don't stop an export.

## When the export is refused

The BOM table and its file exports never need the board. Any BOM or assembly export
is refused, naming the references, when the selected output contains duplicate
displayed references (such as two placed `R5` parts from a merged file); native save
remains available, and repairing duplicates through **Analyze → Annotate** with
**Reset duplicates only** unblocks export. For the assembly ZIP, the
export also checks these pending Update PCB changes and is refused, naming the
references, while any is left: a part to remove because it was removed from the
schematic or excluded from the board, placed or not; a placed part whose package or
pad map was changed in the schematic; or an unplaced part whose package or pad map
differs from the one Update PCB last accepted, or whose package was cleared. Nothing
is saved. Other pending changes, such as net changes, are not checked. Apply
**Update PCB**, then export again.

## MCP

`project.bom` returns the BOM table: `columns` (the headers), `rows` (each a list
of cell text, as described above, including attached BOM-only parts), `categories` (designator-prefix groups and any
catch-all `Other` group, each with `category`, `catch_all`, `row_count`, `quantity`,
`rows` indices and numeric custom-field `subtotals`), and `totals` (`row_count`,
`quantity` and numeric custom-field `fields`), with `grouped` and `variant`
(`{id, name}` or `null` for Base). It takes an optional `grouped` (`true` for the
grouped BOM) and an optional `variant`. `project.export_bom` takes a required `format`
(`csv`, `tsv`, `xlsx` or `html`) and the same `grouped` and `variant`, and returns
`file`: the suggested `name`, its `encoding` (`utf-8`, or `base64` for `xlsx`) and
its `contents`. The caller writes the file. Neither needs a board; both are read
commands, so read-only sessions may run them and `inspect: false` keeps the result.

`project.check_bom` returns [the problems](#check-the-bom) of Base or a `variant`.
`required_fields` lists column names, and `severity` maps `part_number.missing`,
`part_number.conflict`, `package.mismatch` or `field.required` to `error`, `warning` or `off`.
The reply has `findings`, each with its `rule`, `severity`, `message`, `references` and
`components`, the `counts` per severity, and `unknown`, the number of parts whose footprints
could not be compared. It is a read command too.

`project.compare_bom` returns [the changes](#compare-two-boms) between an earlier build and
`variant`. The earlier build is `before_variant` (absent or `null` is Base) or, with
`before_bom`, the text of a saved CSV or TSV BOM of at most 8 MiB whose parts need at most
256 MiB of cells. The reply has `same`,
`counts` per kind and `changes`, each with its `kind` (`added`, `removed`, `changed`,
`quantity`, `designators` or `renumbered`), `before` and `after` (`references` and
`quantity`) and the line's `cells`; a changed line also lists `fields` with `column`,
`before` and `after`, and a renumbered one `renamed`. An optional `format` adds the list as a
`file`, as `project.export_bom` returns it. It is a read command too.

To register `Placement.csv` with a configured Gerber export, pass the same
`configuration` object to `pcb.export_assembly` and `pcb.export_fabrication` on
the same board revision. This selects the board and coordinate frame, not the
CSV file names or columns, even when the object carries `placement_columns`. For
a saved output recipe, pass its UUID as `recipe` instead: the placement file is
then measured against the profile layers the recipe selects, as its Gerbers are,
and the recipe also supplies the file stem, assembly profile and column layout.
Passing both `recipe` and `configuration` is refused as `invalid_params`.
With a saved `outline_lower_left` origin and no override,
only the selected profile layers determine the corner. If no outline layer is
selected, the corner follows the board-wide profile. Omitting both
keeps the board's usual placement origin.

When upgrading, regenerate `Placement.csv` and fabrication files together.
Earlier versions included omitted open paths in `outline_lower_left` bounds,
so replacing only the CSV can misalign an unchanged board even without a
recipe. To retain older files, [reproduce their resolved origin](fabrication-mcp.md)
with an explicit point rather than reusing the lower-left setting.

`pcb.export_assembly` takes an optional `board`, an optional `variant` (the variant ID;
absent or `null` exports Base), an optional `recipe` (UUID of a saved output recipe for
the board supplying `file_stem`, `origin`, adopted `assembly_profile` and
`placement_columns`), an optional `configuration` (the fabrication configuration whose
frame the placement file uses, as above), an optional `assembly_profile` (UUID of a
profile the board adopts, overriding any recipe profile), an optional `placement_columns` array of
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

Pass `format: "zip"` to receive the three files as one archive instead: the ZIP the BOM
table's **Export assembly ZIP** saves for the same board revision, `variant`, `recipe` and
columns, with the same member names and contents and the same `manifest.json`. No dialog
opens and nothing is written on the machine that runs PCBcraft. `execute` then returns
`revision` and `assembly.file`: the suggested `name` (`<stem>-assembly.zip`, with the
stem of the member files), `encoding` (always `base64`, standard with padding),
`contents`, and the `size_bytes` and lowercase hexadecimal `sha256` of the decoded
archive. `zip` is the only format, and it is refused together with `dry_run: true`. An
archive over 8 MiB (8,388,608 bytes) before encoding is refused as `cap_exceeded`; the
limit and the encoding are those of the
[fabrication ZIP](fabrication-mcp.md#get-the-fabrication-zip), in the open editor and in
a headless session.

This call asks for the archive of the example project, in a session started with
`pcbcraft-cli mcp --read-only --project examples/dual-led.pc`:

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"execute","arguments":{
  "command":"pcb.export_assembly","params":{"format":"zip"},"inspect":false}}}
```

The text of the reply, with `contents` shortened:

```json
{"assembly":{"file":{"contents":"UEsDBBQAAAAIAAAAIQAy2AB8...","encoding":"base64","name":"Dual_LED___transistor_flasher-assembly.zip","sha256":"806281013d5b245855e3cec6db0fdaef4386bcbf635e141b2d4b9daa6cd22729","size_bytes":1934}},"revision":144}
```

Decode `contents` and write the bytes to `name`. The archive holds `<stem>-BOM.csv`,
`<stem>-BOM_Grouped.csv`, `<stem>-Placement.csv` and `manifest.json`, which records each
file's size and SHA-256.

| Command | Does |
| --- | --- |
| `project.create_variant` | Adds an empty variant with the given `variant` ID and `name` to the project |
| `project.rename_variant` | Renames `variant` to `name` |
| `project.set_variant_population` | Sets `population`, an object of component ID to `true` (fitted), `false` (not fitted) or `null` (follow Base); other parts keep their choice |
| `project.set_variant_overrides` | Sets `overrides`, an object of component ID to `null` (clear the part's overrides) or an object of field ID (`value`, `manufacturer`, `manufacturer_part_number`, `datasheet`, `description` or a custom field ID) to text or `null` (clear that override); `reference` and `footprint` are refused |
| `project.set_variant_substitution` | Sets the substitute of `component` to `substitute`: `library`, `definition`, `definition_revision` and `definition_digest` with an optional `package` and `manufacturer`, as for placing the part; a `manufacturer` record needs its `manufacturer_digest`; `null` clears it |
| `project.delete_variant` | Deletes `variant` |
| `project.export_variant_matrix` | Read command with no parameters. Returns `revision` and `file` (`name`: `Variants.csv`, `encoding`: `utf-8`, `contents`: CSV text). One row per part the BOM or placement file can list, including owners of attached BOM-only parts, in natural reference order; power symbols and other parts excluded from the board without attached BOM-only parts have no row. Includes Base and all named builds, regardless of preview. A stale build refuses the export. |
| `project.inspect_variants` | Lists the project's variants with their explicit choices only, each with the part's reference (null for a deleted part, whose choice is also listed in `stale`); parts that follow Base are not listed, so a new variant has an empty `population`. Each variant also lists its `overrides` (`component`, `reference`, `fields`, `missing_fields`) and `substitutions` (`component`, `reference`, `part`, `package`, `manufacturer`, `mapping`: `mapping-compatible`, `not mapping-compatible` or `stale`, the first `mismatch`, and `electrical_suitability`: always `not verified`) |

The six edits take `expected_revision`; none needs a board.
`project.set_variant_overrides` and `project.set_variant_substitution` also take
`dry_run`, which checks the edit and returns the variant as it would be without
changing the project. Each edit that changes
the project is one undo step; renaming a variant to its own name, or setting the
choices it already has, changes nothing and adds no step.
`project.inspect_variants` is a read command. A choice can only be set for a part that
exists; a stale one can only be cleared with `null`. The same holds for overrides and
substitutions.
