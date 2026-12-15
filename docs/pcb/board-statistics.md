# Board statistics

**Analyze → Reports → Statistics** in PCB Layout lists the numbers a
fabrication quote asks for: board size and area, layer count, thickness, holes
by size, parts per side, pad, via and test point counts, and the smallest
features the board uses. Click a smallest feature to close the window and frame
it on the board. **Export file** saves the report as CSV or JSON.

The report states facts and checks nothing against a limit. Use
[design checks](../pcb-layout-workflow.md) and fabrication profiles for that.

## Command

`pcb.board_statistics` returns the same figures without changing the project,
its revision or Undo. It works headless and in the live editor.

| Parameter | Meaning |
| --- | --- |
| `board` | The board to report; optional while the project has one board. |
| `format` | Optional `csv` or `json`. The reply then also holds `file` with the `name`, `encoding` and `contents` the window would save. |

Lengths are in nanometres and areas in square nanometres. The CSV file uses
millimetres and square millimetres.

`size`, `area_nm2`, `holes` and each entry of `smallest` are an object with
`value`. When the figure cannot be derived, `value` is `null` and `unavailable`
gives the reason, and the other figures are still reported. A `null` without a
reason means the board has nothing of that kind. On a board with teardrops, only
the clearance is unavailable. Before board setup, drilled pads have no copper
layers, so the annular ring is unavailable with that reason.

## How the figures are derived

| Figure | Rule |
| --- | --- |
| `size` | Bounding box of the Board Outline. |
| `area_nm2` | Board material inside the outline, less its cutouts. Arcs count exactly. Drilled holes are not subtracted. |
| `finished_thickness_nm`, `laminate_thickness_nm` | The thickness entered for the board, and the sum of its copper and dielectric layers when every one is specified. |
| `holes` | The holes the [drill files](../manufacturing/fabrication-mcp.md) hold, by plating and the size those files write, to 0.001 mm. Slots are counted apart, by width. |
| `counts.front_parts`, `counts.back_parts` | A part with at least one drilled or slotted pad is through-hole. Any other part with pads is surface-mount. Placements without copper pads, such as logos or the generic two-pin footprint, are counted apart. |
| `counts.test_points` | Pads and vias marked for an assembly or fabrication test, each counted once. |
| `smallest.track_width` | Narrowest straight or arc track. |
| `smallest.drill` | Smallest finished hole diameter or slot width, plated or not. |
| `smallest.annular_ring` | Least copper around a plated hole on any layer that keeps a land. Negative where the hole breaks out of its land. |
| `smallest.clearance` | Smallest gap that clearance applies to between tracks, arcs, vias and pads on one layer. Copper of one net or one connected island and allowed net ties are skipped, so different-net copper that already touches within an island is not reported here; design checks report the short. Zone copper is left out. |

Each smallest feature has its `value_nm`, the board point `at` and the `items`
that make it: track, arc or via IDs, `footprint-N:PAD` for a pad, or
`footprint-N:npth:I` and `footprint-N:np_slot:I` for the footprint's non-plated
hole or slot, counted from 1. Equal features report the first one found.
