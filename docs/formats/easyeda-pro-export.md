# EasyEDA Pro board export

`pcb.export_easyeda_pro` writes one board as an EasyEDA Pro `.epru` row database, the
inverse of the [EasyEDA Pro board reader and import](easyeda-pro-reader.md). It edits
nothing and works headless and live. From a shell:

```powershell
pcbcraft-cli export-easyeda PROJECT OUTPUT.epru
```

The CLI reads the project without a lock, refuses to overwrite an existing file (the file is
staged beside the destination and published only when complete, so a failed write of a
single-file project leaves nothing behind; for a split project, whose output goes through the
bound-output writer, a failed write can leave the partial destination in place and a retry then
finds an existing file), and prints the findings below. There is no menu entry yet.

The file is written from the public EasyEDA Pro format reference and the record shapes the
importer accepts. No EasyEDA or other EDA source was read.

## Reply

```json
{"revision": 12, "easyeda_pro": {
  "board": "<board UUID>",
  "files": [{"name": "<project>-<board>.epru", "contents": "..."}],
  "counts": {"layers": 2, "components": 2, "footprints": 1, "tracks": 3, "vias": 1},
  "findings": [{"kind": "zone", "count": 1, "message": "Not exported: 1 copper zones."}]
}}
```

`board` is optional; omitting it uses the single-board default. The file name uses the
project and board names made portable as for the [netlist export](netlist-format.md). The
same board always gives the same bytes.

## Coordinates and units

Native nanometres become mil, rounded to 0.0001 mil (about 2.5 nm). Board Y grows downward
and EasyEDA Y grows upward, so every Y is negated. Footprint rotation keeps the
counter-clockwise convention.

## What the file contains

| Record | Content |
| --- | --- |
| `PCB` document | `META` title, inner copper `LAYER` rows, and the `BOARD` outline: the largest closed straight-edged Board Outline contour |
| `COMPONENT`, `ATTR` | One top-side placement per footprint with its `Designator` and `Footprint` attributes |
| `PAD_NET` | The net of each placed pad that has one |
| `LINE`, `VIA` | Tracks and vias with their net names |
| `FOOTPRINT` documents | One per distinct footprint definition, with round, oval, rectangular and rounded-rectangular pads; surface pads and round plated through-hole pads |

Copper layers are numbered as EasyEDA does: top 1, bottom 2, inner layer *n* as 14 + *n*.

## What is refused

The export fails, and writes nothing, for a board without setup or a closed Board Outline,
a curved Board Outline, further closed Board Outline contours (cut-outs or separate pieces),
a footprint placed on the bottom side, a footprint with non-plated holes or mechanical slots,
routed circular arcs, any board-local pad override, a track on a layer that is not
copper, and a pad it cannot express exactly: plated slots, polygon or compound lands,
per-layer pad stacks, machining, or copper other than a top surface land or a round plated
through-hole. A round plated pad with finished-hole tolerance or press-fit data, or a castellated
pad, is refused too, because only the nominal drill is written. Net names on tracks and vias come from
direct pad contacts and authored via assignments on routed copper, so a completed zone fill does not
change the file. Any board-local pad override on a placement is refused, whatever it changes
(size, drill, shape, corner radius, rotation or pad stack), because the footprint document
holds the library definition; unchanged placements stay exportable. It also refuses a footprint with pad-owned copper artwork or net ties. The error names up to
20 reasons.

## What is reported, not written

Footprint documents are keyed by library, definition and revision, so placements pinned to
different revisions get separate documents.

Findings list open outline paths, copper
zones and pour keepouts, and teardrops, each with a count, a `too_large_to_reimport` finding when the file exceeds
the 8 MiB the standalone EasyEDA import reads, and a `too_many_documents_to_reimport` finding when the file holds more than
4096 documents (the board plus one per footprint), the most the standalone reader accepts. Two findings are always present:
copper and dielectric thicknesses and materials are not exported, and silkscreen, mask,
paste and fabrication artwork, reference text and design rules are not exported.

## Verification status

The round trip import, export and import is covered by an engine test, and the CLI entry
point by a CLI test. Import of an exported file into EasyEDA Pro itself has not been tried.
