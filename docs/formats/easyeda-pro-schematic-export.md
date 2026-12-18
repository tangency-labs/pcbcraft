# EasyEDA Pro schematic export (proposal)

**Status: proposal. Nothing is implemented.** This page records what the public EasyEDA
Pro format reference (<https://prodocs.easyeda.com/en/format/>) states about schematic
documents, and the questions that must be answered before an exporter is written. It
extends the [board reader](easyeda-pro-reader.md), whose `.epru` row framing
(`{header}||{body}|`, tickets, `DOCHEAD`) the exporter would write.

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

## Open questions (block implementation)

1. Coordinate unit and Y direction are not stated. Needed for every placement.
2. `SCH_PAGE`/`SYMBOL`/`DEVICE` metadata rows (`META`) and how a placed `COMPONENT`
   references its symbol and device.
3. Whether a `.epro2` archive needs the `SCH` document, a `BOARD` document or other members
   to open.
4. Net-label, junction and power-flag representation.
5. Fidelity: which native objects (hierarchy, buses, multi-unit parts, simulation setup)
   must be refused or reported, mirroring the importer's refusal policy.

## Proposed slice, once the questions are answered

Engine function that turns the native schematic into rows with typed results and a report
of omissions; storage writes the `.epru`/`.epro2`; the command is available through the
same command set for GUI, CLI and MCP. Round-trip tests use synthetic fixtures and the
reader in `crates/easyeda`.
