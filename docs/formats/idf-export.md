# IDF export

`pcb.export_idf` writes one board as IDF 3.0 files, the format many mechanical,
thermal and enclosure tools read: a board file (`.emn`) and a library file
(`.emp`). It is the export half of #1383; reading an IDF board file back and
reviewing returned placement changes are later slices. Where both tools support
STEP, STEP carries real geometry and is the better choice.
The command edits nothing and works headless and live, with `inspect: false`
keeping its reply. The live editor refuses a reply over 16 MiB with
`cap_exceeded`; save the project and run the command headless for such a board.

The files are written from the public IDF 3.0 specification (revision 1). They
were not derived from any other EDA tool's exporter.

## Reply

```json
{"revision": 12, "idf": {
  "board": "<board UUID>",
  "files": [
    {"name": "<project>-<board>.emn", "contents": ".HEADER\nBOARD_FILE 3.0 ..."},
    {"name": "<project>-<board>.emp", "contents": ".HEADER\nLIBRARY_FILE 3.0 ..."}
  ],
  "units": "mm",
  "origin": {"anchor": {"kind": "board_zero"}, "source": {"kind": "builtin"}, "at": {"x_nm": 0, "y_nm": 0}, "axes": "x_right_y_up"},
  "counts": {"placements": 6, "library_parts": 1, "holes": 2, "cutouts": 1, "keepouts": 3, "without_height": 1},
  "findings": [{"kind": "no_height", "reference": "R7", "footprint": "footprint-…",
                "message": "R7 has no recorded courtyard height; it is not exported."}]
}}
```

The file names use the project and board names made portable as for the
[netlist export](netlist-format.md). `board` is optional; omitting it uses the
single-board default. The export needs a board setup with a known thickness
and a closed Board Outline, and is refused without them.

## Units, origin and sides

| Rule | What the files contain |
| --- | --- |
| Units | `MM` in the board header and in every library part. Values are exact to the nanometre (six decimals at most) |
| Origin | The board's [placement origin](../automation/board-commands.md#placement-origin), the same origin as the other manufacturing outputs |
| Axes | X right and Y up, seen from the top. Board Y grows downward, so every board Y is negated |
| Library outlines | In the part's own frame with Y up, counterclockwise, the first point repeated at the end |
| Top-side rotation | The board rotation, counterclockwise seen from the top |
| Bottom-side rotation | `(360 - r) % 360` for board rotation `r` |
| Date | Fixed at `1970/01/01.00:00:00`, so the same board under the same project name gives the same bytes |

The specification places a part in three steps: move its origin to X, Y; for a
bottom part, flip it about its own Y axis; then turn it counterclockwise in its
own frame. After the flip that turn is clockwise seen from the top, which is
why a bottom part's angle is written as 360 minus the board rotation. A bottom
part at board rotation 90 is written at 270, and one at 45 is written at 315.

## Board file

| Section | Content |
| --- | --- |
| `.HEADER` | `BOARD_FILE 3.0 "PCBcraft"`, the fixed date, version 1, the board name and `MM` |
| `.BOARD_OUTLINE ECAD` | The finished board thickness (or the stackup's summed layer thicknesses), the largest closed Board Outline contour as loop 0, counterclockwise, and each contour directly inside it as a cutout loop 1, 2, …, clockwise |
| `.DRILLED_HOLES` | Vias as `PTH BOARD VIA`, plated pad drills as `PTH <reference> PIN`, non-plated footprint holes as `NPTH <reference> MTG`, all owned by `ECAD` |
| `.ROUTE_KEEPOUT`, `.VIA_KEEPOUT`, `.PLACE_KEEPOUT` | One per footprint rule area that forbids tracks, vias or footprints. Route keepouts name `TOP`, `BOTTOM`, `BOTH`, `INNER` or `ALL`; placement keepouts name the side and a height of 0, which excludes every part |
| `.PLACEMENT` | Each placed part with a recorded height: geometry name, part number and reference, then X, Y, mounting offset, rotation, `TOP` or `BOTTOM`, and `PLACED` |

Curved Board Outline drawings are refused; IDF arcs are not written yet. A closed
Board Outline drawing that crosses or touches itself is refused, because it has
no inside to describe. Closed Board Outline drawings that cross or touch each
other are refused too, because their nesting is ambiguous.

## Library file

One `.ELECTRICAL` section per footprint definition in use. The geometry name is
the definition's name and the part number is `<library>/<id>@<revision>`, which
the placement records reference.

| Field | Source |
| --- | --- |
| Outline | The definition's courtyard. One closed courtyard path is written as it is; several are written as their bounding rectangle and reported as `courtyard_bounds`. Courtyard circles and arcs are written as their drawn polygons |
| Height | The courtyard's recorded height band: the height is the upper bound minus the lower bound |
| Mounting offset | The band's lower bound, written in the placement record |

A part whose courtyard records no upper height bound gets no invented value: it
is left out of both files and listed as `no_height`. A part without a closed
courtyard is left out and listed as `no_courtyard`. Its holes and keepouts are
still written, because they belong to the board.

## Findings

| Kind | Meaning |
| --- | --- |
| `no_height` | A part left out because its courtyard records no height; names its reference and footprint |
| `no_courtyard` | A part left out because it has no closed courtyard |
| `no_definition` | A placement left out because it has no library definition (a legacy marker placement); names its reference and footprint |
| `courtyard_crossing` | A part left out because its courtyard outline crosses or touches itself; names its reference and footprint |
| `courtyard_bounds` | A part with several courtyard outlines, written as their bounding rectangle |
| `open_outline` | Open Board Outline paths left out |
| `outline_piece` | Closed contours outside the outline or inside a cutout, left out |
| `slot` | Plated or mechanical slots, which IDF drilled holes cannot describe |
| `partial_via` | Blind or buried vias, which IDF drilled holes cannot describe |
| `hole_machining` | Counterbores or countersinks; their pilot holes are written |
| `hole_requirement` | Plated and non-plated holes written at their nominal size although they carry a tolerance or a press-fit requirement |
| `keepout_net_exception` | Route or via keepouts written for every net although their rule area lets the net of a named pad through; a named pad without a net lets nothing through and is not counted |
| `via_keepout_layers` | Via keepouts written for a via on any layer although their rule area covers only some copper layers; an IDF via keepout names no layers. `keepouts` lists each widened one as its `record`, its place among the `.VIA_KEEPOUT` sections counted from 1, and its rule `area` |
| `keepout_opening` | Footprint rule areas with openings, left out |
| `keepout_layers` | Keepouts on a copper layer set IDF cannot name |
| `keepout_restriction` | Pour and pad restrictions of footprint rule areas, which have no IDF keepout; the area's other restrictions are still written |
| `pour_keepout` | Copper pour keepouts, which have no IDF section |

Strings that are empty, hold a blank or start with `#` are quoted; an unquoted
`#` would start a comment line. IDF has no escape for `"`, so a `"` in a name
is written as `'`.
