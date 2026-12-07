# Wire cleanup

Wire cleanup redraws selected schematic wires between the endpoints they already
have. The editor and MCP clients use the same routing and the same commands. PCB
tracks are not affected.

## In the editor

1. Select one or more wires and nothing else.
2. Choose **Clean Up Wires…** from the Modify group's menu, or right-click a wire
   and choose **Clean Up Wire…** for that wire alone.
3. Review the bend and crossing counts and the **Before** and **After** drawings.
   Both drawings frame the same part of the sheet, with the redrawn wires
   highlighted. A junction is drawn as a dot; wires that only cross have none.
   When the drawings have to zoom far out to fit the changed wires, a net label
   is drawn as a small diamond. Point at it to read its name. The names are also
   listed below the drawings; when more than eight labels are marked, the list
   shows the first eight and counts the rest, whose names you read by pointing
   at their diamonds.
4. Choose **Clean Up** to apply, or **Cancel** to leave the sheet as it is.

Applying is one undo step and keeps the wires selected. When cleanup finds no
better route, the review says so and offers no **Clean Up**. If the project or
view changed while the review was open, choose **Cancel**, then choose
**Clean Up Wires…** again.

## Commands

| Command | Effect |
| --- | --- |
| `schematic.preview_wire_cleanup` | Read-only. Reports what a cleanup of `items` would change. |
| `schematic.clean_up_wires` | Applies that cleanup at `expected_revision` as one undo step. |

Both take `items` with one to 256 wire IDs and no symbols, labels, markers or text notes, and
`sheet` when the project has several sheets. A larger or mixed selection, an unknown
wire and a stale revision are refused without changing the project. So is a
selection in a region so dense that comparing its routes would exceed a fixed work
bound; select fewer wires.

The preview returns `wire_cleanup`:

- `before` and `after`: `bends`, `crossings` and `length_nm` totals of the selected
  wires. A crossing is a place where a selected wire crosses another wire without
  connecting to it. Wires that cross on a local or global label or power terminal
  anchor are connected there and are not counted; wires crossing on a bus label
  anchor remain a crossing because a bus label makes no electrical contact.
- `wires`: each wire that would be redrawn, with its `id` and its `before` and
  `after` routes as point lists. Wires that keep their drawing are not listed.

Applying a cleanup that would redraw nothing succeeds and leaves the revision and
undo history unchanged.

## What stays fixed

- Wire endpoints, junctions, wire IDs and every unselected wire. The netlist is
  unchanged.
- Symbols, labels and sheet symbols never move. To keep a wire as drawn, leave it
  out of the selection; wires have no separate lock.

## How a route is chosen

Each selected wire is compared with a straight run, the two elbows and two-bend
detours through one grid channel, up to eight grid steps beyond the box around its
current route.

A candidate is refused when it enters the box of a symbol and its pin leads, a
sheet symbol or a named-net label (including a bus label's stub and name), runs
along the outline of a symbol body or sheet symbol, passes over another pin or
single-net label anchor, touches another wire's end or corner, or runs along
another wire. A label's hidden name is not an obstacle; a global label still keeps
its flag and a bus label still keeps its stub. A local or global label or power
terminal connects every wire leg through its anchor, so a candidate must also run
through exactly the anchors the wire already runs through; a bus label makes no
electrical contact, so its anchor neither holds a wire nor joins a crossing. A bus
entry reaches the net of a wire through its wire end, so a candidate also runs
through exactly the bus entry wire ends the wire already runs through. A box
that already holds one of the wire's own ends is ignored for that wire.

Among the remaining candidates the lowest cost wins, where one crossing counts as
30 grid steps of length and one bend as 10. A detour around a crossing is therefore
chosen only while it stays short. The current route is kept when no candidate is
better, and equal candidates resolve in a fixed order, so the same project always
gives the same result in the preview, the command and every client.

## Limits

- Cleanup only tries routes with at most two bends. A connection that needs more
  keeps its drawing.
- Label boxes use an estimated name width and ignore an authored text offset.
- Hierarchical label text, symbol field text and text notes are not treated as
  obstacles.
- The drawings in the review are left out for a sheet too large to draw; the counts
  are still shown.
- Crossings that need a symbol to move or a wire to become a label stay; the
  preview's `after.crossings` shows how many remain.
