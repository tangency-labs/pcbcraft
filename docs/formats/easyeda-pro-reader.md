# EasyEDA Pro board and schematic reader and import

`crates/easyeda` (`pcbcraft-easyeda`) reads EasyEDA Pro `.epru` row databases and
`.epro2` project archives without writing the input. The reader is independent of
PCBCraft's native model, like `crates/kicad` and `crates/altium-ascii`. The engine's
`easyeda_import` module converts a PCB document into a standalone native board
project with pinned footprint definitions, board-local nets, drawings, tracks and
vias.

The public format reference and JSON schemas are at
<https://prodocs.easyeda.com/en/format/>. The conversion was written from that
documentation and from black-box inspection of a user-supplied `.epro2` sample; no
EasyEDA or other EDA implementation source was read or copied. The sample itself is
not committed.

## Input and limits

- `.epru` is a line-oriented database. Each line contains an outer JSON header and
  an optional inner JSON body separated by `||`, with an optional trailing `|`.
  Records are resolved per document and identifier: a larger `ticket` replaces an
  earlier record, and an empty body deletes it. A literal JSON `null` payload is a
  syntax error rather than a deletion or restore. `DOCHEAD` starts each document;
  `DELETE_DOC` with `isDelete: true` removes its document, and a newer `DELETE_DOC`
  without it (an empty payload or `isDelete: false`) restores the document. A
  deletion keeps its ticket, so a delayed older update stays rejected.
- `.epro2` is a ZIP container. The reader accepts `project2.json` metadata and one
  `.epru` row database, ignores auxiliary members such as images, and bounds the
  archive entry count, metadata size and row-database size before allocating. The
  declared directory-entry count is checked only for an end record the pinned ZIP
  parser can accept. A ZIP32 end record whose declared directory is too small for its
  count is resolved by walking the actual directory headers from its declared offset:
  a walk past the entry cap is refused as oversized even if the record declares fewer
  entries, while a shorter walk leaves the candidate ineligible, so an earlier
  record-like byte sequence in an archive comment cannot trigger the cap.
  Fill, pour, region and outline paths accept either an array of sub-paths or one flat
  single-path array, as EasyEDA writes for single-contour shapes.
- The reader bounds each physical line (16 MiB), record count (1,000,000),
  document count (4,096), `.epru` size (64 MiB) and archive metadata (1 MiB).
  The board importer refuses placed footprints whose copied pad lists exceed 131,072
  pad references in total (128 maximum-size native footprints), so a small source
  that reuses a large footprint cannot expand to the product of the placement and
  per-footprint pad limits.
  The CLI and desktop file imports accept an `.epru` file or `.epro2` archive of up
  to 64 MiB. The headless command carries its input in the request, so it accepts at
  most 8 MiB: `.epru` text as `text`, or an `.epro2` archive as base64 in `archive`
  (exactly one of the two). Malformed JSON, unknown
  path commands and malformed record fields return typed errors instead of panicking.
  The line limit also applies to blank lines. Archive members are selected from the
  central directory before any data is opened, so an unrelated member (such as a
  preview image) with an unsupported compression method does not fail the import.
- Optional boolean fields (`plated`, `locked`, `isMirror`, `closed` and the like) read
  as false when absent or `null`, and accept the `0` and `1` that the format reference
  shows. Any other value is an error, so `"plated":"true"` never becomes an unplated hole.
- An item record in a board (a pad, track, via, drawing, component, attribute and the like)
  that can't be decoded is left out and named in the report; the rest is still read. The same
  holds for a pad, region or non-copper drawing in a footprint. A bad layer, stackup, rule or
  board-outline record refuses the import, and a bad copper drawing leaves out its footprint.

## Supported conversion

The PCB document is imported as a standalone board; schematic documents are
converted as described under [Schematic import](#schematic-import). Coordinates and `LAYER_PHYS` thicknesses are mil in
EasyEDA's Y-up frame and become native nanometres in the Y-down board frame; angles
retain their counter-clockwise positive convention.

- **Board setup**: active outer and inner copper layers, physical copper and
  dielectric thicknesses, FR4/material dielectric data and copper/dielectric stack
  order from `LAYER_PHYS`, plus front/back solder-mask surface entries when their
  physical properties are complete.
- **Components and footprints**: `COMPONENT` placements resolve designator and
  footprint UUIDs through `ATTR` rows and `DEVICE` metadata. Each referenced
  `FOOTPRINT` document becomes one pinned native definition shared by its
  placements. `PAD_NET` rows (component id, pad number and footprint-local pad id)
  become native board-local pad assignments, including visible component text.
- **Pads**: EasyEDA `ELLIPSE`/`RECT`/`OVAL` lands on top or multi-layer pads,
  round plated through-holes, plated slots, non-plated round holes/slots, pad
  rotations (a slot runs along the longer side of its hole), mask and paste expansions,
  solder-mask openings, paste omissions,
  thermal connection overrides and unused inner layers. Footprint pad ids are kept
  for `PAD_NET` resolution even when an invalid or duplicate source pad number is
  renamed to a native physical pad identity.
- **Routed copper**: board `LINE` records on copper become native tracks; two-point
  board `ARC` records with `DOT` geometry are parsed and copper arcs are refused
  because this slice does not preserve full circular copper routing; `NORMAL` and `SUTURE`
  `VIA` records become through vias (no layer span), while any other via type, such as a blind
  via, is left out and reported. Net names become native local-net rows for pads, tracks and
  vias.
- **Outline and artwork**: board `POLY` `BOARD_OUTLINE`/layer-11 paths and `BOARD`
  polygon paths become native Board Outline drawings. Board lines and polylines
  on mapped silkscreen, mask, paste and technical layers become native stroked
  drawings, and silkscreen fills and text become native filled drawings and
  labels; fills and text on other layers are reported left out as native technical
  drawings require strokes and filled/text artwork is silkscreen-only. Layer-4
  footprint silkscreen becomes board drawings at each placement. Footprint
  layer-3 (mounting silkscreen), layer-48 (fabrication outline), layers 5-8
  (mask/paste) and their text become native footprint artwork or layer artwork.
  Curved footprint artwork is approximated with chords within 10 µm and reported.
- **Deterministic identities**: the import is seeded by the source content and
  record IDs derive from project, kind and record content, so reimporting the same
  source produces the same project identities.

## Schematic import

A file with `SCH_PAGE` documents and no `PCB` document imports as a native schematic
project, one sheet per page, named after the page. A file with both imports the board
and reports the schematic pages as left out. Pages, symbols and devices are decoded by
`pcbcraft_easyeda::sch` (and `pcb::device_document`); the conversion is the engine's
`easyeda_import::schematic` module, which builds the project in a scratch session through the
ordinary commands, as the [KiCad schematic import](../schematic/kicad-import.md) does, and
hands over only the finished project.

- **Frame and units**: schematic coordinates are 0.01 inch (254,000 nm), Y down like the
  native canvas, angles counter-clockwise on screen. A pin's `x`/`y` is its connection
  point and its rotation points toward the body (0 right, 90 up, 180 left, 270 down).
  Each page is shifted as a whole and given the smallest paper (A4 to A0, landscape
  preferred) that holds its retained content—the wires and each placed component's pins,
  retained pin leads and retained symbol drawings (including a conservative bound for
  symbol text)—with room to spare, so tall pages, long retained pin leads and large
  symbol bodies are not left below the default paper. A pin lead that is left out still
  measures only its connection point. Page text and pinless frames are left out and do not
  size the paper; retained content larger than A0 is refused. Sheet titles are normalized by removing control
  characters, cutting to 200 characters and trimming again, with an empty result
  falling back to `Page N`; normalized titles that repeat ignoring case get a ` (2)`-style
  suffix and each rename is reported. The project name follows the same rule as the board
  import.
- **Symbols**: every `SYMBOL` part a component uses becomes one native symbol in a
  disposable library source: pins (name, number, `Pin Type`), rectangles, circles,
  polylines, arcs through three points and single-line text. Closed convex outlines keep
  their fill. A component names its symbol with its `Symbol` attribute, or by a part id
  that only one symbol document has. Pins without a number are numbered in file order.
- **Components**: placed at their origin with the designator from the component or its
  `DEVICE` (`U?` and other unannotated designators are numbered automatically). Quarter
  turns and a left-right mirror are imported; a mirror combined with a quarter turn is
  refused because the order of the two is not known.
- **Power and net ports**: a one-pin component that carries a `Global Net Name`, on itself or
  on its symbol, becomes a power symbol whose value is the net name, so equal names join
  across sheets. The component's own `Global Net Name` wins over its symbol's, and a `Name`
  attribute only supplies the name when both are empty;
  a one-pin component with `Name` alone is indistinguishable from an ordinary part and is
  placed as one. A power or net port or an ordinary pin that lies on the middle of a wire is
  kept, and the crossing wire segment is left out and reported, because the native wire would
  join the two; check that wire's connections. A pin at a wire end is kept.
- **Named wires**: a wire group's `NET` name is kept through a power or net port that
  carries the same name, is connected to the wire's own net and that placement keeps (a
  quarter-turn, not mirrored-and-turned, with a name the native value accepts). Any run of the
  wire that no such port reaches (other than for automatic names starting with `$`) gets a net
  label with that name, one per run: a global one when another page or a port uses the name too,
  else a local one. A port of that name on a different net does not count as carrying it.
  A name EasyEDA wrote as a zero-length wire on a pin is labeled at that point. A label is
  skipped, and the name listed as `left out:`, when the sheet already has 256 net labels, the
  native label command refuses the name, or the run has no usable point; the net then stays
  unnamed, and separate runs that relied on that name to be one net may stay apart, so check
  the net's connectivity as well as its name. Names are worked out on the wires that are drawn:
  a wire left out for a pin on its middle, and a diagonal piece, carry no label.
- **Wires**: horizontal and vertical wires, split where another wire ends on them and
  joined at pins that meet a wire end. A pin under the middle of a wire does not connect in EasyEDA
  and the native wire would connect it, so the wire through that pin is left out. Pins of two
  parts at one point connect without a wire. Where rounding to native units would change a
  contact (join or separate pins of different parts, or change which wire ends a pin touches),
  the whole page is left out: its sheet is imported empty and the report names the page and
  the point, so no changed connection reaches the circuit. Power and net ports of one net name
  may round together or apart, because their name joins them anyway.

Left out and reported: no-connect marks (the row does not say which pin), sheet frames and
title blocks (symbols with no pins), page text,
graphics, images and other page records, symbol primitives with no counterpart, and text
that is multi-line or longer than 128 characters. Each of these is also left out, listed as
`left out: ...`, while the rest imports: each diagonal wire piece (the page's other wires are
kept, so a net the diagonal joined may be split), a component turned by anything but a quarter
turn, a mirror with a quarter turn, a component with no or an unknown symbol, two `SYMBOL`
documents with one UUID (neither is kept, so their components are left out), a symbol with
more pins than the native limit (1024), pin numbers the native format cannot hold, a power or
net port on the middle of a wire (the wire through it is left out), a page whose contacts
rounding would change (the whole page), and a symbol the symbol loader refuses (left out with
its components).

The connectivity was compared with the file's own geometry on two private multi-page
projects (72 and 66 nets): every net matched. Those projects are not committed; the tests
use small synthetic pages.

## CLI project creation and recovery

`pcbcraft-cli import-easyeda SOURCE DESTINATION` writes the imported project through the
shared native conversion writer, so `DESTINATION` must be a new path and an existing file
or folder is never replaced. The file is read and the project prepared before writing
starts, but publication has the writer's recovery states:

- A folder destination is created before its save journal is staged. An interruption can
  leave a reserved folder that has no recoverable project, and a failure after the journal
  is committed can leave a destination a normal open recovers or replays. The CLI never
  resumes or deletes a failed destination.
- A packed `.pc` destination is installed before its parent folder is synced. On Unix a
  final sync failure can report an error although the archive is already visible; an
  existing archive is never overwritten.
- Every existing destination, including one left by a failed or interrupted import, blocks
  a retry at the same path.

If creation reports an error, open or verify the destination to recover or keep a project
left there, or choose a new unused destination; do not assume a same-path retry will
replace it. The CLI error text says so. The desktop import keeps the project in memory
until the editor saves it, so this applies to the CLI writer.

An editable headless MCP session also retires its opened save location while a command's
project replacement remains in effect, including re-importing the same deterministic EasyEDA
source under the same name (which regenerates the opened project's ID). `file.save` refuses
rather than writing over the saved project, and `file.save_as` writes the replacement as a new
project. Undoing back to an edit of the originally opened project restores `file.save`, which
still requires the opened project's ID and an unchanged disk baseline; redoing the replacement
retires it again.

## Explicitly reported or refused data

Non-blocking omissions and conversions are listed in the UI, CLI and command report:
copper pours and cached `POURED` fills, dimensions, regions, design rules and
selectors (including via and test-point mask expansion settings; pad mask and paste
expansions are applied), silkscreen color settings, unreadable or unsupported
footprint-internal layers (document, component marking, pin
soldering/floating), records of a kind the importer doesn't read, such as images and binary
objects on the board or in a footprint (named by record kind, and footprint), additional PCB
documents, board fills and text on
non-silkscreen technical layers, unmapped board artwork, and missing default
expansion rules.

An item that cannot be represented exactly is left out and listed in the report
as `left out: <reason>`; the rest of the board or schematic still imports. This
covers a refused footprint (its placed components are left out too, each named),
a component, a standalone pad, track, via, arc or outline piece, a symbol, a wire
page and the wire-contact cases below. Wire segments whose `WIRE` row is gone
(leftovers of a deleted wire) are counted as left out. A plated round hole with
no annular ring (pad no larger than the hole) becomes a non-plated mechanical
hole and the report says its plating is not kept. A pad-hole offset under 0.02 mil
(0.5 µm), which EasyEDA writes as drawing noise, is treated as centered and reported; a
larger offset leaves that pad out. A pad that can't be represented is left out by itself
and reported with its footprint; a footprint with no usable pad is left out with its components.

Also converted instead of refused:

- **Polygon pads** become native polygon lands relative to the pad center, flattened to
  chords within 10 µm and, above 32 points, simplified by at most 25 µm (reported). Pads
  on the opposite copper layer are still left out.
- **Multi-layer (layer 12) fills** are holes through the board: each closed contour is drawn on
  the outline layer, where the native outline reads a contour inside the board as a cutout.
  A rotated rectangle contour is left out.
- **Wire names** that no power or net port carries become net labels. EasyEDA joins equal names
  across the whole project, so a name used on several pages, or also by a port, becomes a global
  label; any other name becomes a local one. There is one label per run of the wire, when they
  can be placed (see Named wires above for what skips one).

The desktop import shows a progress bar once conversion starts, counting components placed
and wire routes drawn. Only failures that cannot be
tied to one item refuse the whole import: an unreadable document, an unsupported
layer stack, a paper-size overflow, a coordinate that can't be held in nanometres (such as
`-1e20`), a component or wire-piece count over the native cap, or an invalid native
validation result.
The reasons below are the ones that now appear as `left out:` lines unless noted.

Data that would change connectivity, copper or an exact supported fabrication feature
and cannot be represented: unsupported pads (polygon, special layer-specific shapes, non-normal
function, opposite-layer footprint pads, offset holes, non-round hole shapes,
unsupported pad layers), invalid component identities or duplicate/missing
footprints, footprint primitives on copper layers, unsupported board copper
polylines/arcs/fills/slots/cutouts, board
outline lines that cannot be represented, fractional/unsupported stack
configurations, and invalid native validation results.

Also left out, because the native format cannot hold them exactly. Each appears as a
`left out:` line and does not block an otherwise valid import:

- a fractional pad or placement rotation (whole degrees only; slot axes keep
  millidegree precision);
- layer-12 (slot/cutout) lines, arcs and polylines, as for fills;
- a silkscreen fill, or a footprint mask or paste fill, with a contour inside another: a
  native fill is one contour, so its hole would be filled in;
- a cubic curve in the board outline (circular arcs stay exact; cubic edges on
  decorative layers become chords within 10 µm and are reported);
- a `PAD_NET` row with a net for a component that does not exist;
- a pad whose rows name different nets: neither net is assigned, so file order does not
  decide connectivity.

A schematic `LINE` segment group whose `WIRE` row is gone is counted as left out. Two
`FOOTPRINT` documents with one UUID are not kept, and the components that name that UUID are
left out; a device UUID shared by documents that name different footprints leaves out the
components that rely on it.

Where a value cannot be shared safely it is kept apart rather than merged: dielectric
materials with the same name but different permittivity or loss tangent become
separate native materials, standalone pads never reuse the native id of a placed
footprint's definition, and the mounting-face mask and paste expansions of a bottom
placement are taken from the pad's bottom overrides as well as the board's bottom
rules.

Re-importing through the engine command (`project.import_easyeda_board`) replaces the open project as one undoable change and marks the session as replaced
(`Session::project_was_replaced`), so a host retires the previous saved location even though
the same source regenerates the same identities; save the replacement with Save As. That
command is headless-only: a live editor omits it and refuses it, and `file.import_easyeda` is
the separate live entry point. A desktop import (Home or File → Import EasyEDA Pro…) is different: it opens the converted
project through `open_snapshot` as a new unsaved project with a new history root, not as an
undoable replacement.

Unknown record types and documentation-layer graphics that cannot be represented are
not refused; the import reports them as omissions.
