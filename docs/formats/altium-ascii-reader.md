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

`values` decodes a property's raw value on request without floating-point
arithmetic. Lengths retain the exact source value in native units; angles
round once after checking the exact input range.

| Written as | Example | Decoded to |
| --- | --- | --- |
| Length in mil, at most four decimals | `5940.942mil` | whole internal units of 1/10,000 mil (2.54 nm) |
| Raw internal units, at most six decimals | `37548426.765643` | millionths of an internal unit |
| Angle in degrees, plain or with exponent | `2.70000000000000E+0002` | whole microdegrees, rounded once |
| Flag | `TRUE`, `FALSE` | `bool`, ignoring ASCII case |
| Word from a fixed list | `Manual` | the paired value, ignoring ASCII case |
| Whole number, optional sign followed by digits | `72` | `i64` |
| Text, or a list of character codes | `65,66` | UTF-8 text |

Conversion to nanometres rounds once to the nearest nanometre, halves away from
zero; a length that is a multiple of 0.005 mil converts exactly. The length
limit is the largest representable native-unit value not beyond the engine's
1 km limit on either side of zero. Angles must be within ±360° before rounding
to the nearest microdegree, halves away from zero. Angle exponents may range
from −64 to +64, including on zero. Whole numbers do not accept a decimal point
or exponent. A malformed, too precise or out-of-range value is reported with
the record's kind, byte offset and line, the property name and at most 64 bytes
of the value.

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
