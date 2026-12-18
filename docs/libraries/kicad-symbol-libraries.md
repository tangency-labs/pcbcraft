# KiCad symbol libraries

PCBcraft can read KiCad symbol libraries, convert their symbols one at a time
into native symbols, and offer a library for browsing in Parts Library and the
Parts Catalog. This is part of the read-only KiCad library connector
([#338](https://github.com/tangency-labs/pcbcraft/issues/338)). Placing a
symbol from a KiCad library and pinning it into the project follow in a later
step, as the
[library sources model](../design/library-sources.md#kicad-libraries-and-vendor-downloads)
describes.

The original files are only read, never changed.

## Adding a library

On desktop, **Add library › KiCad symbol library…** in Parts Library opens a
file picker for `.kicad_sym` files. Choosing a packed library file adds it;
choosing any file inside an unpacked `.kicad_symdir` folder adds the whole
folder. A live client does the same with `app.library_source` and an `add`
action whose `path` names the file, the folder or a file in it. The browser app
doesn't read KiCad libraries.

The library is read on a worker and becomes a source like a native folder:

- **Name and ID.** It is named after the file or folder without its extension,
  such as `Device`, with the library ID `kicad-` and the name's native ID, such
  as `kicad-device`. The license reads *Not stated; see the KiCad library's own
  terms*, because KiCad files don't state one.
- **Symbols.** Every symbol that [converts](#converting-a-symbol) is offered as
  revision 1 of a native symbol under its native ID. Symbols whose names map to
  the same ID, such as `+3V3` and `-3V3`, all get `-` and six hex digits of the
  SHA-256 of their exact name, so the IDs don't depend on the order of the
  library. A refused symbol is left out and named with its reason in the
  source's problems, after what the library as a whole left out. A library
  without symbols loads with the problem *the library has no symbols*.
- **Browse only.** Search, preview and the source's problems work as for a
  native library. The Parts Catalog's **Place** stays disabled, and placing a
  symbol or validating a part that uses one is refused with *Symbols from a
  KiCad library can be previewed but not placed yet.* `library.list_sources`
  reports that text as the source's `placement_refusal`.
- **Changes.** The catalog keeps no revision history for a KiCad library, so
  after an edit **Refresh** shows the changed symbol rather than a conflict.
- **One ID, one library.** Another library with the same library ID, such as
  `Device.kicad_sym` from another KiCad version or a native folder, is refused
  with *Another loaded library already uses the ID …*, whichever loads first and
  also through `library.load`. Otherwise the two would hide each other's
  symbols as conflicts, or the native symbols couldn't be placed.
- **Files.** The registration keeps only the path, and its extension marks it
  as KiCad, so a native library folder can't end in `.kicad_sym` or
  `.kicad_symdir`: **Add library**, **Relocate**, **New library** and bundle
  installation refuse such a folder. A native folder registered under that name
  by an earlier version loads as KiCad; rename it, **Remove** the entry and add
  the folder again.
  **Relocate** and **Delete** are refused, and **Remove** only takes the
  library off the list. A library may hold at most 64 MiB, and an unpacked one
  at most 8,192 symbol files; a file that can't be opened or isn't UTF-8
  refuses the library. Its converted symbols must fit a native source: 32 MiB,
  and 8,191 symbols beside the manifest. The largest library bundled with
  KiCad 10, `MCU_ST_STM32F4`, converts to 10.4 MiB.
- **Copies.** **Edit copy** makes an editable native copy under a new identity
  in a writable library, as for any read-only source. The copy keeps the
  library's *Not stated* license until it is changed.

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
punctuation give the same ID; a caller converting several symbols must keep
them distinct.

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
| Drawings, texts, pin styles | As in the [schematic import](../schematic/kicad-import.md#what-is-left-out-and-reported) |
| Text boxes in symbols, embedded fonts and files | Left out |

## Test fixtures

The fixtures in `crates/kicad/tests/fixtures` are original, written for
PCBcraft; see the [fixture README](../../crates/kicad/tests/fixtures/README.md).
`symbols-kicad6.kicad_sym` is written by hand in KiCad 6 form. KiCad 10 saved it
as `symbols-kicad10.kicad_sym` and as the unpacked `symbols-kicad10.kicad_symdir`.
`symbols-broken.kicad_sym` holds the cases KiCad refuses to load, written by
hand.
