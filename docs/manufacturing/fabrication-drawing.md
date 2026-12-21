# Fabrication drawing

A fabrication drawing states the bare board in one PDF that the fabricator can read beside
the Gerber and drill files.

Open **Output Setup** from PCB Layout's **Manufacture → Fabrication** group or from
**Manufacturing → Review → Package**, then click **Generate fabrication drawing**. The save
dialog starts in the project folder; the browser build downloads the file. Command search lists
the command too but does not save its file yet, so save the drawing from Output Setup.

## What it shows

- **Board:** the closed Board Outline with its cutouts, seen from the top, and its overall width
  and height. Arc edges are drawn as curves, and the size includes their furthest points. The
  scale is printed under the title, such as 2:1 or 1:2 on A4 paper.
- **Holes:** a symbol at every hole, the same as in the drill table. Slots, and holes larger than
  their symbol, are also drawn to size.
- **Board facts:** size, copper layers, finished thickness with its tolerance, the declared minimum
  thickness, and how many counterbores and countersinks the machining files list.
- **Drill table:** one row per drill tool with its symbol, finished size, plating, and the number of
  round holes and slots. The tools are numbered as in the [drill files](drill-files.md): `PTH T1` is
  tool 1 of the plated file, `NPTH T1` tool 1 of the non-plated file. Blind and buried vias are
  listed under the tools of [their own files](drill-files.md#blind-and-buried-vias): `PTH L1-L2 T1`
  is tool 1 of the file for vias from layer 1 to layer 2, and its plating reads `Blind L1–L2`, or
  `Buried` between two inner layers. The size of a slot is its width.
- **Stackup:** solder mask, copper and dielectric from top to bottom as entered in Board Setup, with
  material, finished thickness and tolerance. `min.` marks a copper thickness that is a guaranteed
  minimum.

All sizes are in millimeters. A value the board does not state reads **Not specified**. Tables that
do not fit beside the board continue on more pages; a row taller than a whole column, such as a
long prepreg construction, continues in the next column.

Ink is black on white. The editor theme, layer visibility and selection do not change the drawing,
and the same board gives the same bytes.

## Command

`pcb.export_fabrication_drawing` draws the same PDF without editing the project. `board` addresses
the board and is optional while the project has one. `execute` returns `file` with the suggested
`name` (`<project>-Fabrication_Drawing.pdf`), `encoding` (`base64`) and `contents`, and the number
of `pages`. The caller writes the file. The command also runs in a `--read-only` session.

It is refused without a closed Board Outline, and when a hole is too small for the drill files.

## Not yet available

Numbered notes and a revision block are not saved with the project, so the drawing has none.
