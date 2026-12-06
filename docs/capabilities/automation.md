# Automation capabilities

## Automation

### Available

- [Read-only headless MCP sessions](../mcp.md) and the headless command catalog with a command API
  version and a catalog revision in discovery, and a published error code on failed project commands
  and live requests.
- The desktop live connection runs every project command except headless-only ones (the KiCad
  import) with shared undo, plus window commands for
  schematic and PCB views, workspaces, footprint selection, named arrangements under File → Layouts,
  windows, panels, preferences, Home, in-place Save, Save As/Open to an explicit path without the
  picker, and `inspect_editor` with file location and job results.
- Opt-in Assistant chat with installed ACP agents (Claude Code, Codex and others) or
  OpenAI-/Anthropic-compatible model endpoints, running the same commands with SolidCraft's
  permission modes and approvals.
- [Edit transactions](../mcp.md#edit-transactions) apply 1–256 supported edits as one Undo step
  in live and headless sessions. If a step fails, the response identifies its index and nothing changes.
- [`pcb.set_property`](../mcp.md#set-a-property-on-board-objects) sets a common width on straight
  tracks selected by UUID or board object query, with matched, changed and already-correct counts
  and an optional all-or-nothing cap. Table and relative edits are not supported.
- Endpoint keys in the system keychain.
- Read-only `project.export_netlist` writes the schematic's components, logical terminals and nets
  across all sheets as a deterministic [JSON netlist](../formats/netlist-format.md), `project.compare_netlist`
  reads an export back to compare counts and connectivity, with notes for annotation or net-metadata
  changes, and `pcb.export_netlist` writes one board's accepted components, pads and nets as JSON
  format 2.

### Remaining scope

- Headless sessions are separate from the open GUI.

## Implementation notes

The engine's [object-query API](../design/object-queries.md) provides bounded boolean
syntax and read-only filtering of straight tracks, circular arcs and through vias
by kind, layer, or net on an explicitly addressed board snapshot. Parsing also
accepts other selectors and exact numeric property comparisons; this evaluator
does not apply them. The Rust API does not expose object selection, paging, area
predicates or search UI.

Native live MCP also provides [named UI targets and queued input](../automation/ui-automation.md)
for demonstrations and interaction automation. Common chrome adapters and project
canvases publish targets; specialized widgets may still require coordinates.
`ui.project` turns a model point in a schematic, PCB or definition view into
window coordinates for a click. `ui.resize` requests a reproducible native window
size before a recording, and `ui.window` reports the measured result.
`ui.screenshot` returns a size-bounded PNG of the main editor window, or one view
cropped from it, as MCP image content with the view's model-to-pixel mapping;
rendering without the editor window remains open ([#638](https://github.com/tangency-labs/pcbcraft/issues/638)).
Pointer, key, text and scroll operations use normal UI handling and report
completion or cancellation through a bounded ticket. Input supports the original
native window, its split panes and detached editor windows. This does not record
video.
