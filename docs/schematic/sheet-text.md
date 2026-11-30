# Text notes on schematic sheets

A text note is one line of free text on a sheet, such as an assembly hint or a
revision remark (#46). It has no electrical meaning: it joins no net, takes no
wire, and connectivity, checks, netlists and board updates ignore it. Its
lettering is the same stroke font as the text inside symbols, so the canvas, the
selection box and the PDF export draw the same letters.

## Place a note

**Capture → Text** or **T** opens the Place text form. Enter the text, and
optionally its height, rotation and alignment, then choose **Place**. The note
follows the pointer on the grid; **R** turns the preview a quarter turn, a click
places it, and **Esc** or a right-click cancels without changing the project.
Placing is one undo step.

A note holds 1 to 128 characters on one line, without control characters. Its
height is 0.1 mm to 10 mm (1.27 mm by default) and its rotation is 0°, 90°, 180°
or 270°. Alignment says which end of the line, or its middle, sits on the anchor.
A note at 180° or 270° reads like one at 0° or 90° on the other side of its
anchor, so lettering is never upside down. A note whose lettering would leave
the schematic area is refused.

## Edit, move and delete

A click on a note's lettering selects it; Shift and Ctrl/⌘ add to or toggle the
selection, and a box selects notes like other objects. With one note selected,
the Properties card edits its text, height, rotation, alignment and X/Y
position; **Apply changes** commits them as one step and **More properties ↗**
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
**Fit** brings every note's lettering into view, also a note beyond the paper.

## Copy, paste and export

Copy, Cut, Duplicate and Paste carry notes with the rest of the selection, onto
the same sheet or another one, and paste rotation turns them with the fragment.
The paste preview shows each note where the click places it, turned the same way.
Each pasted note gets a new identity. The schematic PDF export draws each note
on its own sheet's page at its height and rotation.

## Commands

The editor and MCP clients use the same revision-checked commands:

| Command | Parameters |
| --- | --- |
| `schematic.place_text` | `text`, `x_nm`, `y_nm`, optional `rotation`, `height_nm` and `align` (`start`, `middle` or `end`) |
| `schematic.set_text` | `id` (`text-<n>`), `text`, `x_nm`, `y_nm`, optional `rotation`, `height_nm` and `align`; omitted options keep their values |
| `schematic.delete_text` | `id` |

Like other sheet edits, each takes `expected_revision` and an optional `sheet`.
Project inspection lists each sheet's notes under `schematic.texts`. Selection-based
commands such as `schematic.move_items`, `schematic.mirror_items`,
`schematic.delete_items`, `schematic.copy` and `schematic.cut` accept note IDs in
the selection's `texts` list. A sheet holds at most 256 notes.

## Storage

Notes are saved as an optional `texts` array in the sheet's current format. A
sheet without notes has no such array and keeps its exact bytes. See
[native project storage](../formats/native-project-storage.md#sheet-text-records).
