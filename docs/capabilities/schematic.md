# Schematic editing capabilities

## Schematic editing

### Available

- Up to 64 flat or hierarchical sheets with create/rename/delete and A4–A0 landscape/portrait paper
  (sheet Properties, Browser **Paper** menu or `sheet.set_page`), drawn on a uniform theme-following
  canvas by default (under a shared Craft theme, an opaque sheet with a shadow over the theme's backdrop) with a frame (sheet Properties, Browser **Frame** menu or `sheet.set_template`):
  the Default border, zone markers and parameter-filled title block, or a plain border.
- Appearance preferences offer optional paper shading and per-theme sheet/canvas colours, while the
  canvas around it stays editable and keeps its grid unless **Show grid outside paper** is off.
- Fit and Home cards frame the paper, and older sheets get paper around their drawing on open.
- Project and sheet parameters (`@project.Revision`, `@sheet.Title`) edited in Properties with
  nothing selected or through `parameter.set`/`parameter.list`/`parameter.resolve`, with sheet
  values defaulting to the project's, and read-only built-ins (`@instance.Name`, `@instance.Page`,
  `@instance.Pages`), S placement, body/title movement and four-corner resizing with attached-wire
  previews, double-click entry/Alt+Backspace return, synchronized child labels/parent pins and
  explicit inter-sheet connectivity, explicit command targets, independent pane navigation and
  shared undo/save/reopen.
- Compact/expanded selection properties with atomic reference/value/orientation and unit-aware X/Y
  edits for selected symbols, attached-wire movement and read-only terminal/library details.
- place, rotate, mirror horizontally or vertically about the symbol center with attached wires, edit
  standard/custom component fields and population/exclusion attributes, move/delete symbols.
- edit references, values, component fields and footprint assignments on several components as
  one undo step, with a dry run listing every change (`part.set_fields`).
- attach [BOM-only parts](../editor-guide.md#bom-only-parts) such as screws to a component in its
  Symbol Properties or with `part.set_fields`; they stay out of the netlist and go with the component.
- a component table (Capture → Modify → Edit Component Fields) with one row per physical component,
  display-only filter and column sort, and a grouped field or footprint edit that is previewed
  before it is applied as one undo step; agents read the same rows with `part.inspect_fields`.
- rotate a quarter turn or mirror a multi-item selection (symbols, wires, net labels, buses, bus
  entries, hierarchical labels and sheet pins) as one undoable edit about the selection center,
  snapped so pins stay on the grid; labels turn their facing and sheet pins stay on their outline.
- Independently drag reference/value/custom text with per-unit visibility, name display, physical
  size/alignment/rotation, offsets and automatic-layout reset.
- Local/global net labels with automatic orientation away from snapped pins and upright default
  global text, sheet-local [bus labels](../schematic/net-labels.md#buses) such as `D[0..7]` that
  group the member nets D0–D7, plus global power/ground anchors, named inspection, shared GUI/MCP commands and
  undo/save/reopen.
- Bus wires and 45° bus entries (Connect → Bus and Bus entry), drawn on the grid, moved, turned
  and deleted through shared GUI/MCP commands, exported to PDF and imported from KiCad. A bus
  joins no net; inspection and ERC report entries whose wire names no single member of the bus.
  Buses and entries are part of the shared selection, so Select All, boxes, group Move, Mirror,
  Delete, Copy/Cut/Paste and Move to New Sheet take them along with wires and labels.
  See [bus wires and entries](../schematic/net-labels.md#bus-wires-and-entries).
- Free text notes on sheets (Capture → Text or T): one line in the symbol stroke font with height,
  quarter-turn rotation and alignment, edited in Properties, moved, rotated, mirrored, deleted,
  copied across sheets and exported to PDF through shared GUI/MCP commands and a Text selection
  filter. See [text notes](../schematic/sheet-text.md).
- Standalone lines and rectangles on sheets (Capture → Line and Rectangle) with no electrical
  meaning: solid, dashed or dotted at 0.01–2 mm, picked below electrical objects, dragged by their
  line or handles, edited in Properties, moved, mirrored, deleted, copied across sheets, imported
  from KiCad sheet polylines and rectangles and exported to PDF through shared GUI/MCP commands
  and a Graphics selection filter. Circles, arcs and fills are not available. See
  [lines and rectangles](../schematic/sheet-graphics.md).
- M/Disconnect and Move picks a selected or hovered symbol and preserves old wiring for replacement.
- M moves a selected whole wire or mixed group while disconnecting contacts to unselected objects
  and preserving internal connections/no-connect markers.
- G and group dragging retain external connections.
- Modify menu and canvas context menu Align and Distribute line up or space selected symbols on the grid in one undo step,
  moving ground stubs with their symbols, sliding T-junctions along rails and refusing connectivity
  changes unless MCP allows them. See [align and distribute symbols](../schematic/align-distribute.md).
- **Find and Replace…** and `schematic.replace_text` change text in labels, notes, values and
  fields on one sheet or all of them. The window first shows the changes and names nets the new
  text joins or splits; the command does so with `dry_run: true`, and edits at once without it. See [find and replace text](../schematic/find-and-replace.md).
- **Label Pins…** in the Modify menu and the symbol's context menu, and `schematic.label_pins`, add a
  short wire and a local, global or hierarchical label to many pins of one symbol in one undo step.
  Connected, no-connect and blocked pins are left alone and names that join nets are listed. See
  [label pins](../schematic/label-pins.md).
- **Swap Unit…** in the symbol's context menu and `schematic.swap_units` exchange two units of one
  component that its symbol declares equivalent, with a preview of the pins and pads that change,
  in one undo step. Drawings and wires stay in place. See [swap units](../schematic/swap-units.md).
- `schematic.place_fields` (MCP) moves reference and value text that covers parts, pins, wires,
  labels or other text to a clear spot around its symbol in one undo step, and reports text with no
  clear spot; `dry_run` previews it. See [place symbol fields](../schematic/place-fields.md).
- Drawing-bound overlap warnings with compact amber counts, reference tooltips and a right-click
  chooser for hidden symbols; agents read the same groups with
  [`schematic.check_overlaps`](../automation/board-commands.md#overlapping-symbols).
- Directional boxes, modifier selection, Ctrl/Cmd+A Select All on the current sheet respecting
  Selection filters, and group move/delete for components, wires, named-net anchors,
  hierarchical sheet symbols with their pins, hierarchical labels and sheet pins.
- System clipboard copy/cut/paste and duplicate across panes/windows/instances, pinned native
  definitions and package intent, rotation, reference/net-name options and one-step undo.
- Explicit plain-text conversion to local/global net-label groups.
- Complete hierarchical subtree/interface clipboard, independent duplication or explicitly selected
  cut relocation, stable cached previews and pan/zoom.
- A read-only list of nets that cross sheets, with pages and how each arrives (Net Inspector
  **Across sheets**, `nets.sheet_overview`).
- Standalone [reusable schematic blocks](../schematic/reusable-blocks.md) (`.pcblock`,
  `pcbcraft-block/1`) in the engine and headless MCP: `schematic.capture_block` captures a sheet
  subtree or selection with pinned native definitions for offline use, and `schematic.insert_block`
  previews (`dry_run: true`) or inserts independent copies with fresh references, isolated local
  nets, preserved ports/global/power anchors and one-step undo.
- Optional [page references](../schematic/page-references.md) beside global labels, hierarchical
  labels and sheet pins, on the canvas and as links in the project PDF.
- A read-only, paged list of one sheet's items, optionally only those in a rectangle and of chosen
  kinds, each as project inspection reports it (`schematic.inspect_sheet`; see
  [sheet inspection](../automation/board-commands.md#sheet-inspection)).

### Remaining scope

- Desktop UI actions, live-editor execution and linked/repeated reusable block instances remain
  deferred.
- Repeated child instances remain deferred.
- Drawing that inter-sheet flow on the root sheet:
  [#287](https://github.com/tangency-labs/pcbcraft/issues/287).
- Remaining group G-drag: [#44](https://github.com/tangency-labs/pcbcraft/issues/44).
- Template editing and logos: [#46](https://github.com/tangency-labs/pcbcraft/issues/46).

## Wiring

### Available

- Orthogonal routes with a held-Ctrl grid override.
- Direct starts at unconnected pins/free ends, W at the pointer and cached magnetic targets.
- Segment drag/G and Delete.
- Corner/free-end/shared-junction handles.
- Pin/endpoint/segment attachment.
- Exact part/wire drop contacts and two-pin insertion into straight runs.
- Overlap/return healing and new-route loop replacement, enabled by default with a saved Auto-heal
  wires toggle in Preferences → Schematic and the Modify menu.
- Slice, Heal and Delete in the ribbon.
- Contextual Break releases one or both attached ends, with free movement of detached straight
  pieces, guarded departure and reconnection on return.
- `schematic.route_wire` (MCP) joins two pins with a wire routed around symbol bodies, labels,
  other pins and wires, reports each crossing it makes and whether it joins two named nets, and
  refuses when no clear route exists near the pins; `dry_run` previews the report.
- Placing or moving a part connects pins that land exactly on another part's pin, with the pins
  marked while dragging. Joining two nets asks first (`connect_pins` and `join_nets` in MCP), and
  so does moving or resizing a sheet symbol, or moving a sheet pin, onto another net.
- **Join at Crossing** on two selected wires connects them at one ordinary crossing with a
  junction, after a preview of the nets that join (`schematic.join_wires`, with `dry_run`).
- A selected wire’s **Net appearance** in Properties sets the color and width for all wires on
  that logical net, with width shown as a percentage of the default stroke. The same commands
  are available through MCP.
- Shared undo and headless MCP commands.
- [Clean Up Wires…](../schematic/wire-cleanup.md) in the Modify menu and the wire context menu, with
  before/after drawings and bend and crossing counts, and read-only `schematic.preview_wire_cleanup`
  with `schematic.clean_up_wires` in the engine and live/headless MCP: selected wires are redrawn
  between their unchanged endpoints around symbols, labels and other wires in one undo step.
  Cleanup never makes the selection's weighted cost worse, except to leave a drawn shape or
  pin, and both replies list the selected wires still through a symbol body or over a pin.
- [Wire locks](../schematic/wire-cleanup.md#locked-wires) through `schematic.set_wires_locked` in
  the engine and live/headless MCP: one undo step, saved on the wire, and skipped and reported by
  wire cleanup.

### Remaining scope

- Wire cleanup tries routes with at most two bends; unselected and locked wires stay fixed.
- Lock Wire and Unlock Wire editor menu items and a marker on locked wires. Only wire cleanup
  reads the lock; other wire edits ignore it.
- Ambiguous contacts and edits beyond healing's complexity limits are refused.
- Loops with intermediate pins or branches are preserved.

## Designator locking

### Available

- Part-instance **Lock designator** in compact/expanded Properties.
- Shared GUI/live/headless command with non-mutating document-change preview, explicit boolean
  inspection, lock-preserving clipboard and folder/archive reopen, one-step undo.
- Manual reference edits remain available.

### Remaining scope

- There is no separate unit-letter lock.

## Package completion

### Available

- [Explicit sheet or project scope](../libraries/symbol-schema.md#complete-loose-packages), dry run, exact pin
  correspondence, locked-owner skipping and one undo step through headless/live MCP.

### Remaining scope

- Units do not move between two components by hand.

## Schematic annotation

### Available

- [`annotate.preview` and `annotate.apply`](../schematic/annotation.md) in the engine and live/headless MCP, with
  sheet, project or part-instance scope, Browser page order, selectable within-sheet traversal and part-center or
  designator-anchor ordering, lock-aware gap filling, full renumbering of unlocked parts or [duplicate-only
  repair](../schematic/annotation.md#repair-duplicate-references) (`options.reset_duplicates`), per-sheet start numbers
  and literal suffixes, start-collision and duplicate diagnostics, stale-token refusal and one-step undo.
- **Analyze → Annotate** [review](../schematic/annotation.md#review-in-the-editor) for the project, the current
  sheet or the parts selected on the canvas, with ordering, reference point, renumbering, duplicate-repair
  (**Reset duplicates only**, also opened from the duplicate-reference notice) and per-sheet numbering controls,
  listing proposed designators and diagnostics and applying them as one undo step.
- [Placed footprints follow new designators](../schematic/annotation.md#what-changes-on-an-existing-pcb)
  without an Update PCB step.

### Remaining scope

- Sheet-set scope, repeated block occurrences, ranges and board-position annotation
  remain in [#45](https://github.com/tangency-labs/pcbcraft/issues/45).

## Sheet split and merge

### Available

- [Read-only `schematic.preview_split_sheet`](../schematic/hierarchical-sheets.md#preview-a-split-to-a-new-sheet),
  [`schematic.split_sheet`](../schematic/hierarchical-sheets.md#move-a-selection-to-a-new-sheet),
  [read-only `schematic.preview_merge_sheet`](../schematic/hierarchical-sheets.md#preview-a-merge-into-the-parent-sheet)
  and [`schematic.merge_sheet`](../schematic/hierarchical-sheets.md#merge-a-child-sheet-into-its-parent) in the
  engine and live/headless MCP, plus a Move to New Sheet… form from the schematic context menu and
  Sheets ribbon menu and a Merge into Parent Sheet… form in the Sheets ribbon menu.
- Moved symbols, wires and part instances keep their IDs.
- Boundary nets become or fold back through hierarchical labels and sheet pins with previewed
  names, directions, offsets and conflict checks; global or power nets need no port.
- One undo step, refused if the netlist would change, on sheet-local name or designator conflicts,
  when a moved note would show a `@sheet` value (typed or nested) differently on the parent sheet,
  or when the child sheet has buses or bus entries, which the merge does not move.

### Remaining scope

- Choosing port names or directions in the split form, multi-use sheet instances, and splits that
  need assembly variants.

## Implementation notes

**File → Export Schematic PDF…** and `schematic.export_pdf` produce a
[vector schematic PDF](../manufacturing/schematic-pdf.md) of one sheet
or all project sheets in hierarchy order, with searchable text at each sheet's
saved paper size. A project PDF includes hierarchy bookmarks and internal
sheet and net navigation links. Monochrome and colour print styles are
independent of the editor theme.

[Intentional no-connect markers](../schematic/no-connect-markers.md) attach to logical part
terminals and open wire ends through Q, Capture and context actions. They follow
placed units and endpoints, support ordinary click/marquee selection and
Delete/Backspace without deleting their owners. A wire-end X can stretch its
attached wire, and Q/Capture clears previous selection/highlights. Marks survive duplication/clipboard and native save/reopen, and have a focused,
read-only check with navigable missing, incompatible and connected-target
findings, including unmarked dangling wire ends. Marker edits preserve the actual
netlist and physical DRC findings. Marked targets block new wires and endpoint
attachments through both GUI and MCP until the mark is removed; automatic wire
hover/start is suppressed throughout their magnetic target area. The on-demand ERC report
(**Analyze → ERC**, `schematic.run_erc`/`schematic.erc_report`) runs the no-connect check, the
[bus name and entry check](../schematic/net-labels.md#bus-wires-and-entries), an
[unmatched hierarchical label check](../schematic/hierarchical-sheets.md) for labels on sheets
without a parent placement. It also warns once per wired or named net with input pins but no
[driving pin](../automation/board-commands.md#electrical-rules-check), and checks pairs of physical driver types
against the [default conflict table](../schematic/erc-pin-conflict-table.md), reporting
one warning or error per conflicting net. It also warns once per wired or named net with an
open-collector or open-emitter pin that lacks a push-pull driver, rail connection or recognised
two-pin pull resistor (a bundled resistor or a two-pin passive symbol with a resistor simulation
model; arrays, other custom symbols, rail polarity and do-not-populate are not checked). A wired
or named net that reaches only one pin also raises a warning. Toggle **Strict (passive-only
nets)** to check nets that connect two or more passive pins and nothing else. Use **Show** to
navigate to a receiver, conflicting driver, open pin or net pin. The `pin_conflict` rule also
reports each conflicting type
pair, including sheet-local interface conflicts, with navigable endpoints. ERC compares
[part voltage ratings](../schematic/voltage-ratings.md) with declared net voltages. `schematic.waive_erc_finding` accepts
[one finding with a reason](../schematic/erc-waivers.md) until what that finding depends on changes.
ERC also warns about local, global and power-symbol names differing only in case, and the same
exact name used by local and global labels (`label_names`; bus and hierarchical labels are
excluded). It can also flag a global label used only once: choose Warning or Error for **Lone
global label** in the ERC dialog and run again, or set the run's severity through MCP (default
Ignore). **Show** navigates to the first listed placement.
ERC also checks the stated [load currents on each rail and the voltage at each supply
input](../schematic/power-budget-and-supply-range.md) (`power_budget`, `supply_range`), with a
warning margin that can be set in the dialog or by command. Data that is missing or ambiguous is
listed as not checked.
The read-only [power tree](../schematic/power-tree.md) (**Analyze → Power Tree**, `schematic.power_tree`)
follows supplies through converters to loads and shows voltage rating findings beside the parts.
Independent parent sheet-pin mismatch checks, missing power drivers,
boundary direction checks, duplicate child sheet-name checks, project storage, GUI grid editing
and incremental scheduling remain follow-up work (#47/#245/#243).

[Shared readable net names](../schematic/net-labels.md#generated-names-and-copper-labels)
cover schematic browsing, Rules, PCB inspection and fitted pad/via/track overlays.
Accepted boards retain their reviewed names until Update PCB; the overlay toggle
is view-local. Repeated-instance and multiboard naming remains within the current
single-use/single-board scope.

Symbol Grab/Move previews support R rotation, with movement and orientation committed
together as one undo step and discarded together on cancellation.
Power/ground G-drag retains touching wire contacts regardless of placement order,
with connected previews and shared undo; fixed pins stay in place. New placements
are ordinary native library instances; the old power-marker styles are unsupported.
Schematic part/power placement repeats by default for new settings, including catalog
drag/drop with custom power-net names, and completed wires leave the tool ready for another route. Canvas context menus provide the
supported drawing, selection and view actions, with spacing choices in a Grid submenu.
The [editor guide](../editor-guide.md) covers one-shot placement and cancellation.

The schematic ribbon's **Ground** action starts a GND placement directly. **P**
opens the built-in Power collection, which includes both arrow-shaped **VCC** and
flat-bar **VCC (bar)** choices with the same editable default net name.
