# Altium ASCII reader

`crates/altium-ascii` (`pcbcraft-altium-ascii`) reads Altium's plain-text (ASCII)
schematic saves. It is read-only: it takes any buffered input and never writes
it. It is the base for importing such saves; it does not yet create PCBCraft
documents, and nothing in the editor, CLI or MCP calls it yet.

Altium import ([#567](https://github.com/tangency-labs/pcbcraft/issues/567))
follows the path the [KiCad schematic import](../schematic/kicad-import.md)
set: a format reader that knows nothing of PCBCraft's model and is independent
of the GUI and CLI, like `crates/kicad`, then the engine's validated, atomic
import with its report of what was left out. This crate is the reader's first
layer; converting records into a project is later work on that shared path.

## Supported input

Schematic sheets saved by Altium Designer 25.7.1.20 with File > Save As and the
"Advanced Schematic ascii" save type. The unit tests also exercise a 5-line
excerpt from a public MIT-licensed Altium Designer 19 "Advanced Schematic ascii"
sample (see [Sources](#sources)). Board (`.PcbDoc`) ASCII saves are a follow-up
in #567 and are not claimed here.

## Records and properties

A save is a sequence of records, each a list of `NAME=VALUE` properties separated
by `|`. One property, chosen by the dialect, names the record's kind. We ran the
reader on 57 schematic saves made with the version and save type above. In all
57, the file is text with CR LF line breaks and the first line is a header. In
43 of them, every later line is one record that starts with `|`. The other 14
also hold the records that continue over several lines, described under "Not
supported yet" below, and the reader stops at the first of those.

The framer also accepts three layouts that none of the 43 cleanly framed
schematic saves contains. They are covered by synthetic tests only:

- a record that starts a line without a leading `|`;
- several records on one line, where a second record-kind property starts the
  next record;
- a text value, of a property the dialect marks as multi-line, that holds raw
  line breaks; the record continues on the following lines until a line starts
  a new record. Raw line breaks of this kind were seen in a board ASCII save. In
  the schematic saves, a three-line text frame and a three-line note were each
  written on one line.

Both CR LF and LF line breaks are accepted, and blank lines between records are
skipped. Values stay raw bytes at this level.

Not supported yet: some sheets hold records that continue over several physical
lines whose continuation lines contain `|` but no `NAME=VALUE` property. The
framer does not merge those continuation lines into the preceding record.
Because the first physical line of such a record is syntactically valid on its
own (and its last property is not marked multi-line), `Records` can yield that
initial fragment as a record before reporting `FrameError::PropertyWithoutValue`
on the continuation line (the next line). Callers that require all-or-nothing
framing must discard partial results once an error is returned. Supporting
these continued records is follow-up work.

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
yielded before errors in later records; for an unsupported continuation record,
its first physical line can also be yielded as a record fragment before the
error is reported on the next line. Parsing stops at the first error.

## Sources

### Private black-box observations (Altium Designer 25.7.1.20)

The framing rules were worked out by black-box inspection of ASCII saves we made
ourselves with Altium Designer 25.7.1.20: first a board save, then, for the
schematic claims on this page, a small trial sheet drawn for the purpose, a
three-line text frame, a three-line note and the sheets of our own board
projects. Only the saved files and Altium's user interface were used; no public
format description of these saves was used.

The reader was written from those observations and its own tests. It was not
written from Altium implementation material (SDK, scripting interfaces or
program internals), nor from the source code or developer documentation of other
programs' Altium importers, including GPL EDA tools. None of the saves exported
by us is in the repository.

### Public test excerpt (Altium Designer 19, MIT)

Most unit tests in `crates/altium-ascii/src/framing/tests.rs` use small
hand-written synthetic inputs. One test checks the header and the first four
record boundaries against a verbatim 5-line (997-byte, CR LF) excerpt — 1-based
lines 1–5 only — of
[`samples/Altium Designer/Sample Schematic Sheet.SchDoc`](https://github.com/github-linguist/linguist/blob/4e8c36402612d0a9bb83f42fdd5da2c9764fad06/samples/Altium%20Designer/Sample%20Schematic%20Sheet.SchDoc)
from `github-linguist/linguist` at commit
`4e8c36402612d0a9bb83f42fdd5da2c9764fad06`
([PR #4538](https://github.com/github-linguist/linguist/pull/4538), authored by
Jeremy Blum `@sciguy14` in Altium Designer 19,
[MIT License](https://github.com/github-linguist/linguist/blob/4e8c36402612d0a9bb83f42fdd5da2c9764fad06/LICENSE),
`Copyright (c) 2017 GitHub, Inc.`; see [ATTRIBUTION.md](../../ATTRIBUTION.md) for
the full MIT notice).

This 5-line excerpt is the only Altium-written content in the repository;
nothing was exported by us, and nothing else from that file was copied or
imported.

## Values

Callers choose a decoder for a property's raw bytes; the reader does not infer
units from the property name. The examples below illustrate the accepted value
syntax, not additional supported file types. Lengths retain the exact source
value in native units; angles round once after checking the exact input range.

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

## Single-sheet net membership

`schematic_nets::read_schematic_nets` returns a sorted map of net names to
sorted `(component designator, pin number)` membership. It reads complete
point-to-point connectivity on one integer-grid sheet without converting units.
The electrical pin end, not the end at the symbol body, must meet a wire end.
Coincident wire ends connect. If wires share a listed vertex that is not an end
of every touching wire, the reader requires a junction there. Crossing segments
with no listed vertex do not connect. A power marker on a wire vertex names the
connected group. Otherwise the name uses the lexicographically first component
and its pin number (`NetC7_1`, for example). If that component has more
than one pin in an unnamed group, the reader rejects the sheet.

This is not a general importer: net labels, ports, buses, hierarchical sheets,
unsplit segment attachments, unconnected pins and single-pin groups, and
name-only merging of disconnected groups are outside this reader. Geometry
verified here is limited to supported passive pins, directions 0°, 90°, and
180°, and orthogonal wires. Mirror behavior, component kinds, electrical pin
types, fractional coordinates, physical scale, multiple units or alternate
displays, and case folding of net names are not established by this slice, so
disconnected groups whose names differ only by ASCII letter case are refused
rather than merged or kept apart. Ambiguous joins, conflicting names, and
unsupported record kinds fail without returning a partial netlist. The sheet
limit is 100,000 data records and 200,000 wire vertices (2 to 4,096 per wire),
in addition to the framer's per-record limits.

## Reporting incomplete objects

`known_loss` lets a caller flag incomplete records by kind and either a true
flag or a missing property. Its synthetic board tests model TrueType text
without font data and board regions without outline vertices. These are test
scenarios, not verified board export rules. There are no built-in rules.

For a match, the caller skips the ASCII object. The router asks each
`ReplacementSource` in order and records the first source to supply outlines
in nanometres. For `RegionWithoutVertices`, the router skips sources whose
outlines contain no points and tries the next source. If no source supplies
a replacement, the report marks the object `source_lossy` with
its kind, byte offset and line, and `can_sign_off()` returns false. The tests
use stand-ins for a binary board and Gerber X2 and STEP exports; no replacement
reader is implemented. Unmatched records stay on the normal reader path.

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

`crates/altium-ascii/tests/ascii_board_size.rs` generates a synthetic workload
in memory, not an exported `.PcbDoc` or a test of board import. It uses a test
`KIND` dialect with tracks, arcs, pads, vias, two-line texts, regions with
vertices, components sharing a line with an unknown record, and records without
a leading `|`. The test frames the records, decodes the selected properties,
takes the inventory and serialises it as JSON. It checks the counts, including
unknown records and unread track properties.

By default the target size is 2 MB and only correctness is checked. Setting
`PCBCRAFT_ALTIUM_ASCII_BOARD_MB` (1–200 decimal MB, rounded up to whole groups)
also requires at least 20 MB/s, at most 60 seconds for reading including the
report, and at most 2 GB peak resident memory including the input. The latter
requires Linux `/proc/self/status`. Run the full size in an optimised build:

```sh
PCBCRAFT_ALTIUM_ASCII_BOARD_MB=200 cargo test --release -p pcbcraft-altium-ascii --test ascii_board_size -- --nocapture
```
