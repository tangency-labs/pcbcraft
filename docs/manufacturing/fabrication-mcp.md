# Fabrication through MCP

## Generate fabrication files

`pcb.export_fabrication` generates the addressed board's fabrication files without
editing it; `execute` returns `fabrication.files`, each with a `name` and text `contents`,
and `fabrication.origin`, the placement origin used for coordinates in the generated
files. An export whose configuration gives no `origin` uses the board's saved
placement origin, or board zero when none is saved, with Y up. Board coordinates
grow downward, so with no saved origin a board drawn at positive y has negative Y
in the output. To measure such exports from the outline's lower-left corner, which
gives the board nonnegative coordinates, set
[`pcb.set_placement_origin`](../automation/board-commands.md#placement-origin) with
`{"kind":"outline_lower_left"}`; no export configuration is needed. The corner follows
the closed contours on the selected outline layers. Omitted open paths and unselected
layers do not shift the output. If no outline layer is selected, the corner follows
the board-wide profile. A configured `origin` always takes precedence for that run.
Pass the same `configuration` to [`pcb.export_assembly`](bom-and-placement.md)
to measure `Placement.csv` from the same corner or configured origin, or pass a
saved recipe's UUID as `recipe` to use that recipe's origin and selected profile
layers; passing both is refused as `invalid_params`. With neither, assembly uses
the board-wide placement origin.

**Upgrading an existing output set:** Regenerate fabrication files and
`Placement.csv` together. Earlier versions counted open Board Outline paths
when resolving `outline_lower_left`, even when Gerber omitted those paths.
On a straight board without footprint outlines, an open path extending left
of or below the closed profile could therefore shift the old origin. This
can affect an unchanged board with a saved lower-left origin and no recipe.
Matching configurations on new exports cannot realign a retained older file.
If you must replace just one output, verify the old resolved `origin.at` and
set `configuration.origin` to a `point` with those exact board coordinates
in nanometres, for example `{"kind":"point","x_nm":-20000000,"y_nm":43000000}`.
Check the replacement's reported `origin.at` against the old one before use.
The default set contains Gerber X2 copper per layer, mask, paste and silkscreen for both sides, and the
outline, plus one Excellon plated drill file. Boards with placed circular non-plated
holes also get a separate non-plated drill file. When drill files are selected and a
via has a stated [protection](../pcb/via-protection.md#fabrication-output), the set
also contains `-Via-Protection.csv`, listing those vias with their IPC-4761 type; the
mask files write a via's own opening only on the faces its protection leaves
uncovered. Pad openings and authored mask artwork are written independently and
can still expose a covered face. Export requires a board setup, a
resolvable placement origin, and at least one closed Board Outline loop.

Without footprint outline paths, Gerber omits open Board Outline paths. If a
footprint contributes any outline path, even a closed cutout, export rejects
curves in both open and closed Board Outline drawings. If a footprint contributes
an open outline segment, all open outline paths must join into closed loops.
Gerber plots those loops, but an unmatched endpoint even on an unrelated path
causes export to fail.

Copper zones are
written from the board's current fill as conductor regions in their layer's copper
file ([zone output](../pcb/copper-zone-outlines.md#fabrication-output)). In an edit
session, export does not pour copper: while the fill is pending, after `pcb.unfill_zones`,
or when it failed, the export is refused; run `pcb.refill_zones` and export again. A
`--read-only` session cannot run `pcb.refill_zones`, so when no fill has been calculated
for the current board the command pours it in memory first, the way `pcb.check_design`
does. This changes no revision, Undo history or project file. After `pcb.unfill_zones`,
or when the fill failed, a read-only export is refused with the failure's reason. Boards with non-plated
holes whose diameters round to zero in the drill file are also refused before any
output is returned.
File names are deterministic and unique after portable-name sanitization,
including case-insensitive collisions with fixed-purpose output names. `apply`
validates board and file generation, not ZIP construction; `execute` also returns
`fabrication.manifest` for the same captured files and `fabrication.drill_chart`.
Its `rows` list every tool of each returned drill file, plated file first, in
declaration order: `plating` (`plated` or `non_plated`), the file's `tool` number,
`diameter_nm` and `size_mm`, the tool's diameter as the declaration writes it
(to 0.001 mm), and the hole `count`.
A tool for holes with a tolerance or press-fit also has
[`finished_hole`](../libraries/footprint-schema-v14.md#hole-tolerance-and-press-fit).
The rows are built from the same holes as the drill files, so their counts always
match the hits the writer is given. `fabrication.drill_census` independently
reads back the written drill files and compares counts by plating, tool number
and finished diameter. `matched` is false for a read error or a count difference.
Alongside totals and ordered `entries`, `mismatches` lists the affected tools:
`file_count` below `board_count` means missing holes; above it means extra holes.
This checks counts, not positions. `parse_errors` describes unreadable files.
A file that cannot be read has no count: its `file_plated_total` or
`file_non_plated_total` and the `file_count` of its tools are null, and its
tools are not listed in `mismatches`, while the other file is still compared.
An absent `-NPTH.drl` counts as zero non-plated holes.
Saved recipes also include the check in `fabrication.run.drill_census`.
`fabrication.outline` describes the board edge the outline file draws, in the
same output frame: `contours` lists the vertices of each closed loop in the
resolved Board Outline, including cut-outs. When a contour has curved edges,
`arcs` maps its zero-based contour index to those edges, each with an `edge`
index, output-frame `center` and winding `direction`. The `min` and `max`
corners include the extrema of those curves; `width_nm` and `height_nm` are the
overall dimensions, and `width_mm` and `height_mm` give them in millimeters
rounded to 0.01 mm. Neither operation writes files or changes the project or
revision. Without `format`, `execute` returns the file text and does not build a ZIP;
with `format: "zip"` it returns [the archive](#get-the-fabrication-zip).

Without a saved `recipe`, pass `neutral_net_names: true` to replace nonempty copper
`.N` values (including current zone pours) with `N1`, `N2`, … in ascending order of
the original net names. Geometry, component and pin attributes are unchanged; this
does not anonymize the project or change an IPC-D-356A test netlist. The manifest
records `neutral_net_names: true`, not the mapping. Omission or `false` preserves
design names and leaves the marker out.

Pass optional `configuration` with the [content of an output recipe](../formats/native-project-storage.md#authored-output-recipes)
to generate the same selection as Output Setup. The configuration addresses a
physical board, supplies the filename stem, lists the Gerber layer UUIDs,
chooses whether to include drill files, and may add Gerber X3 assembly layers
or the bare-board test netlist.
If supplied, the outer `board` must
match that address. Use `units: "mm"` and omit `assembly_profile` for bare-board
fabrication. An optional `origin` overrides the board's placement origin for
this run. The command refuses unknown or unsupported layer IDs. Selecting
Board Outline requires a closed loop, and selecting copper uses the board's
current zone fill. Only requested files are returned, with an empty drill chart
and null drill census or a null outline when those outputs were left out.

Pass optional `variant` (an [assembly variant](bom-and-placement.md#assembly-variants)
UUID from `project.inspect_variants`) to export fabrication outputs for that build.
Absent or `null` exports Base, byte-identical to a variant-free export. An unknown
variant is refused as `invalid_params`, and a variant with choices for deleted parts
as unavailable, naming them. Parts without an explicit choice in the variant follow
Base. The selection applies to this run, including when using a saved `recipe`.
The report and ZIP manifest record the selected UUID as `variant` even when no
assembly layers are requested. Base omits this field. Only Gerber X3 assembly
layers omit unfitted parts. Silkscreen (including reference designators), paste
openings, copper, solder mask, outline and drill files stay unchanged.

For a stencil that matches the build, add `skip_unfitted_paste: true`. The paste layers then
leave out the pads and paste artwork of parts the variant does not fit. Without a variant, Base
applies, so parts marked **Do not populate** are left out. Paste drawn on the board itself stays,
and so does every other file. The option is off by default, and an export
without it is unchanged. **Output Setup** has no control for it yet.

To see whether a finished package left that paste out, read its manifest. It has
`skip_unfitted_paste: true` when the option was on; a manifest without the field means `false`.
Where you find the manifest depends on the reply:

| Export | Where to look |
| --- | --- |
| File list (no `format`) | `fabrication.manifest` |
| `format: "zip"` | `manifest.json` inside the archive. The reply itself has only `file` and does not say whether the option was on. |
| Saved recipe, with or without `format: "zip"` | Also `fabrication.run`, which repeats the manifest's fields |

For a panel, add this `panel` object to `configuration` or to the `content` of
`pcb.set_output_recipe`, then export with the saved recipe ID:

```json
{
  "rows": 2, "columns": 3, "spacing_nm": 2000000, "min_gap_nm": 1000000,
  "rotations": [0, 90], "rails_nm": [4000000, 0, 0, 0],
  "fiducials": [[2000000, 2000000, 1000000]],
  "tooling_holes": [[6000000, 2000000, 2000000]]
}
```

Only rows, columns and spacing are required. At most 256 copies of the recipe's
board fit in a grid up to 1 m across. Rotations are clockwise degrees (0, 90,
180 or 270), left to right then top to bottom; omitted rotations are zero. Each
column and row fits its widest and tallest rotated profile respectively. Copies
align at cell top left; the panel starts at the original profile's top left.
Rails are top, right, bottom, left. Each feature is `[x, y, diameter]` in nm from
that corner, X right and Y down, and must fit on one rail. Fiducials appear in
top copper and mask, tooling holes in NPTH. Export keeps the selected output
origin and requires a closed outline even for drill only. `fabrication.panel_findings`
reports the minimum gap between profile bounding boxes for multiple copies.
Set `min_gap_nm` to the fabricator's required routing or scoring clearance
(default zero). The layout reserves that much space next to each rail. Export
rejects smaller gaps and reports overlaps once per overlapping pair. Each
Gerber and drill header identifies every copy by its one-based row-major
number, the transformed board (0, 0) in output nanometres and clockwise
rotation. These comments do not add artwork; the
[connectivity check](#check-connectivity-against-the-schematic) uses them to report a
panel of several copies as unsupported. Omit X3 assembly
layers, custom placement columns and the IPC-D-356A test netlist for panel recipes.
`pcb.export_assembly` accepts only single-board configurations and recipes, not panels.

With `assembly_layers: true`, the package also carries one Gerber X3 component
layer per side that has a populated placement: `<stem>-Assembly_Top.gbr` and
`<stem>-Assembly_Bottom.gbr`, after the drill files and in the same integrity
manifest. They are written from the same board snapshot, origin and coordinate
frame as the Gerber X2 and Excellon files, so every file shares one
`.SameCoordinates` identity. Each layer flashes a main outline and the pins of
every placed part with a schematic owner, draws the pinned footprint's closed
body and courtyard contours, and omits parts that are not fitted (Base do not
populate, or the selected `variant`'s choice); a side without such parts has no file.
X3 values follow the same substitutions and field overrides as the BOM and placement
CSV. X3 includes the package name only if the selected build's package matches
the placed footprint. A variant can override the manufacturer, the manufacturer
part number (MPN), or both, even on a generic part. For each field without an
override, X3 uses the selected manufacturer record only if it is compatible
and the package matches the placed footprint.
The switch is additive: the recipe still selects
at least one Gerber layer or drill, and a recipe that pins an `assembly_profile`
is refused as before. If an assembly layer cannot be generated, for example when
two placements share a reference or a placed, populated component has no
footprint definition, the whole configured package is refused and no file is
returned. The package is also read back through the Manufacturing reader before
it is returned, so one that reader cannot open, such as a package beyond its
review budget, is refused the same way. Manufacturing lists the layers as
**Top assembly** and
**Bottom assembly** and draws them with the bare-board files.

With `test_netlist: true`, the package also carries `<stem>-Netlist.d356`, the
IPC-D-356A file a fabricator tests bare boards against. It is additive in the
same way, and refuses the package while the board and schematic differ. See
[Bare-board test netlist](test-netlist.md).

Pass a saved output recipe UUID as `recipe` instead of `configuration` (the two
cannot be combined) to select the files and capture the current project without
editing it. `execute` then also returns `fabrication.run` with capture
provenance. Each Gerber in the run (including Gerber X3 assembly layers when
`assembly_layers` is true) includes `.CreationDate` and `.ProjectId`; a recipe
with Gerber layers or assembly layers requires an RFC 4122 version 1 or 4
project UUID, while drill-only recipes without assembly layers do not have this
requirement. When `assembly_layers` is true, the saved recipe package is read
back through the Manufacturing reader the same way as an inline configuration
before anything is returned. In a `--read-only` session a missing zone fill is
poured in memory before the capture, as for an inline configuration. See
[captured recipe runs](../design/multiboard-assembly-and-outputs.md#captured-fabrication-recipe-runs).
The manifest matches the `manifest.json` embedded in the fabrication ZIP for the
same capture: `generator_version` and ordered `files` records with `name`,
`size_bytes` and lowercase hexadecimal `sha256` of the uncompressed UTF-8 bytes.
It lists the generated files. An explicit `configuration` or saved `recipe` also
sets `selected_outputs: true`, so Manufacturing checks the included files without
requiring all files in the default set. A default export of a
[single-copper metal-base board](../pcb/board-materials.md#single-copper-metal-base)
sets `metal_base: true` instead, so Manufacturing does not report its omitted bottom
copper and plated drill files as missing. If a configuration or saved recipe
produces no files, export fails instead of returning an empty list or ZIP. For
example, on a metal-base board, select front copper or the outline rather than
drill files or back-side artwork alone.

Clients that used `fabrication.manifest.archive` must adapt: the outer ZIP name,
size and digest are no longer reported. Member records are independent of the ZIP filename. They
support byte checks. Source identity and design-check freshness are reported in
`fabrication.run` for saved `recipe` runs and remain unavailable on default or
inline-`configuration` runs. See [desktop/browser publication limits](../editor-guide.md).

## Get the fabrication ZIP

Pass `format: "zip"` to `pcb.export_fabrication` to receive the package as one archive
instead of the file list. It comes from the builder **Output Setup** saves with: the same
member names and the same embedded `manifest.json`. A default or `configuration` export
is the same archive, byte for byte, for the same board revision, configuration and
`variant`. A saved `recipe` export is a capture with its own time, written to
`.CreationDate` in every Gerber, so two exports of one recipe at one revision differ in
those members and in their manifest digests. Only one capture gives identical contents
and manifest records. No dialog opens and nothing is written on the
machine that runs PCBcraft. The export stays a read command, in the open editor and in a
headless session, and `inspect: false` keeps the result.

The reply holds `revision` and `fabrication.file`:

| Field | Content |
| --- | --- |
| `name` | The suggested filename: `<stem>-fabrication.zip`, where the stem is the `file_stem` of the configuration or recipe, else the project name |
| `encoding` | Always `base64`: standard base64 with padding (RFC 4648 section 4) |
| `contents` | The archive in that encoding |
| `size_bytes` | The size of the decoded archive |
| `sha256` | The lowercase hexadecimal SHA-256 of the decoded archive |

A saved `recipe` export also returns `fabrication.run`, the
[run record](#generate-fabrication-files) of the capture that built this archive: its
`generator_version` and `files` records are those of the archive's `manifest.json`, and
its `captured_at_utc` is the creation date in the Gerbers. Keep it with the ZIP. A later
export is another capture, and its record does not describe this archive.

`zip` is the only format. Without `format` the reply is the file list described above,
unchanged. An archive larger than 8 MiB (8,388,608 bytes) before encoding is refused as
`cap_exceeded` with its size, and nothing is returned; omit `format` to get the files as
text, or select fewer outputs with a `configuration`. The limit is the same in both
hosts. An archive at the limit is at most 11,184,812 characters of base64, which fits the
editor's 16 MiB reply. It is also the size the `package` parameter of
[`pcb.check_fabrication_connectivity`](#check-connectivity-against-the-schematic) and
[`pcb.check_output_origins`](#check-output-origins) accepts. A headless session takes
`contents` back as it is. The open editor does not take back every archive it returns: a
[live request](../mcp.md#live-mcp-in-the-desktop-editor) must fit one 64 KiB (65,536-byte)
frame, token and base64 included, so it holds an archive of less than 49,152 bytes. A
larger request is refused with `connection_failed` before any check runs, and a retry
gives the same refusal. Check a larger archive in a headless session opened on the saved
project, or save it and review it with [**Open ZIP**](#review-a-fabrication-zip) in
Manufacturing. The size is not the only limit of the origin check: in both hosts
`pcb.check_output_origins` reads a `package` of at most 80 coordinate members and refuses
a larger one as `invalid_params`. A board with many blind or buried via spans writes one
drill file for each span and can pass that count; then pass up to 64 of its origin records
as `outputs` instead, which checks those records and not every member of the archive.

This call asks for the archive of the example project, in a session started with
`pcbcraft-cli mcp --read-only --project examples/dual-led.pc`:

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"execute","arguments":{
  "command":"pcb.export_fabrication","params":{"format":"zip"},"inspect":false}}}
```

The text of the reply, with `contents` shortened:

```json
{"fabrication":{"file":{"contents":"UEsDBBQAAAAIAAAAIQCvAcR2...","encoding":"base64","name":"Dual_LED___transistor_flasher-fabrication.zip","sha256":"2e53520343ed4fb8ab3688327864edc7b14c4fd22871546596dbdff782e62847","size_bytes":18147}},"revision":144}
```

Decode `contents` and write the bytes to `name`. With the reply text saved as
`reply.json`:

```sh
python3 -c 'import base64, json; f = json.load(open("reply.json"))["fabrication"]["file"]; open(f["name"], "wb").write(base64.b64decode(f["contents"]))'
```

The saved file opens in Manufacturing with
[**Open ZIP**](#review-a-fabrication-zip). To check the members, compare each
one's size and SHA-256 with its record in `manifest.json`.

## Inspect a pad's openings

Call `pcb.inspect_pad_openings` with `target: {"footprint":"footprint-1","pad":"1"}`
(using the IDs from board inspection), `side: "front"` or `"back"`, and `board`
when needed. The command requires a board setup but does not require a
manufacturable outline or generate files. It works in read-only sessions without
changing the revision or undo history, and uses the same opening resolver as
Gerber fabrication output.

`openings.mask` and `openings.paste` each report:

- `mode`: `"windows"` (2–64 separate paste openings), `"shape"` (explicit single
  shape override), `"omitted"` (explicitly omitted or closed to empty by a negative
  process margin/ratio), `"expansion"` (derived from nonzero process mask/paste
  margin or paste ratio), `"default"` (unexpanded copper-derived default), or
  `null` when not applicable on that side or for that output kind.
- `source`: `"board_override"` (from `Footprint.pad_overrides`), `"pad_stack"`
  (from `RectPad.pad_stack`), `"pad_process"` (from `RectPad.process`),
  `"footprint_process"` (inherited from `FootprintDefinition.process`), `"default"`
  (0 nm copper-derived default), or `null` when not applicable. Removing a
  library omission, shape or window pattern on the board also counts as
  `"board_override"`, even when the resulting mode is `"default"`.
- `openings`: an ordered array of resolved opening objects (`[]` when omitted,
  closed, or not applicable; 1 element for single openings; 2–64 elements for
  windowed paste), each with `shape` (including variant metadata for polygon and
  analytic shapes), `center`, `width_nm`, `height_nm`, `corner_radius_nm`, and
  `bounds` in board nanometers. Analytic openings also include `boundaries`
  in placed board coordinates, one `outer` loop and an array of `holes` per
  region. Each edge runs from its `[x,y]` `start_nm` to the next start (wrapping
  to the first). Arcs also give `center_nm`, `radius_nm` and signed `sweep_rad`
  (positive counterclockwise).
- `area_nm2`: integer total opening area in square nanometers (`0` when `openings`
  is empty; sum of window areas for `"windows"`).

`openings.paste_coverage_ppm` reports paste opening area as integer parts per
million of the resolved copper land area on that side (`1_000_000` is 100%,
uncapped for positive expansion, `0` when paste is omitted or closed, and `null`
when paste does not apply or no copper land exists on that side). Connected
pad-owned copper artwork counts toward the land area without enlarging inherited
openings. Ratios above the unsigned 64-bit range use an exact decimal string
in an object, e.g. `{"status":"overflow","decimal":"25000000000000000000"}`.
On a copperless side, explicit openings retain their mode and source; empty
outputs (including explicit omissions) have both fields `null`. Areas use exact
analytic contours across all pad shapes before rounding, and reflect pad-derived
openings before Gerber grid quantization; separate authored mask/paste artwork is
not included.

## Review a fabrication ZIP

[![Manufacturing workspace showing the LED flasher archive's verified layers, preflight, and drill counts.](../book/images/manufacturing-review.png)](../book/images/manufacturing-review.png)

To review a PCBcraft fabrication ZIP, use `app.set_workspace` with
`workspace: "manufacturing"` and the desired pane placement, then call
`app.open_fabrication_package` with that view ID and an absolute ZIP path.
The `last_fabrication_export` field in `inspect_editor` reports the last
successful desktop export path for the current project opening. A successful
bare-board export may contain [native Gerber arcs](../pcb/circular-copper-records.md#gerber-export);
Manufacturing flattens circular strokes into display chords against its shared
1,000,000-mark review budget, so a bare-board ZIP without assembly layers can
still be refused on open if its total review marks exceed that budget.
Inspect `views[].manufacturing` for the pending read, verified layer and drill-tool
details, preflight findings, or an error. The review displays native circular
Gerber strokes with short segments. A failed read preserves the previous package.
Use `app.set_fabrication_layer` with the exact member filename to set visibility
in that pane, and `view.fit` to frame the package.

## Check connectivity against the schematic

`pcb.check_fabrication_connectivity` checks that a fabrication package connects
the pads the schematic nets require. Board DRC and `pcb.export_netlist` check the
board model; this check reads the supplied files, so a package that passes them can
still be caught here with a missing or extra connection in its artwork. It edits
nothing and runs in `--read-only` sessions and the live editor.

Pass the package as `package`, the ZIP as base64 (at most 8 MiB decoded), or as
`files`, the `{name, contents}` list `pcb.export_fabrication` returns, which the
command packs with a fresh manifest. `files` holds at most 2096 members, leaving
room in the reader's limit for the manifest: 82 entries, plus one for each pair of
copper layers a blind or buried via file can join. Names are at most 1024 bytes. Give exactly one. `board` addresses the
board, as for export. The ZIP must be one the Manufacturing reader opens: its
manifest must match every member, so a file changed after export needs a new
manifest (passing `files` provides one).

The expected connections come from the board's accepted netlist, the
[`pcb.export_netlist`](../formats/netlist-format.md) basis: each net names its
terminals, and the accepted package mapping names each terminal's pads. Pads are
identified as the copper plots write them, by footprint reference and pad number.
The pads of an unconnected terminal must touch no other net.

The found connections come from the package alone:

- Each copper plot is the union of its flashes, strokes and regions, including
  poured zones, so marks on one layer that overlap or share an edge are one piece
  of copper.
- Non-plated holes and slots remove copper on every layer, and copper outside the
  board profile is removed. The profile must be drawn with strokes; its closed
  loops are read with the even-odd rule, so a loop inside the board is a cut-out.
  Loops that cross or touch each other, and a loop that encloses no area, are
  unsupported.
- A plated hole or slot joins every piece of copper its barrel shares area with,
  on every layer it is drilled through: every layer for a through file, and from the
  first to the last layer its header names for a blind or buried via file. A barrel that only touches a piece at its edge, within 1 nm,
  does not join it.
- A Gerber X2 `.P` attribute on copper says which marks are which pad; `.P`
  attributes on other plots, such as assembly drawings, are not used. It
  does not establish contact: a pad lies on each piece of copper its own marks
  share area with, and a mark that only touches a piece at its edge does not lie
  on it. Every surviving mark with a pad's name must reach the pad's net, so a
  split pad with one part off the net, or two footprints plotted with one
  reference, are not joined by their shared name. A mark removed entirely by
  the profile or a non-plated opening is not checked: if another mark of the
  same pad reaches the net, the pad passes. A pad with no copper left on any
  layer is reported missing. The `.N` net attributes are not used.

`execute` returns `connectivity` with:

- `verdict`: `match`, `mismatch`, or `incomplete`.
- `opens`: each expected net whose pads lie on separate pieces of copper, with
  `net`, `net_id` and `fragments`, the pads (`reference`, `pad`) of each piece.
  A pad whose marks lie on several pieces is listed in each of their fragments.
- `shorts`: each piece of copper that holds pads of more than one expected net,
  with each net's `net`, `net_id` and `pads` on it, in expected net order.
- `missing_pads`: expected pads that no copper plot names, or whose named marks
  have no copper left inside the profile.
- `incomplete`: the reasons the evidence cannot support a verdict, each with a
  `kind` and `message`.
- `checked`: the expected `nets` and `pads`, the X2 numbers of the
  `copper_layers` read, and the `plated_holes` and `non_plated_holes` counted.

`net` and `net_id` are null for the pads of an unconnected terminal. The verdict
is `incomplete` when any reason is listed:

| `kind` | Meaning |
| --- | --- |
| `unreadable_package` | The Manufacturing reader refused the ZIP; the message gives its reason. |
| `missing_file` | A copper layer of the board setup, the board profile, or a plated or non-plated drill file the board's holes need is absent. |
| `out_of_sync` | The schematic has changes the board has not accepted, a component on a net has no placed footprint, a terminal on a net maps to no pad, a reference names more than one footprint, a pad is expected on two nets, the board has no accepted baseline, or the package plots copper layers or names references the board does not have. |
| `unsupported_geometry` | The profile is open, is not a set of separate closed loops, has loops that cross, touch or enclose no area, or contains marks other than strokes, or the geometry kernel could not evaluate a shape, such as a group of copper whose outline is too large for it, or the copper needs more work than the check allows. Copper is united in groups whose bounding boxes meet: groups whose boxes do not meet are evaluated separately, so the size of the whole layer does not count against the kernel's limit, but copper that does not touch can still share a group when its boxes overlap, such as long parallel diagonal tracks. The copper read-back, from grouping the marks by their boxes to the contact tests between pads, holes and copper, has a fixed work limit, so a very large package stops with this reason instead of running indefinitely. The board profile and the cut of all non-plated holes are built once for the whole package outside that limit; the kernel bounds them, and a cut too large for it stops the check with this reason. |
| `unsupported_panel` | The Gerber or drill headers place more than one copy of the board. The copies' pads share footprint references and pad numbers, so the check cannot tell them apart. |

A missing or unreadable file, a panel of several copies, or unsupported geometry
stops the check before copper is compared, because the opens it would report come
from the missing evidence or the repeated names. To check the design behind a panel,
export the board without `panel` and check that package; this does not verify the
panel's own files. Panels are recognized by the copy comments PCBcraft writes at the
start of each header, so keep them there in edited files;
blank lines around them do not matter. Two `out_of_sync` reasons also
stop it with empty `opens` and `shorts`: a package that plots more copper layers than the board has, and a
board without a setup. When only the schematic and board are out of sync, or the
package names references the board does not place, opens and shorts are still
listed against the accepted nets.

The package carries no source board revision, so the check cannot prove that
the files came from the board's current revision. The reply's `revision` is the
session's, not the package's. Package age alone is not detected: a package
exported from an older revision is compared with the current accepted nets and
its connection differences are reported as opens, shorts or missing pads.
Structural differences can still make it `out_of_sync`, such as pads of a
reference the board no longer places or copper layers the board no longer has.

The check covers the file set PCBcraft writes. It does not verify the board model
([#937](https://github.com/tangency-labs/pcbcraft/issues/937) tracks profile-clipped
pad-to-via connectivity there), package provenance or check freshness
([#88](https://github.com/tangency-labs/pcbcraft/issues/88)). Pads with copper only on
inner layers carry no `.P` attribute and are reported as missing. A blind or buried via's
drill joins only the copper layers its [drill file](drill-files.md#blind-and-buried-vias)
names. The check is `incomplete` when a drill file the board needs is missing, through or
for a pair of layers, and `out_of_sync` when a drill file spans layers the board does not
have. Back-drilling is not modelled. IPC-2581 export still refuses blind and buried vias.

In the Manufacturing workspace, **Review → Package → Check connectivity**
(`toolbar:Package:Check connectivity`) runs the same checker on the package open in
that pane, against the project's board, without rereading the ZIP or applying the
8 MiB transport limit. The expected nets are read when the check starts; the copper
comparison then runs on a background thread, and one check runs at a time. The browser
has no background path for the comparison, so there the command is disabled and its
tooltip says it needs the desktop app. The pane lists the verdict, any reasons it is
incomplete, and one row per open, short and missing pad with the net names and pads.
Selecting a row centers on the first named pad and shows its copper layer; a row whose
first pad has no plotted copper marks, such as most missing pads, is disabled. The result is marked out
of date after any design edit, including one made while the check ran, and cleared when
another package opens; a check still running when another package opens is discarded. Handles are
`manufacturing:VIEW_ID:connectivity` for the verdict and
`manufacturing:VIEW_ID:connectivity:open:N`, `…:short:N` and `…:missing:N` for the
rows, in report order. `views[].manufacturing.connectivity` in `inspect_editor`
holds the report and the session `revision` it checked, and `views[].manufacturing.checking`
is true while that pane's check runs.

## Check output origins

Fabrication, assembly and saved-recipe ZIPs carry a shared `origin_record` in
`manifest.json` (also in the `manifest` returned by `pcb.export_fabrication` and
`pcb.export_assembly`). The optional `-Netlist.d356` member has its own
`test_netlist_origin` instead: same datum, but `ten_thousandth_inch` units
(IPC-D-356A CUST 0, 2,540 nm per count). Without this record the netlist is
unverified, not assumed metric. The two BOM tables have no coordinates. The placement CSV
uses the assembly record. `pcb.export_assembly_drawing` returns `origin` and prints
the datum on the PDF; `pcb.export_ipc2581` returns `ipc2581.origin` alongside the XML.

Pass these records to `pcb.check_output_origins` on the open project. For example:

```json
{"outputs":[
  {"name":"top.gbr","origin":{"kind":"board_origin","at":{"x_nm":0,"y_nm":0},"units":"mm","axes":"x_right_y_up","bottom_side":"viewed_from_top"}},
  {"name":"pick.csv","origin":{"kind":"placement_origin","at":{"x_nm":1000000,"y_nm":0},"units":"in","axes":"x_right_y_up","bottom_side":"viewed_from_bottom"}}
]}
```

Supply 1–64 independent `outputs`, a base64 manufacturing ZIP `package` (optional
`package_name`, 8 MiB decoded, up to 80 coordinate members), a saved `recipe` UUID
resolved on the addressed board, or a combination. For a historical run use the ZIP,
not a recipe that may since have changed. The command reads metadata, not geometry
or source identity. It does not edit the project or generate new files.

`kind` is `board_origin`, `placement_origin`, `drill_origin` or `absolute`. As for
`.SameCoordinates`, the resolved point matters, not the selection name. `at` is
**always** in integer board nanometres, X right, Y down. No rounding or rescaling
of that point is necessary: `units` (`mm`, `in` or `ten_thousandth_inch`) describes file distances, not
`at`. Normalize distances to nm (1 mm = 1,000,000 nm; 1 in = 25,400,000 nm).
`x_right_y_up` is the top view; `x_right_y_down` reverses local Y. `viewed_from_top`
leaves bottom positions unchanged; `viewed_from_bottom` reverses local X and
rotation about the printed datum. On a PDF this is relative to the datum point
(cross or off-page direction marker), not the paper edge. These changes of basis leave the physical datum fixed.

`origin_check.outputs` lists the inputs. `status` is `aligned`, `warning`, or
`unverified` (missing record, point, kind, units, axes or bottom convention; see
`unverified` for the names). Known differences still appear in `findings`.
One `mixed_origins` warning per displaced group names the reference files first
(`reference_count`), then the displaced files, with parallel `origins`. The largest
aligned group is the reference, ties broken by increasing board X then Y. `offset`
is the signed displacement of the same feature in the second group after normalization
(X right, Y up, `units: "nm"`): X −1,000,000 nm and Y 0 in this example.
