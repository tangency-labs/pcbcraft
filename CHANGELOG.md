# Release notes

## Unreleased

### 0.3.0 highlights

- Run DC, AC and transient analyses in the desktop [Simulation workspace](docs/schematic/simulation.md). Save probes and analysis settings with the project.
- Draw schematic buses and entries, follow page references across sheets and run electrical checks from Analyze. Deleting a symbol now keeps its wires by default.
- Route differential pairs and groups of nets, round track corners and check matched lengths. Connected tracks follow via drags, and you can hide individual nets’ airwires in each view.
- Edit board outlines and corner radii on the canvas, import SVG or DXF geometry and use driving dimensions to keep footprints spaced as you move them.
- Set rotation and board side in `pcb.place_assigned_footprint`. The command rejects placements that would short different nets.
- Dense copper pours refill faster and respond sooner to cancellation.
- KiCad imports now show progress and diagnostics, preserve multiline silkscreen labels and recognize project revision variables. Small board edits retain the generated board ID on reimport with the same schematic.
- KiCad board and project imports link STEP files by default. Choose **Embed STEP models** on desktop to keep a copy with the project for offline use.
- Align STEP models to footprints and packages in the desktop Parts Library. The bundled examples include 3D components.
- Compare bills of materials, review alternate parts and save assembly variants with field overrides and substitute parts.
- Generate assembly drawings and IPC-D-356A test netlists. Check exported Gerber and drill connectivity against the schematic in Manufacturing.
- Start from a project template and compare a board with an earlier copy. Desktop recovery now handles edits too large for a single journal entry.
- Run ERC, DRC and output recipes from the command line. The bundled CLI shares the desktop engine, so keep the two executables together when moving a portable installation.

**Compatibility.** Projects saved with newer features may require 0.3.0 or later to reopen.
Keep a copy before upgrading if you still use 0.2.0. The [command API](docs/automation/command-api.md)
has moved from version 1 to 4. Clients that pin the version should review the current command schemas before updating.

## 0.2.0 · 2026-12-05

- Schematic and PCB editing share a project and Undo history, with pinned footprints and a review step for board updates.
- PCB routing adds connected-track dragging with collision, clearance, and shove policies. Copper pours support circular tracks, and DRC names unconnected nets and explains refused fills.
- Fabrication output supports filled-zone Gerbers, optional Gerber X3 assembly layers, drill charts, and named placement origins. Boards and component models can be exported as a STEP assembly.
- Native libraries support revision-specific lifecycle assertions. KiCad import produces repeatable project files and preserves sheet text and text boxes.
- Home includes two example projects that open as unsaved copies. The desktop editor adds command search with **Ctrl+K** and clearer feedback when selection filters exclude objects.
- MCP adds read-only command discovery, compact catalogs, live editor screenshots and input, and structured results for commands.

[Downloads and release notes](https://github.com/tangency-labs/pcbcraft/releases/tag/v0.2.0) · [Detailed changelog at the v0.2.0 tag](https://github.com/tangency-labs/pcbcraft/blob/v0.2.0/CHANGELOG.md)
