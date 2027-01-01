# Print sets

A print set is a named list of pages saved with the project, for review prints and
fabrication documents that should come out the same every time: for example, top
copper with silkscreen at actual size, then bottom copper fitted to the paper. Each
page lists board layers, the side it is seen from, its scale and its title block.

## Saving a print set

`pcb.set_print_set` creates, replaces or removes one print set in one Undo step. It
takes `print_set` (a UUID; a new UUID creates a set), `content` (the complete set, or
`null` to remove it) and `expected_revision`. It generates no files.

`content` holds:

- `name`: 1–80 characters on one trimmed line.
- `pages`: 1–32 pages, printed in this order. Each page has:
  - `id`: a non-nil UUID unique in the set. Keep it when editing or reordering.
  - `board`: the registered board UUID.
  - `paper`: `a4`, `a3`, `letter` or `tabloid`.
  - `orientation`: `landscape` or `portrait`.
  - `presentation`: `mode` (`colour` or `monochrome`) and `line_weight_nm`
    (100000–1000000 nm on the paper for the board outline, not copper widths).
  - `layers`: 1–32 distinct board layer UUIDs, drawn in this order, so later layers
    are drawn over earlier ones.
  - `side`: `top`, or `bottom` for the view from below, mirrored left to right.
  - `mirrored`: `false` for top and `true` for bottom. Only the board is mirrored.
  - `scale`: `fit`, or a ratio `drawing:board` with whole numbers from 1 to 999.
    `1:1` is actual size, `2:1` twice it and `1:2` half of it.
  - `title_block`: `title` (1–80 characters), with optional `revision` (1–32) and
    `notes` (1–240), each a trimmed single line. Instead of a literal string, any
    field can bind to a project parameter, for example `{"property":"Name"}` or
    `{"property":"Revision"}`. At export, the current project value must meet the
    same length and text limits as a literal in that field. A missing, blank or
    invalid value stops export. Literal text is never expanded.

For example, replace the sample board and layer IDs with IDs from your project:

```json
{
  "name": "Review",
  "pages": [{
    "id": "f55eb8cb-d919-4c26-a66d-becc4ac33821",
    "board": "424e6039-878e-4f53-8664-56c880f3d8c7",
    "layers": ["4ce43543-07cc-47a2-a10d-4d36ef32b193"],
    "side": "bottom", "mirrored": true,
    "paper": "a4", "orientation": "landscape", "scale": "1:1",
    "presentation": {"mode": "monochrome", "line_weight_nm": 180000},
    "title_block": {"title": {"property": "Name"}, "revision": "B"}
  }]
}
```

Layers are checked when the set is exported, not when it is saved, so a set
survives a layer change and reports the problem when it is next printed.

A project holds at most 32 print sets. They are saved in `project.json` (see
[native project storage](../formats/native-project-storage.md#print-sets)), and Undo,
Redo, Save and reopening keep them. `inspect_project` lists them under `print_sets`.

## Exporting

`pcb.export_print_set` takes `print_set` and an optional `board`, and draws the set as
one vector PDF with one page per entry, without editing the project. `execute` returns
`file` with the suggested `name` (`<project>-<print set>.pdf`), `encoding` (`base64`)
and `contents`, and `pages`: for each page its `id`, `title`, `side`, `mirrored`, `scale`,
and `paper_per_board`, drawing millimetres per board millimetre. The caller writes
the file. The command also runs in a `--read-only` session, where a copper zone
fill that has not been calculated is poured in memory first, as for
`pcb.export_fabrication`; the project is not changed.

Through MCP, call both commands with `engine.execute`.

From the command line, `pcbcraft-cli print-set PROJECT PRINT_SET OUTPUT.pdf` writes
the same PDF to a new file, with the set named by its exact name or its ID. It opens
the project read-only, pours copper zones in memory and never changes the project.
See [checks and outputs from the command line](../automation/command-line-checks.md#write-a-print-sets-pdf).

In the editor, open **Output Setup** from PCB Layout's **Manufacture → Fabrication**
group or from **Manufacturing → Review → Package**. Under **Print set**, choose a saved
set, then click **Generate print set PDF**. The editor draws the same PDF as
`pcb.export_print_set` and saves it where the fabrication ZIP goes; the browser build
downloads it. Command search runs `pcb.export_print_set` too. A refusal keeps Output
Setup open and shows the reason in the status bar. Print sets are created and edited
with `pcb.set_print_set`; the editor has no print set form yet.

## Pages

Each page is drawn on its own paper with 36 pt margins. A title block along the
bottom edge carries, as searchable text:

- the page title;
- the project name, the print set name and the page's revision;
- the page number, the side (**Top side, viewed from above (not mirrored)** or **Bottom side, viewed
  from below (mirrored)**) and the scale, such as **Scale 1:1** or **Scale fit (3.768:1)**;
- the names of the page's layers;
- the page's notes and overall board dimensions in millimetres.

Above it, the drawing is centred using the board outline and any selected Fabrication
layers. Fit leaves room for part outlines, crosses and references, even at the board
edge. An explicit ratio is never reduced to make them fit. Production layers use the same
shapes as its Gerber file: tracks, arcs, pads, zone fills, drawings and text on
copper; openings on solder mask and paste; silkscreen and adhesive artwork. A Fabrication
layer uses the assembly drawing's outlines and searchable references on that side.
The closed Board Outline is drawn in black. If you list Outline layers, each draws
only its own edges in its listed position, even when board and footprint paths
join to form one contour. If you omit Outline layers, the full profile is drawn
last. Each page has a bookmark with its title.

Monochrome uses black ink. Colour uses fixed opaque inks: top copper red, bottom copper blue, inner copper green,
top silkscreen and the outline black, bottom silkscreen grey, solder mask purple,
paste grey and adhesive orange. The editor theme, layer visibility, selection and view
never change the document. Nothing in it depends on the date or time, so the same
project gives the same bytes.

## Refusals

The export is refused, and returns no file, when:

- a page names a layer the board does not have; the message gives the page number and
  the layer UUID;
- a page names an unsupported layer (Courtyard, User and
  Mechanical layers); the message names the layer;
- the title block cannot fit at a readable size, even after wrapping;
- the assembly artwork cannot fit even at the minimum reference text size;
- a ratio does not fit the drawing area of the paper; the message gives both sizes in
  millimetres;
- the board cannot be plotted for fabrication, for example without a closed Board
  Outline, or in the editor while a copper zone fill has not been poured yet, or a
  zone that a page's copper needs cannot be poured.

## Not yet available

Print sets draw the Base assembly only, not an assembly variant. SVG and PNG output
of a print set, an editor form for building sets, dimension annotations and component reference
tables are not part of print sets yet.
