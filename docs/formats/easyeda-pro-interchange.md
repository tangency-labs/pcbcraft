# EasyEDA Pro interchange overview

PCBCraft reads and writes EasyEDA Pro `.epru` row databases and `.epro2` project
archives. This page is the entry point; each direction has its own contract.

| Direction | What | Entry points | Contract |
|---|---|---|---|
| Import | PCB document to a standalone native board | Home, File → Import EasyEDA Pro…, `pcbcraft-cli import-easyeda`, MCP `project.import_easyeda_board`, live `file.import_easyeda` | [Reader and import](easyeda-pro-reader.md) |
| Import | Schematic pages to a native project, one sheet per page | the same entry points, for files with schematic pages and no PCB | [Schematic import](easyeda-pro-reader.md#schematic-import) |
| Export | Board to an `.epru` | File → Export EasyEDA Pro Board…, MCP `pcb.export_easyeda_pro`, `pcbcraft-cli export-easyeda` | [Board export](easyeda-pro-export.md) |
| Export | Every schematic sheet to `.epro2` or `.epru` | File → Export EasyEDA Pro Schematic… (`.epru`), MCP `schematic.export_easyeda_pro` (`.epru`), `pcbcraft-cli export-easyeda-schematic` | [Schematic export](easyeda-pro-schematic-export.md) |

## Shared rules

- **Reader is independent.** `crates/easyeda` decodes the files and knows nothing of
  the native model. The engine converts; storage writes; the CLI, desktop app and MCP
  only call them.
- **Import what can be imported, report the rest.** An import never fails as a whole
  because one item can't be represented. That item (a footprint and the components
  that use it, a pad, a track, a wire page, a symbol) is left out and listed in the
  report as `left out: ...` with the reason. Only failures that can't be tied to one
  item (an unreadable file, an unsupported layer stack, a coordinate that can't be held in
  nanometres, a component or wire-piece count over the native cap, or a board that fails
  native validation as a whole) refuse the import.
- **Export refuses, doesn't guess.** Data that would change connectivity, copper or an
  exact fabrication feature, or whose meaning is not confirmed, refuses the whole
  export with addressed reasons and writes nothing partial. Everything else that is
  left out or approximated is listed in the report.
- **Read-only inputs.** Imports never modify the source. CLI exports never overwrite an
  existing file; a desktop export replaces a file you choose in the save dialog, and refuses
  a destination inside the open folder project. A failed CLI import can leave a destination to verify or
  recover; see [CLI project creation and recovery](easyeda-pro-reader.md#cli-project-creation-and-recovery).
- **Deterministic.** The same source gives the same project identities, and the same
  project gives the same output bytes.
- **Sources.** Written from the public EasyEDA Pro format reference and black-box
  inspection of user-supplied files; no EasyEDA or other EDA source was read. See
  `ATTRIBUTION.md`.

## Verification status

Import is exercised by synthetic fixtures and, for connectivity, by comparison with
nets computed from private sample projects. Export is checked by reading the output
back with the reader; that EasyEDA Pro itself opens the files is **not verified**.
Each contract page lists its unconfirmed areas.
