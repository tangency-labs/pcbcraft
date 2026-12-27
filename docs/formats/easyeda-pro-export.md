# EasyEDA Pro board export

`pcb.export_easyeda_pro` writes one board as an EasyEDA Pro `.epru` row database, the
inverse of the [EasyEDA Pro board reader and import](easyeda-pro-reader.md). It edits
nothing and works headless and live. In the desktop app, **File → Export EasyEDA Pro
Board…** saves the open board as `<project>-<board>.epru` and shows what was left out.
From a shell:

```powershell
pcbcraft-cli export-easyeda PROJECT OUTPUT.epru
```

The CLI accepts only an `.epru` destination, reads the project without a lock, refuses to overwrite an existing file (the file is
staged beside the destination and published only when complete, so a failed write leaves no
destination), and prints the findings below. For a split project, if the hard link that publishes the staged file fails for
any reason other than an existing file (a filesystem without hard links, or a policy that
denies them), the destination is written directly, and a failed write can then leave it
partial. On Unix, if the destination folder is found to have moved after publication, the
export reports an error and leaves the complete file in place. The desktop export also refuses a destination
inside the open folder project.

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
| `FOOTPRINT` documents | One per distinct footprint definition, with round, oval, rectangular and rounded-rectangular pads (surface pads and round plated through-hole pads), non-plated round holes and mechanical slots |

Copper layers are numbered as EasyEDA does: top 1, bottom 2, inner layer *n* as 14 + *n*.

## What is refused

The export fails, and writes nothing, for a board without setup or a closed Board Outline,
a curved Board Outline, further closed Board Outline contours (cut-outs or separate pieces),
a footprint placed on the bottom side, a non-plated hole with machining or a finished-hole
tolerance, a mechanical slot without both solder-mask openings, a plated pad whose annular ring
is too thin to survive rounding to mil,
routed circular arcs, a blind or buried via (every via is written as `NORMAL`, which spans all
layers, so the refusal names the first such via; layer-span interchange is not written), more
than 34 copper layers (EasyEDA's copper layer codes stop there), a
via whose effective protection requires plugging, filling or capping (set on the via or
inherited from the board default), any board-local pad override, a board whose copper zones
would join otherwise separate routed copper islands, a track on a layer that is not copper,
and a pad it cannot express exactly: plated slots, polygon or compound lands, per-layer pad
stacks beyond the ones below, solder-mask or paste process margins (a zone-connection setting
alone is fine), a board with teardrops, machining, or copper other than a top surface land or a round plated through-hole. A
round plated pad with finished-hole tolerance or press-fit data, or a castellated pad, is
refused too, because only the nominal drill is written. A footprint pad's own solder-mask and
paste expansions and unused inner layers (what the importer makes of a pad's expansions) are
written as the pad's `topSolderExpansion`, `bottomSolderExpansion`, `topPasteExpansion` and
`unusedInnerLayers`, so an imported board keeps them; an opening that is not a uniform
expansion of its pad, or any other per-layer feature, is refused. Net names on tracks and vias come
from direct pad contacts, local net assignments on imported standalone tracks and vias
(which can name copper that touches no pad or authored via), and authored via assignments on
routed copper alone, so a completed zone fill does not change the file. Any board-local pad
override on a placement is refused, whatever it changes (size, drill, shape, corner radius,
rotation or pad stack), because the footprint document holds the library definition;
unchanged placements stay exportable. It also refuses a footprint with pad-owned copper
artwork or net ties. The error names up to 20 reasons.

## Copper zones and connectivity

Copper zones (pours) are not written. Because omitting a pour can remove a physical
connection that net names do not preserve, the exporter checks the board's zone fill,
computing it when no current completed fill is cached: if any zone would join two otherwise
separate routed copper islands, the export is refused. If the fill or its contacts cannot
be evaluated, the export is refused rather than assuming the zones are redundant. A zone
whose fill is redundant with routed copper or isolated from other routed islands is reported
under the `zone` finding and left out; pour keepouts add no copper and are reported too.
Whether a fill was cached, pending or absent does not change the exported bytes for an
exportable board.

## What is reported, not written

Footprint documents are keyed by library, definition and revision, so placements pinned to
different revisions get separate documents.

Findings list open outline paths, vias with an explicit open or tented solder-mask requirement
(`via_protection`; the file does not carry it), copper zones that do not change connectivity, copper pour
keepouts, each with a count, a `too_large_to_reimport` finding when the file exceeds
the 64 MiB a standalone EasyEDA file import reads, and a `too_many_documents_to_reimport` finding when the file holds more than
4096 documents (the board plus one per footprint), the most the standalone reader accepts. Two findings are always present:
copper and dielectric thicknesses and materials are not exported, and silkscreen, mask,
paste and fabrication artwork, reference text and design rules are not exported.

## Verification status

The round trip import, export and import is covered by an engine test, and the CLI entry
point by a CLI test. Import of an exported file into EasyEDA Pro itself has not been tried.
