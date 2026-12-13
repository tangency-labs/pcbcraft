# DXF export

Export board layers and holes as a DXF drawing for mechanical CAD: to design an enclosure
around the outline and mounting holes, or to check a connector cut-out.

## In the editor

In PCB Layout, open **Manufacture → Fabrication → Export DXF**. The Board Outline and the holes
are chosen when the window opens. Choose the layers, **Units**, **Origin** and whether **Files** is
one drawing or one file per layer, then click **Export**. Several files are saved as one ZIP with a
`manifest.json`. The export does not change the project, and the choices are not saved in it.

## Through MCP

`pcb.export_dxf` takes the same choices. It also runs in a `--read-only` session.

| Parameter | Meaning | Default |
| --- | --- | --- |
| `layers` | Layer UUIDs from board inspection | Every layer a DXF can hold |
| `holes` | Include the holes | `true` |
| `units` | `mm` or `inch` | `mm` |
| `origin` | The zero point, as in [fabrication files](fabrication-mcp.md) | The board's placement origin |
| `separate_files` | One file per layer, and one for the holes | `false` |

The reply's `dxf` holds the resolved `origin`, the written `layers` (board layer, name in the
drawing, file and number of objects) and `files` with `name` and `contents`. The caller writes the
files. A live editor limits the reply to 16 MiB; choose fewer layers for a dense board.

## What is in the drawing

The file is an AutoCAD 2000 (`AC1015`) ASCII drawing that names its unit. Each board layer becomes a
DXF layer with the same name; characters DXF does not allow in a layer name are replaced. X points
right and Y up, seen from the top, also for bottom layers.

| Board content | Drawn as |
| --- | --- |
| Board Outline | Centre lines as drawn, cut-outs included. With one outline layer, lines that a footprint closes are joined; with several, each layer keeps its own lines |
| Copper | Outline of the joined copper: pads, tracks, vias and poured zones |
| Solder mask | Outline of the openings |
| Silkscreen | Outline of the printed shapes |
| Courtyards, User, Mechanical and other drawing layers | Centre lines as drawn, without the line width |
| Holes | A circle at the finished diameter, or the closed outline of a slot, on **Holes plated** and **Holes non-plated** |

A whole circle is a `CIRCLE`. Every other path is one `LWPOLYLINE`, so a closed outline stays one
closed shape. Its curved edges are stored as exact arcs (bulges), not as short straight lines. Paths drawn separately stay separate, also when they meet. Curves in a footprint's own solder
mask graphics are the short straight lines the editor draws.

Paste and adhesive layers are not offered.

## Refusals

Nothing is written when no layer is chosen and the holes are left out or the board has none, a layer is not on the board, or the origin
cannot be resolved. A copper layer is refused while its zones are not poured for the current board
(use **Pour copper** first; a read-only session pours in memory) or when it has teardrops.
