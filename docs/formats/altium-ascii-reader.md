# Altium ASCII reader

`crates/altium-ascii` (`pcbcraft-altium-ascii`) reads Altium's plain-text (ASCII)
board and schematic saves. It is read-only: it takes any buffered input and never
writes it. It is the base for importing such saves; it does not yet create
PCBCraft documents, and nothing in the editor, CLI or MCP calls it yet.

## Records and properties

A save is a sequence of records, each a list of `NAME=VALUE` properties separated
by `|`. One property, chosen by the dialect (for example `RECORD` or `KIND`),
names the record's kind. The framer does not assume one record per line:

- a record may start a line with or without a leading `|`;
- several records may share one line: a second record-kind property starts the
  next record;
- a text value of a property the dialect marks as multi-line may hold raw line
  breaks, and the record continues on the following lines until a line starts a
  new record.

Both CR LF and LF line breaks are accepted, and blank lines between records are
skipped. Values stay raw bytes at this level.

## Limits and errors

Each record is bounded before memory for it is allocated: its size in bytes
(16 MiB by default, counting every line of a multi-line text), its number of
properties (65,536) and the length of each property name (256 bytes). The reader
keeps at most one record and one line in memory.

A record cut off at the end of the file, a property without `=`, an empty
property name and a record over a limit are reported as errors carrying the byte
offset and line where the record or property starts. Reading stops at the first
error; nothing after it is read.

## Values

`values` decodes a property's raw value on request, exactly and without
floating-point arithmetic:

| Written as | Example | Decoded to |
| --- | --- | --- |
| Length in mil, at most four decimals | `5940.942mil` | whole internal units of 1/10,000 mil (2.54 nm) |
| Raw internal units, at most six decimals | `37548426.765643` | millionths of an internal unit |
| Angle in degrees, plain or with exponent | `2.70000000000000E+0002` | whole microdegrees, rounded once |
| Flag | `TRUE`, `FALSE` | `bool`, ignoring ASCII case |
| Word from a fixed list | `Manual` | the paired value, ignoring ASCII case |
| Whole number | `72` | `i64` |
| Text, or a list of character codes | `65,66` | UTF-8 text |

Conversion to nanometres rounds once to the nearest nanometre, halves away from
zero; a length that is a multiple of 0.005 mil converts exactly. Lengths are
limited to the engine's 1 km either side of zero and angles to 360 degrees either
side of zero. A malformed, too precise or out-of-range value is reported with the
record's kind, byte offset and line, the property name and at most 64 bytes of
the value.

## Inventory

`inventory` accounts for everything a save holds. A catalog lists the record
kinds and properties the importer knows and whether it reads each one; names
compare without regard to ASCII case. Each record is counted under its kind, and
each property of a read kind under its kind and name, as read, known but not
read, or unknown. An unknown kind or property is listed under its own name, so
nothing is dropped silently. Records without a record-kind property are counted
apart.

Each name table lists at most 4,096 names; further names are still counted, in
overflow totals, so memory stays bounded on a damaged file. The inventory
serialises with serde for inclusion in an import report. A framing error ends
the inventory with that error instead of a partial result.

## Fuzzing

`crates/altium-ascii/fuzz` holds a cargo-fuzz target that frames arbitrary input
with limits chosen by its first byte, decodes every property with every decoder
and takes the inventory twice. It asserts that no record exceeds its limits,
record offsets increase, decoded values stay in range, framing stops after its
first error and both inventories agree. The scheduled run is described in
[Continuous integration](../testing/continuous-integration.md#scheduled-fuzzing); the ordinary
tests run the same check over the synthetic seeds, their cut and changed copies,
and every input kept in `fuzz/regressions`.

## Size and speed

`crates/altium-ascii/tests/ascii_board_size.rs` generates a synthetic board in
memory (tracks, arcs, pads, vias, two-line texts, regions with vertices,
components sharing a line with an unknown record, and records without a leading
`|`), then frames it, decodes every read property, takes the inventory and
serialises it as a report. By default it builds 2 MB and checks only the result.
With `PCBCRAFT_ALTIUM_ASCII_BOARD_MB` set it also enforces the ceilings, and the
run fails above any of them: a read rate of at least 20 MB/s, a read with report
in at most 60 s and peak resident memory of at most 2 GB, the generated text
included (Linux). The full size runs on request in an optimised build:

```sh
PCBCRAFT_ALTIUM_ASCII_BOARD_MB=200 cargo test --release -p pcbcraft-altium-ascii --test ascii_board_size
```

## Objects the save loses

A plain-text save keeps some objects incompletely. A TrueType text keeps its
font name but no font data, and a board-shape region can keep its kind but none
of its outline vertices. `known_loss` never takes such an object from the ASCII
save. Loss rules recognise its record (a flag that is set, or a property that is
missing, on a record kind), and each `ReplacementSource` is asked in turn for
the object: the binary board, or the Gerber X2 or STEP export of it. The first
source that holds the object supplies it as outlines in nanometres. When no
source does, the object is reported as *source lossy* with its record kind,
byte offset and line, and the report cannot be signed off. No replacement source
is implemented yet, so today every such object is source lossy.

All other records, multi-line texts included, are read from the ASCII save in
full.
