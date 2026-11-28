# Altium ASCII reader

`crates/altium-ascii` (`pcbcraft-altium-ascii`) reads Altium's plain-text (ASCII)
board and schematic saves. It is read-only: it takes any buffered input and never
writes it. It is the base for importing such saves; it does not yet create
PCBCraft documents, and nothing in the editor, CLI or MCP calls it yet.

Altium import ([#567](https://github.com/tangency-labs/pcbcraft/issues/567))
follows the path the [KiCad schematic import](../schematic/kicad-import.md)
set: a format reader that knows nothing of PCBCraft's model and is independent
of the GUI and CLI, like `crates/kicad`, then the engine's validated, atomic
import with its report of what was left out. This crate is the reader's first
layer; converting records into a project is later work on that shared path.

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

The reader checks each limit before storing the data it bounds: record size
(16 MiB by default), property count (65,536), and property name length (256 bytes).
Record size includes internal line breaks but not the terminating line break.
When records share a line, the `|` before the next kind counts toward the
preceding record. The reader yields one record at a time and keeps only enough
lookahead to recognize a line break or the next kind prefix.

A record cut off at the end of the file, a property without `=`, an empty
property name and a record over a limit are reported as errors carrying the byte
offset and line where the record or property starts. Completed records are
yielded before errors in later records. Parsing stops at the first error.

## Values

`values` decodes a property's raw value on request without floating-point
arithmetic. Lengths retain the exact source value in native units; angles
round once after checking the exact input range.

| Written as | Example | Decoded to |
| --- | --- | --- |
| Length in mil, exact to four decimal places | `5940.942mil` | whole internal units of 1/10,000 mil (2.54 nm) |
| Raw internal units, exact to six decimal places | `37548426.765643` | millionths of an internal unit |
| Angle in degrees, plain or with exponent | `2.70000000000000E+0002` | whole microdegrees, rounded once |
| Flag | `TRUE`, `FALSE` | `bool`, ignoring ASCII case |
| Word from a fixed list | `Manual` | the paired value, ignoring ASCII case |
| Whole number, optional sign followed by digits | `72` | `i64` |
| Text, or a list of character codes | `65,66` | UTF-8 text |

For both length encodings, additional decimal places are accepted only when
all excess digits are zero, and the entire number may contain at most 36 digits.
Conversion to nanometres rounds once to the nearest nanometre, halves away from
zero; a length that is a multiple of 0.005 mil converts exactly. The length
limit is the largest representable native-unit value not beyond the engine's
1 km limit on either side of zero. Angles must be within ±360° before rounding
to the nearest microdegree, halves away from zero. Angle exponents may range
from −64 to +64, including on zero. Whole numbers do not accept a decimal point
or exponent. Decoding failures include malformed, overly precise and
out-of-range numbers, unrecognized words, invalid UTF-8 and invalid character
codes. Each error identifies the record's kind, byte offset and line, and the
property name. It quotes up to 64 source bytes of the value, replacing invalid
UTF-8 with the replacement character.

## Single-sheet net membership

`schematic_nets::read_schematic_nets` returns a sorted map of net names to
sorted `(component designator, pin number)` membership. It reads complete
point-to-point connectivity on one integer-grid sheet without converting units.
The electrical pin end, not the end at the symbol body, must meet a wire end.
Coincident wire ends connect. If wires share a listed vertex that is not an end
of every touching wire, the reader requires a junction there. Crossing segments
with no listed vertex do not connect. A power marker on a wire vertex names the
connected group. Otherwise the name uses the lexicographically first component
and its pin number (`NetC7_1`, for example).

This is not a general importer: net labels, ports, buses, hierarchical sheets,
unsplit segment attachments, unconnected pins and single-pin groups, and
name-only merging of disconnected groups are outside this reader. Geometry
verified here is limited to supported passive pins, directions 0°, 90°, and
180°, and orthogonal wires. Mirror behavior, electrical pin types, fractional
coordinates, physical scale, multiple units or alternate displays, and case
folding of net names are not established by this slice. Ambiguous joins,
conflicting names, and unsupported record kinds fail without returning a partial
netlist. The sheet limit is 100,000 data records and 200,000 wire vertices (up
to 4,096 per wire), in addition to the framer's per-record limits.
