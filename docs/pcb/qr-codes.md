# QR codes on silkscreen

**Draw > Silkscreen > QR code** places a QR code on a silkscreen layer, for example a link to a board's
documentation or its part number and revision.

## Place a code

1. Choose **Draw > Silkscreen > QR code**. The form needs a board with a silkscreen layer, which
   [board setup](../pcb-layout-workflow.md) adds.
2. Choose the **Layer** and type the **Text**, at most 512 bytes. Line breaks are kept, so a
   contact card works.
3. Set **Square** to the side of one printed square, 0.1 to 5 mm. The code grows with its text in
   whole squares, and the form shows its width with and without the clear margin of four squares
   that readers need on every side.
4. Set **Recovery** to how much of the code may be damaged and still be read. More recovery needs
   more squares.
5. Keep **Light ink on a dark board** on for white silkscreen on a dark solder mask. It prints the
   background and the clear margin, so the squares that must be dark stay bare board. Turn it off
   for dark ink on a light board.
6. Choose **Place**, then click the board. **R** and **Shift+R** rotate, and **Esc** cancels. A code for
   the back is mirrored, so it reads correctly from that side.

Select a placed code to edit the same settings and its rotation in Properties. **Apply** changes
the code in one undo step. A code moves, copies and deletes like other board graphics.

Check the manufacturer's smallest silkscreen line against **Square**, and keep the clear margin free of
other legend. Design rule checks measure the printed squares against solder mask openings like any
other legend, but do not check that a code is readable.

## Project parameters

The text can hold [project parameters](../design/sheet-frames-and-parameters.md), such as `${REVISION}`. The
printed code holds the current value, which the form shows after **Reads:**, while the project
keeps the expression. An unknown parameter stays in the code as typed, and so does the whole text
when its filled-in value exceeds 512 bytes, cannot be encoded, or would extend beyond the board's
supported coordinate range.

## Commands and storage

`pcb.add_drawing` and `pcb.set_drawing` take a `code` object with a single centre in `points`:

```json
{"symbology": "qr", "content": "https://example.com/board", "module_nm": 400000,
 "error_correction": "medium", "rotation_deg": 0, "mirrored": false, "inverted": true}
```

`symbology`, `content` and `module_nm` are required. The command does not mirror by itself: pass
`"mirrored": true` for a back layer. A code takes no stroke, fill, arcs or text style, and only
silkscreen layers accept one.

The project stores these settings, never the squares; see
[native storage](../formats/native-project-storage.md#code-drawings). Layout, the 3D view, design
checks and Gerber output all derive the same squares from them.
