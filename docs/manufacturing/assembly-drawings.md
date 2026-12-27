# Assembly drawings

`pcb.export_assembly_drawing` draws the addressed board's assembly drawing as one
vector PDF without editing the project. `execute` returns `file` with the suggested
`name` (`<project>-Assembly_Drawing.pdf`), `encoding` (`base64`) and `contents`,
`sides`, the board sides drawn in page order (`front`, `back`), and `origin`, the
coordinate origin the drawing is made from and prints (`kind` and `at`, the point in
board nanometres, plus `units: "mm"`, `axes: "x_right_y_up"` and
`bottom_side: "viewed_from_bottom"`). By default it is the board's placement origin, as for the
placement file: `placement_origin` at that point, or `board_origin` at `(0, 0)` when
the board has none saved. Pass `origin: "board_origin"` to draw from board zero
instead. The caller writes the file. The command also runs in a `--read-only` session.

## In the editor

Open **Output Setup** from PCB Layout's **Manufacture → Fabrication** group or from
**Manufacturing → Review → Package**. Under **Assembly drawing**, choose an optional
**Notes layer** from the board's User layers, then click **Generate assembly drawing**.
The editor draws the same PDF as `pcb.export_assembly_drawing` (from the board's
placement origin) and saves it where the
fabrication ZIP goes, starting in the project folder; the browser build downloads it.
In a project with assembly variants, **Build** chooses which one to draw.
The notes choice is not saved in the output recipe. A refusal keeps Output Setup open
and shows the reason in the status bar.

## Pages

The PDF has one A4 landscape page per side with placed parts, top first. A side
without parts has no page. Each page has a bookmark and carries:

- every closed Board Outline drawing, cut-outs included;
- the mounting-side fabrication outlines of that side's footprints, including layer
  artwork on that side's Fabrication layer (opposite-side fabrication artwork is not
  drawn for that part and does not suppress the fallbacks below);
- for a part whose footprint has no mounting-side fabrication outline, its courtyard;
  for a part with neither, one rectangle around its effective pads (including
  mounting-side copper artwork owned by pads), holes and non-plated slots.
  The rectangle turns and mirrors with the part. The same mounting-side source places a
  designator whose assembly label has no position, at its centre. A placement without
  a pinned footprint definition has no outline;
- each part's reference designator as searchable PDF text, centred on the
  footprint's [assembly label](../libraries/footprint-schema.md#assembly-label) position, at its
  rotation and size. A placement without a pinned footprint definition prints it
  at the footprint origin along the part's rotation, 1 mm high. Text is never printed smaller than 4 pt;
- with `notes_layer`, every drawing on that User layer, as assembly notes;
- the coordinate origin: a datum cross centred on its point when it lies inside the
  drawing area, or an outward direction arrow on the drawing boundary with an
  `Origin off-page: ...` coordinate callout when it lies outside, plus a legend at
  the right of the title line with its kind and board coordinates, such as
  `Origin: placement_origin (-5.000000 mm, 35.000000 mm)`. Drawings made from
  different origins therefore differ, and the origin `pcb.check_output_origins`
  compares is the one printed.
- a cross over each part that is not fitted, with a line under the title that says so. With
  `variant`, an assembly variant's UUID, that build decides which parts are fitted and its name is
  printed on every page and in the file name. Without it, Base and its **Do not populate** parts do.

The bottom page is the view from below: it is mirrored left to right, and its title
says **Bottom side, viewed from below (mirrored)**. Reference designators on it still
read normally. Both pages use the same scale, fitted to the board, notes, parts and
reference designators first, so a distant origin marks its direction and exact
coordinates at the margin without shrinking the board.

Ink is black on white with fixed line weights. The editor theme, layer visibility,
selection and view do not change the document, and the same board gives the same bytes.

## Refusals

The command is refused, and returns no file, when the board has no closed Board
Outline, when no part is placed, when a schematic label is ambiguous, when
`notes_layer` is not a User layer of the board, when the variant has entries that
no longer fit the project, or when a placed part was removed from the schematic or
kept off the board and Update PCB has not removed it yet. Until then the drawing
could show that part neither as fitted nor as left out. If a placed part shares its
reference with another live part (even an unplaced one), repair the duplicate in
**Annotate**. Deleting a symbol can leave its footprint and label on the board; if
that label repeats another schematic footprint's label, the refusal names the
duplicate and asks for **Update PCB**.

## Not yet available

Board text cannot be placed on User layers, so notes print as drawn paths, not searchable text.
