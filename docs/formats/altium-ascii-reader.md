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

`inventory` classifies every record with a kind as read, known but not read,
or unknown. `records_by_class` includes all such records, even if their kinds
aren't listed; records without a kind are counted separately. On read kinds,
read properties contribute to `properties_read`, and unread properties are
listed by kind and name as known but not read or unknown.

Names compare without regard to ASCII case. Kind rows keep the spelling from
the first record of that kind; property rows keep both spellings from the first
occurrence of the kind/property pair. In JSON, valid UTF-8 names are strings;
other names are objects such as `{"bytes":[128]}` with the original bytes in
order. This distinguishes invalid-UTF-8 names from each other and from all
UTF-8 strings.

Each name table lists at most 4,096 entries. Together the two tables retain at
most 1 MiB of name bytes, including both folded keys and original spellings.
If adding a name would exceed either limit, its occurrences contribute to
`unlisted_records` or `unlisted_properties` instead of a named row. Existing
rows continue to count normally. This budget is for retained names, not
framing buffers or temporary lookup keys. The inventory serialises with serde
for inclusion in an import report. A framing error returns that error instead
of a partial inventory.

## Fuzzing

`crates/altium-ascii/fuzz` holds a cargo-fuzz target that frames arbitrary input
with limits chosen by its first byte and takes the inventory twice. The byte
decoders and UTF-8 value check run on every property, including later duplicates
and properties with non-UTF-8 names. The named decoders run separately on the
first match for each UTF-8 name. The check verifies property counts, name sizes,
and the sum of name and value bytes (not framing bytes) against the chosen limits.
It also checks increasing record offsets, decoded value ranges, termination after
a framing error, and agreement between inventories. The scheduled run is described
in [Continuous integration](../testing/continuous-integration.md#scheduled-fuzzing).
The ordinary tests run the same check on synthetic seeds, their cut and changed
copies, and every input kept in `fuzz/regressions`. A focused test distinguishes
raw decoding of duplicate and non-UTF-8-named properties from named lookup.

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
