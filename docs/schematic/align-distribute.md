# Align and distribute symbols

Line selected symbols up on one coordinate, or space them evenly along one axis,
without hand-planning the moves their wiring needs. Each command is one undo
step and works on symbol origins, on the schematic grid: in the editor the view's
snap grid spacing (also while snapping is turned off), and through MCP the
`grid_nm` the request names, or the 1.27 mm (50 mil) grid when it names none.

## In the editor

Select two or more symbols, then open the **Modify** menu on the Capture tab, or
right-click one of the selected symbols and open **Align** in the canvas context
menu. Both offer the same choices, with the same rules:

| Choice | What it does |
| --- | --- |
| Align to Left / Right | Move the symbols horizontally onto the smallest or largest X |
| Align to Top / Bottom | Move the symbols vertically onto the smallest or largest Y |
| Align to Vertical Center | Move the symbols horizontally onto the grid line nearest the middle of their X range |
| Align to Horizontal Center | Move the symbols vertically onto the grid line nearest the middle of their Y range |
| Distribute Horizontally / Vertically | Keep the outer symbols and space the others evenly between them, rounded to the grid (three or more symbols) |

Only the selected symbols decide the arrangement. Wires, net labels and power
symbols attached to them can still follow them as described below, even when
they are selected too; selected items that are not attached stay where they
are. A choice that would change connectivity is refused and the reason appears
in the status bar. Distribute rows stay disabled until three symbols are
selected. The context menu offers **Align** only when at least two symbols are
selected.

The Modify menu rows are live MCP targets named `toolbar:Modify:menu:<choice>`.
In the canvas context menu, `canvas_menu:<view>:schematic:Align` opens the
submenu, whose rows are `canvas_menu:<view>:schematic:Align:<choice>`. Both use
the view's grid and the same commands.

## How the wiring follows

A symbol moves only along the chosen axis. What its pins are wired to decides
how each wire follows:

- **Tails move with the symbol.** A wire that leads only to free ends, net
  labels or power symbols, such as a capacitor's ground stub, moves rigidly with
  its symbol, together with those labels and power symbols.
- **T-junctions slide.** A straight pin wire that runs across the axis to a
  junction on a rail along the axis moves rigidly, and its junction slides along
  the rail. When the rail continues past the junction in the direction of the
  move and ends without reaching another symbol, that end moves too, so a rail's
  free end or end label keeps its distance from the last symbol.
- **Other wires stretch.** A wire to anything else keeps its far end and its
  bends; its end legs stretch orthogonally, as when a symbol is moved on its own.
  A rail running pin to pin through a row of capacitors stretches between them.

A wire whose two ends move by the same amount keeps its shape. Net labels and
power symbols sitting directly on a moving pin move with it, unless a wire
through them stays behind, stretches or moves by a different amount. A selected
symbol never follows another one, even when it does not move itself. All symbols move at once, so the order
of the moves does not matter.

## Through MCP

`schematic.align_symbols` takes `symbols` (unique symbol IDs on one sheet, in
request order), `axis` and either `anchor` or `at_nm`:

- `axis` is the coordinate that changes: `x` moves symbols horizontally (an
  aligned column), `y` vertically (an aligned row).
- `anchor` is `first` (default) or `last`, the first or last listed symbol;
  `min` or `max`, the smallest or largest coordinate; or `center`, the grid line
  nearest the middle of the range.
- `at_nm` is an explicit target coordinate on the arrangement grid.

Both commands take an optional `grid_nm`, the arrangement grid in nanometres,
from 10,000 to 25,400,000 (the editor's grid range). The editor sends its active
schematic grid, so on a 25 mil grid a center 25 mil off the 50 mil lines stays
there. Without `grid_nm` the 1.27 mm grid applies, so a headless call gives the
same result whatever any window shows. The `arrangement` report echoes
`grid_nm`.

`first`, `last`, `min` and `max` use the anchor symbol's exact coordinate, so
symbols aligned to an off-grid symbol leave the grid with it.

`schematic.distribute_symbols` takes two or more `symbols` and `axis`, keeps the
symbols in their order along the axis (ties keep request order) and spaces them
by:

- `pitch_nm`, a positive multiple of the arrangement grid between neighbouring
  origins (when the fixed anchor is off the grid, the gap next to it differs from
  `pitch_nm` because the other targets are rounded to the grid); or
- `span_nm`, the distance from the first to the last origin, with positions
  rounded to the grid; or neither, to spread them over their current extent.

Its `anchor` says which part stays in place: `min` (default), `max`, or
`center`, the grid line nearest the middle. The other symbols' targets are
rounded to the grid even when the anchor symbol sits off it.

Both commands take `expected_revision`, optional `sheet` (required when the
project has several sheets), `auto_heal` (default true) and:

- `dry_run: true`, which changes nothing and answers
  `{"revision", "dry_run": true, "arrangement": {...}}`. The arrangement lists
  each symbol's `from` and `to` positions, the `following` symbols, net labels,
  junctions and wires, the `landings` where a moved pin would come to rest on
  another symbol's pin, a wire or a net label it did not touch before (at most
  100, with `landings_total` counting all of them), and the
  `connectivity_changes`: nets `joined`, `split` or `renamed`, found by comparing
  which pins and named anchors share a net before and after. A plan that the
  commit would refuse, because wire healing refuses it, a stretched wire would
  run through another net's label or power symbol, or a moved pin would leave
  the sheet, carries the reason as `refusal`. Such a plan lists no
  `connectivity_changes`; repeat the dry run with `allow_connectivity_change: true`
  to see the nets a stretched wire would join, split or rename.
- `allow_connectivity_change: true`, which commits a move that joins, splits or
  renames a net, including a stretched wire that comes to run through another
  net's label. Without it such a move is refused and nothing changes. Landings
  that leave every net as it was are not refused.

Symbols on another sheet than the addressed one are refused by name. A request
that moves nothing changes neither the revision nor the history.

```json
{"command": "schematic.distribute_symbols", "params": {
  "symbols": ["symbol-3", "symbol-4", "symbol-5", "symbol-6"],
  "axis": "x", "pitch_nm": 10160000, "dry_run": true, "expected_revision": 42}}
```
