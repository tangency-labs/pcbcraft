# EasyEDA Pro schematic export

**Status: first slice implemented; EasyEDA Pro opening the output is not yet verified.**
This page records what the public EasyEDA
Pro format reference (<https://prodocs.easyeda.com/en/format/>) states about schematic
documents, and the compatibility questions that are still open. It
extends the [board reader](easyeda-pro-reader.md), whose `.epru` row framing
(`{header}||{body}|`, tickets, `DOCHEAD`) the exporter writes.

No EasyEDA or other EDA source was read. Anything not in the public reference must come
from black-box inspection of a file EasyEDA Pro itself saved, not from guessing.

## Confirmed from the public reference

- Documents: `SCH`, `SCH_PAGE` (sheets) and `SYMBOL`; each starts with a `DOCHEAD` row
  whose body has `docType`, a 16-hex-character `uuid` and `client`. Primitive rows start at
  ticket 2.
- `CANVAS` row: `{originX, originY}`.
- `COMPONENT`: `positionX/Y`, `rotation`, `isMirror`, `partId`, `groupId`, `zIndex`, `data`.
  Transform: rotate counter-clockwise about (0,0), mirror about the Y axis, then translate.
- `ATTR` carries designator, value, footprint and `NET` text: `parentId`, `key`, `value`,
  `keyVisible`/`valueVisible`, position, alignment and font fields.
- `WIRE`: `dots` is a list of flat `X Y X Y …` polylines and must have a `NET` `ATTR`.
  `BUS` and `BUSENTRY` have the same shape family.
- `PIN` (with `NAME` and `NUMBER` `ATTR`s), `RECT`, `POLY`, `CIRCLE`, `ARC` (three-point),
  `BEZIER`, `ELLIPSE` and `TEXT` records for symbol artwork.
- Net flags and ports are `COMPONENT` symbols, not separate record types.

## Observed in a saved sample

A PCB-only `.epro2` saved by EasyEDA Pro 4.1.128 (not committed) holds `SYMBOL`, `DEVICE`
and `FOOTPRINT` library documents but **no `SCH` or `SCH_PAGE` document**. Its `SYMBOL`
rows disagree with the public reference above, so the reference alone is not a safe
basis for writing files:

- Polylines use `points: [{x, y}, …]` objects, not flat `X Y` lists; positions are `x`/`y`,
  not `positionX`/`positionY`; `pinShape` is a string such as `"NONE"`; `align` is a string
  such as `"LEFT_BOTTOM"`; each `ATTR` has `"version": "2.0"`.
- Pins are `PIN` rows (`x`, `y`, `length`, `rotation`, `display`) with child `ATTR` rows
  keyed `Pin Name`, `Pin Number` and `Pin Type` through `parentId`.
- Symbol-level `ATTR` rows (`Symbol`, `Designator`, `parentId: ""`) and a `PART` row with a
  `BBOX` precede the artwork; `ELE_PLACEHOLDER` rows (`dataType`, `max`) reserve ids.
- Every `SYMBOL`/`DEVICE` ends in a `META` row (`title`, `description`, `tags`, `docType`,
  `source`).
- A two-pin capacitor symbol spans x = -20…20 with 10-unit pins and the pin tip at the
  symbol edge; the unit is still unconfirmed and the Y direction is unconfirmed.

## Observed in a schematic sample

A second `.epro2` saved by EasyEDA Pro 4.1.128 (not committed) holds one `SCH` document,
ten `SCH_PAGE` documents, 65 `SYMBOL` documents, their `DEVICE`/`FOOTPRINT` documents and a
`BLOB` document. Shapes below are copied from those rows; ids and values are synthetic.

- **Units and axes.** An A4 frame symbol is 1170 x 825 units (297 x 210 mm), so one unit
  is 0.01 inch (0.254 mm) and a 2.54 mm pin pitch is 10 units. Confirmed from a rendered page thumbnail in the same file: Y grows downward, the sheet
  origin is its **bottom-left** corner, and so every point of a page has a non-positive Y
  (a title block at the bottom has y = -190…-10). Pin rotation 0 points from the wire end
  toward +x and 270 toward +y (down). Sheet coordinates are the component position
  plus the symbol coordinate with no extra inversion (pin tip at 525,-510 for a header at
  540,-510 whose pin is at -15,0).
- **`SCH`**: `DOCHEAD`, one `META` (`title`, `source`, `board`, `zIndex`) and `RULE` rows.
  **`SCH_PAGE`**: `DOCHEAD`, `META` (`title`, `schematic` = the `SCH` uuid, `source`,
  `zIndex`), optional `CANVAS` (`originX`, `originY`), `ELE_PLACEHOLDER` and
  `META_PLACEHOLDER` rows, then primitives.
- **`COMPONENT`**: `partId` names a `PART` row inside the symbol document (symbol title
  plus `.1`, `.2` for units), `x`, `y`, `rotation` (degrees), `isMirror`, `attrs`,
  `zIndex`, optional `locked`. Its link to the library is carried by `ATTR` rows whose
  `parentId` is the component id: `Symbol` and `Device` hold the library document uuids.
  Others seen: `Designator`, `Footprint`, `Name`, `Unique ID`, `Add into BOM`,
  `Convert to PCB`, `Global Net Name`, `Relevance`.
- **Sheet frame and title block** are an ordinary `COMPONENT` whose symbol has no title,
  with `@Project Name`, `@Page Name`, `@Page No`, `@Page Count`, `@Schematic Name`,
  `@Create Date`, `@Update Date`, `Company`, `Version`, `Page Size` and similar `ATTR`s.
- **Wires**: a `WIRE` row (`{zIndex}`) is a group; each segment is a separate `LINE` row
  (`startX`, `startY`, `endX`, `endY`, `lineGroup` = the `WIRE` id, nullable stroke and fill
  fields). The wire's net name is an `ATTR` with `key: "NET"` and `parentId` = the `WIRE` id
  (it may be empty).
- **Net labels, ports and power symbols** are `COMPONENT`s whose symbol has a single
  zero-length pin and whose `META.docType` is 19, with a `Global Net Name` `ATTR`.
- **Free artwork** on a sheet: `TEXT` (`x`, `y`, `value`, `fontSize`, `align`), `RECT`,
  `LINE`, and `OBJ` for embedded images (`content` is a `blob:` reference into the `BLOB`
  document).
- `ATTR` rows carry `x`, `y`, `rotation`, `align` (for example `LEFT_BOTTOM`), nullable
  font fields, `key`, `value`, `keyVisible`, `valueVisible`, `parentId`, `zIndex`.

## Open compatibility questions

The exporter writes schematic documents and assigns tickets already. These questions are about
whether EasyEDA Pro accepts the result, and need checking in EasyEDA Pro itself.

1. A project with no board: does EasyEDA open a `.epro2` with only `SCH`, `SCH_PAGE`,
   `SYMBOL` and `DEVICE` documents, and which `project2.json` fields does it need?
   (The sample holds both `SCH` and `PCB` documents.)
2. How ticket numbering, `ELE_PLACEHOLDER` `max` values and `firstTicket` must be assigned
   when writing rows from scratch.
3. Whether `DEVICE` documents need a footprint, and what the minimal `DEVICE` `META` is.
4. Where bus, bus-entry, no-connect and junction markers appear; the sample has no bus.
5. Fidelity: which native objects (hierarchy, multi-unit parts, simulation setup) must be
   refused or reported, mirroring the importer's refusal policy.

## What the exporter writes

`pcbcraft_engine::easyeda_export::export_schematic` is read-only and deterministic (identifiers
are hashes of stable names; tickets increase through the file). `archive` packs the rows with a
`project2.json` into an `.epro2`.

In the desktop app, **File → Export EasyEDA Pro Schematic…** saves every sheet as one
`<project>-Schematic.epru` and shows what was left out. MCP and other command clients use
`schematic.export_easyeda_pro`, headless or live, which edits nothing and returns that file's
name and text with the findings; a live reply is limited to 16 MiB.

CLI: `pcbcraft-cli export-easyeda-schematic PROJECT
DESTINATION` (`.epro2` or `.epru`; an existing file is never overwritten). The file is staged
beside the destination and published only when complete, so a failed write leaves no
destination. For a split project, if the hard link that publishes the staged file fails for
any reason other than an existing file (a filesystem without hard links, or a policy that
denies them), the destination is written directly, and a failed write can then leave it
partial. On Unix, if the destination folder is found to have moved after publication, the
export reports an error and leaves the complete file in place.

- One `SCH` document and one `SCH_PAGE` per sheet, in project order, at 0.01 inch units with
  the origin at the sheet's bottom-left corner.
- One `SYMBOL` plus `DEVICE` per distinct library symbol, unit, quarter turns and mirror. The
  drawing is baked into the placed pose, so components are written with rotation 0 and no mirror
  and no EasyEDA rotation convention is relied on for symbols. Pins carry name, number and
  type (`IN`, `OUT`, `BI`, `Undefined`).
- `COMPONENT` rows with `Symbol`, `Device`, `Designator`, `Name` attributes; wires as a `WIRE`
  group of `LINE` segments with an empty `NET` attribute (nets come from connectivity); net labels
  as one shared net-port symbol with `Global Net Name`; free text as `TEXT`.
- Refused whole: a sheet with no paper, buses, bus entries or bus-style net labels, hierarchical
  sheets or ports, and a local label whose name is also used on another sheet by a label or a
  power symbol (net ports join by name across the project).
- Also refused, because the exported geometry would change the circuit: a pin touched by a
  wire end, net label or power terminal whose rounded position plus rounded pin offset differs
  from the rounded absolute point (the wire end would land 0.01 unit away from its pin), a net
  label or power port that rounding would put on a wire point it is not on, a pin, net label or
  power port in the middle of a wire segment (the importer joins wires only at their ends), a wire
  that ends or bends in the middle of a wire on another net (the import would join them), a pin
  shared by units of one multi-unit part that the file would split, and
  separate wire endpoints, at least one a free point, that coincide in 0.01 unit coordinates
  without being joined. Native wires join only by sharing an endpoint, while the file carries
  geometry alone, so a merely coincident endpoint could not be told from a connection. Branches
  that share an endpoint and wires that only cross still export. Endpoints are compared after
  subtracting the page origin, as the writer rounds them. Two symbol pins that land at one
  exported position without being on one native net are refused for the same reason; pins that
  already share a native net stay exportable.
- `Add into BOM` and `Convert to PCB` are `no` for a part excluded from the BOM or the board, and
  `yes` otherwise.
- Reported and left out: do-not-populate marks, visible pin names and numbers, inversion bubbles and clock marks of
  integrated pin appearances, sheet frame and title block, sheet drawings, junction dots, no-connect
  markers, custom field layouts, and pin electrical types EasyEDA cannot distinguish (tri-state,
  open collector and open emitter are written as `BI`; passive, power and no-connect pins as
  `Undefined`). Plain input, output and bidirectional pins are not reported.

## Not yet verified

- That EasyEDA Pro opens the output: the format is inferred from saved files, and no EasyEDA
  application was available to test.
- Net-label rotation of 90 or 270 degrees (the sign convention for `COMPONENT` rotation).
- Pin `Pin Type` strings other than `IN`, `OUT`, `BI` and `Undefined`.
- `DEVICE` documents carry no footprint, so the PCB cannot be derived from the export.
