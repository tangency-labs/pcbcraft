# Schematic PDF

Choose **File → Export Schematic PDF…** to export all sheets. To export
one sheet from a multi-sheet project, open it in the Schematic workspace
first, then select its name under **Sheets** in the export dialog. From
PCB Layout, the dialog omits **Sheets** and exports every sheet.

**Print in** selects black and white or colour. In a project with assembly
variants, **Build** chooses which one to print. The save dialog opens in
the project folder. The browser downloads the PDF directly.

## Command

`schematic.export_pdf` draws the same PDF without editing the project.

| Parameter | Meaning |
| --- | --- |
| `sheet` | Only this sheet UUID. Absent exports every sheet. |
| `style` | `monochrome`, the default, or `color`. |
| `variant` | The assembly variant UUID to print. Absent or `null` prints Base. |

`execute` returns `file` with the suggested `name` (`<project>-Schematic.pdf`,
or `<project>-<sheet>.pdf` for one sheet, with the variant's name at the end), `encoding` (`base64`) and `contents`,
and the number of `pages`. The caller writes the file. The command also runs in
a `--read-only` session. It is refused when a sheet has no paper, and when the
variant has entries that no longer fit the project.

Live MCP replies are limited to 16 MiB, including base64 encoding and the
reply envelope. If the command returns `cap_exceeded`, export one sheet at
a time with `sheet` or save the PDF from the desktop export dialog.

## Engine API

`pcbcraft_engine::schematic_pdf::export` takes an immutable `Project` and an
explicit `SheetTarget` and returns a one-page PDF 1.4 document as bytes.
`pcbcraft_engine::schematic_pdf::export_project` takes the same immutable
project and returns a PDF with one page per sheet occurrence. The caller decides
whether and where to write the bytes. Export does not change the native project
format.

## Page order and bookmarks

Export visits root sheets in project sheet order. It emits each page before
its descendants, visiting sibling branches by ascending ID of the sheet symbol
in their parent. The bookmark tree follows that same order and nesting. Each
bookmark shows the sheet name and opens its own page. In project export, the
Default frame's page number and total count the emitted occurrences in PDF order.
Addressed single-sheet export keeps the editor's Browser numbering. The active
editor sheet does not affect the order or bytes.

In a project PDF, click a sheet symbol to open its child page. Global labels
and child-side hierarchical ports jump to the next other page carrying the
same electrical net, wrapping from the last page back to the first. They use
the resolved connectivity of the exported snapshot, not the printed label text.
A net with no other page has no link. Link regions are clipped to the paper.
Single-sheet export has no navigation annotations.

When the project shows [page references](../schematic/page-references.md), they
print beside the labels and sheet pins, in both exports. In a project PDF each
listed place links to its own page.

The exporter associates pages with occurrences, not unique sheet definitions.
PCBcraft's [current project model](../formats/sheet-occurrence-storage.md) still rejects
repeated definitions; exporting a natively authored repeated sheet is a
follow-up once the project model supports it.

## Page contents

The sheet's [paper record](../formats/native-project-storage.md#sheet-paper-records)
sets the page size and origin; the [frame and parameters](../design/sheet-frames-and-parameters.md)
come from the same resolver used on the canvas. The paper clips the drawing;
export does not fit or move off-paper objects. Unknown sheet addresses and legacy
sheets without adopted paper return an error rather than printing the current
sheet or making up a paper size.

Symbols, wires and frame strokes are vector paths. Visible text, including
reference designators and named net labels, is PDF text mapped to the original
Unicode for searching and copying. As on the canvas, a quarter-turned symbol's
unmoved Reference and Value sit to the right of its body, not on its pin axis.
The bundled regular stroke face is embedded as Type 3 glyph programs, so a
reader needs no installed font for this text. Pages with the same glyph-code
assignment reuse a subset. Characters the face cannot draw appear as `?` while
retaining their original search text.

For [anchored net labels](../schematic/net-labels.md#text-labels), the PDF uses
the printed left and right stroke edges and reserves space for the tallest and
deepest glyphs in the font. Each non-centred axis uses the project’s
text clearance, which defaults to 10% of text height. Labels with the same height and row share a
baseline even when only one name contains a descender such as **g**. An overbar
or script extending beyond the font bounds can require extra clearance.

A title-block value too wide for its cell in this face, such as a long sheet
name, prints smaller, down to 60 % of the template's size (at least 1 mm). Past
that it is cut short and ends with `…`. A value on several lines is measured
by its widest line, and only the lines too wide are cut. A shortened value
still searches and copies as the whole value. A cell ends at the next ruled
line or the next text on its row. Zone markers keep their size.

## Fitted parts and variants

A part that the printed build does not fit prints in a lighter ink, is crossed
out, and carries a **DNP** tag after its reference, so it still reads in grayscale.
A note in the lower left corner of its sheet says what the cross means. In Base these are the
parts with **Do not populate**. A variant prints the values and fields it
overrides or takes from a substituted part, and its name stands on every page.
References to a part, such as `${VALUE}` or `${R1:VALUE}`, show the printed
build's values too: in fields, text notes and the frame. Label and sheet pin
names and power symbol fields are net names, so they print as the authored
project resolves them in every build. A variant override on a power symbol
itself does not change the net name it prints. The variant name in the note
prints as typed, not as formatted text.

## Print styles

`export` and `export_project` default to monochrome. Use `export_with_style`
or `export_project_with_style` for an explicit `PrintStyle`, or a `Print` with a
style and a variant. They refuse a variant that is not one of the project's
usable variants. Monochrome is
black on white; colour keeps frames black and uses fixed dark green for wires,
dark blue for symbols and their fields, and plum for labels, sheet interfaces,
text notes and sheet drawings.
Paper knockouts remain white in both modes. Ink selection does not change the
layout, stroke widths, text or links, and does not read the editor theme.

Styled faces, archival profiles, part-property links and net bookmarks are not
available.
