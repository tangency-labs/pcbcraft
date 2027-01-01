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
better route, the review says so and offers no **Clean Up**. Selected
[locked wires](#locked-wires) are named in the review as skipped. If the project or
view changed while the review was open, choose **Cancel**, then choose
**Clean Up Wires…** again.

## Try cleanup near a net label

Open the [wire cleanup example](../../examples/wire-cleanup.pc) and zoom in
near the centre of the sheet. Select the three wires and choose **Clean Up
Wires…**. The preview drops from 12 bends to 2 and from 106.68 mm to 96.52 mm.
**DATA** and **RESET** straighten. **CLOCK** takes a two-bend path to clear
**ENABLE**. The small circles mark deliberately unconnected label contacts.

| Before cleanup | After cleanup |
| --- | --- |
| ![Three wires with detours](../book/images/net-labels/New-before.png) | ![Only the route around ENABLE needs bends](../book/images/net-labels/New-after.png) |

Repeat with the [grid-aligned example](../../examples/wire-cleanup-anchors.pc).
**ENABLE** sits to the left of its contact. Cleanup uses the selected corner
to estimate where the name sits.

## Commands

| Command | Effect |
| --- | --- |
| `schematic.preview_wire_cleanup` | Read-only. Reports what a cleanup of `items` would change. |
| `schematic.clean_up_wires` | Applies that cleanup at `expected_revision` as one undo step. |
| `schematic.set_wires_locked` | Locks (`locked: true`) or unlocks (`false`) the wires in `items` at `expected_revision` as one undo step. |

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
- `obstructed`: each selected wire that, after cleanup, still passes through or
  along a symbol body or over a pin it does not end on, so you know what to fix by
  hand. An entry has the wire `id`, the `symbol` ID and its `reference`, and `pin`
  with the pin number when the wire passes over a pin; without `pin` the wire runs
  through or along the body. A wire that ends inside a body is listed. A leg along
  the body's outline is listed only when neither end of that leg is an end of the
  wire, so a wire leaving a pin on the outline is not. A pin on a label or power
  terminal anchor is a connection and is not listed. Entries follow wire order,
  then symbol order.
- `skipped_locked_wires`: the IDs of selected wires left as drawn because they are
  locked, in ID order. The totals do not count them, and they are not listed in
  `obstructed`.

`schematic.clean_up_wires` replies with the same `wire_cleanup.obstructed` and
`wire_cleanup.skipped_locked_wires` lists, read from the wires as applied, so they
match the preview at that revision, with or without the project inspection.
Applying a cleanup that would redraw nothing succeeds and leaves the revision and
undo history unchanged; its reply still lists the obstructed wires. A selection of only locked wires is refused by both commands
with "Nothing to apply: all selected wires are locked."

## Locked wires

Lock a wire to keep a reviewed route as drawn while cleaning up the wiring around
it. `schematic.set_wires_locked` takes `items` with one or more wire IDs and nothing
else, `locked` and `expected_revision`, plus `sheet` when the project has several
sheets. An unknown wire refuses the whole request. Setting the state a wire already
has changes nothing. Project inspection shows `"locked": true` on a locked wire.

Cleanup treats a selected locked wire like an unselected one: its points,
endpoints and ID stay exactly as they are, and other selected wires are routed
around it. Unlock the wire to let cleanup consider it again.

In this release only cleanup reads the lock. Dragging, deleting, slicing, healing
and other wire edits work on a locked wire as before. An edit that keeps the wire's
ID keeps its lock, both pieces of a split wire keep it, and when two wires merge the
wire that remains keeps its own state. Pasted copies and wires moved to a new
sheet keep the lock.
The lock is saved with the wire; see
[native project storage](../formats/native-project-storage.md#current-sheet-records).
The editor's Lock Wire and Unlock Wire menu items and a marker on locked wires are
planned.

## What stays fixed

- Wire endpoints, junctions, wire IDs and every unselected wire. The netlist is
  unchanged.
- Symbols, labels and sheet symbols never move. To keep a wire as drawn, leave it
  out of the selection or [lock it](#locked-wires).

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

## The selection never gets worse

Wires are redrawn one at a time, in up to three rounds. A wire whose current route
is refused, for example because it runs through a label's name, takes the best
allowed route even when that costs more, which can make the selection as a whole
worse. So after the rounds, one more pass weighs every redrawn wire: if putting its
original route back lowers the selection's total cost (crossings, bends and length,
weighted as above), it goes back. The wires that raise the cost most go back first.
A wire is put back only when its original route would not touch or run along
another redrawn wire. The pass weighs each redrawn wire in at most two rounds, so it stays
within the same work bound.

A wire that left a symbol, a sheet symbol, a global label's flag, a bus label's stub
or a pin keeps its new route whatever it costs: getting out of a drawn shape ranks
ahead of bends and length. Label names are not drawn shapes here, because their
size is estimated, so a wire is not sent on a detour around a name when that makes
the selection worse.

If the total is still higher than before after that pass, and no wire left a drawn
shape or pin, the whole cleanup keeps every wire as drawn. The preview reports
exactly what applying commits.

## Limits

- Cleanup only tries routes with at most two bends. A connection that needs more
  keeps its drawing.
- Label boxes estimate width at 0.6 text heights per character. Grid-aligned
  names use the [project clearance](net-labels.md#text-labels), which defaults
  to 10% of text height. Cleanup ignores legacy offsets. Check long or unusually
  wide names visually.
- Hierarchical label text, symbol field text and text notes are not treated as
  obstacles.
- The drawings in the review are left out for a sheet too large to draw; the counts
  are still shown.
- Crossings that need a symbol to move or a wire to become a label stay; the
  preview's `after.crossings` shows how many remain.
- A wire that stays in a symbol body or on a pin is listed in `obstructed`, not
  fixed; cleanup does not move symbols or labels.
- The editor's review shows the counts and drawings but not the `obstructed` list.
