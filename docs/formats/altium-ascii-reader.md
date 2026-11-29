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
"Advanced Schematic ascii" save type. Board (`.PcbDoc`) ASCII saves are a
follow-up in #567 and are not claimed here.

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
framer does not split these records; it stops with an error at the first such
line. Supporting them is follow-up work.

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

## Sources

The framing rules were worked out by black-box inspection of ASCII saves we made
ourselves with Altium Designer 25.7.1.20: first a board save, then, for the
schematic claims on this page, a small trial sheet drawn for the purpose, a
three-line text frame, a three-line note and the sheets of our own board
projects. Only the saved files and Altium's user interface were used; no public
format description of these saves was used.

The reader was written from those observations and its own tests. It was not
written from Altium implementation material (SDK, scripting interfaces or
program internals), nor from the source code or developer documentation of other
programs' Altium importers, including GPL EDA tools.

The tests use small hand-written inputs. No file written by Altium is in the
repository.
