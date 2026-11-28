# Import one Altium ASCII schematic

Export one self-contained `.SchDoc` with Altium Designer’s **Advanced Schematic ascii** filter. To make a new editable PCBCraft project:

```text
pcbcraft-cli import-altium example.SchDoc example.pc
```

Use a destination without `.pc` to create a native project folder instead. The command does not change the input or overwrite an existing destination. It writes only after the new project’s native pin connectivity has been checked against the source geometry. A project includes its generated terminal-only symbol definitions, so it can reopen offline.

Headless MCP also offers `project.import_altium_schematic`. Pass the file’s UTF-8 text in `text` and optionally a `name`. A successful command replaces the headless session’s project in one undoable operation, and returns `revision` and `report`. `report` contains `{what, count}` entries for intentional omissions or substitutions. The descriptions are meant for people and may change. An open editor does not run this command.

## What this slice keeps

- References, terminal identities and supported positions of unmirrored, single-unit symbols on one orthogonal sheet.
- Wire-end and pin-end connections to segment middles; plain interior crossings stay separate. Labels and power ports with matching ASCII names join even across disconnected wires. The converter uses one deterministic spelling for case variants; it does not claim to reproduce Altium’s choice of spelling.
- Named single-pin nets and isolated pins. Unnamed groups retain pin membership; PCBCraft presents them using native automatic names.

The converter reconstructs symbols from their terminals rather than importing graphical bodies or external model links. It reports omitted annotations and graphics, substituted power-port graphics, and other supported substitutions. Binary/legacy-encoded inputs, hidden electrical pins, mirrored or multi-unit symbols, hierarchy, buses, ambiguous contacts, and unrecognized record kinds are refused rather than guessed. This is schematic-only; it does not convert boards or perform PCB placement. The input limit is 8 MiB of UTF-8 text, with lower limits on individual object counts.

The [ASCII reader notes](formats/altium-ascii-reader.md) document the record and connectivity subset. Geometry assumptions came from black-box observations of Altium Designer 25.7.1.20. The checked-in fixture is invented for tests: it is not an Altium-produced export or a production design. An independent native-fixture comparison is not implied by those tests.
