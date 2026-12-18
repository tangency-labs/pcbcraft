# Text notes on schematic sheets

A text note is free text on a sheet, such as an assembly hint, a revision
remark or a block of design notes (#46, #897). It may hold several lines. It has no electrical meaning: it joins no net, takes no
wire, and connectivity, checks, netlists and board updates ignore it. Its
lettering is the same stroke font as the text inside symbols, so the canvas, the
selection box and the PDF export draw the same letters.

## Place a note

**Capture → Text** or **T** opens the Place text form. Enter the text, and
optionally its height, rotation and alignment, then choose **Place**. The Text
field is a multi-line box: **Enter** starts a new line. The note
follows the pointer on the grid; **R** turns the preview a quarter turn, a click
places it, and **Esc** or a right-click cancels without changing the project.
Placing is one undo step.

A note holds 1 to 2048 characters in at most 64 lines, each of at most 128
characters, without control characters other than the line break. Blank lines
at the start or end are dropped when the note is placed or edited, and a
Windows line break (`\r\n`) counts as one line break; a blank line between
lines keeps its space. Its height is 0.1 mm to 10 mm (1.27 mm by default) and
its rotation is 0°, 90°, 180° or 270°. Alignment says which end of each line,
or its middle, sits on the anchor. A note at 180° or 270° reads like one at 0°
or 90° on the other side of its anchor, so lettering is never upside down. A
note whose lettering would leave the schematic area is refused.

### Multi-line notes

Lines are 1.61 letter heights apart, centre to centre (2.04 mm at the default
height), the stroke-font pitch also used for imported KiCad text. At 0° the
first line sits on the anchor and later lines follow below it; at 90° they
follow to its right. The block turns with the note, so at 180° the last line
sits on the anchor with earlier lines above it, and at 270° earlier lines are
to its left. Mirroring moves the anchor and keeps the line order, so a
block stays on the same side of its anchor across the mirror axis.

A multi-line note is one object: a click on any line selects it, its selection
and hover box covers every line, and it moves, rotates, mirrors, copies,
deletes and undoes as a whole. **Fit** and the PDF export include every line.

## Edit, move and delete

A click on a note's lettering selects it; Shift and Ctrl/⌘ add to or toggle the
selection, and a box selects notes like other objects. With one note selected,
the Properties card edits its text, height, rotation, alignment and X/Y
position; the Text field there is multi-line too. **Apply changes** commits them as one step and **More properties ↗**
opens the same fields in a form. A refused edit keeps its reason beside the
fields and changes nothing.

On a hovered or selected note, **E** opens its properties, **M** picks it up
with its anchor on the pointer, **R** rotates it, **X** and **Y** mirror it about
its anchor (the lettering moves to the anchor's other side) and **Delete**
removes it; the right-click menu has the same actions. Dragging the lettering moves it. In a
larger selection, notes move, mirror and delete with the rest of the group, and
**Move to New Sheet…** carries selected notes to the new child sheet. That
command moves circuitry, so notes go along with at least one symbol or net
label; notes alone are refused with that reason.

The **Text** row of the Selection filters card controls whether notes can be
selected. Turning it off clears a note selection; the notes stay visible.
**Fit** brings every note's lettering into view, also a note beyond the paper. It
does the same for a net label's name or a symbol's field moved to a place of its own.

## Copy, paste and export

Copy, Cut, Duplicate and Paste carry notes with the rest of the selection, onto
the same sheet or another one, and paste rotation turns them with the fragment.
The paste preview shows each note where the click places it, turned the same way.
Each pasted note gets a new identity. The schematic PDF export draws each line of each
note on its own sheet's page at its height and rotation.

## Commands

The editor and MCP clients use the same revision-checked commands:

| Command | Parameters |
| --- | --- |
| `schematic.place_text` | `text` (lines separated by `\n`), `x_nm`, `y_nm`, optional `rotation`, `height_nm` and `align` (`start`, `middle` or `end`) |
| `schematic.set_text` | `id` (`text-<n>`), `text`, `x_nm`, `y_nm`, optional `rotation`, `height_nm` and `align`; omitted options keep their values |
| `schematic.delete_text` | `id` |

Like other sheet edits, each takes `expected_revision` and an optional `sheet`.
Project inspection lists each sheet's notes under `schematic.texts`. Selection-based
commands such as `schematic.move_items`, `schematic.mirror_items`,
`schematic.delete_items`, `schematic.copy` and `schematic.cut` accept note IDs in
the selection's `texts` list. A sheet holds at most 256 notes.

## Storage

Notes are saved as an optional `texts` array in the sheet's current format. A
sheet without notes has no such array and keeps its exact bytes. A line break is
saved as `\n` inside the note's string. A sheet holding a multi-line note is
saved as sheet format 14 (format 15 when the sheet also has a bus or bus entry, format 16 when it has a locked wire, format 17 when it has both, format 18 when it has a drawing, 19 when it has a drawing and a bus or bus entry, 20 when it has a drawing and a locked wire), so single-line notes keep their exact bytes and
releases without multi-line notes refuse that sheet by its version. See
[native project storage](../formats/native-project-storage.md#sheet-text-records).
