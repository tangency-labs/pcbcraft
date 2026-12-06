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
holes also get a separate non-plated drill file. Export requires a board setup, a
resolvable placement origin, and at least one closed Board Outline loop. The Gerber
profile includes the closed loops and omits open outline paths. Copper zones are
written from the board's current fill as conductor regions in their layer's copper
file ([zone output](../pcb/copper-zone-outlines.md#fabrication-output)). Export does
not pour copper: while the fill is pending, after `pcb.unfill_zones`, or when it failed,
the export is refused; run `pcb.refill_zones` and export again. Boards with non-plated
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

The manifest matches the `manifest.json` embedded in the fabrication ZIP for the
same capture: `generator_version` and ordered `files` records with `name`,
`size_bytes` and lowercase hexadecimal `sha256` of the uncompressed UTF-8 bytes.
It lists the generated files. An explicit configuration also sets
`selected_outputs: true`, so Manufacturing checks the included files without
requiring all files in the default set. Clients that used
`fabrication.manifest.archive` must adapt: the outer ZIP name, size and digest are
no longer reported. Member records are independent of the ZIP filename. They
support byte checks. Source identity and design-check freshness are unavailable. See
[desktop/browser publication limits](../editor-guide.md).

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
  (0 nm copper-derived default), or `null` when not applicable.
- `openings`: an ordered array of resolved opening objects (`[]` when omitted,
  closed, or not applicable; 1 element for single openings; 2–64 elements for
  windowed paste), each with `shape` (including variant metadata for polygon and
  analytic shapes), `center`, `width_nm`, `height_nm`, `corner_radius_nm`, and
  `bounds` in board nanometers.
- `area_nm2`: integer total opening area in square nanometers (`0` when `openings`
  is empty; sum of window areas for `"windows"`).

`openings.paste_coverage_ppm` reports paste opening area as integer parts per
million of the resolved copper land area on that side (`1_000_000` is 100%,
uncapped for positive expansion, `0` when paste is omitted or closed, and `null`
when paste does not apply or no copper land exists on that side). Areas use exact
analytic contours across all pad shapes before rounding, and reflect pad-derived
openings before Gerber grid quantization; separate authored mask/paste artwork is
not included.

## Review a fabrication ZIP

[![Manufacturing workspace showing the LED flasher archive's verified layers, preflight, and drill counts.](../book/images/manufacturing-review.png)](../book/images/manufacturing-review.png)

To review a PCBcraft fabrication ZIP, use `app.set_workspace` with
`workspace: "manufacturing"` and the desired pane placement, then call
`app.open_fabrication_package` with that view ID and an absolute ZIP path.
The `last_fabrication_export` field in `inspect_editor` reports the last
successful desktop export path for the current project opening.
Inspect `views[].manufacturing` for the pending read, verified layer and drill-tool
details, preflight findings, or an error. A failed read preserves the previous
package. Use `app.set_fabrication_layer` with the exact member filename to set
visibility in that pane, and `view.fit` to frame the package.
