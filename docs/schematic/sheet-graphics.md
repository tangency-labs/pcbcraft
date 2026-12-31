# Lines and rectangles on schematic sheets

Standalone lines and rectangles mark up a sheet: a box around a power section, a
divider between blocks, an arrow-free leader to a note (#46). Like
[text notes](sheet-text.md) they have no electrical meaning. A drawing joins no
net and takes no wire. Connectivity, checks, netlists and board updates ignore
it. The wire tool and wire healing never snap to it or join it, and wire
cleanup routes as if it weren't there, so a drawing that crosses or touches a
wire, pin or junction changes no connection.

## Draw

**Capture → Line** draws lines. Each click adds a point on the grid; the
segment to the pointer previews in the accent color. A double click, **Enter**
or a right-click finishes the line, and **Backspace** removes its last point.
**Esc** finishes the line drawn so far; a second **Esc** leaves the tool. A line
holds 2 to 64 points. At 64 points it is drawn and a new line continues from its
last point. A repeated click on the same point adds nothing. A refused line
keeps every clicked point and shows the reason; **Backspace** removes a point
to correct it and **Esc** drops it.

**Capture → Rectangle** draws an unfilled rectangle from two opposite corners:
click one corner, then the other. **Esc** drops the first corner, and a second
**Esc** leaves the tool. A rectangle without width or height is refused with
that reason, keeping the first corner so the second can be clicked again.

Each finished line or rectangle is one undo step. Both tools stay active for the
next drawing. New drawings are solid and 0.1524 mm (6 mil) wide.

## Select, move and edit

A click on a drawing's line selects it; Shift and Ctrl/⌘ add to or toggle the
selection. The inside of a rectangle is not part of it, so a click there reaches
what lies beneath. Symbols, wires, labels, no-connect marks and notes take
precedence over a drawing under the same point, so a rectangle drawn around a
block never hides the block's parts. A box selects a drawing when it encloses
the whole outline, or, dragged right to left, when it crosses any segment.

Dragging a drawing's line moves it. With one drawing selected, its points (a
line's vertices, a rectangle's corners) show square handles; dragging a handle
moves that point, and a rectangle keeps the opposite corner fixed. A handle
under a symbol, field, pin or wire yields to that object, so the drag moves it
instead. **M** or **G** picks
the selected drawing up, **X** and **Y** mirror it about its center and
**Delete** removes it. The right-click menu offers Move and Delete. Drawings
don't rotate on their own: edit their points instead. In a larger selection,
drawings move, mirror and delete with the rest of the group.

With one drawing selected, the Properties card edits its points (a rectangle by
two opposite corners), line width and style (solid, dashed or dotted).
**Apply changes** commits them as one step; a refused edit keeps its reason
beside the fields and changes nothing. Widths range from 0.01 mm to 2 mm.

A drawing may extend beyond the paper but not beyond the schematic area. Every
segment of a line needs a nonzero length.

The **Graphics** row of the Selection filters card controls whether drawings can
be selected. Turning it off clears a drawing selection; the drawings stay
visible, and a click or box that reaches only drawings says the filter excluded
them. **Fit** frames every drawing, also one beyond the paper.

## Copy, paste and export

Copy, Cut, Duplicate and Paste carry drawings with the rest of the selection,
onto the same sheet or another one; paste rotation turns them with the fragment.
Each pasted drawing gets a new identity. **Move to New Sheet…** moves circuitry,
so it carries selected drawings only together with at least one symbol or net
label. **Merge into Parent Sheet…** moves the child sheet's drawings onto the parent
with everything else.

The schematic PDF export draws each drawing on its own sheet's page at its line
width, beneath the wires and symbols, in the label ink when printing in colour.
Dashes and dots are computed once in the engine and shared by the canvas and
the PDF, so both show the same pattern.
Dashes are four, and gaps two and a half, times the line width (at least
0.254 mm); dots are two such units apart. The pattern continues around corners.
A drawing longer than 20 000 pattern periods is drawn solid in both. The canvas
computes only the dashes and dots near the visible area, and draws a drawing
solid while its period is under 2 screen points, where the pattern would not
show. All drawings in view share one budget of 8,192 dashes and dots per redraw,
taken in drawing order; a drawing whose visible pattern no longer fits is drawn
solid until the view changes, so the same view always shows the same drawings
patterned. The PDF always keeps the full pattern.

## Commands

The editor and MCP clients use the same revision-checked commands:

| Command | Parameters |
| --- | --- |
| `schematic.place_graphic` | `shape`, optional `stroke_width_nm` and `style` (`solid`, `dashed` or `dotted`) |
| `schematic.set_graphic` | `id` (`graphic-<n>`), optional `shape`, `stroke_width_nm` and `style`; omitted properties keep their values |
| `schematic.delete_graphic` | `id` |

A `shape` is `{"kind":"line","points":[…]}` with 2 to 64 points, or
`{"kind":"rectangle","start":…,"end":…}` with any two opposite corners; points
are `{"x_nm":…,"y_nm":…}`. A rectangle is stored with `start` as its top-left
corner. Like other sheet edits, each command takes `expected_revision`, an
optional `sheet` and `dry_run`. An edit that changes nothing records no step.

Project inspection lists each sheet's drawings under `schematic.graphics`, and
`schematic.inspect_sheet` pages them as the `graphics` kind.
Selection-based commands such as `schematic.move_items`,
`schematic.mirror_items`, `schematic.delete_items`, `schematic.copy`,
`schematic.cut` and `schematic.split_sheet` accept drawing IDs in the
selection's `graphics` list. A sheet holds at most 1024 drawings.

## Storage

Drawings are saved as an optional `graphics` array. A sheet with drawings is
saved as sheet format 18, format 19 when it also has a bus or bus entry, or
format 20 when it also has a locked wire (with or without buses and multi-line
notes). Releases that read sheet formats only up to 17 refuse such a sheet as
saved by a newer PCBCraft. A sheet without drawings has no such array and keeps its format and
exact bytes, and removing the last drawing or unlocking the last wire returns
the sheet to the format and bytes it had without them.
See [native project storage](../formats/native-project-storage.md#sheet-drawing-records).

## Not yet

Circles, arcs, curves, filled shapes, arrowheads and images are not available.
KiCad import draws sheet polylines and rectangles as drawings and reports the
rest; see [KiCad import](kicad-import.md#what-is-left-out-and-reported).
