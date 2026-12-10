# Release notes

## Unreleased

- Define and review differential pairs in the schematic and PCB Rules dialogs or through MCP. Member net changes flag pairs for review. [#486](https://github.com/tangency-labs/pcbcraft/pull/486)
- Supported native track and via edits regenerate straight-via teardrops. Deleting or detaching an attachment removes its teardrop in the same Undo step. [#491](https://github.com/tangency-labs/pcbcraft/pull/491)
- The engine and MCP support reference-only dimensions anchored to board and footprint features. Edits that would lose or remap a reference require review. [#506](https://github.com/tangency-labs/pcbcraft/pull/506)
- **Analyze → ERC** and MCP share one schematic electrical rules report, starting with the no-connect rule. [#529](https://github.com/tangency-labs/pcbcraft/pull/529)
- The Footprint Editor can set assembly label position, rotation, and size. New exports use footprint format 21, which also supports windowed paste and assembly orientation. Published and pinned revisions retain their bytes. [#583](https://github.com/tangency-labs/pcbcraft/pull/583)
- Headless MCP can save an edited project as a new folder or archive with `file.save_as`. [#820](https://github.com/tangency-labs/pcbcraft/pull/820)
- **Parts Library → New → Library** creates the library directly in the selected empty folder. [#819](https://github.com/tangency-labs/pcbcraft/pull/819)
- Agents can estimate an outer-layer trace's impedance, effective Dk and delay per millimetre with `pcb.estimate_impedance`, bare or under solder mask. Height, Dk, copper and mask come from the stackup, each with its source, and the mask follows a stated cover rule. Inner layers and sections outside the validated scope are refused with reasons. A target band gets a keep, change or too-close decision only with an explicit error bound. See [Impedance estimate](docs/pcb/impedance.md). Part of [#257](https://github.com/tangency-labs/pcbcraft/issues/257).
- Release packages have stable download names so the README can link to the latest desktop builds. [#1025](https://github.com/tangency-labs/pcbcraft/pull/1025)

## 0.2.0 · 2026-12-05

- Schematic and PCB editing share a project and Undo history, with pinned footprints and a review step for board updates.
- PCB routing adds connected-track dragging with collision, clearance, and shove policies. Copper pours support circular tracks, and DRC names unconnected nets and explains refused fills.
- Fabrication output supports filled-zone Gerbers, optional Gerber X3 assembly layers, drill charts, and named placement origins. Boards and component models can be exported as a STEP assembly.
- Native libraries support revision-specific lifecycle assertions. KiCad import produces repeatable project files and preserves sheet text and text boxes.
- Home includes two example projects that open as unsaved copies. The desktop editor adds command search with **Ctrl+K** and clearer feedback when selection filters exclude objects.
- MCP adds read-only command discovery, compact catalogs, live editor screenshots and input, and structured results for commands.

[Downloads and release notes](https://github.com/tangency-labs/pcbcraft/releases/tag/v0.2.0) · [Detailed changelog at the v0.2.0 tag](https://github.com/tangency-labs/pcbcraft/blob/v0.2.0/CHANGELOG.md)
