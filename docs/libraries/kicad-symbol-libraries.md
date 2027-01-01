# KiCad symbol libraries

PCBcraft can read KiCad symbol libraries, index them for search, convert their
symbols one at a time into native symbols and import chosen symbols into a
writable native library
([#338](https://github.com/tangency-labs/pcbcraft/issues/338)). On desktop,
**Parts Library › Share › Import › From KiCad…** opens a window to do so; see
[importing symbols from KiCad](#importing-symbols-from-kicad). Agents use the
`app.library_import_kicad_symbols` command; see
[the import command](#the-import-command). Footprints and 3D models aren't
imported yet. Persistent connections to external sources are left to a later
connector framework; see the
[library sources model](../design/library-sources.md#kicad-libraries-and-vendor-downloads).

The original files are only read, never changed.

## Importing symbols from KiCad

The import needs the desktop app and a writable folder library to import into.
**New library…** in the window makes one.

1. In **Parts Library**, open **Share › Import** and choose **From KiCad…**.
2. Click **Choose…** and pick a **Library file (.kicad_sym)** or a **Folder of
   libraries**, such as KiCad's own `symbols` folder. A folder lists the
   libraries in it: search by name and click one to open it, or press
   <kbd>Enter</kbd>. **Libraries | Symbols** at the top goes back to the list and
   keeps your selection until you open another library. Libraries in subfolders
   aren't listed. A `.kicad_symdir` folder is one library and opens directly, also
   when you pick a file inside it.
3. Search by name, description, keywords or footprint. Every word you type must
   match. Click a row, or press <kbd>↑</kbd> and <kbd>↓</kbd>, to see the symbol
   in the preview. This doesn't select it.
4. Tick the symbols to import, or click **Select all** for all listed ones. After
   a click on a row, <kbd>Space</kbd> ticks the previewed symbol and
   <kbd>Ctrl</kbd>+<kbd>A</kbd> all listed ones; they do nothing here while the
   search field or a button has the keyboard. One import takes at
   most 500 symbols.
5. Choose the library under **Into**. Imported symbols take its license, shown
   beside it, so pick a library whose license fits the KiCad library's.
6. Check the **Status** column, then click **Import**. The line below the table
   counts the symbols being written, and closing the window doesn't stop them.
   The window stays open; **Show in Parts Library** goes to the first imported
   symbol.

![The Import from KiCad window with a library open, three symbols selected and the preview of one of them.](../book/images/import-from-kicad.png)

The status is worked out for every selected symbol and for the one in the
preview, without writing anything:

| Status | What the import does |
| --- | --- |
| **New** | Imports it |
| **In library** | Skips it; the library already has the same symbol |
| **Differs** | Skips it; the library has a different symbol under the same ID |
| **Can't import** | Skips it; the preview and the tooltip say why |

For a symbol that differs, **KiCad | In library** shows either version, and
**Import as a copy** imports it under another ID. The library's own symbol is
never changed.

A PCBcraft library holds at most 32 MiB and 8,192 files. When the new symbols among
those selected don't fit any more, the line below the table says how much they
take and how much is left, and **Import** stays off. Select fewer, or make
another library: symbols of large microcontrollers can take tens of kilobytes
each, so a library per KiCad library works best. All of KiCad's
`MCU_ST_STM32H7` takes 38.6 MiB and needs two.

The **Can't import** filter lists the symbols that are known not to import: those
the library can't be read for, and those a selection or preview has refused so
far. Some refusals, such as a jumper pin group, show only then.

The window keeps the library as it was read until you close the window or open
another. What you preview is what is imported, even if KiCad saves the file
meanwhile. Open it again to see changes.

**KiCad footprint** in the preview is for information only. Recent libraries
aren't remembered.

## Reading a library

`pcbcraft_kicad::read_symbol_library` reads a packed library, one `.kicad_sym`
file. `pcbcraft_kicad::read_symbol_directory` reads an unpacked library: the
`.kicad_sym` files of a `.kicad_symdir` folder, one symbol per file, as KiCad 10
writes them. The caller passes each file's name and text. Files are read in
file-name order, so the same folder always gives the same library.

Each symbol is read or refused on its own. A broken symbol never hides the
others:

- A symbol that extends a missing symbol, or whose `extends` chain loops or is
  longer than 16 steps, is listed with the reason.
- In an unpacked library, a file that can't be read (too large, not
  well-formed, or not a symbol library) is listed under its file name with the
  reason. The other files are read. Such an entry may share its name with a
  symbol read from another file.
- A second symbol with the same name is left out and noted on the library.
- What the reader doesn't use is counted per symbol. Items that could carry a
  connection, such as an unknown unit item or a pin outside a unit, are counted
  separately, as in the [schematic import](../schematic/kicad-import.md#what-refuses-a-file).

A packed library is refused as a whole only when its file is larger than
64 MiB, isn't well-formed or isn't a symbol library. Either kind of library is
refused when it holds more than 2,000,000 items.

### Indexing a library for import

`SymbolIndex` in `pcbcraft_kicad::symbol_library` reads a library once, with the
same limits and notes as reading it whole, and keeps of each symbol only what a
search shows: its name, the symbol it extends, its description (`Description`,
or `ki_description` when that is blank), its keywords and its footprint, each at
most 2,048 characters, and where it is written. It also keeps the library's text.
A library therefore costs about its file size, however many symbols it has.

`SymbolIndex::read` reads chosen symbols in full: each one and the symbols up
its `extends` chain, and nothing else of the library. The result is exactly what
reading the whole library gives for those symbols, content revision included.

The index knows without reading a symbol whether its file can't be read or its
`extends` chain is broken. Other refusals, such as a jumper pin group, show only
when the symbol is converted.

`KicadSymbolLibrary` in `pcbcraft_engine::kicad_import::symbol_library::import`
holds an index and converts one symbol at a time, under the native IDs described
under [converting a symbol](#converting-a-symbol). The size of the other symbols
doesn't matter for converting one. `pcbcraft_storage::kicad::load_symbol_library`
reads a library from disk into one, on a worker.

### Symbols that extend another

A symbol that `extends` another draws with the drawing and pins of the symbol at
the end of its chain. Its jumper settings and De Morgan declaration come from
every symbol on the chain, as in schematic `lib_symbols`. In an unpacked library
a symbol may extend a symbol in another file of the folder.

Its fields are its own. KiCad 10, run as a black box (`kicad-cli sym upgrade`),
treats them this way when it saves a library:

| Field of the derived symbol | When the derived symbol doesn't write it |
| --- | --- |
| `Reference`, `Value`, `Footprint`, `Datasheet`, `Description` and custom fields | Empty; not taken from the parent |
| `ki_keywords`, `ki_fp_filters` | Taken from the nearest symbol up the chain that writes it |

The reader follows the same rule.

### Content revision

KiCad files carry no revision. Each read symbol keeps its written content as
one line of canonical s-expression text, followed by the content of every symbol
up its `extends` chain. `library_symbol_revision` in
`pcbcraft_engine::kicad_import::symbol_library` hashes that list with SHA-256
and writes it as `kicad-symbol-sha256-1:<hex digest>`:

- A different layout, such as other line breaks or indentation, keeps the
  revision. So does moving the symbol between a packed and an unpacked library.
- Any written change to the symbol, or to a symbol it extends, changes the
  revision. A change to the parent changes every symbol derived from it.
- A symbol that is read but refused for conversion has a revision too, so a later
  fix can be detected. A file of an unpacked library that can't be read has no
  content, so all such files share one revision.

The content revision is independent of the file format version and of the
native document's own `revision`.

## Converting a symbol

`convert_library_symbol` in `pcbcraft_engine::kicad_import::symbol_library`
converts one read symbol with the same rules as the
[schematic import](../schematic/kicad-import.md) uses for the symbols it places.
It returns the native symbol document and its parsed definition, the content
revision, and what was left out.

The native symbol keeps the **Datasheet** and **Description** fields as default
fields. A KiCad 6 description (`ki_description`) counts when `Description` is
blank. Values are kept up to 2,048 characters without control characters; a
changed value is reported.

Returned alongside it, for search and later footprint assignment:

- **Keywords** from `ki_keywords`, split at spaces.
- **Footprint** from the `Footprint` field.
- **Footprint filters** from `ki_fp_filters`, split at spaces.

The footprint and the filters are candidates only. Nothing checks that a
footprint's pads match the symbol's pins.

The native ID is made from the symbol's name. Names that differ only in case or
punctuation give the same ID. `KicadSymbolLibrary` keeps them distinct: symbols
whose names map to the same ID, such as `+3V3` and `-3V3`, each get `-` and six
hex digits of the SHA-256 of their exact name, so the IDs don't depend on the
order of the library.

A symbol is refused, with a reason that names what stopped it, when:

- it couldn't be read, such as a symbol with a broken `extends` chain;
- reading it, or a symbol up its chain, left out something that could carry a
  connection;
- it is a KiCad 10 power symbol whose net stays on its sheet (`(power local)`);
  native power symbols are global;
- it is a power symbol whose Value, which names its net, the conversion would
  shorten to 64 characters or clean up, as in the schematic import;
- it joins its own pins (a KiCad 10 jumper pin group, or *duplicate pin numbers
  are jumpers*), also through `extends`;
- the shared symbol conversion refuses it, as listed under
  [what refuses a file](../schematic/kicad-import.md#what-refuses-a-file):
  pins the native format can't hold, hidden power pins on ordinary symbols,
  alternate body styles that connect differently, or a symbol too large.

## The import command

The window and agents import through the same worker. An agent can open the
window with `app.library_open_kicad_import`, with the `path` of a library to
read at once, and use its controls as `ui.handles` targets named
`kicad_symbol_import:*`; see [live MCP](../mcp.md#live-mcp-in-the-desktop-editor).

`app.library_import_kicad_symbols` imports chosen symbols of a KiCad library into
a registered writable native library, in the desktop app:

| Parameter | Value |
| --- | --- |
| `source` | The destination's source ID |
| `path` | Absolute path of a `.kicad_sym` file or `.kicad_symdir` folder; a `.kicad_sym` file inside a `.kicad_symdir` folder selects the whole folder, so its symbols can extend symbols of the other files |
| `symbols` | 1 to 500 symbols by KiCad name, each with an optional `copy_as` native ID |
| `dry_run` | `true` reports what the import would do and writes nothing |

The library is read and the symbols are converted and written on a worker. Each
chosen symbol gets an entry in `library_editors.publication.kicad_import` with
its `name`, its `status`, the native `id` where it has one, the record's `file`
for a new symbol and the `reason` of a refusal, failed or unconfirmed write:

| Status | Meaning |
| --- | --- |
| `new` | Dry run only: the import would publish it |
| `imported` | Published as revision 1 of a new native symbol |
| `available` | The destination already has a symbol with this ID and the same content |
| `differs` | The destination has a symbol with this ID and other content; skipped |
| `refused` | Not imported, with the `reason` |
| `not_written` | Its write failed before it became visible, with the `reason`; the import went on |
| `unconfirmed` | It may be visible, but its write isn't confirmed; the import stopped there |
| `not_attempted` | Not tried: chosen after an `unconfirmed` symbol, or the app stopped waiting for the import |

Each imported symbol is an ordinary native symbol in format
`pcbcraft-symbol/9`. Its `source` record keeps where it came from: `kind` is
`kicad-symbol`, `reference` the [content revision](#content-revision) and
`locator` the KiCad file or folder name and the symbol's name, such as
`Device.kicad_sym:R`. The path is never stored. Like every native symbol, it
takes the destination library's license, so choose a destination whose license
fits the KiCad library's.

The new symbols must fit into the destination together, which holds at most
32 MiB and 8,192 files. Otherwise the whole import is refused, as is a dry run,
with what they take and what is left. The destination is read once and stays
locked until the import ends, so another publication into it is refused meanwhile.

An existing symbol never gets a new revision from an import, so changes made to
it after an earlier import are kept. Two symbols count as the same when only
their published revision and their `source` record differ; a changed name or
any other change makes them differ. To import a symbol that differs anyway,
give it a `copy_as` ID that the destination doesn't use yet.

A symbol is also refused when the KiCad library has no symbol of that name,
when its `copy_as` isn't a valid native ID or is already used in the
destination, and when another chosen symbol is imported under the same ID. So
repeating an import that saved a symbol under `copy_as` refuses that choice,
because the copy now uses the ID; it isn't reported as `available`.

While a symbol is `unconfirmed`, the next call, with or without `dry_run`,
verifies that symbol and imports nothing else, and other publications are
refused until it is verified. Verifying never writes. The symbol is confirmed
only when the destination's manifest still reads as it did and the symbol's file
holds exactly what the import wrote; the symbol's file and its folders are then
synced to disk. The manifest is compared, not synced. Otherwise, for
example when the file is missing, was renamed or holds something else, the
symbol is released and the destination is reloaded, so symbols saved earlier in
the same import appear in the library. When the reload fails, the folder now
holds another library or the library sources changed meanwhile, the notice asks
you to refresh the source first. Import again to see what the library holds:
saved symbols are reported as `available`. The summary is cleared when the
verification starts; the notice reports its result.

## Coverage

| Construct | Status |
| --- | --- |
| Packed library (`.kicad_sym`) | Read |
| Unpacked library (`.kicad_symdir`, one symbol per file) | Read; `extends` across files resolved |
| File format versions | KiCad 6 (`20211014`) to KiCad 10 (`20251024`) tested; newer files read as far as they go, with a note |
| `extends`, also over several steps | Resolved; missing parents and loops refused per symbol |
| Fields | Datasheet and Description kept as default fields; Reference prefix and Value as native defaults; keywords, footprint and filters returned beside the symbol; other fields not kept yet |
| `in_bom`, `on_board`, `exclude_from_sim`, `in_pos_files`, `dnp` | Read past; not kept as defaults yet |
| Units, common unit 0 | Converted, as in the schematic import |
| Alternate (De Morgan) body | Left out with a note when it connects like the normal body, or when `(body_styles demorgan)` is declared; refused otherwise |
| Other `body_styles` | Refused |
| Global power symbols (`power`, `(power global)`) | Converted with native power behavior |
| Local power symbols (`(power local)`) | Refused |
| Jumper pin groups, duplicate pin numbers as jumpers | Refused |
| Alternate pin functions | As in the [schematic import](../schematic/kicad-import.md#what-is-imported) |
| Drawings, texts, pin styles | As in the [schematic import](../schematic/kicad-import.md#what-is-left-out-and-reported) |
| Text boxes in symbols, embedded fonts and files | Left out |

## Test fixtures

The fixtures in `crates/kicad/tests/fixtures` are original, written for
PCBcraft; see the [fixture README](../../crates/kicad/tests/fixtures/README.md).
`symbols-kicad6.kicad_sym` is written by hand in KiCad 6 form. KiCad 10 saved it
as `symbols-kicad10.kicad_sym` and as the unpacked `symbols-kicad10.kicad_symdir`.
`symbols-broken.kicad_sym` holds the cases KiCad refuses to load, written by
hand.
