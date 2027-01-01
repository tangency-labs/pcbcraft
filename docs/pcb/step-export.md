# Board assembly STEP export

**File → Export STEP…**, `pcbcraft-cli export-step` and headless MCP
`pcb.export_step` write the board and its placed parts as one AP242 STEP
assembly for a mechanical CAD program: the board solid, each placed
footprint's bound 3D model at its place on the board, and optionally the outer
copper. All three run the same export
(`crates/app/src/render_workspace/step_export.rs`) on one project snapshot and
never change the project.

## What the file holds

- **The board**, from its Board Outline, cutouts, supported drills and slots
  and the declared finished thickness, as in the
  [geometry kernel](../design/geometry-kernel.md#board-assembly). Its occurrence
  is named `board`.
- **One occurrence per placed footprint with a readable, redistributable model**, named by its
  reference designator (`R1`, `U3`). A reference shared with another written
  placement, the board or a copper layer gets the placement ID in parentheses,
  as in `R? (footprint-12)`. An empty reference becomes the placement ID.
  Generated names get a numeric suffix if they still conflict. Each model is
  written once however often it is placed at the same scale, and is posed as
  the [3D board view](board-3d-view.md#component-models) shows it: the record's
  source frame, the binding's scale, alignment and KiCad angle convention,
  then the footprint's place, rotation and side. Models are read with the exact
  STEP reader, so their faces stay exact surfaces rather than display triangles.
- **Optionally, the outer copper**: one solid per outer copper layer, named
  `Copper <layer>`, holding its tracks, arcs, pads, copper artwork, via lands
  and current zone fill, less every drill and slot. Each is as thick as the
  stackup's foil, or 35 µm when the stackup states none, and stands on the
  board face, so parts still sit on the board surface. Inner layers lie inside
  the board solid and are not written.

## Options

| Option | Default | CLI | MCP |
| --- | --- | --- | --- |
| Component models | on | `--no-components` turns them off | `include_components` |
| Outer copper | off | `--copper` | `include_copper` |
| Leave out do-not-populate parts and placements waiting for removal | off | `--exclude-dnp` | `exclude_dnp` |
| Variant | Base | `--variant NAME` | `variant` |
| Export origin | `[0,0,0]` | `--origin-nm X Y Z` | `origin_nm` |
| Library folder to read models from | none | `--library FOLDER`, repeatable | `--library FOLDER` when starting `pcbcraft-cli mcp` |

Choose a variant in the editor or supply its exact name or UUID. A name takes
precedence if it is also a UUID. The export uses that build's fitted choices
(inheriting Base DNP where there is no choice) and substituted package models
at the original placements. Unfitted parts and placements waiting for removal
are excluded even without `--exclude-dnp`. A fitted choice can bring back a
Base DNP part. Unknown or stale builds are refused, not replaced by Base.
Omit the option for the original board with its usual DNP setting.

Enter the point to put at STEP zero, in **millimetres** in the editor or
**integer nanometres** on the CLI and in MCP. Use board/1 coordinates: X
right, Y up (negate the layout Y), Z positive above the top face. For example,
`--origin-nm 10000000 -6000000 1000000` puts zero 1 mm above layout point
(10, 6) mm. This subtracts (10, −6, 1) mm from the drilled board, copper
and component positions alike. It does not turn the assembly or edit the board.
Only placed footprints participate; schematic-only parts have no position.

### Models from your own libraries

A project links its library models by default: it holds each model's record, and
the STEP bytes stay in the library. The editor reads them from the libraries added
to it. The CLI and headless MCP have the bundled libraries only and do not read
the editor's settings, so name each of your own library folders:

```text
pcbcraft-cli export-step board.pc board.step --library path/to/my-library
pcbcraft-cli mcp --project board.pc --library path/to/my-library --library path/to/other
```

`FOLDER` is the native library folder that contains `library.json`, the same one
**Add library** takes. Its model files are read from `models/assets/`. Without the
flag, parts from such a library are listed as unbound.

A folder that is missing or is not a library stops the command before the project
is opened, with the folder and the reason. So does an item revision whose content
differs from the same revision in another named folder or a bundled library. An
item file that cannot be read is a warning on stderr, and the rest of its library
is used. A model file that is missing or differs from its record leaves its parts
unbound, with the reason.

## What is reported

Only models whose records explicitly allow redistribution can be included.
The export lists other placements as `redistribution_not_allowed` or
`redistribution_unknown`. Readable imported STEP bodies without a permission record
fall into the latter group, even if they appear in the preview. If the bytes of a
model the project carries differ in size or hash from its record, the export stops
without writing an assembly. A model file in a library folder that differs leaves
its parts unbound instead. Board-only export does not check component bytes.

An unbound part never fails the export, and a model with a refused solid is
left out whole rather than written in part. If a visible imported STEP body
is bound but unavailable (for example, a linked file is offline), the whole
footprint is omitted and reported even if another body is readable.
Unbound reasons follow the words of
the [model states](../design/3d-model-records.md#model-states) where they
apply: no model is bound, the package has no 3D body, the project does not pin
the model record, the project does not carry the model bytes, or the STEP
reader refused one of its solids. `linked STEP body unavailable` and
`embedded STEP body unavailable` indicate missing imported bodies, not
redistribution decisions.

- **MCP (`pcb.export_step`)** returns structured lists of `components` (each
  written part's generated occurrence name in `reference` — following the naming
  rule in [What the file holds](#what-the-file-holds), such as
  `board (footprint-N)` or `R? (footprint-N)`, rather than the project
  reference — and placement ID in `footprint`), `excluded` (parts left out by
  redistribution policy, `do_not_populate` or `pending_removal` when `exclude_dnp`
  is on, or `components_disabled` for board-only export), and
  `unbound` (each placed footprint that got no body, with `reason`), together
  with `origin_nm`, `copper_layers`, `thickness_nm`, `bytes` and `path`.
- **CLI (`pcbcraft-cli export-step`)** prints the written component count, the
  written copper layer names when `--copper` is set, and the missing and
  excluded references grouped by reason.
- **Editor (`File → Export STEP…`)** runs the export in the background: the
  form shows a progress line until the file is ready, then the system Save
  dialog asks where to put it. **Cancel** closes the form, signals an export
  still running to stop at its next step and drops its result. Once saving
  completes, the status bar confirms `Saved STEP assembly` and names any
  missing and excluded references grouped by reason; cancelling the Save
  dialog leaves no saved or unbound notice.

## Refusals

- A board without a Board Outline: *the board has no outline; draw a closed
  Board Outline before exporting the assembly*.
- A Board Outline drawn with arcs or curved corners: the exact board solid
  supports straight-edged outlines only for now, so the export is refused
  rather than approximated.
- A board whose Board Setup declares no finished thickness; bottom parts sit on
  the bottom surface, so no nominal value stands in for it.
- With outer copper enabled, export stops if an enabled zone cannot fill or
  the board has unsupported via teardrops. The error explains why. Intentionally
  removed pours stay unfilled. Turn off copper to export the mechanical assembly
  without it.
- CLI and MCP create a new file and check that its destination is outside the
  opened split project. On Unix, use a trusted output directory and keep it
  and its ancestors in place during export. The checks cannot prevent a
  concurrent move into the project: even a failed export can leave an empty
  or populated file there, and a move during final confirmation can go
  undetected. In the editor the system Save dialog asks before replacing a file.
- `pcb.export_step` runs only in edit-scope sessions; a `--read-only` session
  refuses it with `out_of_scope`. If the session cannot verify the split project
  directory at startup, editing and saving remain available but STEP export
  returns `unavailable`.

## Deterministic output

With the same project, options and available model assets, the bytes repeat,
whether the editor, the CLI or MCP writes them:
the header carries no time stamp and the board, copper and parts are written
in board order. An allowed linked model that goes offline between exports
can change both the assembly and the unbound list.

## Examples

```text
pcbcraft-cli export-step board.pc board.step
pcbcraft-cli export-step board.pc lite.step --variant Lite
pcbcraft-cli export-step board.pc board-with-copper.step --copper --exclude-dnp
pcbcraft-cli export-step board.pc board.step --library path/to/my-library
```

```json
{"command":"pcb.export_step","params":{"path":"/absolute/path/board.step","exclude_dnp":true}}
```

The MCP result lists `components` (each with the generated occurrence name in
`reference` and the placement ID in `footprint`), `excluded` and `unbound`
(each with the footprint's trimmed `reference`, or placement ID when empty,
`footprint` and `reason`), `copper_layers`, `origin_nm`, `thickness_nm`,
`bytes` and the written `path`. For a split project, `path` uses the resolved
output directory, not a directory alias.

## Not covered yet

Importing or linking a STEP solid back into the board scene, collision and
clearance checks, and qualifying the file in an independent mechanical viewer
are separate pieces of
[#86](https://github.com/tangency-labs/pcbcraft/issues/86). Silkscreen, solder
mask and inner copper are not written.
