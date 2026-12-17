# Release notes

## Unreleased

### 0.3.0 highlights

#### Workspaces and projects

- Open workspaces in tabs or split the window to work on a schematic, layout and 3D view side by side. Follow a schematic pin to its matching pads on the board or go back from a pad to its pin.
- Start from a project template or explore the new STM32 LED Controller example. All three bundled examples include embedded 3D components.
- Compare the current board with an earlier copy of the project and see the changes on the canvas.
- Save PCB view presets, dim inactive layers and hide individual nets’ airwires independently in each pane. Length fields accept expressions such as `1/16 in` and `1 in + 2 mm`.
- Desktop recovery can restore edits too large for a single journal entry. New diagnostic logs help investigate editor stalls, saves and MCP requests.

#### Schematics and simulation

- Run DC operating point, DC sweep, AC and transient analyses in the desktop [Simulation workspace](docs/schematic/simulation.md). Probe pins and wires, compare waveforms and save probes, playback speed and analysis settings with the project.
- Draw buses and bus entries, follow page references beside labels and sheet pins, or merge a child sheet back into its parent. Annotation supports per-sheet numbering and configurable ordering.
- Align and distribute symbols, add multiline notes, lines and rectangles, and export schematic PDFs with print styles independent of the editor theme.
- Wire drags reuse nearby geometry, and labels follow wires as they stretch. Deleting a symbol keeps its wires by default. The editor warns when an edit removes a named net’s last label.
- Run electrical checks from Analyze to find pin conflicts, unmatched hierarchical labels and no-connect errors.

#### PCB layout and routing

- Route differential pairs together, change layers with paired vias and adjust how the tracks leave the pads. Route groups of nets side by side and finish on existing open ends.
- Switch between 45° and 90° turns or round corners while routing. Select and edit circular tracks, or turn existing straight-track corners into tangent arcs.
- Measure routed length between pads and tune a track with a meander. Length-matching groups can span series components and set skew limits for differential pairs.
- Walkaround routing can narrow a track through a tight pad gap within the board and net-class limits. Dragging a via stretches its connected tracks, and rerouting can remove redundant loops.
- Import SVG or DXF artwork and outlines, resize board edges and curves on the canvas, and chamfer or round corners. Add QR codes to silkscreen.
- Place reference dimensions or use driving dimensions to keep footprints spaced as you move and rotate a group. You can also swap two parts or arrange footprints in a circle.

#### Copper and design checks

- Create a full-board plane for a chosen net, fill one zone on several layers, and split, merge, copy or subtract zones. Dense pours refill faster and respond sooner to cancellation.
- Set pad connections by net class, trim thin copper during refill and limit the area of isolated copper islands. Place via arrays and remove stitched vias as a group.
- Check plated-pad annular rings, hole spacing, solder mask slivers, silkscreen clearance around open vias and courtyard overlaps at different heights. Select a finding to frame the affected objects.
- Limit how far two nets run side by side, inspect reference copper under a track and estimate outer-layer microstrip impedance.

#### Parts, libraries and 3D

- Filter the Parts Catalog by manufacturer or package and compare two parts side by side. Inspect pins in the Symbol Editor table and resize a symbol body with its attached pins.
- Generate IPC-7351 land-pattern drafts, compare existing footprint pads against the calculated pattern and create circular pad arrays.
- Import STEP models into the desktop Parts Library and align them to footprints and packages. The 3D view loads components progressively and displays model colors on both sides of the board.
- Compare bills of materials, flag missing or conflicting part data and rank alternate parts. Assembly variants retain field overrides and pinned substitutes for offline use.

#### Import and manufacturing

- KiCad imports show progress and diagnostics, preserve multiline silkscreen labels and zone minimum thickness, and recognize project revision variables. Small board edits retain the generated board ID on reimport with the same schematic.
- [KiCad board and project imports](docs/schematic/kicad-import.md#step-models) link STEP files by default. Choose **Embed STEP models** on desktop to keep a copy with the project for offline use.
- The read-only Altium ASCII schematic reader can identify net membership on a single sheet. It does not import binary Altium projects.
- Check boards against portable fabrication profiles and capture output recipes with project and pour information. Export Specctra DSN designs, assembly drawings and IPC-D-356A test netlists.
- Gerber export preserves circular tracks as arcs. In Manufacturing, compare exported Gerber and drill connectivity with the schematic to find opens and shorts.

#### Command line and MCP

- Run ERC, DRC and output recipes from the command line. The bundled CLI shares the desktop engine, so keep both executables together when moving a portable installation.
- Headless MCP clients can render schematic, layout and 3D views to PNG and save a project in place or as a new copy.
- Automate schematic wire routing, move overlapping reference and value text, or tune both tracks of a differential pair together. `pcb.place_assigned_footprint` accepts rotation and board side and rejects placements that would short different nets.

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
