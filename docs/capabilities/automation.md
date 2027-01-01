# Automation capabilities

## Automation

### Available

- [Cancellable design checks](../mcp.md#design-check-progress-and-cancellation) with stage
  progress in headless and live MCP.
- [Paged project inspection](../mcp.md#inspecting-large-projects) for schematic terminals, board
  tracks, vias and chunked full project summaries through live and headless MCP.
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
- Endpoint keys in the system keychain.
- [Review comments](../review-comments.md) pinned to schematic and board objects, with replies and an open
  or resolved state, through `comment.*` commands. In the editor, the Comments card lists them and markers show them on
  the canvas.
- Read-only `project.export_netlist` writes the schematic's components, logical terminals and nets
  across all sheets as a deterministic [JSON netlist](../formats/netlist-format.md), and
  `pcb.export_netlist` writes one board's accepted components, pads and nets as JSON format 2.
- Read-only [`project.compare_netlist`](../formats/netlist-format.md#comparing-several-netlists)
  compares 2 to 8 PCBCraft netlists against the first, optionally including the open project.
  A full report lists each net and the terminals on that net with `same`, `differs` or
  `missing` per input; a terminal that no input lists on a net, such as one only in
  `unconnected`, has no terminal row. `pin_map`
  compares two mirrored twin boards by declared pin pairs and exact net names.
  `pcbcraft-cli compare` compares files and saved projects without an editor. It exits 0 for
  identical inputs, 1 for differences (including notes), and 2 for refused inputs. With
  `--pin-map` it exits 0 when every mapped pair agrees, even if the exports differ elsewhere,
  1 when a mapped pair differs, and 2 for refused inputs.

- `pcbcraft-cli check` runs ERC and DRC with exit statuses for CI and an optional JSON report,
  `pcbcraft-cli export` writes a saved output recipe's ZIP, and `pcbcraft-cli print-set` writes a
  saved print set's PDF. They leave the project unchanged. See
  [checks and outputs from the command line](../automation/command-line-checks.md).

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
headless MCP renders a [schematic sheet or the PCB layout](../automation/headless-mcp.md#pictures)
without the editor window. A picture of symbol definitions without the window remains open ([#638](https://github.com/tangency-labs/pcbcraft/issues/638)).
Pointer, key, text and scroll operations use normal UI handling and report
completion or cancellation through a bounded ticket. Input supports the original
native window, its split panes and detached editor windows. This does not record
video.
