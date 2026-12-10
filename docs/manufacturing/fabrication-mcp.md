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
`{"kind":"outline_lower_left"}`; no export configuration is needed. A configured
`origin` always takes precedence for that run. The default set contains Gerber X2 copper per layer, mask, paste and silkscreen for both sides, and the
outline, plus one Excellon plated drill file. Boards with placed circular non-plated
holes also get a separate non-plated drill file. When drill files are selected and a
via has a stated [protection](../pcb/via-protection.md#fabrication-output), the set
also contains `-Via-Protection.csv`, listing those vias with their IPC-4761 type; the
mask files write a via's own opening only on the faces its protection leaves
uncovered. Pad openings and authored mask artwork are written independently and
can still expose a covered face. Export requires a board setup, a
resolvable placement origin, and at least one closed Board Outline loop. The Gerber
profile includes the closed loops and omits open outline paths. Copper zones are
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
`diameter_nm`, `size_mm` as the tool declaration writes it and the hole `count`.
The rows are built from the same holes as the drill files, so their counts always
match the files' hits. `fabrication.outline` describes the board edge the outline
file draws, in the same output frame: `contours` lists every closed Board Outline
drawing (cut-outs included; open outline lines are not the edge and are left out)
as its vertices, `min` and `max` are the lower-left and upper-right corners of
the box enclosing them, `width_nm` and `height_nm` are the overall dimensions,
and `width_mm` and `height_mm` give them in millimeters rounded to 0.01 mm.
Copper is written trimmed to each zone's
[minimum width](../pcb/copper-zone-outlines.md#filling-and-checking), so it can differ
from the fill the editor shows. `fabrication.trimmed_islands` lists each filled
island left out because no part of it is that wide: its `zone`, `net`, `layer`,
`at` (middle of its bounds, board nanometres), `area_nm2` and a `message`. Only
islands on copper layers the export writes are listed. The key is omitted when
nothing is left out. Export is refused when the trim cuts a
pad, via or track off from copper it reached through its net's pours on any layer. The error
message names the zone, net, layer, contact and location, and any other zones whose trims
contribute. DRC's `fabrication_trim_disconnects` finding reports the same zone, layer, contact
and location, but not the net: its message does not name it and it has no `nets` entry.
Neither operation writes files
or changes the project or revision; `execute` does not build or return a ZIP.

Pass optional `configuration` with the [content of an output recipe](../formats/native-project-storage.md#authored-output-recipes)
to generate the same selection as Output Setup. The configuration addresses a
physical board, supplies the filename stem, lists the Gerber layer UUIDs,
chooses whether to include drill files, and may add Gerber X3 assembly layers.
If supplied, the outer `board` must
match that address. Use `units: "mm"` and omit `assembly_profile` for bare-board
fabrication. An optional `origin` overrides the board's placement origin for
this run. The command refuses unknown or unsupported layer IDs. Selecting
Board Outline requires a closed loop, and selecting copper uses the board's
current zone fill. Only requested files are returned, with an empty drill chart
or a null outline when those outputs were left out.

With `assembly_layers: true`, the package also carries one Gerber X3 component
layer per side that has a populated placement: `<stem>-Assembly_Top.gbr` and
`<stem>-Assembly_Bottom.gbr`, after the drill files and in the same integrity
manifest. They are written from the same board snapshot, origin and coordinate
frame as the Gerber X2 and Excellon files, so every file shares one
`.SameCoordinates` identity. Each layer flashes a main outline and the pins of
every placed part with a schematic owner, draws the pinned footprint's closed
body and courtyard contours, and omits parts marked do not populate; a side
without such parts has no file. The switch is additive: the recipe still selects
at least one Gerber layer or drill, and a recipe that pins an `assembly_profile`
is refused as before. If an assembly layer cannot be generated, for example when
two placements share a reference or a placed, populated component has no
footprint definition, the whole configured package is refused and no file is
returned. The package is also read back through the Manufacturing reader before
it is returned, so one that reader cannot open, such as a package beyond its
review budget, is refused the same way. Manufacturing lists the layers as
**Top assembly** and
**Bottom assembly** and draws them with the bare-board files.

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
requiring all files in the default set. Clients that used
`fabrication.manifest.archive` must adapt: the outer ZIP name, size and digest are
no longer reported. Member records are independent of the ZIP filename. They
support byte checks. Source identity and design-check freshness are reported in
`fabrication.run` for saved `recipe` runs and remain unavailable on default or
inline-`configuration` runs. See [desktop/browser publication limits](../editor-guide.md).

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
details, preflight findings, or an error. A failed read preserves the previous
package. Use `app.set_fabrication_layer` with the exact member filename to set
visibility in that pane, and `view.fit` to frame the package.
